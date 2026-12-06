# Solution — Step 35, the HTTPS transport

[Statement](../steps/35-https.md) · Reference code: fastua's [`https.rs`](../../../crates/fastua/src/https.rs), the HTTPS parts of [`services/session.rs`](../../../crates/fastua/src/services/session.rs), [`server.rs`](../../../crates/fastua/src/server.rs) and [`channel.rs`](../../../crates/fastua/src/channel.rs).

## Solution 35.1 — TLS and endpoints

[`tls_config`](../../../crates/fastua/src/https.rs#L108) · [`encode_endpoints`](../../../crates/fastua/src/server.rs#L331)

**Approach, step by step:**

1. Build a rustls `ServerConfig` with the aws-lc-rs provider, the safe default protocol versions (TLS 1.2 and 1.3), and the server's own certificate (the one of SecurityPolicy None).
2. When client certificates are asked for, install a verifier that accepts any certificate but still checks the handshake signatures.
3. Offer the two HTTPS endpoints after the opc.tcp ones, so that the per-transport ranges of the encoded answer stay contiguous.

```rust
pub fn tls_config(cert_der: &[u8], key_pkcs8: &[u8], clients: ClientAuth) -> Result<Arc<rustls::ServerConfig>, String> {
    use rustls::pki_types::{CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer};
    let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
    let builder = rustls::ServerConfig::builder_with_provider(provider.clone())
        .with_safe_default_protocol_versions()
        .map_err(|e| e.to_string())?;
    let builder = match clients {
        ClientAuth::Off => builder.with_no_client_auth(),
        _ => builder
            .with_client_cert_verifier(Arc::new(AnyClient { provider, mandatory: clients == ClientAuth::Required })),
    };
    let config = builder
        .with_single_cert(
            vec![CertificateDer::from(cert_der.to_vec())],
            PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(key_pkcs8.to_vec())),
        )
        .map_err(|e| e.to_string())?;
    Ok(Arc::new(config))
}
```

```rust
fn encode_endpoints(
    config: &ServerConfig,
    info: &ServerInfo,
    pki: &Pki,
    has_users: bool,
) -> (Vec<u8>, [(usize, usize, i32); 3]) {
    // (url, policy, mode, transport profile)
    let mut offered: Vec<(&str, Policy, Mode, &str)> =
        config.endpoints.iter().map(|&(p, m)| (config.endpoint_url.as_str(), p, m, TRANSPORT_PROFILE_BINARY)).collect();
    if let Some(url) = &config.https_url {
        offered.push((url, Policy::None, Mode::None, crate::https::TRANSPORT_PROFILE_HTTPS));
        offered.push((url, Policy::None, Mode::None, crate::https::TRANSPORT_PROFILE_HTTPS_JSON));
    }
    let mut encoded = Vec::new();
    let mut transports = [(0usize, 0usize, 0i32); 3];
    let mut w = Writer::new(&mut encoded);
    w.i32(offered.len() as i32);
    for &(url, policy, mode, profile) in &offered {
        let t = match profile {
            TRANSPORT_PROFILE_BINARY => 0,
            crate::https::TRANSPORT_PROFILE_HTTPS => 1,
            _ => 2,
        };
        if transports[t].2 == 0 {
            transports[t].0 = w.len();
        }
        transports[t].2 += 1;
        w.string(url);
        write_application_description(&mut w, info, &config.endpoint_url);
        w.bytes(Some(pki.certificate_for(policy)));
        w.i32(mode as i32);
        w.string(policy.uri());
        write_user_token_policies(&mut w, policy, config.anonymous.is_some(), has_users);
        w.string(profile);
        w.u8(policy.security_level(mode));
        transports[t].1 = w.len();
    }
    (encoded, transports)
}
```

**How it works:** the server reuses its OPC UA certificate for TLS: clients that pinned it for opc.tcp see the same one. The encoded GetEndpoints answer is built once (step 19) with, for each transport, the range of its endpoints in the buffer: GetEndpoints with a ProfileUris filter copies the ranges asked for and patches the count, without re-encoding anything.

**Common mistakes:** a `with_no_client_auth()` server when certificates are optional (the client then never sends one, and the session falls back to anonymous); listing the HTTPS endpoints with SignAndEncrypt (TLS already protects them: Part 6 §7.4 says None).

## Solution 35.2 — The HTTP loop

[`connection`](../../../crates/fastua/src/https.rs#L265) · [`read_head`](../../../crates/fastua/src/https.rs#L204) · [`body_length`](../../../crates/fastua/src/https.rs#L385) · [`send_response`](../../../crates/fastua/src/https.rs#L401)

**Approach, step by step:**

1. Wrap the TLS stream in a 64 KiB `BufReader`: the head is read line by line, the body with `read_exact`.
2. After the first head, the handshake is done: check the client certificate.
3. Refuse what is not a POST with a length within MaxMessageSize.
4. For JSON, transcode the body to binary with the namespaces of the current address space; on failure, answer 400 and go on.
5. Dispatch as on opc.tcp, with `Security::HTTPS` and the connection's channel id; send the response, transcoded back to JSON if the request was JSON.

```rust
fn read_head(r: &mut impl BufRead, line: &mut String) -> io::Result<Option<Head>> {
    let mut head = Head { post: false, length: None, chunked: false, close: false, json: false };
    let mut total = 0;
    let mut first = true;
    loop {
        line.clear();
        let n = r.read_line(line)?;
        if n == 0 {
            return if first { Ok(None) } else { Err(io::ErrorKind::UnexpectedEof.into()) };
        }
        total += n;
        if total > MAX_HEAD {
            return Err(io::Error::new(io::ErrorKind::InvalidData, "HTTP header too large"));
        }
        let l = line.trim_end_matches(['\r', '\n']);
        if first {
            if l.is_empty() {
                continue; // stray CRLF between requests
            }
            first = false;
            let mut parts = l.split(' ');
            head.post = parts.next() == Some("POST");
            head.close = parts.nth(1) == Some("HTTP/1.0");
            continue;
        }
        if l.is_empty() {
            return Ok(Some(head));
        }
        let Some((name, value)) = l.split_once(':') else { continue };
        let value = value.trim();
        if name.eq_ignore_ascii_case("content-length") {
            head.length = Some(value.parse().map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "bad length"))?);
        } else if name.eq_ignore_ascii_case("transfer-encoding") {
            head.chunked = value.eq_ignore_ascii_case("chunked");
        } else if name.eq_ignore_ascii_case("connection") {
            head.close = value.eq_ignore_ascii_case("close");
        } else if name.eq_ignore_ascii_case("content-type") {
            head.json = value.as_bytes().windows(4).any(|w| w.eq_ignore_ascii_case(b"json"));
        }
    }
}

fn body_length(head: &Head, max: usize) -> Result<usize, &'static str> {
    if !head.post {
        return Err("405 Method Not Allowed");
    }
    let len = match (head.chunked, head.length) {
        (false, Some(len)) => len,
        _ => return Err("411 Length Required"),
    };
    if len > max {
        return Err("413 Content Too Large");
    }
    Ok(len)
}
```

```rust
fn connection(
    server: &Arc<Server>,
    shared: &Shared,
    stream: TcpStream,
    tls: Arc<rustls::ServerConfig>,
) -> io::Result<()> {
    let limits = server.limits().clone();
    let _ = stream.set_nodelay(true);
    stream.set_read_timeout(Some(limits.hello_timeout))?;
    let conn = rustls::ServerConnection::new(tls).map_err(io::Error::other)?;
    let tls = rustls::StreamOwned::new(conn, stream);
    let mut tls = BufReader::with_capacity(64 * 1024, tls);
    let mut channel_id = shared.anonymous;
    let mut security = Security::HTTPS;
    let mut first = true;
    let mut session = None;
    let mut space = None;
    let mut conn = services::ConnState::new(limits.max_message_size as usize);
    let mut line = String::new();
    let mut body = Vec::new();
    let mut json_in = Vec::new();
    let mut tx: Vec<u8> = Vec::with_capacity(limits.buffer_size as usize);
    loop {
        let Some(head) = read_head(&mut tls, &mut line)? else { return Ok(()) };
        if std::mem::take(&mut first) {
            // The handshake is done: check the client certificate, if any.
            if !check_client_certificate(server, shared, tls.get_mut(), &mut security, &mut channel_id)? {
                return Ok(());
            }
        }
        // Sessions may idle longer than a HEL: from now on, wait for the
        // next request as long as the longest session timeout.
        tls.get_ref().sock.set_read_timeout(Some(Duration::from_millis(limits.max_session_timeout_ms as u64)))?;
        let len = match body_length(&head, limits.max_message_size as usize) {
            Ok(len) => len,
            Err(refusal) => return respond(tls.get_mut(), refusal, b"", true),
        };
        body.resize(len, 0);
        tls.read_exact(&mut body)?;
        let request_id = shared.next_request_id();

        tx.clear();
        tx.resize(MSG_HEADER_LEN, 0);
        conn.request_id = request_id;
        // The JSON encoding is transcoded to and from UA binary around the
        // service layer, which only knows the binary encoding.
        let ns = if head.json {
            server.store.cached(&mut space);
            let ns = space.clone().expect("cached");
            json_in.clear();
            if let Err(e) = Transcoder::new(&ns.namespaces).message_to_binary(&body, &mut json_in) {
                crate::log!("https json request rejected: {e}");
                respond_as(tls.get_mut(), "400 Bad Request", "text/plain", e.as_bytes(), head.close)?;
                if head.close {
                    return Ok(());
                }
                continue;
            }
            std::mem::swap(&mut body, &mut json_in);
            Some(ns)
        } else {
            None
        };
        security.json = head.json;
        let mut r = Reader::new(&body);
        let handle = {
            let mut w = Writer::new(&mut tx);
            let mut ctx = services::Ctx {
                server,
                channel_id,
                security: &security,
                session: &mut session,
                space: &mut space,
                conn: &mut conn,
            };
            services::dispatch(&mut ctx, &mut r, &mut w)
        };
        conn.reply_to = None;
        if std::mem::take(&mut conn.deferred) {
            // Publish: answer it once the session has something to send.
            wait_publish(server, channel_id, request_id, session.clone(), &mut conn, &mut space, &mut tx);
        }
        if tx.len() - MSG_HEADER_LEN > conn.max_response {
            tx.truncate(MSG_HEADER_LEN);
            services::write_fault(&mut Writer::new(&mut tx), handle, crate::types::status::BAD_RESPONSE_TOO_LARGE);
        }
        if !send_response(tls.get_mut(), ns.as_deref(), &tx[MSG_HEADER_LEN..], head.close)? || head.close {
            return Ok(());
        }
    }
}
```

```rust
fn send_response(
    tls: &mut TlsStream,
    ns: Option<&crate::address_space::AddressSpace>,
    msg: &[u8],
    close: bool,
) -> io::Result<bool> {
    match ns {
        None => respond(tls, "200 OK", msg, close)?,
        Some(ns) => match Transcoder::new(&ns.namespaces).message_to_json(msg) {
            Ok(out) => respond_as(tls, "200 OK", json::CONTENT_TYPE, &out, close)?,
            Err(e) => {
                crate::log!("https json response not encodable: {e}");
                respond_as(tls, "500 Internal Server Error", "text/plain", e.as_bytes(), true)?;
                return Ok(false);
            }
        },
    }
    Ok(true)
}
```

**How it works:** the connection keeps the same buffers for its whole life (`line`, `body`, `json_in`, `tx`), so a request in binary allocates nothing in the transport. The response is written after the `MSG_HEADER_LEN` bytes that opc.tcp reserves for its chunk header: `services::dispatch` and the code that writes responses are unchanged, the HTTPS side just sends `tx[MSG_HEADER_LEN..]`. The read timeout starts at the HELLO timeout (a client that connects and says nothing is dropped quickly) and becomes the longest session timeout once a request has arrived.

**Common mistakes:** parsing `Content-Length` with `trim()` missing (a space after the colon is the norm); answering HTTP/1.0 clients with keep-alive (fastua closes after the response).

## Solution 35.3 — Publish over HTTP

[`wait_publish`](../../../crates/fastua/src/https.rs#L424)

```rust
fn wait_publish(
    server: &Arc<Server>,
    channel_id: u32,
    request_id: u32,
    session: Option<Arc<crate::server::Session>>,
    conn: &mut services::ConnState,
    space: &mut Option<Arc<crate::address_space::AddressSpace>>,
    tx: &mut Vec<u8>,
) {
    let limits = server.limits();
    let gone = |tx: &mut Vec<u8>| {
        tx.clear();
        tx.resize(MSG_HEADER_LEN, 0);
        services::write_fault(&mut Writer::new(tx), 0, crate::types::status::BAD_SESSION_CLOSED);
    };
    let Some(s) = session else { return gone(tx) };
    loop {
        let now = mono_ns();
        server.store.cached(space);
        if s.closed.load(Ordering::Acquire) || s.channel_id.load(Ordering::Acquire) != channel_id {
            return gone(tx);
        }
        let (front, deadline) = {
            let mut st = s.subs.lock().unwrap_or_else(|e| e.into_inner());
            st.tick(now, space.as_ref().unwrap());
            let front = match st.request_position(request_id, channel_id) {
                // Dropped (the session moved to another channel).
                None => return gone(tx),
                Some(p) => p == 0,
            };
            if front {
                tx.clear();
                tx.resize(MSG_HEADER_LEN, 0);
                if st.write_next(limits, now, channel_id, conn.max_response, &mut Writer::new(tx), true).is_some() {
                    // Kept for Republish (a copy: `tx` is sent after this).
                    let mut copy = tx.clone();
                    st.keep_sent(&mut copy, true);
                    return;
                }
            }
            (front, st.next_deadline())
        };
        let now = mono_ns();
        // Behind another connection's request: check again shortly after
        // the deadline, when that request has been answered.
        let wake = if front { deadline } else { deadline.max(now + 200_000) };
        if wake > now {
            std::thread::sleep(Duration::from_nanos((wake - now).min(1_000_000_000)));
        }
    }
}
```

**How it works:** the connection thread does on its own what the opc.tcp connection loop does between requests (step 28): it runs the session's subscriptions, and when its request is at the front of the session's queue and something is due, it writes the response with `write_next`. The Publish requests of all connections share the session's queue; a thread whose request is behind another's sleeps until the next deadline plus 200 µs, by which time the other thread has answered its own. The response is copied for Republish (`keep_sent(.., true)`), because `tx` is sent and reused. A closed session, or one moved to another channel, ends the wait with Bad_SessionClosed.

**Common mistakes:** a global timer thread that wakes the HTTPS connections (more code, and a context switch per answer); holding the session's lock while sleeping (the other connections of the session would block).

## Solution 35.4 — Client certificates and sessions

[`check_client_certificate`](../../../crates/fastua/src/https.rs#L360) · [`check_channel`](../../../crates/fastua/src/services/session.rs#L226)

```rust
fn check_client_certificate(
    server: &Arc<Server>,
    shared: &Shared,
    tls: &mut TlsStream,
    security: &mut Security,
    channel_id: &mut u32,
) -> io::Result<bool> {
    let Some(certs) = tls.conn.peer_certificates() else { return Ok(true) };
    let chain: Vec<u8> = certs.iter().flat_map(|c| c.as_ref().iter().copied()).collect();
    match server.pki().validate_application(&chain) {
        Ok(info) => {
            security.client_cert = Some(Arc::new(info));
            *channel_id = shared.channel_for(server, &chain);
            Ok(true)
        }
        Err(code) => {
            crate::log!("https client certificate rejected (0x{code:08X})");
            respond(tls, "403 Forbidden", b"", true)?;
            Ok(false)
        }
    }
}
```

```rust
fn check_channel(ctx: &Ctx, req: &CreateSessionRequest) -> Result<Option<Arc<CertInfo>>, u32> {
    let security = ctx.security;
    if security.policy == Policy::None {
        if !security.https && !ctx.server.endpoint_enabled(Policy::None, Mode::None) {
            return Err(status::BAD_SECURITY_POLICY_REJECTED);
        }
        // HTTPS with a TLS client certificate: the session's certificate
        // is that one (Part 6 §7.4.3), with its ApplicationUri.
        if let Some(tls_cert) = security.client_cert.as_ref().filter(|_| security.https) {
            if leaf_certificate(req.client_cert.as_deref()).as_deref() != Some(&tls_cert.der[..]) {
                return Err(status::BAD_SECURITY_CHECKS_FAILED);
            }
            if req.app_uri.is_none() || tls_cert.application_uri != req.app_uri {
                return Err(status::BAD_CERTIFICATE_URI_INVALID);
            }
        }
        return Ok(None);
    }
    let channel_cert = security.client_cert.as_ref().ok_or(status::BAD_SECURITY_CHECKS_FAILED)?;
    // The session certificate must be the channel's (leaf) certificate.
    if req.client_cert.as_deref() != Some(&channel_cert.der[..])
        && leaf_certificate(req.client_cert.as_deref()).as_deref() != Some(&channel_cert.der[..])
    {
        return Err(status::BAD_SECURITY_CHECKS_FAILED);
    }
    if req.app_uri.is_none() || channel_cert.application_uri != req.app_uri {
        return Err(status::BAD_CERTIFICATE_URI_INVALID);
    }
    if req.client_nonce.len() < crypto::NONCE_LEN {
        return Err(BAD_NONCE_INVALID);
    }
    Ok(Some(channel_cert.clone()))
}
```

**How it works:** a certificate that validates gives the connection its own virtual channel (`channel_for`), shared by every connection with the same certificate. CreateSession over HTTPS skips the opc.tcp rule "the None endpoint must be enabled" (HTTPS is its own endpoint) and checks the TLS certificate against the session's; `verify_client_signature` returns early when `security.https` is set. The session diagnostics read `security.https` and `security.json` to report the transport profile and the encoding.

**Common mistakes:** sharing the anonymous virtual channel with certificate holders (a session activated by a certificate's owner would be usable by any anonymous connection that learns its token); a map of certificates that grows without bound (fastua clears it past 4 096 entries).

## When you are done — the answer

Connection 1 is busy: its thread is inside `wait_publish`, holding the HTTP response of A. HTTP/1.1 answers requests on a connection in order, and fastua reads the next request of a connection only after answering the previous one, so the CreateMonitoredItems waits in connection 1's TLS buffer until A is answered: at the next notification, or at the keep-alive (MaxKeepAliveCount × publishing interval, possibly many seconds). The client should keep its Publish requests on connections of their own and send the other services on a free connection, which is what HTTP client pools do when a connection is busy. B, on connection 2, is answered after A, in the session's queue order.

## Going further

- Main course: [module 14](../../modules/14-https-and-json.md), exercises on `read_head`, `body_length` and `wait_publish`.
- Read fastua's [`tests/https.rs`](../../../crates/fastua/tests/https.rs) and the HTTPS section of [`docs/transport.md`](../../../docs/transport.md).
- HTTP/2 lets one connection carry several requests at once: a Publish would no longer block the others. Sketch what `connection` would become with streams, and what the virtual channels of §1.3 would still be needed for.
