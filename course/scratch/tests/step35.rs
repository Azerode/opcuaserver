//! Step 35: the HTTPS transport. GetEndpoints filtered by transport profile,
//! sessions, Read, Write and Publish over HTTPS, one session spread over
//! several connections, the JSON encoding over HTTPS, TLS client
//! certificates, and the HTTP refusals (method, length, size, keep-alive).

use fastua::client::{Client, MonitorSpec};
use fastua::codec::Reader;
use fastua::types::*;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::PathBuf;
use std::sync::Arc;

const MACHINE: &str = r#"{ "Name": "Press", "Namespace": "urn:press",
  "Subscriptions": [ { "Name": "DATA", "Items": [
    { "Name": "Force", "NodeId": "ns=4;i=1", "Type": "Double", "Writable": true } ] } ] }"#;

const FORCE: NodeId = NodeId::Numeric(2, 1);

/// Largest request the test server accepts (for the 413 test).
const MAX_MESSAGE: u32 = 1 << 20;

/// (opc.tcp address, HTTPS address, server certificate, directory)
fn start(name: &str) -> (String, String, Vec<u8>, PathBuf) {
    use miniua::server::{Server, ServerConfig};
    let dir = std::env::temp_dir().join(format!("miniua-step35-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("cfg")).unwrap();
    std::fs::write(dir.join("cfg/m.json"), MACHINE).unwrap();
    let store = miniua::reload::Store::open(&dir.join("cfg"), Default::default()).unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let https_listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap().to_string();
    let https_addr = https_listener.local_addr().unwrap().to_string();
    let mut config = ServerConfig::all_endpoints(addr.clone(), format!("opc.tcp://{addr}"));
    config.limits.max_message_size = MAX_MESSAGE;
    config.anonymous = Some(miniua::users::Access::ReadWrite);
    config.https_url = Some(format!("opc.https://{https_addr}"));
    let pki = miniua::pki::Pki::open(&dir.join("pki"), "urn:test:step35", "localhost", false).unwrap();
    let cert = pki.certificate_for(miniua::crypto::Policy::None).to_vec();
    let key = std::fs::read(dir.join("pki/own/private/fastua.pk8")).unwrap();
    let tls = miniua::https::tls_config(&cert, &key, miniua::https::ClientAuth::Optional).unwrap();
    let server = Server::new(store, config, pki, miniua::users::Users::default());
    let s = server.clone();
    std::thread::spawn(move || miniua::https::serve(s, https_listener, tls));
    std::thread::spawn(move || server.serve(listener));
    (addr, https_addr, cert, dir)
}

/// GetEndpoints with a profile filter: (url, transport profile) of each.
fn endpoints(c: &mut Client, profiles: &[&str]) -> Vec<(String, String)> {
    let (ty, body) = c
        .call(ids::GET_ENDPOINTS_REQUEST, |w| {
            w.str(None);
            w.i32(0);
            w.i32(profiles.len() as i32);
            for p in profiles {
                w.string(p);
            }
        })
        .unwrap();
    assert_eq!(ty, ids::GET_ENDPOINTS_RESPONSE);
    let mut r = Reader::new(body);
    fastua::client::skip_response_header(&mut r).unwrap();
    r.array(0, |r| {
        let url = r.str()?.unwrap_or("").to_string();
        r.str()?;
        r.str()?;
        r.localized_text()?;
        r.i32()?;
        r.str()?;
        r.str()?;
        r.skip_string_array()?;
        r.bytes()?;
        r.u32()?;
        r.str()?;
        r.array(0, |r| {
            r.str()?;
            r.i32()?;
            r.str()?;
            r.str()?;
            r.str()?;
            Ok(())
        })?;
        let profile = r.str()?.unwrap_or("").to_string();
        r.u8()?;
        Ok((url, profile))
    })
    .unwrap()
}

#[test]
fn services_over_https() {
    use miniua::https::{TRANSPORT_PROFILE_HTTPS, TRANSPORT_PROFILE_HTTPS_JSON};
    let (addr, https_addr, cert, dir) = start("services");
    let mut c = Client::connect_https(&https_addr, "localhost", &cert).unwrap();

    // Every endpoint, or one transport: opc.tcp, https-uabinary, https-uajson.
    let all = endpoints(&mut c, &[]);
    let https: Vec<_> = all.iter().filter(|e| e.1 == TRANSPORT_PROFILE_HTTPS).collect();
    assert_eq!(https.len(), 1, "one HTTPS endpoint: SecurityPolicy None, TLS protects it");
    assert_eq!(https[0].0, format!("opc.https://{https_addr}"));
    assert_eq!(endpoints(&mut c, &[TRANSPORT_PROFILE_HTTPS]).len(), 1);
    let tcp = endpoints(&mut c, &[miniua::server::TRANSPORT_PROFILE_BINARY]);
    assert_eq!(tcp.len(), all.len() - 2);
    assert!(tcp.iter().all(|e| e.1 == miniua::server::TRANSPORT_PROFILE_BINARY));
    let json = endpoints(&mut c, &[TRANSPORT_PROFILE_HTTPS_JSON]);
    assert_eq!(json.len(), 1);
    assert_eq!(json[0].0, https[0].0, "the same URL; the Content-Type picks the encoding");

    // A session, Write and Read over HTTPS.
    c.create_session("https").unwrap();
    assert_eq!(c.write(&[(FORCE, Variant::Double(4.5))]).unwrap(), vec![status::GOOD]);
    assert_eq!(c.read(&[(FORCE, 13)]).unwrap()[0].value, Some(Variant::Double(4.5)));

    // Publish holds its HTTP response until a notification is due
    // (keep-alive after 10 s: these waits are about data changes).
    let (sub, ..) = c.create_subscription(10.0, 3000, 1000).unwrap();
    assert_eq!(c.monitor(sub, &[MonitorSpec::value(FORCE, 7)]).unwrap()[0].0, status::GOOD);
    let p = c.publish(&[]).unwrap();
    assert_eq!(p.message.data[0].1.value, Some(Variant::Double(4.5)));
    // A write from opc.tcp reaches the HTTPS subscription.
    let mut c2 = Client::connect(&addr, &format!("opc.tcp://{addr}")).unwrap();
    c2.create_session("tcp").unwrap();
    let writer = std::thread::spawn(move || {
        std::thread::sleep(std::time::Duration::from_millis(50));
        c2.write(&[(FORCE, Variant::Double(9.0))]).unwrap();
    });
    let p = c.publish(&[(p.subscription, p.message.seq)]).unwrap();
    writer.join().unwrap();
    assert_eq!(p.message.data[0].1.value, Some(Variant::Double(9.0)));
    let _ = std::fs::remove_dir_all(dir);
}

/// HTTP clients spread one session over several connections: the session
/// works on each, and Publish requests waiting on different connections
/// are answered in the order of the session's queue.
#[test]
fn session_over_several_connections() {
    let (addr, https_addr, cert, dir) = start("multi");
    let mut a = Client::connect_https(&https_addr, "localhost", &cert).unwrap();
    a.create_session("multi").unwrap();
    let mut b = Client::connect_https(&https_addr, "localhost", &cert).unwrap();
    b.auth_token = a.auth_token.clone();
    assert_eq!(b.write(&[(FORCE, Variant::Double(1.0))]).unwrap(), vec![status::GOOD]);
    assert_eq!(a.read(&[(FORCE, 13)]).unwrap()[0].value, Some(Variant::Double(1.0)));
    // An opc.tcp channel is another channel: the token does not work there.
    let mut t = Client::connect(&addr, &format!("opc.tcp://{addr}")).unwrap();
    t.auth_token = a.auth_token.clone();
    assert!(t.read(&[(FORCE, 13)]).is_err());

    let (sub, ..) = a.create_subscription(10.0, 3000, 1000).unwrap();
    assert_eq!(b.monitor(sub, &[MonitorSpec::value(FORCE, 7)]).unwrap()[0].0, status::GOOD);
    let first = a.publish(&[]).unwrap();
    assert_eq!(first.message.data[0].1.value, Some(Variant::Double(1.0)));
    // Two Publish requests outstanding, one per connection, then two writes.
    let ta = std::thread::spawn(move || a.publish(&[]).unwrap());
    std::thread::sleep(std::time::Duration::from_millis(30));
    let tb = std::thread::spawn(move || b.publish(&[]).unwrap());
    std::thread::sleep(std::time::Duration::from_millis(30));
    let mut w = Client::connect(&addr, &format!("opc.tcp://{addr}")).unwrap();
    w.create_session("writer").unwrap();
    w.write(&[(FORCE, Variant::Double(2.0))]).unwrap();
    std::thread::sleep(std::time::Duration::from_millis(50));
    w.write(&[(FORCE, Variant::Double(3.0))]).unwrap();
    let (pa, pb) = (ta.join().unwrap(), tb.join().unwrap());
    assert_eq!(pa.message.data[0].1.value, Some(Variant::Double(2.0)));
    assert_eq!(pb.message.data[0].1.value, Some(Variant::Double(3.0)));
    assert_eq!(pb.message.seq, pa.message.seq + 1);
    let _ = std::fs::remove_dir_all(dir);
}

/// https-uajson: the same services with JSON bodies, transcoded around the
/// binary service layer.
#[test]
fn json_over_https() {
    let (addr, https_addr, cert, dir) = start("json");
    let mut c = Client::connect_https(&https_addr, "localhost", &cert).unwrap();
    let call = |c: &mut Client, json: String| -> serde_json::Value {
        let out = c.call_json(&json).unwrap();
        serde_json::from_str(&out).unwrap_or_else(|e| panic!("{e}: {out}"))
    };

    // GetEndpoints, sessionless, named by its binary encoding.
    let v = call(
        &mut c,
        r#"{"TypeId":"i=428","Body":{"RequestHeader":{},"ProfileUris":
        ["http://opcfoundation.org/UA-Profile/Transport/https-uajson"]}}"#
            .into(),
    );
    assert_eq!(v["TypeId"], "i=429", "{v}");
    let e = &v["Body"]["Endpoints"];
    assert_eq!(e.as_array().unwrap().len(), 1, "{v}");
    assert_eq!(e[0]["EndpointUrl"], format!("opc.https://{https_addr}"));
    assert_eq!(e[0]["SecurityMode"], 1);

    let v = call(
        &mut c,
        format!(
            r#"{{"TypeId":"i=459","Body":{{"RequestHeader":{{"RequestHandle":7}},
        "ClientDescription":{{"ApplicationUri":"urn:json","ApplicationName":{{"Text":"json"}},"ApplicationType":1}},
        "EndpointUrl":"opc.https://{https_addr}","SessionName":"json","RequestedSessionTimeout":60000}}}}"#
        ),
    );
    assert_eq!(v["TypeId"], "i=462", "{v}");
    assert_eq!(v["Body"]["ResponseHeader"]["RequestHandle"], 7);
    assert!(v["Body"]["ResponseHeader"].get("ServiceResult").is_none(), "Good is omitted: {v}");
    let token = v["Body"]["AuthenticationToken"].as_str().unwrap().to_string();
    let v = call(
        &mut c,
        format!(
            r#"{{"TypeId":"i=465","Body":{{"RequestHeader":{{"AuthenticationToken":"{token}"}},
        "UserIdentityToken":{{"TypeId":"i=319","Body":{{"PolicyId":"anonymous"}}}}}}}}"#
        ),
    );
    assert_eq!(v["TypeId"], "i=468", "{v}");

    // Write and Read by namespace URI.
    let v = call(
        &mut c,
        format!(
            r#"{{"TypeId":"i=673","Body":{{"RequestHeader":{{"AuthenticationToken":"{token}"}},
        "NodesToWrite":[{{"NodeId":"nsu=urn:press;i=1","AttributeId":13,"Value":{{"UaType":11,"Value":2.5}}}}]}}}}"#
        ),
    );
    assert_eq!(v["TypeId"], "i=674", "{v}");
    let v = call(
        &mut c,
        format!(
            r#"{{"TypeId":"i=629","Body":{{"RequestHeader":{{"AuthenticationToken":"{token}"}},
        "TimestampsToReturn":2,"NodesToRead":[{{"NodeId":"nsu=urn:press;i=1","AttributeId":13}},
        {{"NodeId":"i=2256","AttributeId":13}}]}}}}"#
        ),
    );
    assert_eq!(v["TypeId"], "i=632", "{v}");
    let r = &v["Body"]["Results"];
    assert_eq!((&r[0]["UaType"], &r[0]["Value"]), (&serde_json::json!(11), &serde_json::json!(2.5)), "{v}");
    assert_eq!(r[1]["Value"]["TypeId"], "i=862", "ServerStatus as a JSON body: {v}");

    // The binary client sees what JSON wrote.
    let mut b = Client::connect(&addr, &format!("opc.tcp://{addr}")).unwrap();
    b.create_session("tcp").unwrap();
    assert_eq!(b.read(&[(FORCE, 13)]).unwrap()[0].value, Some(Variant::Double(2.5)));

    // A bad token: a ServiceFault, in JSON.
    let v = call(
        &mut c,
        r#"{"TypeId":"i=629","Body":{"RequestHeader":{"AuthenticationToken":"i=1"},
        "NodesToRead":[{"NodeId":"i=2256","AttributeId":13}]}}"#
            .into(),
    );
    assert_eq!(v["TypeId"], "i=395", "{v}");
    // Not JSON: 400, and the connection stays usable.
    assert!(c.call_json("{").unwrap_err().to_string().contains("400"));
    let _ = std::fs::remove_dir_all(dir);
}

