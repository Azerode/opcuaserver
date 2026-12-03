# Module 2 — UA TCP, secure channel framing and chunks

A TCP connection carries a stream of bytes; OPC UA needs messages, with sizes negotiated up front, split into chunks when they are large, numbered so that nothing is replayed, and attached to a secure channel. This module builds that framing layer: the connection thread of fastua.

| | |
|---|---|
| **Specification** | [Part 6 §7.1](https://reference.opcfoundation.org/Core/Part6/v105/docs/7.1) (UA TCP), [Part 6 §6.7](https://reference.opcfoundation.org/Core/Part6/v105/docs/6.7) (UA Secure Conversation), [Part 4 §5.6](https://reference.opcfoundation.org/Core/Part4/v105/docs/5.6) (SecureChannel services) |
| **Code** | [`channel.rs`](../../crates/fastua/src/channel.rs), [`net.rs`](../../crates/fastua/src/net.rs), [`server.rs`](../../crates/fastua/src/server.rs) (`serve`) |
| **Documentation** | [Transports](../../docs/transport.md#ua-tcp-opctcp), [Architecture](../../docs/architecture.md#path-of-a-request) |
| **Exercises** | 2.1 to 2.7 · [solutions](../solutions/02-ua-tcp.md) |
| **Prerequisite** | Module 1 |

## Learning goals

- describe the life of an `opc.tcp` connection, from `HEL` to `CLO`, byte by byte;
- negotiate buffer sizes and derive from them the largest response worth building;
- split a response into chunks and reassemble a chunked request, with every limit enforced;
- explain sequence numbers, security tokens and their renewal;
- explain why a response is written behind a reserved header and sent with one system call.

## 1. What the specification says

### 1.1 Message header

Every UA TCP message starts with an 8-byte header ([Part 6 §7.1.2.2](https://reference.opcfoundation.org/Core/Part6/v105/docs/7.1.2.2)):

| Bytes | Field |
|---|---|
| 0-2 | MessageType: `HEL`, `ACK`, `ERR`, `RHE` (connection protocol) or `OPN`, `MSG`, `CLO` (secure conversation) |
| 3 | Chunk type: `F` final, `C` intermediate, `A` abort |
| 4-7 | MessageSize (UInt32 LE), **including** the header |

### 1.2 Hello and Acknowledge

The client must send `HEL` first ([§7.1.2.3](https://reference.opcfoundation.org/Core/Part6/v105/docs/7.1.2.3)):

| Field | Meaning |
|---|---|
| ProtocolVersion | 0 |
| ReceiveBufferSize | largest chunk the **client** can receive (≥ 8 192) |
| SendBufferSize | largest chunk the client will send (≥ 8 192) |
| MaxMessageSize | largest message the client accepts, 0 = no limit |
| MaxChunkCount | most chunks per message the client accepts, 0 = no limit |
| EndpointUrl | String, at most 4 096 bytes |

The server answers `ACK` with the same fields (minus the URL), revised: the server's receive size must not exceed the client's send size, and its send size must not exceed the client's receive size. A fatal error is reported with `ERR` (StatusCode + reason String), then the socket is closed.

### 1.3 Secure conversation messages

On top of UA TCP, every `OPN`, `MSG` and `CLO` chunk has, after the 8-byte header ([§6.7.2](https://reference.opcfoundation.org/Core/Part6/v105/docs/6.7.2)):

```
OPN: SecureChannelId (UInt32) | asymmetric security header: SecurityPolicyUri, SenderCertificate, ReceiverCertificateThumbprint
MSG: SecureChannelId (UInt32) | TokenId (UInt32)
then: SequenceNumber (UInt32) | RequestId (UInt32) | body … | [padding] | [signature]
```

- `OPN` carries `OpenSecureChannel`: `Issue` (request type 0) creates the channel, `Renew` (1) creates a new **security token** with new keys. The token has a lifetime; the client renews before it ends ([Part 4 §5.6.2](https://reference.opcfoundation.org/Core/Part4/v105/docs/5.6.2)). Messages secured with the previous token must still be accepted until the new one is used.
- `MSG` carries service requests and responses; `CLO` closes the channel.
- **Sequence numbers** ([§6.7.2.4](https://reference.opcfoundation.org/Core/Part6/v105/docs/6.7.2.4)) increase by exactly 1 per chunk in each direction. With the RSA policies, the number must wrap to a value below 1 024 once it passes 2³² − 1 024 (legacy rule); with the ECC policies it starts at 0 and wraps from 2³² − 1 to 0. Any other value is an attack (replay, reordering) and closes the channel.
- **Chunks** ([§6.7.3](https://reference.opcfoundation.org/Core/Part6/v105/docs/6.7.3)): a message larger than the negotiated buffer is split into `C` chunks ended by an `F` chunk, all with the same RequestId. An `A` chunk aborts the message in progress. Each chunk is secured on its own (its own sequence number, padding and signature).

## 2. How fastua does it

### 2.1 One thread, three buffers

[`Server::serve`](../../crates/fastua/src/server.rs#L763) accepts connections and starts one thread per connection (`TCP_NODELAY` set). The thread runs [`run`](../../crates/fastua/src/channel.rs#L180), which builds a `Connection` and calls `serve`:

```
serve:  read_chunk ── must be HEL/F ──> hello ──> loop {
            read_chunk ──> OPN → open_channel
                       ──> MSG → message → unprotect → handle_request → services::dispatch → send_response
                       ──> CLO → closed
                       ──> other → ERR BadTcpMessageTypeInvalid }
```

The `Connection` owns every buffer it needs, allocated once:

| Buffer | Role |
|---|---|
| `inbuf` (`Box<[u8]>`, buffer size) | what `recv` brings; may hold several pipelined chunks |
| `rx` (`Vec<u8>`) | the current chunk without its 8-byte header (`hdr`) |
| `assembly` | the body of a multi-chunk request being reassembled |
| `tx` | the response being built, behind a reserved 24-byte MSG header |
| `out` | the chunks of a multi-chunk response |

Errors are a small enum `Fatal`: `Io`, `Protocol(code, reason)` (send `ERR`, then close) and `Closed`. A `DecodeError` converts into `Protocol(BadDecodingError)`, so `?` on any decoder in the framing layer does the right thing.

### 2.2 Receiving: one `recv` per request

`fill` reads as much as the socket has into `inbuf[in_end..]`. `read_chunk(limit)` takes 8 bytes of header from `inbuf`, checks the size (at least 8, at most `limit`), copies what is already there into `rx` and reads the rest of a large chunk straight into `rx` with `read_exact`. When a client sends several requests in a burst, one `fill` brings them all and the next `read_chunk` calls find them in `inbuf` without a system call. That is how fastua answers pipelined requests (test `pipelined_requests_and_busy_poll`).

`fill` also decides **how** to wait: plain blocking `recv`, busy-polling (module 15) or `ppoll` with a deadline when the connection drives subscriptions (module 9).

### 2.3 Negotiation

`hello` reads the six fields, enforces 8 192 bytes as the smallest buffer and 4 096 bytes as the longest URL, and computes:

- `send_buffer = min(ours, client ReceiveBufferSize)`: the largest chunk fastua may send;
- `recv_buffer = min(ours, client SendBufferSize)`: the largest chunk fastua accepts;
- `client_max_message`, `client_max_chunks`: what the client accepts, kept to refuse responses that are too large;
- `conn.max_response`: the largest NotificationMessage worth building for this client (module 9 uses it), derived from both limits with room for headers.

`serve` reads the `HEL` with a 10 s read timeout (`Limits::hello_timeout`): a client that connects and says nothing does not keep a thread forever. The timeout is removed after the `ACK`.

### 2.4 Securing a MSG chunk: `unprotect`

For each `MSG` (and `CLO`) chunk, `unprotect` checks, **in this order**: the channel id, the token (current or previous), the token's age (at most 125 % of its lifetime), then the signature or AEAD tag (decrypting first in SignAndEncrypt), then the padding, and finally, in `accept`, the sequence number. The order matters: the sequence number is only trusted once the chunk is authentic, otherwise an attacker could desynchronise the channel with forged chunks. The cryptography itself is module 7.

### 2.5 Sending: reserve, write, patch

`handle_request` clears `tx`, **reserves 24 zero bytes** (`MSG_HEADER_LEN` = 8 header + 4 channel + 4 token + 8 sequence header) and lets the service write its response behind them. `send_response` then:

1. computes `max_body`, the payload that fits in one chunk for the channel's mode (none, signature, AEAD tag, or encryption blocks + padding byte + signature);
2. counts the chunks; if the body or the chunk count exceeds what the client announced, replaces the response with a `ServiceFault` `BadResponseTooLarge`;
3. for a single chunk (nearly always), fills the reserved header in place (`write_msg_header`), pads, signs and encrypts in place (`finish_chunk`) and sends `tx` with **one** `write_all`;
4. for several chunks, copies each slice of the body behind a fresh 24-byte header in `out`, finishes each chunk, and sends all of `out` with one `write_all`.

No intermediate response struct, no copy of the body in the single-chunk case, one system call per response.

### 2.6 Tokens and renewal

`Connection::issue_token` (called by `open_channel_inner`) handles `Issue` (new `Channel`, token 1) and `Renew` (current token and keys move to `prev_token_id` / `prev_keys`, new token id, new keys). Two rules follow from the specification:

- **receiving**: a chunk may use the current or the previous token. As soon as the client uses the new one, the previous one is retired (`accept`).
- **sending**: the server keeps securing its responses with the **previous** token until the client has used the new one ([`Channel::sending`](../../crates/fastua/src/channel.rs#L97)): a client that has not processed the renew response yet could not read them otherwise.

The requested lifetime is clamped between `Limits::min_token_lifetime_ms` (10 s) and `max_token_lifetime_ms` (1 h).

## 3. Exercises

Start, check and reset each exercise with `cargo course start|check|reset <id>`. Most tests of this module are end-to-end: they start a real server on a loopback port and talk to it with fastua's test client ([`client/`](../../crates/fastua/src/client/mod.rs)), which has its own, independent implementation of the protocol.

### Concepts and exercises

Each concept of this module and the exercises where you write its code.

| Concept | Section | Exercises |
|---|---|---|
| Message header | §1.1 | 2.2, 2.5 |
| Hello and Acknowledge, buffer negotiation | §1.2, §2.3 | 2.1 |
| Secure conversation messages, chunks | §1.3 | 2.2, 2.5, 2.7 |
| Three buffers, one `recv` per request | §2.1, §2.2 | 2.2 |
| Sequence numbers | §2.4 | 2.3 |
| Checking a MSG chunk (`unprotect`) | §2.4 | 2.4, 2.6, 8.9 |
| Sending: reserve, write, patch; chunked responses | §2.5 | 2.5 |
| Padding | §2.4 | 2.6 |
| Reassembling a chunked request | §1.3 | 2.7 |
| Tokens and renewal | §2.6 | 2.4, 8.8 |

### Exercise 2.1

**Hello / Acknowledge** · ★★☆ · `channel.rs`

Write `Connection::hello`. `self.rx` holds the body of the `HEL` chunk (after the 8-byte header).

1. Decode the five UInt32 and the EndpointUrl. Refuse a URL longer than 4 096 bytes (`BadTcpEndpointUrlInvalid`) and a client buffer below `MIN_BUFFER` (`BadTcpInternalError`).
2. Set `send_buffer`, `recv_buffer`, `client_max_message`, `client_max_chunks` as in §2.3.
3. Compute `self.conn.max_response`: start from the server's `max_message_size`, bounded by the client's MaxMessageSize when it is not 0, and by `MaxChunkCount × chunk_body` when it is not 0, with `chunk_body = send_buffer − MSG_HEADER_LEN − SYM_SIGNATURE_LEN − AES_BLOCK`; subtract 4 096 (room for the PublishResponse around the message), never below 1 024.
4. Write the `ACK` into `self.tx` (`ACKF`, size 28, protocol version, your receive size, your send size, the server's max message size and max chunk count) and send it.

**Why it matters.** Hello/Acknowledge is the first exchange of every connection. The sizes agreed here bound every later message in both directions; if the server announces a buffer it does not really have, or ignores the client's limits, large responses break later, far from this function.

**Before you start**, read:

- §1.2 (the HEL and ACK fields) and §2.3 (which field goes where);
- the constants `MIN_BUFFER`, `MSG_HEADER_LEN`, `SYM_SIGNATURE_LEN`, `AES_BLOCK` and the fields of `Connection` named in the statement, at the top of `channel.rs`;
- `self.server.limits()` for the server's own sizes.

**Pitfalls:**

- Swapping the two buffer sizes: the client's *receive* buffer is the server's *send* buffer, and the other way round.
- Treating 0 as a real limit: in OPC UA, 0 for MaxMessageSize or MaxChunkCount means "no limit".
- Letting `max_response` go below 1 024 after the subtraction (use `saturating_sub` and `max`).

Validate: `cargo test -p fastua --test end_to_end session_read_write_browse` and `large_response_is_chunked`

### Exercise 2.2

**One `recv`, many chunks** · ★★☆ · `channel.rs`

Write `Connection::fill` and `Connection::read_chunk`.

- `fill`: if `inbuf` is empty (`in_start == in_end`), reset both to 0; if it is full up to its end, move the unread bytes to the front (`copy_within`). Then receive into `inbuf[in_end..]` with `recv_plain` when the connection drives no session (`self.conn.sessions.is_empty()`), `recv_with_timers` otherwise. Zero bytes means the peer closed: `UnexpectedEof`.
- `read_chunk(limit)`: get 8 header bytes into `self.hdr` (calling `fill` until they are there), check `8 ≤ size ≤ limit` (`BadTcpMessageTypeInvalid` / `BadTcpMessageTooLarge`), copy the available part of the body into `self.rx`, read the rest straight from the socket into `rx`, and return the message type and chunk type.

**Why it matters.** Network reads are the most expensive operation of a request. fastua reads as much as the socket has in one `recv`, which may contain several pipelined requests, and then serves them from memory. `fill` and `read_chunk` are where that happens.

**Before you start**, read:

- §2.1 and §2.2 (three buffers, one `recv` per request);
- the fields `inbuf`, `in_start`, `in_end`, `hdr` and `rx` of `Connection`, and `recv_plain` / `recv_with_timers` (module 15).

**Pitfalls:**

- Compacting the buffer on every call: only move the unread bytes when the buffer is full up to its end, or the copies cost more than the reads save.
- Trusting the size in the header before checking it: a client could announce 4 GB; check `8 ≤ size ≤ limit` first.
- Treating a read of 0 bytes as "try again": it means the peer closed the connection.

Validate: `cargo test -p fastua --test end_to_end pipelined_requests_and_busy_poll` and `large_response_is_chunked`

### Exercise 2.3

**Sequence numbers** · ★☆☆ · `channel.rs`

Write `Connection::check_sequence(seq)` and `Connection::next_sequence()`.

- Receiving: the first number after a new channel is free (`last_client_seq` is `None`). After that, the only valid value is `last + 1` (wrapping), or, with `legacy_seq` (RSA policies), any value below 1 024 once `last > u32::MAX − 1024`. Anything else is `Err(Fatal::Protocol(status::BAD_SEQUENCE_NUMBER_INVALID, …))` (§2.1). On success, record `seq` in `last_client_seq`: nothing else updates it, and the ECC code reads it too.
- Sending: return the current `next_seq` and advance it. With `legacy_seq`, when the value just returned is `>= u32::MAX − 1024`, the next one is 1; otherwise add 1, wrapping. The two boundaries differ by one on purpose: the receiver accepts the wrap from any value past the limit, the sender wraps as soon as it reaches it.
- The starting values are not your concern: opening a channel resets `last_client_seq` and `legacy_seq`; `next_seq` starts at 1, and is set to 0 for an ECC channel.

The validation tests do not reach the wrap-around (it needs four billion messages). Check those branches by reasoning, then against the solution.

**Why it matters.** Sequence numbers stop an attacker from replaying or reordering secured messages: each chunk must carry exactly the next number. The two wrap-around rules exist because the RSA-era rule and the ECC-era rule differ, and a server must apply the right one per channel.

**Before you start**, read:

- §2.1 and Part 6 §6.7.2.4, linked from the module page;
- the fields `last_client_seq`, `legacy_seq` and `next_seq` of `Connection`.

**Pitfalls:**

- Forgetting to record `seq` after a successful check: the next message is then compared with an old value.
- Using `last + 1` without `wrapping_add`: it panics in debug builds at `u32::MAX`.

**When you are done.** Trace by hand: with `legacy_seq`, last = `u32::MAX - 10`, which values of `seq` are accepted?

Validate: `cargo test -p fastua --test end_to_end renew_channel_keeps_session` and `ecc_channels_end_to_end`

### Exercise 2.4

**Two tokens at once** · ★★☆ · `channel.rs`

Write `Channel::sending` and `Connection::accept(use_prev, end)`.

- `sending` returns the token id and keys for outgoing chunks: the previous ones while they exist, the current ones otherwise.
- `accept` is called once a chunk is authentic. If the chunk used the **current** token while a previous one exists, retire the previous token and keys. Then check that at least 16 bytes remain (`end`), read the sequence number and request id from `rx[8..16]`, check the sequence number and return `(request_id, 16, end)`.

**Why it matters.** When a channel renews its keys, messages already in flight were protected with the old ones. For a short time both tokens must work; as soon as the client uses the new one, the old one must be forgotten, or an attacker who learned an old key could keep using it.

**Before you start**, read:

- §2.6 (tokens and renewal);
- the fields `token_id`, `prev_token_id`, `keys` and `prev_keys` of `Channel`.

**Pitfalls:**

- In `sending`, preferring the new token while the old one still exists: the client may not have switched yet, so the server keeps answering with the old keys until the client uses the new token.
- Retiring the previous token when the chunk itself used it (`use_prev` true).

Validate: `cargo test -p fastua --test end_to_end renew_channel_keeps_session` and `ecc_channels_end_to_end`

### Exercise 2.5

**Chunked responses** · ★★★ · `channel.rs`

Write `Connection::send_response`, `Connection::too_big` and `write_msg_header`.

- `write_msg_header(h, kind, size, channel, token, seq, request_id)` fills the 24 bytes: `MSG`, kind, size, channel id, token id, sequence number, request id.
- `too_big(body_len, chunks)` is true when the client set a MaxMessageSize (not 0) smaller than the body, or a MaxChunkCount (not 0) smaller than the chunk count.
- `send_response(request_id, tx, handle)`: compute `max_body` for the channel's policy and mode (see §2.5; for SignAndEncrypt, `(send_buffer − 16)` rounded down to whole AES blocks, minus the 8 bytes of sequence header, the signature and one padding byte); count the chunks (at least 1); if too big, replace the body with `services::write_fault(.., BadResponseTooLarge)` and start again; send one chunk in place, or several through `self.out`, each finished by `finish_chunk` with its own sequence number. One `write_all` in both cases.

**Why it matters.** A response can be larger than the client's receive buffer: it must then be cut into chunks, each with its own header, sequence number and protection. Doing it in place, without copying the body for each chunk, keeps large Reads fast.

**Before you start**, read:

- §2.5 (reserve, write, patch) and §1.3 (chunk layout);
- `finish_chunk`, `self.out` and `services::write_fault` in the code;
- your `hello` (2.1): `send_buffer`, `client_max_message` and `client_max_chunks` come from there.

**Pitfalls:**

- Computing `max_body` the same way for every mode: SignAndEncrypt rounds to whole AES blocks and needs room for padding; None and Sign do not.
- Answering a too-big response with a truncated body: replace it with a `BadResponseTooLarge` fault, which is small.
- Several `write_all` calls for one response: the statement asks for one, so the response leaves in one system call.

Validate: `cargo test -p fastua --test end_to_end large_response_is_chunked` and `secure_channels_end_to_end`

### Exercise 2.6

**Padding** · ★★☆ · `channel.rs`

Write `strip_padding(data, extra) -> Option<usize>`. With encryption, the plain text of a chunk ends with a padding region placed just before the signature ([Part 6 §6.7.2.5](https://reference.opcfoundation.org/Core/Part6/v105/docs/6.7.2.5)): one byte `PaddingSize`, then `PaddingSize` bytes, all equal to `PaddingSize`, and, when `extra` is set (asymmetric keys larger than 2 048 bits), a last byte `ExtraPaddingSize` holding the high byte of the size. `data` is the plain text without the signature.

Return the length of what precedes the padding region, or `None` when the region does not fit in `data` or when any of its bytes differs from the low byte of the size. Compare all the bytes without an early exit (accumulate the differences), so that the time taken does not tell an attacker where the first wrong byte is.

**Why it matters.** With encryption, the plain text is padded to a whole number of blocks, and the receiver must find where the real data ends. If the check leaks which byte was wrong (by returning early), an attacker can decrypt messages byte by byte: the padding oracle attack.

**Before you start**, read:

- Part 6 §6.7.2.5 (linked in the statement) and module 7 §2.4;
- the test `padding_stripping` at the bottom of `channel.rs`, which shows valid and invalid inputs.

**Pitfalls:**

- Returning as soon as a byte differs: the time taken then reveals the position.
- Forgetting the extra byte: with `extra`, the size is 16 bits, its low byte before the padding bytes and its high byte last.
- Underflowing when the size is larger than `data`: check that the region fits before subtracting.

Validate: `cargo test -p fastua --lib channel::tests::padding_stripping` and `cargo test -p fastua --test end_to_end secure_channels_end_to_end`

### Exercise 2.7

**Reassembling a chunked request** · ★★★ · `channel.rs`

Write `Connection::message(chunk)`. Call `unprotect` to get `(request_id, body_at, body_end)`, then:

- `F` with no message in progress: handle `rx[body_at..body_end]` directly (take `rx` out of `self` with `mem::take` to borrow it while calling `handle_request`, then put it back);
- `C`, or `F` ending a message in progress: a chunk with another request id than the message in progress is `BadTcpMessageTypeInvalid` (interleaved chunks); count the chunk, refuse more than `max_chunk_count` chunks or more than `max_message_size` bytes (`BadRequestTooLarge`), append the body to `assembly`; on `F`, handle the whole body, then clear `assembly` and shrink it if it grew beyond 4 × the buffer size;
- `A`: drop the message in progress;
- any other chunk type: `BadTcpMessageTypeInvalid`.

**Why it matters.** A client may split a large request (a Write of many values, a big method call) into several chunks. The server must put them back together, refuse a message that grows beyond the agreed limits, and refuse chunks of two requests mixed together.

**Before you start**, read:

- §1.3 (chunk types `F`, `C`, `A`);
- your `unprotect` (or exercise 8.9) and the fields `assembly`, `assembly_chunks`, `assembly_request` of `Connection`;
- `std::mem::take`, which swaps a value out of a struct and leaves an empty one.

**Pitfalls:**

- Calling `self.handle_request(&self.rx[..])`: the borrow checker refuses, because `handle_request` needs `&mut self`. Take `rx` out first.
- Forgetting to reset `assembly` after the final chunk, or after an abort.
- Checking the size limit after appending: append only if it still fits.

Validate: `cargo test -p fastua --test end_to_end session_read_write_browse` and `cargo test -p fastua --test chunked_requests`

## Going further

- Why does `read_chunk` read the rest of a large chunk with `read_exact` directly into `rx`, instead of going through `inbuf`?
- `send_response` calls itself after replacing the body with a fault. Can that recursion go deeper than one level?
- In `unprotect`, the token expiry check is skipped for the previous token. Why is that safe?
