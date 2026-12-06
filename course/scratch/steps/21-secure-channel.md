# Step 21 — The complete secure channel

Part 1's channel handled what a polite client sends: one chunk per message, one security token, nothing too large. A real client renews its token every few minutes and keeps using the old one for a moment, sends a 100 KB request in several chunks, aborts one halfway, announces in its Hello that it only accepts 8 KB chunks and 1 MB messages, and a broken or hostile one sends sizes, sequence numbers and channel ids that do not add up. This step makes your channel fastua's: every rule of UA Secure Conversation enforced, every response written once, in place, in the buffer it will be sent from.

| | |
|---|---|
| **Specification** | [Part 6 §7.1.2.2](https://reference.opcfoundation.org/Core/Part6/v105/docs/7.1.2.2) (message header) and [§7.1.2](https://reference.opcfoundation.org/Core/Part6/v105/docs/7.1.2) (Hello, Acknowledge, Error), [Part 6 §6.7.2](https://reference.opcfoundation.org/Core/Part6/v105/docs/6.7.2) (secure conversation message structure, chunks, abort), [§6.7.2.4](https://reference.opcfoundation.org/Core/Part6/v105/docs/6.7.2.4) (sequence numbers), [§6.7.2.5](https://reference.opcfoundation.org/Core/Part6/v105/docs/6.7.2.5) (padding), [Part 4 §5.6.2](https://reference.opcfoundation.org/Core/Part4/v105/docs/5.6.2) (OpenSecureChannel: issue, renew, token lifetime) |
| **You write** | `src/channel.rs` (complete but for the ECC parts: step 25); `crypto::ChannelKeys` keeps your part 1 Basic256Sha256 keys until step 23 |
| **Tests** | [`tests/step21.rs`](../tests/step21.rs) · `cargo course scratch check 21` |
| **Benchmark** | [`bench/step21.rs`](../bench/step21.rs) · `cargo course scratch bench 21`; network: `cargo course scratch bench net` |
| **Solution** | [solutions/21-secure-channel.md](../solutions/21-secure-channel.md) · reference code: fastua's [`channel.rs`](../../../crates/fastua/src/channel.rs) |
| **Prerequisite** | step 20 |
| **Main course** | [module 2](../../modules/02-ua-tcp.md), [module 7](../../modules/07-security-rsa-pki.md) (exercises 7.x on padding and signatures), [module 8](../../modules/08-security-ecc.md) (exercises 8.8 and 8.9: OpenSecureChannel and unprotect) |

## What you build

`channel::run(server, stream)`: Hello and Acknowledge with negotiated limits, then a loop over chunks. OPN issues or renews a token; MSG chunks are checked (channel, token, lifetime, signature, sequence number), decrypted in place, reassembled when a request spans several, and handed to the services; CLO ends the connection. Each response is encoded once into the transmit buffer, behind a 24-byte gap for its header; then it is cut into chunks the client accepts, each padded, signed and encrypted in place. Any violation sends an Error message with a status code and closes the connection.

## Learning goals

- **OPC UA:** the limits each side announces in Hello / Acknowledge and how they bind the other side; what a chunk is and how intermediate (`C`), final (`F`) and abort (`A`) chunks combine; sequence numbers and their wrap-around; token lifetime, renewal and the overlap of old and new tokens; which errors close the connection and which become a ServiceFault.
- **Rust:** a private error enum (`Fatal`) with `From` conversions so that `?` works on I/O and decoding errors alike; `std::mem::take` to work on a buffer owned by `self` while calling `&mut self` methods; `split_at_mut` to sign and encrypt two parts of one buffer; buffers reused for the life of the connection; `Option::insert`.
- **Performance:** zero copies of a response body on the way out for policy None and Sign (header written in place, signature appended); one pass of AES over the buffer it was encoded in; why reassembly buffers are kept but shrunk; what Basic256Sha256 costs per message and per renewal.

## Before you start

Run `cargo course scratch check 20` once more and look at your part 1 channel: which of the rules of §1 does it already enforce? The tests of this step speak UA TCP by hand (a small client at the top of `tests/step21.rs`): reading it is the quickest way to see the messages.

## 1. OPC UA: the rules

### 1.1 Hello and Acknowledge

The Hello carries the client's receive buffer size, its send buffer size, the largest message it accepts (0: no limit), the largest number of chunks per message it accepts (0: no limit) and the endpoint URL. Both buffer sizes must be at least 8 192 bytes ([§7.1.2](https://reference.opcfoundation.org/Core/Part6/v105/docs/7.1.2)). The server answers with its own values, **revised**: it sends chunks of at most min(its buffer, client's receive buffer) and accepts chunks of at most min(its buffer, client's send buffer). From then on:

- a chunk the client sends larger than the server's receive buffer: **Bad_TcpMessageTooLarge**, connection closed;
- a request whose chunks exceed the server's MaxChunkCount, or whose body exceeds its MaxMessageSize: **Bad_RequestTooLarge**, closed;
- a response that would exceed the client's MaxMessageSize or MaxChunkCount: not sent; a **ServiceFault Bad_ResponseTooLarge** goes instead, and the channel lives on.

The first message must be a Hello; otherwise **Bad_TcpMessageTypeInvalid**. A connection that sends no Hello within a while (fastua: `Limits::hello_timeout`, 10 s) is dropped: half-open connections cost a thread each.

### 1.2 Chunks

A message larger than a chunk is cut into chunks ([Part 6 §6.7.2](https://reference.opcfoundation.org/Core/Part6/v105/docs/6.7.2)): the chunk byte of the header is `C` for each intermediate chunk and `F` for the final one. Each chunk is secured on its own: its own sequence number, padding and signature, and its own encryption. The receiver checks each chunk, then concatenates the bodies after the sequence header. A sender that gives up on a message sends an `A` chunk (abort): the receiver drops what it collected. Chunks of different requests must not interleave on one channel.

### 1.3 Sequence numbers

Each chunk carries a sequence number, one more than the previous chunk **in the same direction**, whatever the message ([§6.7.2.4](https://reference.opcfoundation.org/Core/Part6/v105/docs/6.7.2.4)). For the RSA policies (and None), the number wraps to a value below 1024 once it is above 2³² − 1024. A gap or a repeat is **Bad_SequenceNumberInvalid**: it means a lost, replayed or injected chunk. Each side checks the other's numbers.

### 1.4 Tokens: issue, renew, lifetime

OpenSecureChannel with request type 0 (**Issue**) creates the channel: channel id, token id 1, the server's nonce, keys derived from both nonces, and a **revised lifetime** within the server's bounds. The client must renew before the lifetime ends: request type 1 (**Renew**) on the same channel, with the same security mode, new nonces, new keys, a new token id ([Part 4 §5.6.2](https://reference.opcfoundation.org/Core/Part4/v105/docs/5.6.2)). Until the client sends its first chunk with the new token, the server keeps accepting the old one (requests in flight were secured with it); once it sees the new one, it retires the old one. A token stays valid for 125 % of its lifetime; after that, a chunk using it is **Bad_SecureChannelIdInvalid**, as is a chunk with an unknown channel id or token id.

### 1.5 Errors

Two kinds of failure:

| | Example | What the server does |
|---|---|---|
| a broken channel | bad size, bad sequence number, bad signature, unknown token, interleaved chunks | sends an **Error** message (`ERRF`, status code, reason) and closes the connection |
| a failed service | unknown node, bad session, response too large | answers that request with a **ServiceFault** (or a bad StatusCode per operation); the channel goes on |

Security failures never say more than **Bad_SecurityChecksFailed** to the peer: "signature invalid" and "padding invalid" are logged, not sent. A precise answer would tell an attacker which part of a forged message to fix.

## 2. The Rust you need

### 2.1 One error type for the connection

```rust
enum Fatal {
    Io(io::Error),
    Protocol(u32, &'static str),   // send ERR with this status, then close
    Closed,                        // CLO: the client closed cleanly
}
impl From<io::Error> for Fatal { ... }
impl From<DecodeError> for Fatal { ... }   // Bad_DecodingError
```

Every connection method returns `Result<_, Fatal>`; `?` converts an I/O error or a decoding error by itself. `run` is the only place that turns a `Fatal` into an action: nothing for `Closed` or the end of stream, an Error message for `Protocol`.

### 2.2 Borrowing a buffer from `self` while calling `&mut self`

`self.handle_request(&self.rx[..])` does not compile: `handle_request` needs `&mut self` while `self.rx` is borrowed. Take the buffer out, use it, put it back:

```rust
let rx = std::mem::take(&mut self.rx);     // self.rx is now an empty Vec, rx owns the data
let r = self.handle_request(request_id, &rx[body_at..body_end]);
self.rx = rx;                              // the allocation is kept for the next request
```

`take` costs three word moves, no allocation.

### 2.3 Two mutable parts of one buffer

AES encrypts the chunk from byte 16 on, after the header and the security header that stay in clear; the HMAC signs everything. `buf.split_at_mut(16)` gives two non-overlapping `&mut [u8]`, which the borrow checker accepts where two slices of one `&mut Vec` would not.

### 2.4 `Option::insert`

`self.channel.insert(Channel { ... })` stores the new channel and returns `&mut Channel` to it in one step: no `unwrap` after an assignment.

## 3. Performance: what costs here

`bench/step21.rs`, loopback, the test client against your server and fastua's in the same process (4-core x86-64 VM):

| | fastua |
|---|---|
| Read x1 round trip p50, None | ~33 µs |
| the same over Basic256Sha256 SignAndEncrypt | ~34 µs |
| Read of 3 000 ServerStatus (~250 KB response, ~4 chunks) | ~0.9 ms |
| 64 pipelined Reads, per request | ~3.9 µs |
| token renewal, Basic256Sha256 (two RSA-2048 operations on each side) | ~1.9 ms |

**Encode once, in place.** The services write the response body into `tx` after a 24-byte gap. For a response that fits one chunk, `finish_chunk` writes the header into the gap, appends the padding and the 32-byte HMAC, and encrypts the buffer from byte 16 in place: the body is never copied. Only a response of several chunks is copied once, chunk by chunk, into `out`. The CI measures fastua's whole secure-channel cost per Read at ~285 ns signed and ~410 ns encrypted for 1 value: an HMAC over ~150 bytes and an AES-CBC pass, nothing else.

**Renewal is rare and costly.** RSA-2048 decryption and signature take ~1 ms each; a renewal every hour (the default maximum lifetime) is nothing, a renewal per request would be ruinous. That is why the lifetime has a minimum (10 s by default): a client asking for 1 ms gets 10 s.

**Buffers live as long as the connection.** `rx`, `tx`, `out` and `assembly` are allocated once and reused; `clear()` keeps the capacity. One exception: the reassembly buffer of a rare 10 MB request would hold 10 MB for the life of the connection, so after use it is shrunk back to the chunk size when it grew past four times that.

**The checks are in an order that fails fast and cheap.** Channel id and token id are compared before any cryptography: a stray chunk costs two integer comparisons, not an HMAC.

## 4. The public items

```rust
pub const MSG_HEADER_LEN: usize = 24;   // header (12) + security header (4) + sequence header (8)
#[derive(Clone)]
pub struct Security { pub policy: Policy, pub mode: Mode, pub client_cert: Option<Arc<CertInfo>>,
                      /* fastua also has: channel_thumbprint (step 25), https, json (step 35) */ }
pub fn run(server: &Arc<Server>, stream: TcpStream) -> io::Result<()>;
pub(crate) fn strip_padding(data: &[u8], extra: bool) -> Option<usize>;
```

The `Connection` struct and its methods are private. `CertInfo` is your part 1 parsed certificate (fastua's `pki::CertInfo`, step 24).

## 5. Tasks

### Task 21.1 — Hello, Acknowledge, Error ★★☆

**How to proceed:** `run(server, stream)`: set the read timeout to `hello_timeout`, build the `Connection` (buffers sized from the limits: `inbuf` at least 8 KB, `rx` and `tx` with the buffer size as capacity), call `serve()`, and map its result (§2.1). `serve()`: `read_chunk(max(8192, recv_buffer))`; anything but `HELF` is Bad_TcpMessageTypeInvalid; `hello()`; clear the read timeout; then loop over `read_chunk(recv_buffer)` and dispatch on `OPN`, `MSG`, `CLO`. `hello()`: read version, receive and send buffer sizes, max message size, max chunk count, URL (at most 4 096 bytes: Bad_TcpEndpointUrlInvalid); buffers below 8 192: Bad_TcpInternalError; set `send_buffer = min(ours, client_recv)`, `recv_buffer = min(ours, client_send)`; keep the client's two maxima; compute the largest response worth building (`max_response`: the smaller of what the message size and the chunk count allow, minus 4 KB of headroom, at least 1 KB); send `ACKF` with version 0, `recv_buffer`, `send_buffer`, our max message size and max chunk count. `send_error(code, reason)`: `ERRF`, size, code, reason.

**Pitfalls:** answering the Hello with our own buffer sizes unrevised (the client then sends chunks we refuse); keeping the Hello timeout on the socket afterwards (an idle client is disconnected after 10 s).

### Task 21.2 — Sequence numbers ★☆☆

**How to proceed:** `check_sequence(seq)`: if a previous number exists, require `seq == last + 1` (wrapping), or `last > u32::MAX − 1024 && seq < 1024` for the legacy RSA rule; store it. `next_sequence()`: return `next_seq` and advance it, wrapping to 1 at `u32::MAX − 1024`. A new channel resets the client's numbering (an Issue starts it again).

### Task 21.3 — OpenSecureChannel ★★★

**Why it matters:** issue and renew are the same message with different rules; getting the overlap of tokens wrong breaks every client after its first renewal, minutes into the connection.

**How to proceed:** `open_channel(chunk)`: only `F` (a chunked OPN is refused); take `rx` out (§2.2). Then in order:

1. `unprotect_open`: channel id, policy URI (unknown or not offered: Bad_SecurityPolicyRejected; different from the channel's on renew: Bad_SecurityChecksFailed), sender certificate, thumbprint; for a secure policy, decrypt and verify with your part 1 asymmetric code.
2. `decode_open_request`: sequence number (checked), request id, the type id (must be OpenSecureChannelRequest), the request header, protocol version, request type, mode, client nonce, requested lifetime.
3. `check_security_mode`: None only with mode None; a secure policy only with an offered mode (`server.endpoint_enabled(policy, mode)`); a client nonce of the policy's length (Bad_NonceInvalid).
4. `derive_keys`: a random server nonce and your part 1 key derivation (`ChannelKeys::derive`).
5. Lifetime: `requested.clamp(min_token_lifetime_ms, max_token_lifetime_ms)`.
6. `issue_token(request_type, channel_id, ...)`: Issue on a connection without a channel and with channel id 0 creates it (id from `server.next_channel_id()`, token 1); Renew on this connection's channel id with the same mode moves the current token and keys to `prev_token_id` / `prev_keys` and installs the new ones (token id + 1, never 0); anything else is Bad_SecureChannelIdInvalid.
7. The response body (sequence header, response type, response header, protocol version, channel id, token id, creation time, revised lifetime, server nonce), secured asymmetrically for a secure policy, sent in one chunk; larger than the client's receive buffer: Bad_TcpMessageTooLarge.

**Pitfalls:** replacing the keys on renew without keeping the previous ones (§1.4); accepting a Renew that changes the security mode (a downgrade from SignAndEncrypt to Sign).

### Task 21.4 — Checking a MSG chunk ★★★

**How to proceed:** `unprotect()` returns `(request_id, body_start, body_end)` within `rx`:

1. At least 16 bytes; channel id equal to ours; token id equal to the current one (`use_prev = false`) or to `prev_token_id` (`use_prev = true`), else Bad_SecureChannelIdInvalid; the current token older than 125 % of its lifetime: the same.
2. Sign or SignAndEncrypt: with the current or previous keys, decrypt `rx[8..]` in place if encrypted, check that the body is at least 8 + 8 + 32 bytes, verify the HMAC over the 8-byte header (`hdr`) and `rx[..end]` against the last 32 bytes, then strip the padding (`strip_padding`: the last byte is the padding size, every padding byte must equal it; compare all of them without stopping at the first difference).
3. `accept(use_prev, end)`: a chunk with the current token while a previous one is kept retires the previous one; check the sequence number at `rx[8..12]`; the request id is at `rx[12..16]`; the body starts at 16.

**Pitfalls:** verifying the signature before decrypting with SignAndEncrypt (the signature is inside the encrypted part: decrypt first, then verify, then strip the padding); verifying over `rx` alone (the 8-byte message header is signed too: it was read separately into `hdr`).

### Task 21.5 — Reassembly and dispatch ★★☆

**How to proceed:** `message(chunk)`: unprotect; then `F` with nothing being assembled goes straight to `handle_request` with the body slice (no copy); `C`, or `F` ending an assembly: refuse a different request id (Bad_TcpMessageTypeInvalid), count the chunk, refuse more than `max_chunk_count` chunks or more than `max_message_size` bytes (Bad_RequestTooLarge), append the body to `assembly`; on `F`, hand the whole `assembly` to `handle_request`, clear it, and shrink it if its capacity passed four buffer sizes. `A`: clear the assembly. `handle_request(request_id, body)`: take `tx` out, clear it, reserve the 24-byte gap, let your dispatcher write the response after it, then `send_response`. A service may answer later (a Publish waiting for a notification: `deferred`) or answer another, older request (`reply_to`): keep your part 1 mechanism for those.

**Pitfalls:** calling `handle_request` with the `rx` of the last chunk instead of the assembled body; leaving `assembly_chunks` at its value after an abort.

### Task 21.6 — Sending in place ★★★

**How to proceed:** `send_response(request_id, tx, handle)`:

1. The largest body per chunk: `send_buffer − 24` for None; minus the 32-byte signature for Sign; for SignAndEncrypt, the encrypted part (`send_buffer − 16`, rounded down to the AES block) minus the 8-byte sequence header, the signature and one byte of padding size.
2. `chunks = body_len.div_ceil(max_body).max(1)`. If the body or the chunk count exceeds the client's maxima (`too_big`): replace the body with a ServiceFault Bad_ResponseTooLarge (`services::write_fault(w, handle, code)`) and send that instead.
3. One chunk: `finish_chunk(tx, 0, b'F', seq, request_id, mode)` and one `write_all`.
4. Several: for each piece of `tx[24..]` of `max_body` bytes, reserve 24 bytes in `out`, append the piece, `finish_chunk(out, at, kind, ...)` with `C` and finally `F`, each with its own sequence number; one `write_all` of `out`.

`finish_chunk(buf, start, kind, seq, request_id, mode)`: for SignAndEncrypt, append the padding (`crypto::padding`: `pad + 1` bytes of value `pad`, so that the encrypted part plus signature is a multiple of 16); compute the chunk size including the signature to come; write the header into `buf[start..start + 24]` (`MSG`, kind, size, channel id, token id, sequence number, request id); for Sign and SignAndEncrypt, append the HMAC of `buf[start..]`; for SignAndEncrypt, encrypt `buf[start + 16..]` in place. Signing uses the **current** token (`Channel::sending`: the previous one while the client has not used the new one yet: until then, it may not have its keys).

**Pitfalls:** one sequence number for all the chunks of a response (§1.3); computing the size in the header before adding the padding; sending with the new token before the client used it.

### Validate

```sh
cargo course scratch check 21
```

### Measure

`cargo course scratch bench 21`, and `cargo course scratch bench net`: the Read x1 line should not move much from step 20 (the work per message was already small); the 64-in-flight line should not drop.

### When you are done

`unprotect` accepts the previous token until the client uses the new one. Why must `finish_chunk` keep **sending** with the previous token during the same period, and what would a client see if the server switched at once? (Answer in the solution.)

## 6. Next

Step 22 completes the services: one dispatcher with a context per connection, Browse with continuation points and BrowseNext, TranslateBrowsePathsToNodeIds, RegisterNodes, Read and Write of every attribute with index ranges, and the per-session request counters of the diagnostics.