/// TLS client certificates: checked against the application trust list,
/// then against the session's certificate and ApplicationUri.
#[test]
fn client_certificates() {
    let (_, https_addr, cert, dir) = start("client-certs");
    let (mine, key) = fastua::pki::generate_self_signed("urn:fastua:test-client", "localhost").unwrap();
    let connect = |c: &[u8], k: &[u8]| Client::connect_https_as(&https_addr, "localhost", &cert, Some((c, k))).unwrap();

    // The test client names itself urn:fastua:test-client in CreateSession.
    // Not trusted: refused (403) at the first request.
    assert!(connect(&mine, &key).create_session("untrusted").is_err());

    let trusted = dir.join("pki/trusted/certs");
    std::fs::create_dir_all(&trusted).unwrap();
    std::fs::write(trusted.join("client.der"), &mine).unwrap();
    let mut c = connect(&mine, &key);
    c.create_session("tls-client").unwrap();
    assert_eq!(c.read(&[(FORCE, 13)]).unwrap().len(), 1);

    // Trusted, but CreateSession names another ApplicationUri.
    let (other, other_key) = fastua::pki::generate_self_signed("urn:other", "localhost").unwrap();
    std::fs::write(trusted.join("other.der"), &other).unwrap();
    let err = connect(&other, &other_key).create_session("other").unwrap_err();
    assert!(err.to_string().contains("80170000"), "{err}"); // Bad_CertificateUriInvalid

    // Without a certificate (optional): as before.
    let mut c = Client::connect_https(&https_addr, "localhost", &cert).unwrap();
    c.create_session("anonymous").unwrap();
    let _ = std::fs::remove_dir_all(dir);
}

