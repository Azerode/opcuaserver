# Step 35 — The HTTPS transport

opc.tcp is OPC UA's own protocol: its own framing, its own secure channel, a port that firewalls and proxies know nothing about. OPC UA also runs over **HTTPS** (`opc.https`): each request is an HTTP POST, TLS protects it, and the body is the request in UA Binary or, with `Content-Type: application/json`, in the JSON encoding of step 34. Load balancers, reverse proxies and web clients can then reach the server. This step builds fastua's HTTPS transport: a TLS server with rustls, a small HTTP/1.1 loop, the "virtual secure channels" that let one session span several HTTP connections, Publish held open as a long poll, TLS client certificates, and the HTTPS rules of the session services. It closes part 6.

| | |
|---|---|
| **Specification** | [Part 6 §7.4](https://reference.opcfoundation.org/Core/Part6/v105/docs/7.4) (HTTPS: https-uabinary, https-uajson, client certificates), [Part 4 §5.7.2](https://reference.opcfoundation.org/Core/Part4/v105/docs/5.7.2) (CreateSession and the transport's certificate), [Part 4 §5.5.4](https://reference.opcfoundation.org/Core/Part4/v105/docs/5.5.4) (GetEndpoints and its ProfileUris filter) |
| **You write** | `src/https.rs`; `Security::HTTPS` and the `https` and `json` flags of `Security` in `src/channel.rs`; the HTTPS endpoints in `encode_endpoints` (`src/server.rs`); the HTTPS rules of `check_channel` and `verify_client_signature` in `src/services/session.rs`; the transport and encoding of the session diagnostics in `src/diagnostics.rs` |
| **Tests** | [`tests/step35.rs`](../tests/step35.rs) · `cargo course scratch check 35` |
| **Benchmark** | [`bench/step35.rs`](../bench/step35.rs) · `cargo course scratch bench 35` |
| **Solution** | [solutions/35-https.md](../solutions/35-https.md) · reference code: fastua's [`https.rs`](../../../crates/fastua/src/https.rs) |
| **Prerequisite** | step 34 |
| **Main course** | [module 14](../../modules/14-https-and-json.md) |

## What you build

```rust
let tls = miniua::https::tls_config(&cert_der, &key_pkcs8, ClientAuth::Optional)?;
config.https_url = Some("opc.https://0.0.0.0:4843".into());
let server = Server::new(store, config, pki, users);
std::thread::spawn({ let s = server.clone(); move || miniua::https::serve(s, https_listener, tls) });
server.serve(tcp_listener); // opc.tcp and opc.https side by side, the same sessions and address space
```

GetEndpoints now also returns two HTTPS endpoints (https-uabinary and https-uajson, SecurityPolicy None, the same URL). A request on HTTPS reaches the same `services::dispatch` as on opc.tcp, with a `Security` that says "TLS, no OPC UA security", and the answer goes back as the body of the HTTP response.

## Learning goals

- **OPC UA:** the HTTPS mappings (one message per POST, no chunking, no secure channel: the session's AuthenticationToken is the only state); SecurityPolicy None with TLS underneath; the transport profile URIs and the GetEndpoints filter; TLS client certificates as the session's application certificate (Part 6 §7.4.3); why a session must work on any connection of the same client.
- **Rust:** `rustls` (a `ServerConfig`, a custom `ClientCertVerifier`, `StreamOwned` that turns a TLS connection into `Read + Write`); `BufReader::read_line` on a TLS stream; `impl BufRead` and `impl Write` parameters that make the HTTP parsing testable; a thread per connection; sharing state between connections with `Arc<Mutex<HashMap>>` and an `AtomicU32`.
- **Performance:** what TLS and HTTP add per request (a record encryption each way, an HTTP head to parse and to write) and per connection (a TLS handshake: about a millisecond, so keep-alive matters); one `BufReader` of 64 KiB per connection; a Publish that sleeps on its own connection without a timer thread; why opc.tcp with busy polling stays the fast path.

## Before you start

`cargo course scratch check 34` passes. Add `rustls` (with the `aws_lc_rs` provider, already used by your crypto) to your dependencies, as in fastua's `Cargo.toml`. Read Part 6 §7.4.

## 1. OPC UA: HTTPS

### 1.1 One message per POST

A request is `POST <path> HTTP/1.1` with `Content-Type: application/octet-stream` (UA Binary) or `application/json` (JSON), a `Content-Length`, and a body that is **one** message: its encoding NodeId and its body, exactly what opc.tcp carries inside a MSG chunk after the security header and the sequence header. There is no Hello, no OpenSecureChannel, no chunking: TLS does the job of the secure channel, and HTTP the job of the framing. The response is `200 OK` with the response message in the same encoding. fastua refuses what it does not handle: another method (405), a chunked body or no length (411), a body larger than MaxMessageSize (413), a JSON body it cannot transcode (400, the reason in the body, the connection kept).

### 1.2 Endpoints

The HTTPS endpoints are SecurityPolicy None, MessageSecurityMode None (TLS protects the bytes), with the transport profile `http://opcfoundation.org/UA-Profile/Transport/https-uabinary` or `.../https-uajson`. GetEndpoints' `ProfileUris` selects transports: an empty list means all. User tokens are protected as on an unsecured opc.tcp endpoint (step 26).

### 1.3 Sessions across connections

HTTP clients open several connections and send the next request on whichever is free (the OPC Foundation .NET stack does). A session must therefore work on every connection of the **same client**. fastua gives all HTTPS connections without a client certificate one **virtual secure channel** id, and all connections presenting the same TLS client certificate another one: since a session is bound to its channel id (step 19), a session created on one connection works on its siblings, while a session activated by a certificate's owner is out of reach of anyone else.

### 1.4 Publish

A Publish request must wait until a notification or a keep-alive is due. On opc.tcp the connection thread answers it later (step 28); on HTTPS the response **is** the HTTP response, so the connection's thread holds it: it runs the session's subscriptions (`tick`) and sleeps until the next deadline, then writes the response. Clients keep several Publish requests outstanding, often on different connections: the session's queue decides which one is answered first, and a thread whose request is not at the front sleeps and checks again.

### 1.5 TLS client certificates

The server asks for a client certificate during the TLS handshake (optional). A certificate that does not validate against the application trust list (step 24) gets 403 at the first request. A valid one becomes the connection's client certificate: CreateSession must then send the same certificate and its ApplicationUri (Bad_SecurityChecksFailed, Bad_CertificateUriInvalid), and ActivateSession needs no client signature, because the TLS handshake already proved possession of the private key.

## 2. The Rust you need

### 2.1 rustls

```rust
let builder = rustls::ServerConfig::builder_with_provider(provider).with_safe_default_protocol_versions()?;
let config = builder.with_client_cert_verifier(Arc::new(AnyClient { .. })).with_single_cert(certs, key)?;
let conn = rustls::ServerConnection::new(Arc::new(config))?;
let tls = rustls::StreamOwned::new(conn, tcp_stream); // Read + Write; the handshake happens on first use
```

The client certificate verifier accepts any certificate during the handshake (`AnyClient`): the real check is the application trust list, done after the handshake with the server's own PKI, so that the rules and the error codes are those of opc.tcp.

### 2.2 Parsing HTTP from a `BufRead`

`read_head(r: &mut impl BufRead, line: &mut String)` reads lines until the empty one, with a size limit (16 KiB) so that a client cannot grow the buffer forever. Taking `impl BufRead` instead of the TLS type keeps it independent of TLS; reusing one `String` avoids an allocation per line.

### 2.3 Shared state between connections

```rust
struct Shared { anonymous: u32, by_cert: Mutex<HashMap<Vec<u8>, u32>>, request_ids: AtomicU32 }
```

One `Arc<Shared>` per listener: the virtual channel ids (§1.3) and request ids unique across connections (the Publish queue of a session is shared by all of them, step 28).

## 3. Performance: what to expect

| Measure (`bench/step35.rs`, loopback, fastua's client) | fastua, dev VM |
|---|---|
| Read x1, opc.tcp, no security | ~31 µs |
| Read x1, HTTPS binary | ~37 µs |
| Read x1, HTTPS JSON | ~45 µs |
| A new HTTPS connection and a first GetEndpoints | ~1 ms |

Over loopback without busy polling, a round trip is dominated by the two thread wake-ups (step 20). HTTPS adds the TLS record encryption both ways and the HTTP head, a few microseconds; JSON adds the transcoding of step 34 on both sides (the client's too). A new connection costs a TLS handshake, about thirty round trips' worth: an HTTPS client must keep its connections alive. opc.tcp with `--busy-poll` (step 20) stays the low-latency path; HTTPS is for reach, not speed.

## 4. The public items

```rust
// src/https.rs
pub const TRANSPORT_PROFILE_HTTPS: &str = "http://opcfoundation.org/UA-Profile/Transport/https-uabinary";
pub const TRANSPORT_PROFILE_HTTPS_JSON: &str = "http://opcfoundation.org/UA-Profile/Transport/https-uajson";
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum ClientAuth { Off, Optional, Required }
pub fn tls_config(cert_der: &[u8], key_pkcs8: &[u8], clients: ClientAuth) -> Result<Arc<rustls::ServerConfig>, String>;
pub fn serve(server: Arc<Server>, listener: TcpListener, tls: Arc<rustls::ServerConfig>);
// src/channel.rs
pub struct Security { /* ... */ pub https: bool, pub json: bool }
impl Security { pub const NONE: Security; pub const HTTPS: Security; }
```

## 5. Tasks

### Task 35.1 — TLS and endpoints ★☆☆

**How to proceed:** `ClientAuth`, `AnyClient` (a `ClientCertVerifier` that accepts any certificate, optional or mandatory, and checks the handshake signatures with the provider), `tls_config`; the two profile constants; `Security::HTTPS` and the `https` and `json` flags; in `encode_endpoints`, the two HTTPS endpoints after the opc.tcp ones when `https_url` is set (the filter of GetEndpoints from step 22 then works as is).

**Pitfalls:** verifying the client certificate inside rustls against a root store (the error would be a TLS alert, not an OPC UA status; fastua checks it after the handshake, §1.5).

### Task 35.2 — The HTTP loop ★★☆

**How to proceed:** `Shared` and `channel_for`, `next_request_id`; `serve` (a thread per connection); `Head`, `read_head`, `body_length`, `respond`, `respond_as`; `connection`: the TLS stream in a `BufReader`, the HELLO timeout until the first request then the longest session timeout, `check_client_certificate` after the first head, the body, the JSON transcoding in (`message_to_binary` with the namespaces of the current address space) and out (`send_response`), `services::dispatch` with a `Ctx` as on opc.tcp, Bad_ResponseTooLarge when the response exceeds the client's limit.

**Pitfalls:** reading the body with one `read` (TLS hands out records: use `read_exact`); closing the connection after a 400 for bad JSON (fastua keeps it: the next request may be fine); a JSON check on `Content-Type` that misses `application/json; charset=utf-8`.

### Task 35.3 — Publish over HTTP ★★★

**How to proceed:** after `dispatch`, when the service deferred its answer (`conn.deferred`, step 28), `wait_publish`: loop on the session's subscriptions (`tick`), `request_position` (is this request at the front of the session's queue?), `write_next` when it is, then keep a copy for Republish (`keep_sent`); otherwise sleep until the next deadline (at least 200 µs when another connection's request is ahead). A closed session, or one moved to another channel, gets Bad_SessionClosed.

**Pitfalls:** answering the Publish requests in arrival order per connection instead of the session's order (two connections would get each other's notifications out of sequence); sleeping without a bound (a session closed meanwhile must end the wait within a second).

### Task 35.4 — Client certificates and sessions ★★☆

**How to proceed:** `check_client_certificate` (§1.5: `validate_application`, the connection's `client_cert` and channel, or 403); in `check_channel`, the HTTPS branch (no endpoint check for None, the TLS certificate equal to the session's and its ApplicationUri); in `verify_client_signature`, no signature over HTTPS; in the session diagnostics, the transport profile and the encoding name ("UA JSON" or "UA Binary").

**Pitfalls:** requiring a client signature in ActivateSession over HTTPS (clients do not send one: TLS proved the key); comparing the whole certificate chain the client sent in CreateSession with the TLS leaf (compare the leaf).

### Validate

```sh
cargo course scratch check 35
```

### Measure

`cargo course scratch bench 35`. Then make `connection` answer every request with `Connection: close` and watch the client's reconnects: measure a Read through `Client::connect_https` per request instead of one connection.

### When you are done

A client sends Publish requests A and B on HTTPS connections 1 and 2, in that order, then a CreateMonitoredItems on connection 1. What happens to the CreateMonitoredItems while A waits for a notification, and what should the client do? (Answer in the solution.)

## 6. Next

Part 7: operations. Step 36 makes the configuration reload by itself when its files change (a file watcher per operating system), then come the command line, logging, the Windows service, Docker and the measurement tools.
