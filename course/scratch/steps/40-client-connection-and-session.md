# Step 40 — The client: connection, secure channel, session

Part 8 is optional. Since step 3 every network test has talked to your server through fastua's test client, and at step 39 you copied that client into your crate so that fastua's suite could run. These two steps replace the copy with your own client, written from the other side of the protocol. Step 40 is the connection: TCP, Hello / Acknowledge, OpenSecureChannel on every policy, the protection of each chunk, CreateSession and ActivateSession. Step 41 adds the services and HTTPS, then runs fastua's suite on a crate that is entirely yours.

The tests point your client at **fastua's server**, not yours. Your server and your client were written with the same understanding of the specification: a misreading shared by both would pass every test you write. fastua's server was written independently (and is checked by four other client stacks, step 39).

| | |
|---|---|
| **Specification** | [Part 6 §7.1](https://reference.opcfoundation.org/Core/Part6/v105/docs/7.1) UA TCP (Hello, Acknowledge, Error), [§6.7](https://reference.opcfoundation.org/Core/Part6/v105/docs/6.7) secure conversation (OPN and MSG chunks, signatures, encryption, padding, token renewal); [Part 4 §5.7](https://reference.opcfoundation.org/Core/Part4/v105/docs/5.7) CreateSession / ActivateSession (client signature, user identity tokens); [Part 4 §7.41](https://reference.opcfoundation.org/Core/Part4/v105/docs/7.41) user identity tokens |
| **You write** | `src/client/mod.rs` (the `Client`, `connect`, chunk transport, `call` / `send` / `receive`, `close`), `src/client/secure.rs` (OpenSecureChannel, chunk protection), `src/client/session.rs` (CreateSession, ActivateSession, the ECC user secret) |
| **Tests** | [`tests/step40.rs`](../tests/step40.rs) · `cargo course scratch check 40` |
| **Benchmark** | [`bench/step40.rs`](../bench/step40.rs) · `cargo course scratch bench 40` |
| **Solution** | [solutions/40-client-connection-and-session.md](../solutions/40-client-connection-and-session.md) · reference code: fastua's [`client/mod.rs`](../../../crates/fastua/src/client/mod.rs), [`client/secure.rs`](../../../crates/fastua/src/client/secure.rs), [`client/session.rs`](../../../crates/fastua/src/client/session.rs) |
| **Prerequisite** | step 39 |
| **Main course** | [module 2](../../modules/02-ua-tcp.md), [module 5](../../modules/05-sessions.md), [module 7](../../modules/07-security-rsa-pki.md) and [module 8](../../modules/08-security-ecc.md) |

## What you build

```rust
let mut c = Client::connect("127.0.0.1:4840", "opc.tcp://127.0.0.1:4840")?;          // None
let mut c = Client::connect_secure(addr, url, Policy::Basic256Sha256, Mode::SignAndEncrypt,
                                   &cert, &key_pkcs8, &server_cert)?;                     // or ECC
c.create_session("name")?;                                 // anonymous
c.create_session_as("name", Some(("operator", "s3cret")))?;
let (type_id, body) = c.call(ids::READ_REQUEST, |w| { /* the request after its header */ })?;
c.send(...)?; c.receive()?;                                // pipelining
c.open(1)?;                                                // token renewal
c.close()?;
```

The API is fastua's, so that fastua's tests and benchmarks run unchanged on your crate (`cargo course scratch final`, step 41).

## Learning goals

- **OPC UA:** the client's half of everything your server checks: the Hello limits, the sequence numbers (from 1 for RSA, from 0 for ECC), the request ids, the client nonce and the key derivation (P_SHA256 for RSA, HKDF for ECC), the client signature of ActivateSession (over the server certificate and nonce; bound to the channel on the ECC AEAD suites), the user token (clear text only on an encrypted channel; on ECC an EccEncryptedSecret built from the server's ephemeral key), a renewal that keeps the old keys until the server answers.
- **Rust:** one type with its methods spread over several files (`impl Client` blocks in `mod.rs`, `secure.rs`, `session.rs`); `pub(super)` for what the sibling modules share; `impl FnOnce(&mut Writer)` to let the caller write a body straight into the send buffer; `std::mem::take` to borrow a buffer of `self` mutably while calling other methods of `self`.
- **Performance:** a client also has a hot path: one buffer for sending, one for receiving, reused; one `write_all` per request; pipelining (several requests in one write) divides the round trip by the number of requests in flight; `TCP_NODELAY` so that a small request is not held back by Nagle's algorithm.

## Before you start

`cargo course scratch final` passes with fastua's client copied in `src/client/` (step 39). Delete that copy, keep `pub mod client;`, and start from an empty `src/client/mod.rs`. Until your client is complete, the tests of the earlier steps (which use `fastua::client`, not yours) still pass; `final` does not.

## 1. The connection

### 1.1 Hello and Acknowledge

`connect` opens the TCP connection, sets `TCP_NODELAY`, writes a Hello (protocol version 0, buffer sizes 65535, no message or chunk limit, the endpoint URL), reads the Acknowledge, then opens the secure channel with `open(0)`. An `ERR` message at any point becomes an `io::Error` whose text carries the status code (`server error 0x801A0000`): the tests check it.

### 1.2 Requests