// ------------------------------------------------------------ raw HTTP

/// Accepts any server certificate: these tests look at HTTP, not TLS.
#[derive(Debug)]
struct AnyServer(Arc<rustls::crypto::CryptoProvider>);

impl rustls::client::danger::ServerCertVerifier for AnyServer {
    fn verify_server_cert(
        &self,
        _: &rustls::pki_types::CertificateDer<'_>,
        _: &[rustls::pki_types::CertificateDer<'_>],
        _: &rustls::pki_types::ServerName<'_>,
        _: &[u8],
        _: rustls::pki_types::UnixTime,
    ) -> Result<rustls::client::danger::ServerCertVerified, rustls::Error> {
        Ok(rustls::client::danger::ServerCertVerified::assertion())
    }
    fn verify_tls12_signature(
        &self,
        m: &[u8],
        c: &rustls::pki_types::CertificateDer<'_>,
        d: &rustls::DigitallySignedStruct,
    ) -> Result<rustls::client::danger::HandshakeSignatureValid, rustls::Error> {
        rustls::crypto::verify_tls12_signature(m, c, d, &self.0.signature_verification_algorithms)
    }
    fn verify_tls13_signature(
        &self,
        m: &[u8],
        c: &rustls::pki_types::CertificateDer<'_>,
        d: &rustls::DigitallySignedStruct,
    ) -> Result<rustls::client::danger::HandshakeSignatureValid, rustls::Error> {
        rustls::crypto::verify_tls13_signature(m, c, d, &self.0.signature_verification_algorithms)
    }
    fn supported_verify_schemes(&self) -> Vec<rustls::SignatureScheme> {
        self.0.signature_verification_algorithms.supported_schemes()
    }
}

type Tls = BufReader<rustls::StreamOwned<rustls::ClientConnection, TcpStream>>;

fn raw(addr: &str) -> Tls {
    let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
    let config = rustls::ClientConfig::builder_with_provider(provider.clone())
        .with_safe_default_protocol_versions()
        .unwrap()
        .dangerous()
        .with_custom_certificate_verifier(Arc::new(AnyServer(provider)))
        .with_no_client_auth();
    let name = rustls::pki_types::ServerName::try_from("localhost").unwrap();
    let conn = rustls::ClientConnection::new(Arc::new(config), name).unwrap();
    let stream = TcpStream::connect(addr).unwrap();
    stream.set_read_timeout(Some(std::time::Duration::from_secs(10))).unwrap();
    BufReader::new(rustls::StreamOwned::new(conn, stream))
}

/// Sends `head` and `body`; returns (status code, Content-Type, body), or
/// `None` when the server closed the connection.
fn exchange(tls: &mut Tls, head: &str, body: &[u8]) -> Option<(u32, String, Vec<u8>)> {
    tls.get_mut().write_all(head.as_bytes()).ok()?;
    tls.get_mut().write_all(body).ok()?;
    tls.get_mut().flush().ok()?;
    let mut line = String::new();
    if tls.read_line(&mut line).ok()? == 0 {
        return None;
    }
    let code = line.split(' ').nth(1)?.parse().ok()?;
    let (mut len, mut ty) = (0, String::new());
    loop {
        line.clear();
        tls.read_line(&mut line).ok()?;
        let l = line.trim_end();
        if l.is_empty() {
            break;
        }
        let (k, v) = l.split_once(':')?;
        if k.eq_ignore_ascii_case("content-length") {
            len = v.trim().parse().ok()?;
        } else if k.eq_ignore_ascii_case("content-type") {
            ty = v.trim().to_string();
        }
    }
    let mut out = vec![0; len];
    tls.read_exact(&mut out).ok()?;
    Some((code, ty, out))
}

fn post(len: usize, content_type: &str, extra: &str) -> String {
    format!(
        "POST / HTTP/1.1\r\nHost: localhost\r\nContent-Type: {content_type}\r\nContent-Length: {len}\r\n{extra}\r\n"
    )
}

#[test]
fn http_rules() {
    let (_, https_addr, _, dir) = start("http");
    // GetEndpoints in binary: the encoding NodeId, then the request.
    let mut get_endpoints = Vec::new();
    {
        let mut w = miniua::codec::Writer::new(&mut get_endpoints);
        w.node_id(&miniua::types::NodeId::ns0(428));
        w.node_id(&miniua::types::NodeId::NULL); // RequestHeader
        w.i64(0);
        w.u32(1);
        w.u32(0);
        w.str(None);
        w.u32(0);
        w.node_id(&miniua::types::NodeId::NULL);
        w.u8(0);
        w.str(None); // EndpointUrl
        w.i32(-1);
        w.i32(-1);
    }

    // Keep-alive: several requests on one connection.
    let mut tls = raw(&https_addr);
    for _ in 0..3 {
        let (code, ty, body) =
            exchange(&mut tls, &post(get_endpoints.len(), "application/octet-stream", ""), &get_endpoints).unwrap();
        assert_eq!((code, ty.as_str()), (200, "application/octet-stream"));
        assert_eq!(Reader::new(&body).node_id().unwrap(), NodeId::ns0(431), "GetEndpointsResponse");
    }
    // Stray CRLF between requests is skipped.
    let head = format!("\r\n{}", post(get_endpoints.len(), "application/octet-stream", ""));
    assert_eq!(exchange(&mut tls, &head, &get_endpoints).unwrap().0, 200);

    // Only POST.
    let mut tls = raw(&https_addr);
    let (code, ..) = exchange(&mut tls, "GET / HTTP/1.1\r\nHost: localhost\r\n\r\n", b"").unwrap();
    assert_eq!(code, 405);
    assert!(exchange(&mut tls, &post(0, "application/octet-stream", ""), b"").is_none(), "closed after a refusal");
    // A Content-Length is required (no chunked bodies).
    let mut tls = raw(&https_addr);
    let head = "POST / HTTP/1.1\r\nHost: localhost\r\nTransfer-Encoding: chunked\r\n\r\n";
    assert_eq!(exchange(&mut tls, head, b"").unwrap().0, 411);
    // At most the server's MaxMessageSize.
    let mut tls = raw(&https_addr);
    let head = post(MAX_MESSAGE as usize + 1, "application/octet-stream", "");
    assert_eq!(exchange(&mut tls, &head, b"").unwrap().0, 413);

    // Connection: close is honoured after the answer.
    let mut tls = raw(&https_addr);
    let head = post(get_endpoints.len(), "application/octet-stream", "Connection: close\r\n");
    assert_eq!(exchange(&mut tls, &head, &get_endpoints).unwrap().0, 200);
    let head = post(get_endpoints.len(), "application/octet-stream", "");
    assert!(exchange(&mut tls, &head, &get_endpoints).is_none());

    // JSON: the Content-Type picks the encoding, both ways.
    let mut tls = raw(&https_addr);
    let json = br#"{"TypeId":"i=426","Body":{}}"#;
    let (code, ty, body) = exchange(&mut tls, &post(json.len(), "application/json; charset=utf-8", ""), json).unwrap();
    assert_eq!((code, ty.as_str()), (200, "application/json"));
    let v: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(v["TypeId"], "i=429");
    // An unknown message type: 400 with the reason, and the connection stays.
    let bad = br#"{"TypeId":"i=1","Body":{}}"#;
    let (code, _, body) = exchange(&mut tls, &post(bad.len(), "application/json", ""), bad).unwrap();
    assert_eq!(code, 400);
    assert!(String::from_utf8_lossy(&body).contains("unknown message type"));
    assert_eq!(exchange(&mut tls, &post(json.len(), "application/json", ""), json).unwrap().0, 200);
    let _ = std::fs::remove_dir_all(dir);
}
