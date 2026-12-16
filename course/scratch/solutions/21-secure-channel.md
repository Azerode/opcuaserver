# Solution — Step 21, the complete secure channel

[Statement](../steps/21-secure-channel.md) · Reference code: fastua's [`channel.rs`](../../../crates/fastua/src/channel.rs). The quotes below leave out the ECC branches (`Policy::Ecc`, `Keys::Ecc`, `Keys::EccCbc`): they come at step 25 and follow the same shape. The receive half (`fill`, `read_chunk`, `recv_with_timers`) is step 20's.

## Solution 21.1 — Hello, Acknowledge, Error

**Approach, step by step:**

1. Write the `Fatal` enum first (§2.1 of the statement): every later function returns `Result<_, Fatal>`, and `run` is the one place that turns it into an Error message.
2. Build the `Connection` with every buffer sized once, from the limits.
3. `serve`: the Hello, then the loop. `hello`: read, check, negotiate, answer.

[`Fatal`](../../../crates/fastua/src/channel.rs#L155) · [`run`](../../../crates/fastua/src/channel.rs#L181) · [`serve`](../../../crates/fastua/src/channel.rs#L420) · [`hello`](../../../crates/fastua/src/channel.rs#L443) · [`send_error`](../../../crates/fastua/src/channel.rs#L484)

```rust
#[derive(Debug)]
enum Fatal {
    Io(io::Error),
    /// Send ERR with this status, then close.
    Protocol(u32, &'static str),
    /// Client closed the channel cleanly.
    Closed,
}

impl From<io::Error> for Fatal {
    fn from(e: io::Error) -> Self {
        Fatal::Io(e)
    }
}

impl From<crate::codec::DecodeError> for Fatal {
    fn from(_: crate::codec::DecodeError) -> Self {
        Fatal::Protocol(status::BAD_DECODING_ERROR, "malformed message")
    }
}

/// Crypto failures never say more than "security checks failed" to the peer.
fn checks_failed(reason: &'static str) -> Fatal {
    Fatal::Protocol(status::BAD_SECURITY_CHECKS_FAILED, reason)
}

pub fn run(server: &Arc<Server>, stream: TcpStream) -> io::Result<()> {
    let limits = server.limits().clone();
    stream.set_read_timeout(Some(limits.hello_timeout))?;
    let mut c = Connection {
        server,
        stream,
        send_buffer: limits.buffer_size,
        recv_buffer: limits.buffer_size,
        client_max_message: 0,
        client_max_chunks: 0,
        channel: None,
        next_seq: 1,
        last_client_seq: None,
        legacy_seq: true,
        hdr: [0; 8],
        inbuf: vec![0; limits.buffer_size.max(MIN_BUFFER) as usize].into_boxed_slice(),
        // ... receive state of step 20 ...
        rx: Vec::with_capacity(limits.buffer_size as usize),
        tx: Vec::with_capacity(limits.buffer_size as usize + 64),
        out: Vec::new(),
        assembly: Vec::new(),
        assembly_chunks: 0,
        assembly_request: 0,
        // ... session state for the services ...
    };
    match c.serve() {
        Ok(()) | Err(Fatal::Closed) => Ok(()),
        Err(Fatal::Io(e)) if e.kind() == io::ErrorKind::UnexpectedEof => Ok(()),
        Err(Fatal::Io(e)) => Err(e),
        Err(Fatal::Protocol(code, reason)) => {
            let _ = c.send_error(code, reason);
            Err(io::Error::new(io::ErrorKind::InvalidData, format!("{reason} (0x{code:08X})")))
        }
    }
}

fn serve(&mut self) -> Result<(), Fatal> {
    // Part 6 §7.1.2.3: the first message must be HEL.
    let (ty, chunk) = self.read_chunk(MIN_BUFFER.max(self.recv_buffer))?;
    if &ty != b"HEL" || chunk != b'F' {
        return Err(Fatal::Protocol(status::BAD_TCP_MESSAGE_TYPE_INVALID, "expected HEL"));
    }
    self.hello()?;
    self.stream.set_read_timeout(None)?;

    loop {
        let (ty, chunk) = self.read_chunk(self.recv_buffer)?;
        match &ty {
            b"OPN" => self.open_channel(chunk)?,
            b"MSG" => self.message(chunk)?,
            b"CLO" => {
                self.unprotect()?;
                return Err(Fatal::Closed);
            }
            _ => return Err(Fatal::Protocol(status::BAD_TCP_MESSAGE_TYPE_INVALID, "unknown message type")),
        }
    }
}

fn hello(&mut self) -> Result<(), Fatal> {
    let mut r = Reader::new(&self.rx);
    let _version = r.u32()?; // Any client version >= ours is accepted (Part 6 §7.1.2.3).
    let client_recv = r.u32()?;
    let client_send = r.u32()?;
    let max_message = r.u32()?;
    let max_chunks = r.u32()?;
    let url = r.str()?.unwrap_or("");
    if url.len() > 4096 {
        return Err(Fatal::Protocol(status::BAD_TCP_ENDPOINT_URL_INVALID, "endpoint url too long"));
    }
    if client_recv < MIN_BUFFER || client_send < MIN_BUFFER {
        return Err(Fatal::Protocol(status::BAD_TCP_INTERNAL_ERROR, "buffer size below 8192"));
    }
    let ours = self.server.limits().buffer_size;
    self.send_buffer = ours.min(client_recv);
    self.recv_buffer = ours.min(client_send);
    self.client_max_message = max_message;
    self.client_max_chunks = max_chunks;
    // Largest NotificationMessage worth building: what the client accepts,
    // with room for the PublishResponse around it and chunk overheads.
    let ours = self.server.limits().max_message_size as usize;
    let by_size = if max_message == 0 { ours } else { ours.min(max_message as usize) };
    let chunk_body = self.send_buffer as usize - MSG_HEADER_LEN - SYM_SIGNATURE_LEN - crypto::AES_BLOCK;
    let by_chunks = if max_chunks == 0 { usize::MAX } else { max_chunks as usize * chunk_body };
    self.conn.max_response = by_size.min(by_chunks).saturating_sub(4096).max(1024);

    let limits = self.server.limits();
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
    Ok(())
}

fn send_error(&mut self, code: u32, reason: &str) -> io::Result<()> {
    let mut buf = Vec::with_capacity(64);
    let mut w = Writer::new(&mut buf);
    w.raw(b"ERRF");
    w.u32(0);
    w.u32(code);
    w.string(reason);
    let len = w.len() as u32;
    w.patch_u32(4, len);
    self.stream.write_all(&buf)
}
```

**How it works:**

- The two `From` impls are what make `?` work everywhere: a short read is `Fatal::Io`, a malformed field is `Fatal::Protocol(Bad_DecodingError)`, and neither needs a `map_err` at the call site.
- `run` decides what the client sees: `Closed` and a clean end of stream are not errors; a protocol error sends `ERRF` and closes (dropping `c` closes the socket); an I/O error just closes (there is nobody to tell).
- The negotiation is crossed: the client's **receive** buffer bounds our **send** buffer, and the other way round. The Acknowledge answers with the revised values, so both sides agree on the chunk sizes from then on.
- `max_response` is not sent anywhere: it tells the subscription code of step 28 how large a NotificationMessage may grow before it is split across Publish responses. The 4 KB headroom leaves room for the PublishResponse fields around it.
- `send_error` allocates: it runs once, just before the connection closes.

**Common mistakes:** answering `ACKF` with our own buffer sizes; leaving the 10-second Hello timeout on the socket (an idle client is dropped); treating `UnexpectedEof` as an error and logging every normal disconnection; sending an Error with the details of a failed crypto check (`checks_failed` says only "security checks failed" on purpose: a precise reason helps an attacker).

## Solution 21.2 — Sequence numbers

[`check_sequence`](../../../crates/fastua/src/channel.rs#L496) · [`next_sequence`](../../../crates/fastua/src/channel.rs#L510)

```rust
fn check_sequence(&mut self, seq: u32) -> Result<(), Fatal> {
    if let Some(last) = self.last_client_seq {
        // Part 6 §6.7.2.4: strictly +1, wrapping below 1024 once past
        // 2^32-1024 (legacy) or from 2^32-1 to 0.
        let ok = seq == last.wrapping_add(1) || (self.legacy_seq && last > u32::MAX - 1024 && seq < 1024);
        if !ok {
            return Err(Fatal::Protocol(status::BAD_SEQUENCE_NUMBER_INVALID, "sequence number out of order"));
        }
    }
    self.last_client_seq = Some(seq);
    Ok(())
}

#[inline(always)]
fn next_sequence(&mut self) -> u32 {
    let s = self.next_seq;
    // Legacy: wrap to 1 before reaching the forbidden range near 2^32.
    self.next_seq = if self.legacy_seq && s >= u32::MAX - 1024 { 1 } else { s.wrapping_add(1) };
    s
}
```

**How it works:** `None` means "no number seen yet on this channel": the first chunk sets it, whatever its value. `wrapping_add` makes `u32::MAX → 0` legal without a special case. `legacy_seq` is true for the RSA policies, whose senders wrap to a small number before 2³² − 1024; the ECC policies of step 25 wrap at 2³² exactly.

**Common mistakes:** checking `seq > last` (a replayed or skipped chunk passes); checking the sequence number before the signature (an attacker's chunk with a wrong signature would advance `last_client_seq`: fastua checks it in `accept`, after authentication).

## Solution 21.3 — OpenSecureChannel

**Approach, step by step:** each numbered step of the statement is one method, so `open_channel_inner` reads like the specification.

[`open_channel`](../../../crates/fastua/src/channel.rs#L519) · [`open_channel_inner`](../../../crates/fastua/src/channel.rs#L623) · [`unprotect_open`](../../../crates/fastua/src/channel.rs#L647) · [`decode_open_request`](../../../crates/fastua/src/channel.rs#L680) · [`check_security_mode`](../../../crates/fastua/src/channel.rs#L705) · [`issue_token`](../../../crates/fastua/src/channel.rs#L763) · [`send_open_response`](../../../crates/fastua/src/channel.rs#L812)

```rust
fn open_channel(&mut self, chunk: u8) -> Result<(), Fatal> {
    if chunk != b'F' {
        return Err(Fatal::Protocol(status::BAD_TCP_MESSAGE_TYPE_INVALID, "chunked OPN not supported"));
    }
    let rx = std::mem::take(&mut self.rx);
    let result = self.open_channel_inner(&rx);
    self.rx = rx;
    result
}

fn open_channel_inner(&mut self, rx: &[u8]) -> Result<(), Fatal> {
    let msg = self.unprotect_open(rx)?;
    let req = self.decode_open_request(&msg)?;
    self.check_security_mode(msg.policy, &req)?;
    let mut server_nonce = vec![0u8; msg.policy.nonce_len()];
    let (keys, ikm) = self.derive_keys(msg.policy, req.mode, &req.client_nonce, &mut server_nonce)?;
    let limits = self.server.limits();
    let lifetime = req.requested_lifetime.clamp(limits.min_token_lifetime_ms, limits.max_token_lifetime_ms);
    let security = Security { policy: msg.policy, mode: req.mode, client_cert: msg.client_cert.clone(), /* ... */ };
    let (id, token_id) = self.issue_token(req.request_type, msg.channel_id, security, keys, ikm, lifetime)?;
    let seq_out = self.next_sequence();
    let body = open_response_body(seq_out, &req, id, token_id, lifetime, &server_nonce);
    self.send_open_response(&msg, id, body, req.request_type == 0)
}

fn unprotect_open(&self, rx: &[u8]) -> Result<OpenMessage, Fatal> {
    let mut r = Reader::new(rx);
    let channel_id = r.u32()?;
    let policy_uri = r.str()?.unwrap_or("");
    let sender_cert = r.bytes()?;
    let thumbprint = r.bytes()?;
    let asym_end = r.position();
    let policy = Policy::from_uri(policy_uri)
        .filter(|p| *p == Policy::None || self.server.policy_enabled(*p))
        .ok_or(Fatal::Protocol(status::BAD_SECURITY_POLICY_REJECTED, "security policy not supported"))?;
    if let Some(ch) = &self.channel {
        if ch.security.policy != policy {
            return Err(checks_failed("security policy changed on renew"));
        }
    }
    let (plain, client_cert) = match policy {
        Policy::None => (rx[asym_end..].to_vec(), None),
        // Policy::Ecc(suite) => ... step 25
        _ => {
            let (p, c) = self.unprotect_asymmetric(policy, rx, asym_end, sender_cert, thumbprint)?;
            (p, Some(c))
        }
    };
    Ok(OpenMessage { channel_id, policy, plain, client_cert, /* ... */ })
}

fn decode_open_request(&mut self, msg: &OpenMessage) -> Result<OpenRequest, Fatal> {
    let mut r = Reader::new(&msg.plain);
    let seq = r.u32()?;
    let request_id = r.u32()?;
    // A new channel restarts the client's sequence numbering.
    if self.channel.is_none() {
        self.last_client_seq = None;
        self.legacy_seq = !msg.policy.is_ecc();
    }
    self.check_sequence(seq)?;
    let type_id = r.node_id()?;
    if type_id.as_ns0() != Some(ids::OPEN_SECURE_CHANNEL_REQUEST) {
        return Err(Fatal::Protocol(status::BAD_TCP_MESSAGE_TYPE_INVALID, "OPN without OpenSecureChannelRequest"));
    }
    let header = services::RequestHeader::decode(&mut r)?;
    let _client_protocol = r.u32()?;
    let request_type = r.u32()?;
    let mode = Mode::from_u32(r.u32()?).ok_or(checks_failed("invalid security mode"))?;
    let client_nonce = r.bytes()?.unwrap_or(&[]).to_vec();
    let requested_lifetime = r.u32()?;
    Ok(OpenRequest { request_id, header, request_type, mode, client_nonce, requested_lifetime })
}

fn check_security_mode(&self, policy: Policy, req: &OpenRequest) -> Result<(), Fatal> {
    let mode_ok = match policy {
        Policy::None => req.mode == Mode::None,
        p => req.mode != Mode::None && self.server.endpoint_enabled(p, req.mode),
    };
    if !mode_ok {
        return Err(Fatal::Protocol(status::BAD_SECURITY_POLICY_REJECTED, "security mode not supported"));
    }
    if policy != Policy::None && req.client_nonce.len() != policy.nonce_len() {
        return Err(Fatal::Protocol(BAD_NONCE_INVALID, "client nonce has wrong length"));
    }
    Ok(())
}

fn issue_token(
    &mut self,
    request_type: u32,
    channel_id: u32,
    security: Security,
    keys: Option<Keys>,
    ikm: Vec<u8>,
    lifetime: u32,
) -> Result<(u32, u32), Fatal> {
    let ch = match (request_type, self.channel.as_mut()) {
        (0, None) => {
            if channel_id != 0 {
                return Err(Fatal::Protocol(status::BAD_SECURE_CHANNEL_ID_INVALID, "issue on unknown channel"));
            }
            self.channel.insert(Channel {
                id: self.server.next_channel_id(),
                token_id: 1,
                prev_token_id: None,
                token_created: crate::server::coarse_ms(),
                lifetime_ms: lifetime,
                security,
                keys,
                prev_keys: None,
                ikm,
            })
        }
        (1, Some(ch)) if ch.id == channel_id && ch.security.mode == security.mode => {
            ch.prev_token_id = Some(ch.token_id);
            ch.prev_keys = ch.keys.take();
            ch.keys = keys;
            ch.ikm = ikm;
            ch.token_id = ch.token_id.wrapping_add(1).max(1);
            ch.token_created = crate::server::coarse_ms();
            ch.lifetime_ms = lifetime;
            ch
        }
        _ => return Err(Fatal::Protocol(status::BAD_SECURE_CHANNEL_ID_INVALID, "invalid OpenSecureChannel request")),
    };
    Ok((ch.id, ch.token_id))
}
```

`send_open_response` writes `OPNF`, a size patched at the end, the channel id, the policy URI, then for None two null byte strings and the body; for a secure policy, your part 1 asymmetric sign-and-encrypt (`sign_and_encrypt_open_rsa`). A response larger than `send_buffer` is Bad_TcpMessageTooLarge: an OPN is never chunked.

**How it works:**

- `std::mem::take(&mut self.rx)` moves the receive buffer out of `self` (leaving an empty `Vec`, no allocation), so `open_channel_inner` can borrow it while also calling `&mut self` methods. It goes back afterwards, capacity intact, whatever the result.
- `match (request_type, self.channel.as_mut())` makes the four cases explicit: Issue without a channel, Renew of this channel, and the two wrong combinations (Issue on an open channel, Renew without one) fall into `_`.
- `Option::insert` stores the new channel and returns `&mut Channel` to it, so both arms produce the same `ch`.
- `token_id.wrapping_add(1).max(1)`: token id 0 means "no token" in the protocol; after 2³² − 1 renewals the id wraps to 1, not 0.
- The clamp of the lifetime protects the server from a client asking for a 1 ms token (a renewal per request: §3 of the statement) and from one asking for a token valid for 49 days.
- The policy check on renew is a security check: a client cannot move an encrypted channel to None by renewing it. The same `ch.security.mode == security.mode` guard in `issue_token` stops a downgrade of the mode.

**Common mistakes:** `ch.keys = keys` without saving the old ones (every response in flight during renewal fails its signature check on the client); forgetting to reset `last_client_seq` for a new channel; accepting an Issue with a non-zero channel id; deriving keys before checking the nonce length (the derivation would panic or produce garbage on a short nonce).

## Solution 21.4 — Checking a MSG chunk

[`unprotect`](../../../crates/fastua/src/channel.rs#L856) · [`accept`](../../../crates/fastua/src/channel.rs#L946) · [`strip_padding`](../../../crates/fastua/src/channel.rs#L1178)

```rust
fn unprotect(&mut self) -> Result<(u32, usize, usize), Fatal> {
    let rx = &mut self.rx;
    if rx.len() < 16 {
        return Err(Fatal::Protocol(status::BAD_DECODING_ERROR, "message too short"));
    }
    let channel_id = u32::from_le_bytes(rx[0..4].try_into().unwrap());
    let token_id = u32::from_le_bytes(rx[4..8].try_into().unwrap());
    let ch =
        self.channel.as_mut().ok_or(Fatal::Protocol(status::BAD_SECURE_CHANNEL_ID_INVALID, "no secure channel"))?;
    if ch.id != channel_id {
        return Err(Fatal::Protocol(status::BAD_SECURE_CHANNEL_ID_INVALID, "wrong secure channel id"));
    }
    let use_prev = if token_id == ch.token_id {
        false
    } else if Some(token_id) == ch.prev_token_id {
        true
    } else {
        return Err(Fatal::Protocol(status::BAD_SECURE_CHANNEL_ID_INVALID, "unknown security token"));
    };
    // Part 4 §5.5.2: the token stays valid for 125% of its lifetime.
    // Coarse clock (1-4 ms ticks, ~16 ms on Windows): an expired token is
    // refused at most one tick late.
    if !use_prev && crate::server::coarse_ms().wrapping_sub(ch.token_created) > ch.lifetime_ms as u64 * 5 / 4 {
        return Err(Fatal::Protocol(status::BAD_SECURE_CHANNEL_ID_INVALID, "security token expired"));
    }

    let mut end = rx.len();
    let encrypt = ch.security.mode == Mode::SignAndEncrypt;
    if ch.security.mode != Mode::None {
        let keys = if use_prev { ch.prev_keys.as_ref() } else { ch.keys.as_ref() };
        let keys = match keys.ok_or(checks_failed("no keys"))? {
            Keys::Rsa(k) => &k.remote,
            // Keys::Ecc(..) | Keys::EccCbc(..) => ... step 25
        };
        if encrypt {
            keys.decrypt(&mut rx[8..]).map_err(|_| checks_failed("decryption failed"))?;
        }
        if end < 8 + 8 + SYM_SIGNATURE_LEN {
            return Err(checks_failed("message too short"));
        }
        end -= SYM_SIGNATURE_LEN;
        if !keys.verify_parts(&[&self.hdr, &rx[..end]], &rx[end..]) {
            return Err(checks_failed("signature invalid"));
        }
        if encrypt {
            end = 8 + strip_padding(&rx[8..end], false).ok_or(checks_failed("padding invalid"))?;
        }
    }
    self.accept(use_prev, end)
}

#[inline(always)]
fn accept(&mut self, use_prev: bool, end: usize) -> Result<(u32, usize, usize), Fatal> {
    let ch = self.channel.as_mut().ok_or(checks_failed("no channel"))?;
    if !use_prev && ch.prev_token_id.is_some() {
        // The client switched to the new token: retire the old one.
        ch.prev_token_id = None;
        ch.prev_keys = None;
    }
    if end < 16 {
        return Err(Fatal::Protocol(status::BAD_DECODING_ERROR, "message too short"));
    }
    let seq = u32::from_le_bytes(self.rx[8..12].try_into().unwrap());
    let request_id = u32::from_le_bytes(self.rx[12..16].try_into().unwrap());
    self.check_sequence(seq)?;
    Ok((request_id, 16, end))
}

pub(crate) fn strip_padding(data: &[u8], extra: bool) -> Option<usize> {
    let n = data.len();
    let tail = extra as usize;
    if n < 1 + tail {
        return None;
    }
    let lo = data[n - 1 - tail];
    let pad = if extra { (data[n - 1] as usize) << 8 | lo as usize } else { lo as usize };
    let region = pad + 1;
    if region + tail > n {
        return None;
    }
    let start = n - tail - region;
    // Constant-time-ish check: accumulate differences.
    let diff = data[start..n - tail].iter().fold(0u8, |acc, b| acc | (b ^ lo));
    (diff == 0).then_some(start)
}
```

**How it works:**

- `rx` holds the chunk without its 8-byte message header (`MSGF` + size), which `read_chunk` read into `self.hdr`. So `rx[0..4]` is the channel id, `rx[4..8]` the token id, and the encrypted part starts at `rx[8]`: the sequence header and body. The signature covers `hdr` and `rx[..end]`, hence `verify_parts` over two slices without copying them together.
- Order: cheap integer checks, then decrypt, then verify, then padding. With Basic256Sha256 the HMAC is computed over the plaintext and encrypted with it, so the decryption must come first. Stripping the padding before verifying would let an attacker probe the padding check through error timing (a padding oracle).
- The 125 % check applies only to the current token: the previous one is accepted while the client has not switched, whatever its age.
- `accept` is shared by every policy. Retiring the previous token on the first chunk with the new one is what ends the overlap of §1.4.
- `strip_padding` takes `extra` for the 4096-bit keys of step 23 (a second padding-size byte). The `fold` compares every padding byte without stopping at the first mismatch.

**Common mistakes:** verifying before decrypting; forgetting `hdr` in the signed data; checking the token's age on the previous token too (a slow client renewing at 75 % and still sending a request with the old token is legal); `data[start..]` computed before checking `region <= n` (a padding byte of 255 in a short chunk would panic: a remote crash).

## Solution 21.5 — Reassembly and dispatch

[`message`](../../../crates/fastua/src/channel.rs#L962) · [`handle_request`](../../../crates/fastua/src/channel.rs#L1008)

```rust
fn message(&mut self, chunk: u8) -> Result<(), Fatal> {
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
            } else {
                Ok(())
            }
        }
        b'A' => {
            self.assembly.clear();
            self.assembly_chunks = 0;
            Ok(())
        }
        _ => Err(Fatal::Protocol(status::BAD_TCP_MESSAGE_TYPE_INVALID, "bad chunk type")),
    }
}

fn handle_request(&mut self, request_id: u32, body: &[u8]) -> Result<(), Fatal> {
    let ch = self.channel.as_ref().ok_or(Fatal::Protocol(status::BAD_SECURE_CHANNEL_ID_INVALID, "no channel"))?;
    let mut tx = std::mem::take(&mut self.tx);
    tx.clear();
    tx.resize(MSG_HEADER_LEN, 0);
    let mut r = Reader::new(body);
    let handle = {
        let mut w = Writer::new(&mut tx);
        self.conn.request_id = request_id;
        let mut ctx = services::Ctx {
            server: self.server,
            channel_id: ch.id,
            security: &ch.security,
            session: &mut self.session,
            space: &mut self.space,
            conn: &mut self.conn,
        };
        services::dispatch(&mut ctx, &mut r, &mut w)
    };
    let res = if std::mem::take(&mut self.conn.deferred) {
        Ok(())
    } else {
        let id = self.conn.reply_to.take().unwrap_or(request_id);
        self.send_response(id, &mut tx, handle)
    };
    self.tx = tx;
    res
}
```

**How it works:**

- The first arm is the hot path: a one-chunk request is decoded straight from `rx`, between the security header and the signature. No copy.
- The match guard `b'F' if self.assembly_chunks == 0` sends a final chunk that ends an assembly to the second arm. Match arms are tried in order, so the guard is all it takes.
- The limits are checked before appending: a client streaming chunks forever is stopped at `max_chunk_count` or `max_message_size`, never by running out of memory.
- `std::mem::take` again, twice: `assembly` is moved out while `handle_request(&mut self)` runs, then put back and cleared. `shrink_to` only for buffers that grew past four chunk sizes, so ordinary requests never reallocate.
- `services::Ctx` borrows fields of `self` separately (`session`, `space`, `conn`). The borrow checker accepts this because they are distinct fields; a `&mut self` method could not do it.
- `deferred` (a Publish with no notification yet) sends nothing now; `reply_to` answers an older request (a queued Publish), whose request id the services give back.

**Common mistakes:** handing `rx` (the last chunk) to `handle_request` instead of `assembly`; not resetting `assembly_chunks` on `A`; checking the size limit after `extend_from_slice` (the memory is already taken); a request id check that also fires on the first chunk of a new assembly.

## Solution 21.6 — Sending in place

[`send_response`](../../../crates/fastua/src/channel.rs#L1038) · [`too_big`](../../../crates/fastua/src/channel.rs#L1083) · [`finish_chunk`](../../../crates/fastua/src/channel.rs#L1110) · [`Channel::sending`](../../../crates/fastua/src/channel.rs#L98)

```rust
fn send_response(&mut self, request_id: u32, tx: &mut Vec<u8>, handle: u32) -> Result<(), Fatal> {
    let (policy, mode) =
        self.channel.as_ref().map(|c| (c.security.policy, c.security.mode)).unwrap_or((Policy::None, Mode::None));
    let max_body = match mode {
        Mode::None => self.send_buffer as usize - MSG_HEADER_LEN,
        // _ if policy.is_aead() => ... step 25
        Mode::Sign => self.send_buffer as usize - MSG_HEADER_LEN - policy.sym_signature_len(),
        Mode::SignAndEncrypt => {
            let encrypted = (self.send_buffer as usize - SYM_CLEAR_LEN) / crypto::AES_BLOCK * crypto::AES_BLOCK;
            encrypted - 8 - policy.sym_signature_len() - 1
        }
    };
    let body_len = tx.len() - MSG_HEADER_LEN;
    let chunks = body_len.div_ceil(max_body).max(1);
    if self.too_big(body_len, chunks) {
        tx.truncate(MSG_HEADER_LEN);
        let mut w = Writer::new(tx);
        services::write_fault(&mut w, handle, status::BAD_RESPONSE_TOO_LARGE);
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
    Ok(())
}

fn too_big(&self, body_len: usize, chunks: usize) -> bool {
    (self.client_max_message != 0 && body_len > self.client_max_message as usize)
        || (self.client_max_chunks != 0 && chunks > self.client_max_chunks as usize)
}

fn finish_chunk(
    &self,
    buf: &mut Vec<u8>,
    start: usize,
    kind: u8,
    seq: u32,
    request_id: u32,
    mode: Mode,
) -> Result<(), Fatal> {
    let ch = self.channel.as_ref().ok_or(Fatal::Protocol(status::BAD_SECURE_CHANNEL_ID_INVALID, "no channel"))?;
    let (token, keys) = ch.sending();
    // if let Some(Keys::Ecc(k)) / Some(Keys::EccCbc(k)) = keys { ... step 25 }
    let keys = match keys {
        Some(Keys::Rsa(k)) => Some(&k.local),
        _ => None,
    };
    if mode == Mode::SignAndEncrypt {
        let plain = buf.len() - start - SYM_CLEAR_LEN;
        let (pad, _) = crypto::padding(plain, SYM_SIGNATURE_LEN, crypto::AES_BLOCK, false);
        buf.extend(std::iter::repeat_n(pad as u8, pad + 1));
    }
    let sig_len = if mode == Mode::None { 0 } else { SYM_SIGNATURE_LEN };
    let size = (buf.len() - start + sig_len) as u32;
    write_msg_header(&mut buf[start..start + MSG_HEADER_LEN], kind, size, ch.id, token, seq, request_id);
    if mode != Mode::None {
        let keys = keys.ok_or(checks_failed("no keys"))?;
        let sig = keys.sign(&buf[start..]);
        buf.extend_from_slice(&sig);
        if mode == Mode::SignAndEncrypt {
            keys.encrypt(&mut buf[start + SYM_CLEAR_LEN..]).map_err(|_| checks_failed("encryption failed"))?;
        }
    }
    Ok(())
}

impl Channel {
    /// Token and keys to secure outgoing messages: the previous token stays in
    /// use until the client has sent something with the new one.
    fn sending(&self) -> (u32, Option<&Keys>) {
        match self.prev_token_id {
            Some(prev) => (prev, self.prev_keys.as_ref()),
            None => (self.token_id, self.keys.as_ref()),
        }
    }
}
```

**How it works:**

- `max_body` for SignAndEncrypt: of a `send_buffer`-byte chunk, the first 16 bytes (`SYM_CLEAR_LEN`: message header and security header) stay clear; the rest must be whole AES blocks, hence the round-down; out of that come the 8-byte sequence header, the 32-byte signature and at least one byte of padding size.
- The fault path rewrites `tx` from the gap and calls itself once: a ServiceFault is ~30 bytes and always fits, so the recursion stops there.
- One chunk: the body is already where it will be sent from. `finish_chunk(tx, 0, ...)` fills the gap, pads, signs, encrypts, all in `tx`.
- Several chunks: each piece is copied once into `out` behind its own 24-byte gap, and each chunk gets its own sequence number (they are separate messages on the wire). All the chunks leave in one `write_all`: one system call for the whole response.
- `write_msg_header` writes the size before the signature exists: the size covers `buf[start..]` plus the `sig_len` bytes appended next. The padding is appended first, so the size includes it.
- `sending()` chooses the token for outgoing chunks: the previous one while it is still kept (see the answer below).

**Common mistakes:** one sequence number per response instead of per chunk; the size written before the padding is added; encrypting from `start + 24` instead of `start + 16` (the sequence header is encrypted too); `chunks(max_body)` on an empty body yielding no chunk at all (the `chunks == 1` path handles the empty body: `.max(1)`).

## When you are done — the answer

After a renewal, the server has the new keys as soon as it sends the OpenSecureChannel response, but the client has them only when it has **received and processed** that response. Responses to requests the client sent before (with the old token) may still be in flight or queued on the server: a Publish answered a second later, a pipelined Read. If the server signed them with the new token at once, a client that has not processed the renew response yet would see a token id it does not know (or, if it already has it, keys it has not activated), and would reject the chunk with Bad_SecureChannelTokenUnknown or a signature failure, then close the channel. The first chunk the client sends with the new token proves it has the new keys; from then on `accept` retires the previous token and `sending()` switches. Part 4 §5.6.2 states the rule from the client's side: the client uses the new token as soon as it has it, and both sides accept the old one until then.

## Going further

- Main course: [module 2](../../modules/02-ua-tcp.md) (chunking and the Hello limits), [module 8](../../modules/08-security-ecc.md) exercises 8.8 (OpenSecureChannel) and 8.9 (unprotect) on the same functions with the ECC branches.
- Run `bench/step21.rs` with a client receive buffer of 8 192 (the minimum): how many chunks does the 3 000-value Read take, and what does the extra copy into `out` cost per byte?
- Read `sent_intact` in fastua's `channel.rs`: step 28 uses it to keep an encoded NotificationMessage for Republish without copying it, when `send_response` is known to leave the body unchanged.