Every request is a MSG chunk: the 8-byte header, the channel id and token id (16 bytes in clear), then the sequence header (sequence number, request id), the type id of the request, the RequestHeader (authentication token, timestamp, request handle, return diagnostics, audit entry, timeout hint, additional header) and the body. `call(request_type, body)` writes all of it into the send buffer, protects it (§2), sends it, and reads the response: the chunks of a multi-chunk response are concatenated, the type id is decoded, and the body (starting with the ResponseHeader) is returned. `send` and `receive` split the two halves, for pipelining; `next_handle` returns the request handle of the next request.

Two free functions help the tests: `skip_response_header` (skips the ResponseHeader, returns its ServiceResult) and `service_result` (the ServiceResult of a response or a ServiceFault).

## 2. The secure channel

### 2.1 OpenSecureChannel

`open(request_type)` (0 = issue, 1 = renew) builds the OPN chunk: the asymmetric security header (policy URI, the client certificate, the thumbprint of the server certificate), the sequence header, and an OpenSecureChannelRequest with the client nonce. With RSA, the chunk is signed with the client key and encrypted with the server's public key, block by block; with ECC it is signed only, and the nonce is an ephemeral public key. The response is decrypted (RSA) and verified; the server nonce goes into the key derivation, and the channel keys replace the previous ones.

### 2.2 Chunk protection

Each MSG chunk sent is signed (HMAC-SHA256 for RSA policies, AEAD tag for the ECC AES-GCM and ChaCha20-Poly1305 suites) and, in SignAndEncrypt, padded and encrypted. Each chunk received is checked and decrypted in place; padding and signature are trimmed so that `call` sees the plain body. The ECC AEAD suites mask the IV with the sequence number: the client remembers the last sequence number received.

## 3. The session

`create_session_as(name, user)` sends CreateSession (client description, the client certificate on a secure channel, a 32-byte nonce, a session timeout), keeps the authentication token, checks the server's signature on ECC channels (over the client certificate and nonce, bound to the channel's thumbprint on the AEAD suites), signs the server's certificate and nonce with the client key, and sends ActivateSession with the user token: anonymous, or a user name with its password. The PolicyIds come from the endpoints of the CreateSession response (they are the server's names, step 26). On ECC channels the client asks for an ephemeral key in the RequestHeader of CreateSession (`ECDHPolicyUri` in the additional header); the server returns one (`ECDHKey`), signed with its certificate; the password is encrypted for it as an EccEncryptedSecret.

## 4. Performance: what to expect

| Measure (`bench/step40.rs`, against fastua's server) | fastua's client, dev VM |
|---|---|
| connect: TCP, Hello, OpenSecureChannel (None) | ~130 µs |
| connect + session + close (None) | ~300 µs |
| same, Basic256Sha256 SignAndEncrypt | ~3.8 ms |
| same, ECC nistP256 AES-GCM SignAndEncrypt | ~1 ms |
| token renewal (ECC nistP256) | ~400 µs |

Most of the time is the server's and the kernel's; the RSA line is dominated by the private key operations (decrypting the OPN on the server, signing on both sides). Both clients should be within noise of each other: a gap points to extra round trips or a per-request allocation in your client.

## 5. Tasks

### Task 40.1 — Connection and requests ★★☆

**How to proceed:** the `Client` struct (stream, channel id, token id, sequence number, last received sequence number, request id, request handle, authentication token, two buffers, the optional `Secure` and HTTPS state), `connect`, `read_chunk` (header, size check, `ERR` decoding, `unprotect` for MSG), `call`, `push_request`, `read_response`, `send`, `receive`, `next_handle`, `close`, `skip_response_header`, `service_result`.

**Pitfalls:** reading a chunk with one `read` (TCP delivers bytes, not messages: `read_exact` the header, then the rest); a request id that restarts at 1 after a renewal (it keeps counting); keeping the response in a new `Vec` per request (reuse `rx`).

### Task 40.2 — OpenSecureChannel and chunk protection ★★★

**How to proceed:** `Secure` (policy, mode, certificate, key, the server's certificate info, the channel keys of each family), `open`, `open_request_body`, `write_open_chunk`, `read_open_chunk`, `open_response_plain`, `parse_open_response`, `derive_channel_keys`, `sign_and_encrypt`, `seal_ecc`, `unprotect`. Reuse the crypto of steps 23 and 25: the server's code already derives both directions of the keys; the client uses them the other way round.

**Pitfalls:** deriving keys with the nonces swapped (the client's sending keys are the server's receiving keys); the ECC first sequence number (0, not 1); dropping the old keys before the renewal response is verified.

### Task 40.3 — CreateSession and ActivateSession ★★☆

**How to proceed:** `create_session`, `create_session_as`, `send_create_session`, `send_activate_session`, `read_endpoint`, `token_policy`, `session_signature`, `response_ecdh_key`, `ecc_secret`, `client_nonce`.

**Pitfalls:** a password in clear on a channel that is not encrypted (fastua's server refuses it, step 26; fastua's test client sends what it is told, a client for production refuses first); using `"anonymous"` as the PolicyId without reading the server's endpoints (open62541 names it differently, step 39).

### Validate

```sh
cargo course scratch check 40
```

### Measure

`cargo course scratch bench 40`.

### When you are done

`connect_secure` takes the server certificate as an argument. Where does a real client get it, and what must it check before trusting it? What does fastua's test client skip, and why is that acceptable for a test client only? (Answer in the solution.)

## 6. Next

Step 41: the services of the client and its HTTPS transport, then fastua's whole test suite on your own crate.
