# Solutions — Module 2, UA TCP, framing and chunks

[Statements](../modules/02-ua-tcp.md) · `cargo course solution <id>` prints the reference code.

## Solution 2.1

**Hello / Acknowledge** · [`Connection::hello`](../../crates/fastua/src/channel.rs#L439)

**Approach, step by step:**

1. Read ProtocolVersion, ReceiveBufferSize, SendBufferSize, MaxMessageSize, MaxChunkCount and the EndpointUrl; apply the two refusals.
2. Store the sizes, each bounded by the server's own buffer size.
3. Compute `max_response` step by step: server maximum, then `min` with each client limit that is not 0, then subtract 4 096 without going below 1 024.
4. Write the 28-byte ACK into `self.tx` and send it with one `write_all`.

```rust
let mut r = Reader::new(&self.rx);
let _version = r.u32()?;
let client_recv = r.u32()?;
let client_send = r.u32()?;
let max_message = r.u32()?;
let max_chunks = r.u32()?;
let url = r.str()?.unwrap_or("");
if url.len() > 4096 { return Err(Fatal::Protocol(status::BAD_TCP_ENDPOINT_URL_INVALID, "endpoint url too long")); }
if client_recv < MIN_BUFFER || client_send < MIN_BUFFER {
    return Err(Fatal::Protocol(status::BAD_TCP_INTERNAL_ERROR, "buffer size below 8192"));
}
let ours = self.server.limits().buffer_size;
self.send_buffer = ours.min(client_recv);
self.recv_buffer = ours.min(client_send);
self.client_max_message = max_message;
self.client_max_chunks = max_chunks;
let ours = self.server.limits().max_message_size as usize;
let by_size = if max_message == 0 { ours } else { ours.min(max_message as usize) };
let chunk_body = self.send_buffer as usize - MSG_HEADER_LEN - SYM_SIGNATURE_LEN - crypto::AES_BLOCK;
let by_chunks = if max_chunks == 0 { usize::MAX } else { max_chunks as usize * chunk_body };
self.conn.max_response = by_size.min(by_chunks).saturating_sub(4096).max(1024);
// ACK
self.tx.clear();
let mut w = Writer::new(&mut self.tx);
w.raw(b"ACKF");
w.u32(28);
w.u32(PROTOCOL_VERSION);
w.u32(self.recv_buffer);
w.u32(self.send_buffer);
w.u32(limits.max_message_size);
w.u32(limits.max_chunk_count);
self.stream.write_all(&self.tx)?;
```

How it works:

- The names are from the **client's** point of view in the `HEL` and from the **server's** in the `ACK`: the client's ReceiveBufferSize bounds what the server sends (`send_buffer`), and its SendBufferSize bounds what the server receives (`recv_buffer`). The `ACK` therefore lists `recv_buffer` first: it is the server's receive size.
- The protocol version is not checked: any client version ≥ 0 is accepted, and the server answers with its own (0), as §7.1.2.3 allows.
- The ACK is a fixed 28-byte message: 8 bytes of header + 5 × 4 bytes. Writing the size as a constant is safe here; for the variable-size `ERR`, [`Connection::send_error`](../../crates/fastua/src/channel.rs#L480) writes 0 and patches the length afterwards.
- `max_response` is not a protocol field: it is what the subscription engine uses to stop adding notifications to a message before it becomes too large for this client (module 9). Computing it once here keeps that check to a comparison on the publishing path. The `chunk_body` estimate is the worst case (signature + one AES block of padding), so the bound is safe for every mode.
- `serve` read the `HEL` with `read_chunk(MIN_BUFFER.max(self.recv_buffer))`: before negotiation, the server accepts a `HEL` up to its own buffer size.

**Common mistakes:**

- Computing `chunk_body` with the receive buffer instead of the send buffer.

## Solution 2.2

**One `recv`, many chunks** · [`Connection::fill`](../../crates/fastua/src/channel.rs#L222), [`Connection::read_chunk`](../../crates/fastua/src/channel.rs#L389)

**Approach, step by step:**

1. `fill`: reset or compact, then one receive into the free space, then advance `in_end`; return `UnexpectedEof` on 0.
2. `read_chunk`: loop on `fill` until 8 bytes are buffered, copy them to `hdr`, decode the size and check it.
3. Copy what is already buffered of the body into `rx`, then read the rest straight from the socket into `rx`.
4. Return the 3-byte message type and the chunk type byte.

```rust
fn fill(&mut self) -> Result<(), Fatal> {
    if self.in_start == self.in_end {
        self.in_start = 0;
        self.in_end = 0;
    } else if self.in_end == self.inbuf.len() {
        self.inbuf.copy_within(self.in_start..self.in_end, 0);
        self.in_end -= self.in_start;
        self.in_start = 0;
    }
    let n = if self.conn.sessions.is_empty() { self.recv_plain()? } else { self.recv_with_timers()? };
    if n == 0 { return Err(Fatal::Io(io::ErrorKind::UnexpectedEof.into())); }
    self.in_end += n;
    Ok(())
}

fn read_chunk(&mut self, limit: u32) -> Result<([u8; 3], u8), Fatal> {
    while self.in_end - self.in_start < 8 { self.fill()?; }
    self.hdr.copy_from_slice(&self.inbuf[self.in_start..self.in_start + 8]);
    self.in_start += 8;
    let size = u32::from_le_bytes(self.hdr[4..8].try_into().unwrap());
    if size < 8 { return Err(Fatal::Protocol(status::BAD_TCP_MESSAGE_TYPE_INVALID, "chunk too small")); }
    if size > limit { return Err(Fatal::Protocol(status::BAD_TCP_MESSAGE_TOO_LARGE, "chunk larger than receive buffer")); }
    let body = size as usize - 8;
    let have = body.min(self.in_end - self.in_start);
    self.rx.clear();
    self.rx.extend_from_slice(&self.inbuf[self.in_start..self.in_start + have]);
    self.in_start += have;
    if have < body {
        self.rx.resize(body, 0);
        self.stream.read_exact(&mut self.rx[have..])?;
    }
    let h = self.hdr;
    Ok(([h[0], h[1], h[2]], h[3]))
}
```

How it works:

- `inbuf` is a window `[in_start, in_end)` over a fixed buffer. Resetting it when empty is free and is the common case (one request per `recv`); compaction (`copy_within`) only happens when unread bytes sit at the very end, so a burst of pipelined requests is moved at most once per buffer.
- The check `size > limit` uses the **negotiated** receive size: a client cannot send a chunk bigger than what it announced. Without it, `rx.resize(body)` would let it make the server allocate up to 4 GiB.
- `have < body`: the chunk is bigger than what has arrived. The rest is read directly into `rx` with `read_exact` instead of looping through `inbuf`, which saves a copy of the whole chunk.
- `fill` chooses how to wait. With no session driven by this connection, `recv_plain` (blocking read, or busy poll when a permit is free); with sessions, `recv_with_timers`, which also wakes up for the next sampling or publishing deadline (module 9).
- `pipelined_requests_and_busy_poll` sends up to 700 requests in one TCP write: they all land in `inbuf` and are served one `read_chunk` after another.

**Common mistakes:**

- Reading the rest of a large body through `inbuf`: an extra copy for nothing.

## Solution 2.3

**Sequence numbers** · [`Connection::check_sequence`](../../crates/fastua/src/channel.rs#L492), [`Connection::next_sequence`](../../crates/fastua/src/channel.rs#L506)

**Approach, step by step:**

1. `check_sequence`: if there is a previous number, accept `last.wrapping_add(1)`, or with `legacy_seq` a value below 1 024 when `last > u32::MAX - 1024`; otherwise return the error. Then store `seq`.
2. `next_sequence`: remember the current value, compute the next one (1 after the legacy limit, else `wrapping_add(1)`), return the remembered value.

```rust
fn check_sequence(&mut self, seq: u32) -> Result<(), Fatal> {
    if let Some(last) = self.last_client_seq {
        let ok = seq == last.wrapping_add(1) || (self.legacy_seq && last > u32::MAX - 1024 && seq < 1024);
        if !ok {
            return Err(Fatal::Protocol(status::BAD_SEQUENCE_NUMBER_INVALID, "sequence number out of order"));
        }
    }
    self.last_client_seq = Some(seq);
    Ok(())
}

fn next_sequence(&mut self) -> u32 {
    let s = self.next_seq;
    self.next_seq = if self.legacy_seq && s >= u32::MAX - 1024 { 1 } else { s.wrapping_add(1) };
    s
}
```

How it works:

- `wrapping_add(1)` covers the ECC rule (2³² − 1 is followed by 0) without a branch.
- The legacy rule allows a jump to any value below 1 024 once past 2³² − 1 024: that is what the RSA rule says ("the sender shall wrap to a value less than 1 024"); it does not say which.
- `last_client_seq` is reset when a channel is issued (`decode_open_request`), and `legacy_seq` is set from the policy there: the same connection object could in principle carry an ECC channel after an RSA attempt.
- The server's own numbering starts at 1 (or 0 for ECC, set when the channel is issued) and, for legacy, wraps to 1 before the forbidden zone, so it never has to send a value the client would refuse.
- Every chunk gets its own number: `send_response` calls `next_sequence` once per chunk.

**Common mistakes:**

- Returning the *new* value from `next_sequence`: the first message would carry 2 instead of 1.

## Solution 2.4

**Two tokens at once** · [`Channel::sending`](../../crates/fastua/src/channel.rs#L97), [`Connection::accept`](../../crates/fastua/src/channel.rs#L940)

**Approach, step by step:**

1. `sending`: if `prev_token_id` is set, return it with `prev_keys`; otherwise the current token and keys.
2. `accept`: retire the previous token if the chunk used the current one; check `end >= 16`; read the two `u32` at 8 and 12; `check_sequence`; return the tuple.

```rust
fn sending(&self) -> (u32, Option<&Keys>) {
    match self.prev_token_id {
        Some(prev) => (prev, self.prev_keys.as_ref()),
        None => (self.token_id, self.keys.as_ref()),
    }
}

fn accept(&mut self, use_prev: bool, end: usize) -> Result<(u32, usize, usize), Fatal> {
    let ch = self.channel.as_mut().ok_or(checks_failed("no channel"))?;
    if !use_prev && ch.prev_token_id.is_some() {
        ch.prev_token_id = None;
        ch.prev_keys = None;
    }
    if end < 16 { return Err(Fatal::Protocol(status::BAD_DECODING_ERROR, "message too short")); }
    let seq = u32::from_le_bytes(self.rx[8..12].try_into().unwrap());
    let request_id = u32::from_le_bytes(self.rx[12..16].try_into().unwrap());
    self.check_sequence(seq)?;
    Ok((request_id, 16, end))
}
```

How it works:

- After a `Renew`, three states follow one another: the client may still send with the old token (both accepted, server answers with the old one); the client sends its first message with the new token (`use_prev == false` while `prev_token_id` is set): the old token is dropped, and from now on `sending` returns the new one; afterwards only the new token is valid.
- This is exactly the rule of [Part 4 §5.6.2](https://reference.opcfoundation.org/Core/Part4/v105/docs/5.6.2): the server uses the new token once it has received a message secured with it.
- `accept` is the last step of `unprotect`, after the signature or AEAD tag has been checked: retiring the old token and advancing the sequence number only happen for authentic chunks.
- The `rx` offsets: `rx` starts after the 8-byte message header, so `rx[0..4]` is the channel id, `rx[4..8]` the token, `rx[8..12]` the sequence number, `rx[12..16]` the request id, and the body starts at 16.
- The test `ecc_channels_end_to_end` renews the token on every ECC policy (IKM chaining for AEAD, module 8), `renew_channel_keeps_session` on the None policy, and checks that the session and the reads survive.

**Common mistakes:**

- Reading the sequence header before checking `end`: a short chunk then panics on the slice.

## Solution 2.5

**Chunked responses** · [`Connection::send_response`](../../crates/fastua/src/channel.rs#L1032), [`Connection::too_big`](../../crates/fastua/src/channel.rs#L1077), [`write_msg_header`](../../crates/fastua/src/channel.rs#L1296)

The heart of it is the size of one chunk's payload:

**Approach, step by step:**

1. Write `write_msg_header` (24 bytes, little-endian fields).
2. Write `too_big` from the two client limits, ignoring those that are 0.
3. In `send_response`, compute `max_body`, the chunk count (`div_ceil`, at least 1), and replace the body with a fault if `too_big`.
4. One chunk: finish it in place. Several: for each slice of `max_body` bytes, write header and body into `self.out` and finish it. Then one `write_all`.

```rust
let max_body = match mode {
    Mode::None => self.send_buffer as usize - MSG_HEADER_LEN,
    _ if policy.is_aead() => self.send_buffer as usize - MSG_HEADER_LEN - TAG_LEN,
    Mode::Sign => self.send_buffer as usize - MSG_HEADER_LEN - policy.sym_signature_len(),
    Mode::SignAndEncrypt => {
        let encrypted = (self.send_buffer as usize - SYM_CLEAR_LEN) / crypto::AES_BLOCK * crypto::AES_BLOCK;
        encrypted - 8 - policy.sym_signature_len() - 1
    }
};
```

then:

```rust
let body_len = tx.len() - MSG_HEADER_LEN;
let chunks = body_len.div_ceil(max_body).max(1);
if self.too_big(body_len, chunks) {
    tx.truncate(MSG_HEADER_LEN);
    services::write_fault(&mut Writer::new(tx), handle, status::BAD_RESPONSE_TOO_LARGE);
    return self.send_response(request_id, tx, handle);
}
if chunks == 1 {
    let seq = self.next_sequence();
    self.finish_chunk(tx, 0, b'F', seq, request_id, mode)?;
    self.stream.write_all(tx)?;
    return Ok(());
}
let mut out = std::mem::take(&mut self.out);
out.clear();
out.reserve(body_len + chunks * (MSG_HEADER_LEN + 64));
for (i, part) in tx[MSG_HEADER_LEN..].chunks(max_body).enumerate() {
    let kind = if i + 1 == chunks { b'F' } else { b'C' };
    let seq = self.next_sequence();
    let at = out.len();
    out.resize(at + MSG_HEADER_LEN, 0);
    out.extend_from_slice(part);
    self.finish_chunk(&mut out, at, kind, seq, request_id, mode)?;
}
let r = self.stream.write_all(&out);
self.out = out;
r?;
```

How it works:

- In SignAndEncrypt, everything after the first 16 bytes (header + channel id + token) is encrypted, in whole AES blocks. The encrypted part holds the 8-byte sequence header, the body, at least one padding byte and the signature, hence `encrypted − 8 − signature − 1`.
- `chunks(max_body)` cuts the body into slices; each one goes behind its own 24-byte header and is padded, signed and encrypted on its own by [`Connection::finish_chunk`](../../crates/fastua/src/channel.rs#L1104). All chunks of the response share the request id; each has its own sequence number.
- The recursion after a `BadResponseTooLarge` stops at one level: a ServiceFault is a few dozen bytes, which always fits in one chunk.
- `self.out` is taken and given back (`mem::take`) because `finish_chunk` borrows `self`; the buffer, and its capacity, are reused for the next large response.
- `large_response_is_chunked` reads 3 000 ServerStatus structures (a response of several hundred KB) and checks that all come back; `secure_channels_end_to_end` does the same on every RSA policy and mode, which exercises the three `max_body` formulas with signature and encryption.

**Common mistakes:**

- Giving all chunks the same sequence number: each chunk takes the next one.

## Solution 2.6

**Padding** · [`strip_padding`](../../crates/fastua/src/channel.rs#L1172)

**Approach, step by step:**

1. Read the size from the end: the last byte, plus with `extra` the byte before it as the low byte and the last one as the high byte.
2. Compute where the region starts; return `None` if it does not fit.
3. OR together `byte ^ low_byte` for every padding byte; return the start only if the result is 0.

```rust
pub(crate) fn strip_padding(data: &[u8], extra: bool) -> Option<usize> {
    let n = data.len();
    let tail = extra as usize;
    if n < 1 + tail { return None; }
    let lo = data[n - 1 - tail];
    let pad = if extra { (data[n - 1] as usize) << 8 | lo as usize } else { lo as usize };
    let region = pad + 1;
    if region + tail > n { return None; }
    let start = n - tail - region;
    let diff = data[start..n - tail].iter().fold(0u8, |acc, b| acc | (b ^ lo));
    (diff == 0).then_some(start)
}
```

How it works:

- The last byte (or the one before the extra byte) gives the size; the whole region, size byte included, must repeat its low byte. `fold` with `|` accumulates every difference: the loop always runs to the end, whatever the content.
- Example from the test: `[9, 9, 2, 2, 2]` has size 2, region of 3 bytes `2, 2, 2`, and the message is the first 2 bytes. `[9, 3, 2, 2]` claims size 2 but its region `3, 2, 2` is inconsistent: refused.
- The extra byte exists because an RSA 4 096-bit block holds more than 255 bytes of padding. Who decides whether it is present? The size of the key used to **encrypt**: in `unprotect_asymmetric` it is the server's own key (`pki.key.size_bytes() > 256`); symmetric chunks never have it (`false`).
- A wrong padding is reported as `BadSecurityChecksFailed` like every other cryptographic failure ([`checks_failed`](../../crates/fastua/src/channel.rs#L173)): telling the client *which* check failed would help a padding-oracle attack.

**Common mistakes:**

- Comparing with the whole 16-bit size instead of its low byte.

## Solution 2.7

**Reassembling a chunked request** · [`Connection::message`](../../crates/fastua/src/channel.rs#L956)

**Approach, step by step:**

1. `unprotect` gives the request id and the body bounds.
2. Single-chunk message: take `rx`, handle the body, put `rx` back.
3. Intermediate or final chunk of a multi-chunk message: check the request id, the chunk count and the total size, append; on `F`, handle `assembly`, clear it and shrink it if it grew too large.
4. `A`: clear the message in progress. Anything else: error.

```rust
let (request_id, body_at, body_end) = self.unprotect()?;
let limits = self.server.limits();
match chunk {
    b'F' if self.assembly_chunks == 0 => {
        let rx = std::mem::take(&mut self.rx);
        let r = self.handle_request(request_id, &rx[body_at..body_end]);
        self.rx = rx;
        r
    }
    b'C' | b'F' => {
        if self.assembly_chunks > 0 && request_id != self.assembly_request {
            return Err(Fatal::Protocol(status::BAD_TCP_MESSAGE_TYPE_INVALID, "interleaved chunks"));
        }
        self.assembly_chunks += 1;
        self.assembly_request = request_id;
        let max_chunks = limits.max_chunk_count;
        if (max_chunks != 0 && self.assembly_chunks > max_chunks)
            || self.assembly.len() + body_end - body_at > limits.max_message_size as usize
        {
            return Err(Fatal::Protocol(status::BAD_REQUEST_TOO_LARGE, "request too large"));
        }
        self.assembly.extend_from_slice(&self.rx[body_at..body_end]);
        if chunk == b'F' {
            let body = std::mem::take(&mut self.assembly);
            self.assembly_chunks = 0;
            let r = self.handle_request(request_id, &body);
            self.assembly = body;
            self.assembly.clear();
            if self.assembly.capacity() > 4 * limits.buffer_size as usize {
                self.assembly.shrink_to(limits.buffer_size as usize);
            }
            r
        } else { Ok(()) }
    }
    b'A' => { self.assembly.clear(); self.assembly_chunks = 0; Ok(()) }
    _ => Err(Fatal::Protocol(status::BAD_TCP_MESSAGE_TYPE_INVALID, "bad chunk type")),
}
```

How it works:

- The first arm is the fast path: a single `F` chunk is handled straight from `rx`, with no copy into `assembly`.
- `mem::take` is the borrow-checker trick of this file: `handle_request` needs `&mut self`, and the body is a slice of a field of `self`. Taking the `Vec` out (it leaves an empty one, which costs nothing) and putting it back avoids both a copy and `unsafe`.
- Both limits are checked **before** appending, so a client cannot grow `assembly` past `max_message_size` (16 MiB by default) even by one chunk.
- After a large request, `assembly` keeps its capacity for the next one unless it grew beyond four buffers: a single huge request does not pin megabytes for the rest of the connection.
- The tests of [`tests/chunked_requests.rs`](../../crates/fastua/tests/chunked_requests.rs) send a GetEndpoints cut in three chunks in the middle of fields, an aborted message followed by a good one, interleaved chunks (connection closed with `BadTcpMessageTypeInvalid`) and one chunk too many (`BadRequestTooLarge`).

**Common mistakes:**

- Shrinking `assembly` after every message: the next large message would allocate again.
