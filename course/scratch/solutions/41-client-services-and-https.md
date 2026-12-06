# Solution — Step 41, the client: services and HTTPS

[Statement](../steps/41-client-services-and-https.md) · Reference code: fastua's [`client/services.rs`](../../../crates/fastua/src/client/services.rs), [`client/https.rs`](../../../crates/fastua/src/client/https.rs).

## Solution 41.1 — Read, Write, Browse

[`read_pipelined`](../../../crates/fastua/src/client/services.rs#L335) · [`read_body`](../../../crates/fastua/src/client/services.rs#L344) · [`parse_read_response`](../../../crates/fastua/src/client/services.rs#L357) · [`write_ranges`](../../../crates/fastua/src/client/services.rs#L471) · [`browse`](../../../crates/fastua/src/client/services.rs#L555)

**Approach, step by step:**

1. Write the request body with `call`'s closure, as the server's tests did by hand.
2. Check the response type: a ServiceFault becomes an error carrying its status.
3. Skip the ResponseHeader, decode the array of results.

```rust
pub fn read_pipelined(&mut self, items: &[(NodeId, u32)], n: usize) -> io::Result<Vec<Vec<DataValue>>> {
    let mut tx = Vec::new();
    for _ in 0..n {
        self.push_request(&mut tx, ids::READ_REQUEST, |w| Self::read_body(w, items));
    }
    self.transmit(&tx)?;
    (0..n).map(|_| self.parse_read_response()).collect()
}

pub(super) fn read_body(w: &mut Writer, items: &[(NodeId, u32)]) {
    w.f64(0.0);
    w.u32(2);
    w.i32(items.len() as i32);
    for (id, a) in items {
        w.node_id(id);
        w.u32(*a);
        w.str(None);
        w.u16(0);
        w.str(None);
    }
}

pub(super) fn parse_read_response(&mut self) -> io::Result<Vec<DataValue>> {
    let (ty, body) = self.read_response()?;
    if ty != ids::READ_RESPONSE {
        return Err(invalid(&format!("Read failed: {:08X}", service_result(body))));
    }
    let mut r = Reader::new(body);
    skip_response_header(&mut r).map_err(|_| invalid("bad header"))?;
    r.array(1, |r| r.data_value()).map_err(|_| invalid("bad results"))
}
```

```rust
pub fn write_ranges(&mut self, items: &[(NodeId, Option<&str>, Variant)]) -> io::Result<Vec<u32>> {
    let (ty, body) = self.call(ids::WRITE_REQUEST, |w| {
        w.i32(items.len() as i32);
        for (id, range, v) in items {
            w.node_id(id);
            w.u32(13);
            w.str(*range);
            w.data_value(&DataValue::value(v.clone()));
        }
    })?;
    if ty != ids::WRITE_RESPONSE {
        return Err(invalid(&format!("Write failed: {:08X}", service_result(body))));
    }
    let mut r = Reader::new(body);
    skip_response_header(&mut r).map_err(|_| invalid("bad header"))?;
    r.array(4, |r| r.u32()).map_err(|_| invalid("bad results"))
}
```

```rust
pub fn browse(&mut self, id: &NodeId, max: u32) -> io::Result<(u32, Option<Vec<u8>>, Vec<NodeId>)> {
    let (ty, body) = self.call(ids::BROWSE_REQUEST, |w| {
        w.node_id(&NodeId::NULL);
        w.i64(0);
        w.u32(0);
        w.u32(max);
        w.i32(1);
        w.node_id(id);
        w.u32(0);
        w.node_id(&NodeId::ns0(ids::HIERARCHICAL_REFERENCES));
        w.bool(true);
        w.u32(0);
        w.u32(0x3F);
    })?;
    if ty != ids::BROWSE_RESPONSE {
        return Err(invalid(&format!("Browse failed: {:08X}", service_result(body))));
    }
    let body = body.to_vec();
    parse_browse_results(&body)
}

pub(super) fn parse_browse_results(body: &[u8]) -> io::Result<(u32, Option<Vec<u8>>, Vec<NodeId>)> {
    let bad = || invalid("bad browse result");
    let mut r = Reader::new(body);
    skip_response_header(&mut r).map_err(|_| bad())?;
    let n = r.i32().map_err(|_| bad())?;
    if n != 1 {
        return Err(bad());
    }
    let st = r.u32().map_err(|_| bad())?;
    let cp = r.bytes().map_err(|_| bad())?.map(<[u8]>::to_vec);
    let refs = r
        .array(1, |r| {
            r.node_id()?;
            r.bool()?;
            let id = r.expanded_node_id()?.node_id;
            r.qualified_name()?;
            r.localized_text()?;
            r.i32()?;
            r.expanded_node_id()?;
            Ok(id)
        })
        .map_err(|_| bad())?;
    Ok((st, cp, refs))
}
```

**How it works:** `read_pipelined` uses `push_request` to append `n` complete MSG chunks to one buffer and sends them with a single write: the server's receive loop (step 20) finds them all in one `recv` and answers them back to back, so the client waits for one round trip instead of `n`. The responses come back in order on one channel; each is decoded in turn. `write` is `write_ranges` without ranges: one encoder for both.

**Common mistakes:** decoding a Browse reference without skipping every field (the next reference then starts in the middle of a LocalizedText); a `browse_next` that forgets the `releaseContinuationPoints` flag (false: keep browsing).

## Solution 41.2 — Subscriptions

[`MonitorSpec`](../../../crates/fastua/src/client/services.rs#L85) · [`parse_message`](../../../crates/fastua/src/client/services.rs#L294) · [`parse_publish`](../../../crates/fastua/src/client/services.rs#L317) · [`monitor`](../../../crates/fastua/src/client/services.rs#L393) · [`republish`](../../../crates/fastua/src/client/services.rs#L440)

```rust
fn write_request(&self, w: &mut Writer) {
    w.node_id(&self.node);
    w.u32(self.attribute);
    w.str(self.index_range.as_deref());
    w.u16(0);
    w.str(None);
    w.u32(self.mode);
    w.u32(self.handle);
    w.f64(self.sampling_ms);
    self.write_filter(w);
    w.u32(self.queue_size);
    w.bool(self.discard_oldest);
}

fn write_filter(&self, w: &mut Writer) {
    if self.event_select.is_some() {
        return self.write_event_filter(w);
    }
    if let Some((start, agg, interval)) = self.aggregate {
        let at = w.begin_extension_object(ids::AGGREGATE_FILTER_ENCODING);
        w.i64(start);
        w.node_id(&NodeId::ns0(agg));
        w.f64(interval);
        crate::aggregates::Config::default().encode(w);
        w.end_extension_object(at);
        return;
    }
    match self.filter {
        None => w.null_extension_object(),
        Some((trigger, db_type, db)) => {
            let at = w.begin_extension_object(ids::DATA_CHANGE_FILTER_ENCODING);
            w.u32(trigger);
            w.u32(db_type);
            w.f64(db);
            w.end_extension_object(at);
        }
    }
}
```

```rust
pub(super) fn parse_message(r: &mut Reader) -> crate::codec::DResult<Message> {
    let mut m = Message { seq: r.u32()?, publish_time: r.i64()?, ..Default::default() };
    let n = r.length(3)?.unwrap_or(0);
    for _ in 0..n {
        let (ty, _, body) = r.extension_object_raw()?;
        let mut b = Reader::new(body);
        match ty.as_ns0() {
            Some(ids::DATA_CHANGE_NOTIFICATION_ENCODING) => {
                let items = b.array(5, |b| Ok((b.u32()?, b.data_value()?)))?;
                m.data.extend(items);
            }
            Some(ids::STATUS_CHANGE_NOTIFICATION_ENCODING) => m.status_change = Some(b.u32()?),
            Some(crate::events::EVENT_NOTIFICATION_LIST_ENCODING) => {
                let items = b.array(8, |b| Ok((b.u32()?, b.array(1, |b| b.variant())?)))?;
                m.events.extend(items);
            }
            _ => {}
        }
    }
    Ok(m)
}

pub fn parse_publish(ty: u32, body: &[u8]) -> io::Result<Publish> {
    if ty != ids::PUBLISH_RESPONSE {
        return Ok(Publish { fault: service_result(body), ..Default::default() });
    }
    let mut r = Reader::new(body);
    let bad = |_| invalid("bad PublishResponse");
    skip_response_header(&mut r).map_err(bad)?;
    let subscription = r.u32().map_err(bad)?;
    let available = r.array(4, |r| r.u32()).map_err(bad)?;
    let more = r.bool().map_err(bad)?;
    let message = parse_message(&mut r).map_err(bad)?;
    let ack_results = r.array(4, |r| r.u32()).map_err(bad)?;
    Ok(Publish { fault: 0, subscription, available, more, message, ack_results })
}
```

```rust
pub fn monitor(&mut self, sub: u32, items: &[MonitorSpec]) -> io::Result<Vec<(u32, u32, f64, u32)>> {
    let (ty, body) = self.call(ids::CREATE_MONITORED_ITEMS_REQUEST, |w| {
        w.u32(sub);
        w.u32(2);
        w.i32(items.len() as i32);
        for it in items {
            it.write_request(w);
        }
    })?;
    if ty != ids::CREATE_MONITORED_ITEMS_RESPONSE {
        return Err(invalid(&format!("CreateMonitoredItems failed: {:08X}", service_result(body))));
    }
    let mut r = Reader::new(body);
    let bad = |_| invalid("bad CreateMonitoredItems response");
    skip_response_header(&mut r).map_err(bad)?;
    r.array(1, |r| {
        let v = (r.u32()?, r.u32()?, r.f64()?, r.u32()?);
        r.extension_object_raw()?;
        Ok(v)
    })
    .map_err(bad)
}
```

```rust
pub fn send_publish(&mut self, acks: &[(u32, u32)]) -> io::Result<()> {
    self.send(ids::PUBLISH_REQUEST, |w| {
        w.i32(acks.len() as i32);
        for (s, q) in acks {
            w.u32(*s);
            w.u32(*q);
        }
    })
}

pub fn receive_publish(&mut self) -> io::Result<Publish> {
    let (ty, body) = self.read_response()?;
    parse_publish(ty, body)
}

pub fn publish(&mut self, acks: &[(u32, u32)]) -> io::Result<Publish> {
    self.send_publish(acks)?;
    self.receive_publish()
}

pub fn republish(&mut self, sub: u32, seq: u32) -> io::Result<Result<Message, u32>> {
    let (ty, body) = self.call(ids::REPUBLISH_REQUEST, |w| {
        w.u32(sub);
        w.u32(seq);
    })?;
    if ty != ids::REPUBLISH_RESPONSE {
        return Ok(Err(service_result(body)));
    }
    let mut r = Reader::new(body);
    skip_response_header(&mut r).map_err(|_| invalid("bad header"))?;
    parse_message(&mut r).map(Ok).map_err(|_| invalid("bad NotificationMessage"))
}
```

**How it works:** `MonitorSpec` is a plain struct with public fields and two constructors: `value` gives a Value item in Reporting mode with the fastest sampling and a queue of one, `events` an event item with its select clauses; a test changes the fields it cares about (`spec.attribute = 3`, `spec.queue_size = 10`). `parse_message` switches on the encoding id of each notification: data changes, a status change (the subscription timed out, `Bad_Timeout`) or events. A Publish that fails with a ServiceFault (no subscription, too many requests) is returned as `Publish { fault, .. }` rather than an error: the tests check those codes. `send_publish` and `receive_publish` let a test keep several Publish requests queued, as a real client does.

**Common mistakes:** a Publish loop that waits for each response before sending the next request (the server cannot send a notification while no Publish is queued: latency becomes a full round trip at every interval); keeping acknowledgements forever after a Bad_SequenceNumberUnknown (drop them).

## Solution 41.3 — History

[`HistoryResult::decode`](../../../crates/fastua/src/client/services.rs#L53) · [`history_read`](../../../crates/fastua/src/client/services.rs#L493) · [`history_update`](../../../crates/fastua/src/client/services.rs#L528)

```rust
fn decode(r: &mut Reader) -> crate::codec::DResult<HistoryResult> {
    let status = r.u32()?;
    let continuation_point = r.bytes()?.map(|b| b.to_vec());
    let (type_id, _, data) = r.extension_object_raw()?;
    let mut d = Reader::new(data);
    let type_id = type_id.as_ns0().unwrap_or(0);
    let mut result = HistoryResult {
        status,
        continuation_point,
        type_id,
        values: Vec::new(),
        modifications: Vec::new(),
        events: Vec::new(),
    };
    match type_id {
        0 => {}
        ids::HISTORY_EVENT_ENCODING => result.events = d.array(4, |r| r.array(1, |r| r.variant()))?,
        _ => {
            result.values = d.array(1, |r| r.data_value())?;
            if type_id == ids::HISTORY_MODIFIED_DATA_ENCODING {
                result.modifications = d.array(16, |r| {
                    Ok((r.i64()?, r.u32()?, r.string_owned()?.map(String::from).unwrap_or_default()))
                })?;
            }
        }
    }
    Ok(result)
}
```

```rust
pub fn history_read(
    &mut self,
    details_encoding: u32,
    details: &[u8],
    ttr: u32,
    release: bool,
    nodes: &[(NodeId, Option<Vec<u8>>)],
) -> io::Result<Result<Vec<HistoryResult>, u32>> {
    let (ty, body) = self.call(ids::HISTORY_READ_REQUEST, |w| {
        let at = w.begin_extension_object(details_encoding);
        w.raw(details);
        w.end_extension_object(at);
        w.u32(ttr);
        w.bool(release);
        w.i32(nodes.len() as i32);
        for (id, cp) in nodes {
            w.node_id(id);
            w.str(None);
            w.u16(0);
            w.str(None);
            w.bytes(cp.as_deref());
        }
    })?;
    if ty != ids::HISTORY_READ_RESPONSE {
        return Ok(Err(service_result(body)));
    }
    let mut r = Reader::new(body);
    let bad = |_| invalid("bad HistoryRead response");
    skip_response_header(&mut r).map_err(bad)?;
    let results = r.array(12, HistoryResult::decode).map_err(bad)?;
    Ok(Ok(results))
}

pub fn history_update(&mut self, details: &[(u32, Vec<u8>)]) -> io::Result<Result<Vec<UpdateResult>, u32>> {
    let (ty, body) = self.call(ids::HISTORY_UPDATE_REQUEST, |w| {
        w.i32(details.len() as i32);
        for (enc, d) in details {
            let at = w.begin_extension_object(*enc);
            w.raw(d);
            w.end_extension_object(at);
        }
    })?;
    if ty != ids::HISTORY_UPDATE_RESPONSE {
        return Ok(Err(service_result(body)));
    }
    let mut r = Reader::new(body);
    let bad = |_| invalid("bad HistoryUpdate response");
    skip_response_header(&mut r).map_err(bad)?;
    let results = r
        .array(12, |r| {
            let code = r.u32()?;
            let ops = r.array(4, |r| r.u32())?;
            r.array(1, |r| r.diagnostic_info())?;
            Ok((code, ops))
        })
        .map_err(bad)?;
    Ok(Ok(results))
}
```

**How it works:** the client does not know the details types: the test encodes them (`ReadRawModifiedDetails`, `ReadProcessedDetails`...) and gives their encoding id, and the client wraps them in an ExtensionObject. The results carry an ExtensionObject too: `decode` reads its encoding id and decodes HistoryData (values), HistoryModifiedData (values and modification infos) or HistoryEvent (field lists). The two-level `Result` separates three outcomes a test checks differently: the connection failed (`Err`), the service failed (`Ok(Err(status))`), the service answered with per-node statuses (`Ok(Ok(results))`).

**Common mistakes:** ignoring the continuation point of a result (the read stops at `numValuesPerNode` values; the rest needs another HistoryRead with that point, or a release).

## Solution 41.4 — HTTPS

[`Pinned`](../../../crates/fastua/src/client/https.rs#L19) · [`post_as`](../../../crates/fastua/src/client/https.rs#L68) · [`connect_https_as`](../../../crates/fastua/src/client/https.rs#L125) · [`call_json`](../../../crates/fastua/src/client/https.rs#L178)

```rust
pub(super) fn post_as(&mut self, content_type: &str, body: &[u8]) -> io::Result<()> {
    let head = format!(
        "POST / HTTP/1.1\r\nHost: {}\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\n\r\n",
        self.host,
        body.len()
    );
    let s = self.tls.get_mut();
    s.write_all(head.as_bytes())?;
    s.write_all(body)?;
    s.flush()
}

pub(super) fn read(&mut self, rx: &mut Vec<u8>) -> io::Result<()> {
    use std::io::BufRead;
    let mut length = None;
    let mut status = String::new();
    loop {
        self.line.clear();
        if self.tls.read_line(&mut self.line)? == 0 {
            return Err(io::ErrorKind::UnexpectedEof.into());
        }
        let l = self.line.trim_end();
        if status.is_empty() {
            status = l.to_string();
            continue;
        }
        if l.is_empty() {
            break;
        }
        if let Some((n, v)) = l.split_once(':') {
            if n.eq_ignore_ascii_case("content-length") {
                length = v.trim().parse::<usize>().ok();
            }
        }
    }
    if !status.contains(" 200 ") {
        return Err(invalid(&format!("HTTP: {status}")));
    }
    let n = length.ok_or_else(|| invalid("no Content-Length"))?;
    rx.clear();
    rx.resize(16 + n, 0);
    self.tls.read_exact(&mut rx[16..])
}
```

```rust
pub fn connect_https_as(
    addr: &str,
    host: &str,
    server_cert: &[u8],
    client: Option<(&[u8], &[u8])>,
) -> io::Result<Client> {
    use rustls::pki_types::{CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer};
    let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
    let verifier = Arc::new(Pinned { cert: server_cert.to_vec(), provider: provider.clone() });
    let builder = rustls::ClientConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .map_err(io::Error::other)?
        .dangerous()
        .with_custom_certificate_verifier(verifier);
    let config = match client {
        None => builder.with_no_client_auth(),
        Some((cert, key)) => builder
            .with_client_auth_cert(
                vec![CertificateDer::from(cert.to_vec())],
                PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(key.to_vec())),
            )
            .map_err(io::Error::other)?,
    };
    let name = rustls::pki_types::ServerName::try_from(host.to_string()).map_err(|_| invalid("bad host name"))?;
    let conn = rustls::ClientConnection::new(Arc::new(config), name).map_err(io::Error::other)?;
    let stream = TcpStream::connect(addr)?;
    stream.set_nodelay(true)?;
    let tls = rustls::StreamOwned::new(conn, stream.try_clone()?);
    Ok(Client {
        stream,
        channel_id: 0,
        token_id: 0,
        seq: 1,
        last_rx_seq: 0,
        request_id: 1,
        handle: 1,
        auth_token: NodeId::NULL,
        tx: Vec::with_capacity(65536),
        rx: Vec::with_capacity(65536),
        spin: false,
        ecdh: None,
        sec: None,
        https: Some(Box::new(Https {
            tls: std::io::BufReader::new(tls),
            host: host.to_string(),
            line: String::new(),
            cert: client.map(|(c, _)| c.to_vec()),
        })),
    })
}

pub fn call_json(&mut self, json: &str) -> io::Result<String> {
    let h = self.https.as_mut().ok_or_else(|| invalid("not an HTTPS connection"))?;
    h.post_as(crate::json::CONTENT_TYPE, json.as_bytes())?;
    let mut rx = Vec::new();
    h.read(&mut rx)?;
    String::from_utf8(rx.split_off(16)).map_err(|_| invalid("response is not UTF-8"))
}
```

**How it works:** rustls refuses a certificate that does not chain to a trusted root and match the host name; the OPC UA server's certificate is self-signed and the tests connect by IP. `Pinned` implements `ServerCertVerifier`: it accepts the one certificate the test gives, byte for byte, and still verifies the TLS handshake signatures with it, so the server must hold the matching private key. `read` places the HTTP body after 16 zero bytes: the rest of the client (`read_response`) skips 16 bytes of channel and sequence headers in every MSG chunk, so HTTPS reuses it unchanged.

**Common mistakes:** `with_no_client_auth()` in `connect_https_as` (the TLS client certificate is how an HTTPS client proves its identity: the server takes it as the CreateSession client certificate, step 35); a new TLS connection per request (the handshake costs about 1 ms; the server keeps the connection alive).

## When you are done — the answer

Our three hardest to get right, all security: the ECC policies (key derivation, IV masking, the channel-bound session signatures, the EccEncryptedSecret: four places where one byte out of order fails with no hint), token renewal (both key sets alive, switching at the right message, in both directions) and the multi-chunk path with its limits (reassembly, abort chunks, and every limit a hostile client could exceed).

Our three biggest wins: no hardware clock read on the hot path (a coarse clock for timestamps, step 13: the precise clock alone cost about 24 ns, two thirds of what the whole Read service costs today), the seqlock value cells (readers never block writers, and a sampling pass of unchanged values costs almost nothing, steps 15 and 27), and one `recv` per request with optional busy polling (the network round trip, which dwarfs everything the server does, step 20). What they share: each one removes work from the path every request takes, rather than making that work faster.

## Going further

- fastua's [`docs/`](../../../docs/README.md): the decisions, the rejected experiments, and the conformance self-assessment.
- The main course ([`course/README.md`](../../README.md)): 126 exercises that each rewrite one of fastua's functions inside the repository, with its tests.
