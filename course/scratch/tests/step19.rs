//! Step 19: the server: `Server::new(store, config, pki, users)`, the
//! session table with its limits and timeouts, endpoints encoded once, the
//! users file, the certificate store's own certificate, and the server
//! diagnostics.

use fastua::client::{service_result, skip_response_header, Client};
use fastua::codec::Reader;
use fastua::types::*;
use miniua::address_space::ServerInfo;
use miniua::diagnostics::{self, Diagnostics};
use miniua::pki::Pki;
use miniua::reload::Store;
use miniua::server::{Limits, Server, ServerConfig};
use miniua::users::{Access, Users};
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};

const PRESS: &str = r#"{ "Name": "Press", "Namespace": "urn:press",
  "Subscriptions": [ { "Name": "DATA", "Items": [
    { "Name": "Speed", "NodeId": "i=1", "Type": "Double", "EURange": [0, 120] },
    { "Name": "Count", "NodeId": "i=2", "Type": "Int32" },
    { "Name": "Label", "NodeId": "s=Label", "Type": "String" },
    { "Name": "Locked", "NodeId": "i=3", "Type": "Boolean", "Writable": false } ] } ] }"#;

const APP_URI: &str = "urn:test:step19";

/// A configuration directory with the Press file, and its pki/ subdirectory.
fn temp_config(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("miniua-step19-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("press.json"), PRESS).unwrap();
    dir
}

/// The server's certificate store, opened once (generating RSA keys is slow)
/// and shared by every test server.
fn pki() -> Arc<Pki> {
    static PKI: OnceLock<Arc<Pki>> = OnceLock::new();
    PKI.get_or_init(|| {
        let root = std::env::temp_dir().join(format!("miniua-step19-pki-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        Pki::open(&root, APP_URI, "localhost", true).unwrap()
    })
    .clone()
}

struct Setup {
    limits: Limits,
    anonymous: Option<Access>,
    users: Users,
}

impl Default for Setup {
    fn default() -> Self {
        Setup { limits: Limits::default(), anonymous: Some(Access::ReadWrite), users: Users::default() }
    }
}

/// Starts a server on a free port; returns its address and its store.
fn start(dir: &Path, setup: Setup) -> (String, Arc<Store>) {
    let info = ServerInfo { application_uri: APP_URI.into(), limits: setup.limits.clone(), ..ServerInfo::default() };
    let store = Store::open(dir, info).unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap().to_string();
    let mut config = ServerConfig::all_endpoints(addr.clone(), format!("opc.tcp://{addr}"));
    config.limits = setup.limits;
    config.anonymous = setup.anonymous;
    let server = Server::new(store.clone(), config, pki(), setup.users);
    std::thread::spawn(move || server.serve(listener));
    (addr, store)
}

fn session(addr: &str) -> Client {
    let mut c = Client::connect(addr, &format!("opc.tcp://{addr}")).unwrap();
    c.create_session("step19").unwrap();
    c
}

fn value(c: &mut Client, id: NodeId) -> Variant {
    c.read(&[(id, 13)]).unwrap().remove(0).value.unwrap_or_default()
}

fn ns0(c: &mut Client, id: u32) -> Variant {
    value(c, NodeId::ns0(id))
}

#[test]
fn serves_the_configured_nodes() {
    let dir = temp_config("nodes");
    let (addr, _) = start(&dir, Setup::default());
    let mut c = session(&addr);
    let speed = NodeId::Numeric(2, 1);
    assert_eq!(value(&mut c, speed.clone()), Variant::Double(0.0));
    assert_eq!(c.write(&[(speed.clone(), Variant::Double(4.5))]).unwrap(), vec![status::GOOD]);
    assert_eq!(value(&mut c, speed.clone()), Variant::Double(4.5));
    let label = NodeId::String(2, "Label".into());
    assert_eq!(c.write(&[(label.clone(), Variant::string("ok"))]).unwrap(), vec![status::GOOD]);
    assert_eq!(value(&mut c, label), Variant::string("ok"));
    assert_eq!(c.write(&[(NodeId::Numeric(2, 3), Variant::Boolean(true))]).unwrap(), vec![status::BAD_NOT_WRITABLE]);
    let dv = c.read(&[(NodeId::Numeric(2, 99), 13)]).unwrap().remove(0);
    assert_eq!(dv.status, Some(status::BAD_NODE_ID_UNKNOWN));

    // Objects organises the file's folder, which organises its group.
    let (code, _, refs) = c.browse(&NodeId::ns0(ids::OBJECTS_FOLDER), 0).unwrap();
    assert_eq!(code, status::GOOD);
    let press = NodeId::String(2, "__folder/Press".into());
    assert!(refs.contains(&press), "{refs:?}");
    assert!(refs.contains(&NodeId::ns0(ids::SERVER)));
    let (_, _, groups) = c.browse(&press, 0).unwrap();
    assert!(groups.contains(&NodeId::String(2, "__folder/Press/DATA".into())), "{groups:?}");
    c.close().unwrap();
}

#[test]
fn server_object() {
    let dir = temp_config("server");
    let (addr, store) = start(&dir, Setup::default());
    let mut c = session(&addr);
    let Variant::Array(a) = ns0(&mut c, 2255) else { panic!("NamespaceArray") };
    assert_eq!(
        a.items,
        vec![Variant::string("http://opcfoundation.org/UA/"), Variant::string(APP_URI), Variant::string("urn:press")]
    );
    let Variant::Array(a) = ns0(&mut c, 2254) else { panic!("ServerArray") };
    assert_eq!(a.items, vec![Variant::string(APP_URI)]);
    assert_eq!(ns0(&mut c, ids::SERVER_SERVER_STATUS_STATE), Variant::Int32(0), "Running");
    assert_eq!(ns0(&mut c, 2257), Variant::DateTime(store.info().start_time), "StartTime");
    let Variant::DateTime(t1) = ns0(&mut c, 2258) else { panic!("CurrentTime") };
    std::thread::sleep(Duration::from_millis(30));
    let Variant::DateTime(t2) = ns0(&mut c, 2258) else { panic!("CurrentTime") };
    assert!(t2 > t1, "CurrentTime is computed when read");

    // ServerCapabilities from the configured limits.
    assert_eq!(ns0(&mut c, 2735), Variant::UInt16(16), "MaxBrowseContinuationPoints");
    assert_eq!(ns0(&mut c, 24095), Variant::UInt32(100), "MaxSessions");
    assert_eq!(ns0(&mut c, 11705), Variant::UInt32(10_000), "MaxNodesPerRead");
    let Variant::Array(a) = ns0(&mut c, 2269) else { panic!("ServerProfileArray") };
    assert_eq!(a.items.len(), 1);
}

/// (policy URI, mode, certificate, user token policy ids, security level)
type Endpoint = (String, u32, Option<Vec<u8>>, Vec<String>, u8);

fn endpoints(addr: &str) -> Vec<Endpoint> {
    let mut c = Client::connect(addr, &format!("opc.tcp://{addr}")).unwrap();
    let (ty, body) = c
        .call(ids::GET_ENDPOINTS_REQUEST, |w| {
            w.str(None);
            w.null_array();
            w.null_array();
        })
        .unwrap();
    assert_eq!(ty, ids::GET_ENDPOINTS_RESPONSE);
    let mut r = Reader::new(body);
    skip_response_header(&mut r).unwrap();
    r.array(1, |r| {
        r.str()?;
        r.str()?; // ApplicationDescription
        r.str()?;
        r.localized_text()?;
        r.u32()?;
        r.str()?;
        r.str()?;
        r.skip_string_array()?;
        let cert = r.bytes()?.map(<[u8]>::to_vec);
        let mode = r.u32()?;
        let policy = r.str()?.unwrap_or("").to_string();
        let tokens = r.array(4, |r| {
            let id = r.str()?.unwrap_or("").to_string();
            r.u32()?;
            r.str()?;
            r.str()?;
            r.str()?;
            Ok(id)
        })?;
        r.str()?;
        let level = r.u8()?;
        Ok((policy, mode, cert, tokens, level))
    })
    .unwrap()
}

const NONE: &str = "http://opcfoundation.org/UA/SecurityPolicy#None";
const BASIC256SHA256: &str = "http://opcfoundation.org/UA/SecurityPolicy#Basic256Sha256";

#[test]
fn endpoints_are_encoded_once() {
    let dir = temp_config("endpoints");
    let (addr, _) = start(&dir, Setup::default());
    let all = endpoints(&addr);
    assert_eq!((all[0].0.as_str(), all[0].1), (NONE, 1), "the unsecured endpoint comes first");
    let modes: Vec<u32> = all.iter().filter(|e| e.0 == BASIC256SHA256).map(|e| e.1).collect();
    assert!(modes.contains(&2) && modes.contains(&3), "Basic256Sha256 Sign and SignAndEncrypt: {modes:?}");
    let own = &pki().cert_der;
    for e in &all {
        if !e.0.contains("ECC") {
            assert_eq!(e.2.as_ref(), Some(own), "{}: the RSA certificate of the store", e.0);
        }
        assert_eq!(e.3, ["anonymous", "certificate"], "no users: no user name token ({})", e.0);
        if e.0 != NONE {
            assert!(e.4 > all[0].4, "secure endpoints rank higher");
        }
    }

    // Anonymous refused and users configured: the token policies follow.
    let users = users_file(&dir);
    let (addr, _) = start(&dir, Setup { anonymous: None, users, ..Setup::default() });
    for e in endpoints(&addr) {
        assert_eq!(e.3, ["username", "certificate"], "{}", e.0);
    }
}

#[test]
fn own_certificate_is_created_once() {
    let root = std::env::temp_dir().join(format!("miniua-step19-own-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let a = Pki::open(&root, "urn:test:own", "localhost", false).unwrap();
    assert!(root.join("own/certs/fastua.der").is_file());
    assert!(root.join("own/private/fastua.pk8").is_file());
    assert_eq!(std::fs::read(root.join("own/certs/fastua.der")).unwrap(), a.cert_der);
    let b = Pki::open(&root, "urn:test:own", "localhost", false).unwrap();
    assert_eq!(a.cert_der, b.cert_der, "the second start reuses the certificate");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(root.join("own/private/fastua.pk8")).unwrap().permissions().mode();
        assert_eq!(mode & 0o077, 0, "the private key is readable by its owner only");
    }
    // Another certificate next to the old key: refused.
    let (other, _) = miniua::pki::generate_self_signed("urn:test:other", "localhost").unwrap();
    std::fs::write(root.join("own/certs/fastua.der"), other).unwrap();
    let Err(e) = Pki::open(&root, "urn:test:own", "localhost", false) else { panic!("a mismatched key must fail") };
    assert!(e.contains("does not match"), "{e}");
    let _ = std::fs::remove_dir_all(&root);
}

fn users_file(dir: &Path) -> Users {
    static HASH: OnceLock<String> = OnceLock::new();
    // 600 000 PBKDF2 iterations: hash once.
    let hash = HASH.get_or_init(|| miniua::users::hash_password("s3cret"));
    let file = dir.join("users.json.txt");
    let body = format!(
        r#"{{ "users": [ {{ "name": "op", "password": "{hash}", "write": true }},
                         {{ "name": "viewer", "password": "{hash}" }} ] }}"#
    );
    std::fs::write(&file, body).unwrap();
    Users::load(&file).unwrap()
}

#[test]
fn users_file_and_passwords() {
    let dir = temp_config("users");
    let hash = miniua::users::hash_password("pw");
    let parts: Vec<&str> = hash.split('$').collect();
    assert_eq!(parts.len(), 4);
    assert_eq!((parts[0], parts[1]), ("pbkdf2-sha256", "600000"));
    assert_ne!(hash, miniua::users::hash_password("pw"), "a new salt each time");

    let users = users_file(&dir);
    assert!(!users.is_empty());
    assert!(Users::default().is_empty());
    assert_eq!(users.authenticate("op", b"s3cret"), Some(Access::ReadWrite));
    assert_eq!(users.authenticate("viewer", b"s3cret"), Some(Access::ReadOnly));
    assert_eq!(users.authenticate("op", b"S3cret"), None);
    assert_eq!(users.authenticate("nobody", b"s3cret"), None);
    assert!(Access::ReadWrite.can_write() && !Access::ReadOnly.can_write());

    for (text, why) in [
        (r#"{"users":[{"name":"a","password":"plain"}]}"#, "a password in clear"),
        (r#"{"users":[{"name":"a","password":"pbkdf2-sha256$0$AAAA$AAAA"}]}"#, "zero iterations"),
        (r#"{"users":[{"name":"a","password":"pbkdf2-sha256$1000$AAAA$AAAA"}]}"#, "a hash that is not 32 bytes"),
        (r#"{"users":"#, "broken JSON"),
    ] {
        let f = dir.join("bad-users.txt");
        std::fs::write(&f, text).unwrap();
        assert!(Users::load(&f).is_err(), "{why}");
    }
}

#[test]
fn rights_of_anonymous_and_users() {
    let dir = temp_config("rights");
    let speed = || NodeId::Numeric(2, 1);
    let (addr, _) = start(&dir, Setup { anonymous: Some(Access::ReadOnly), ..Setup::default() });
    let mut c = session(&addr);
    assert_eq!(c.write(&[(speed(), Variant::Double(1.0))]).unwrap(), vec![status::BAD_USER_ACCESS_DENIED]);
    assert_eq!(value(&mut c, speed()), Variant::Double(0.0), "but reading is allowed");

    // No anonymous, two users; passwords travel in an encrypted channel.
    let users = users_file(&dir);
    let (addr, _) = start(&dir, Setup { anonymous: None, users, ..Setup::default() });
    let mut anon = Client::connect(&addr, &format!("opc.tcp://{addr}")).unwrap();
    assert!(anon.create_session("anon").is_err(), "anonymous refused");
    let secure = || {
        use fastua::crypto::{Mode, Policy};
        static CLIENT: OnceLock<(Vec<u8>, Vec<u8>)> = OnceLock::new();
        let (cert, key) =
            CLIENT.get_or_init(|| fastua::pki::generate_self_signed("urn:fastua:test-client", "localhost").unwrap());
        let url = format!("opc.tcp://{addr}");
        Client::connect_secure(&addr, &url, Policy::Basic256Sha256, Mode::SignAndEncrypt, cert, key, &pki().cert_der)
            .unwrap()
    };
    let mut op = secure();
    op.create_session_as("op", Some(("op", "s3cret"))).unwrap();
    assert_eq!(op.write(&[(speed(), Variant::Double(2.0))]).unwrap(), vec![status::GOOD]);
    let mut viewer = secure();
    viewer.create_session_as("viewer", Some(("viewer", "s3cret"))).unwrap();
    assert_eq!(viewer.write(&[(speed(), Variant::Double(3.0))]).unwrap(), vec![status::BAD_USER_ACCESS_DENIED]);
    let err = secure().create_session_as("op", Some(("op", "wrong"))).unwrap_err();
    assert!(err.to_string().contains("801F0000"), "{err}");
}

#[test]
fn session_limit() {
    let dir = temp_config("limit");
    let (addr, _) = start(&dir, Setup { limits: Limits { max_sessions: 2, ..Limits::default() }, ..Setup::default() });
    let mut a = session(&addr);
    let _b = session(&addr);
    let mut c = Client::connect(&addr, &format!("opc.tcp://{addr}")).unwrap();
    let err = c.create_session("third").unwrap_err();
    assert!(err.to_string().contains("80560000"), "Bad_TooManySessions: {err}");
    assert_eq!(ns0(&mut a, 3705), Variant::UInt32(1), "RejectedSessionCount");
    assert_eq!(ns0(&mut a, 24095), Variant::UInt32(2), "MaxSessions");
    a.close().unwrap();
    // Closing a session frees its place.
    let mut d = session(&addr);
    assert_eq!(ns0(&mut d, 2277), Variant::UInt32(2), "CurrentSessionCount");
}

/// A session whose client stops talking expires after its timeout (checked
/// by a once-a-second sweeper); one that keeps talking does not.
#[test]
fn idle_session_expires() {
    let dir = temp_config("expiry");
    let limits = Limits { min_session_timeout_ms: 300.0, max_session_timeout_ms: 300.0, ..Limits::default() };
    let (addr, store) = start(&dir, Setup { limits, ..Setup::default() });
    let mut idle = session(&addr);
    let mut busy = session(&addr);
    let state = [(NodeId::ns0(ids::SERVER_SERVER_STATUS_STATE), 13)];
    let t = Instant::now();
    while t.elapsed() < Duration::from_millis(2500) {
        assert_eq!(busy.read(&state).unwrap()[0].value, Some(Variant::Int32(0)), "an active session stays");
        std::thread::sleep(Duration::from_millis(100));
    }
    let (ty, body) = idle
        .call(ids::READ_REQUEST, |w| {
            w.f64(0.0);
            w.u32(0);
            w.i32(0);
        })
        .unwrap();
    assert_eq!(ty, ids::SERVICE_FAULT);
    assert_eq!(service_result(body), status::BAD_SESSION_ID_INVALID);
    let d = &store.info().diagnostics;
    assert_eq!(d.value(5), miniua::types::Variant::UInt32(1), "SessionTimeoutCount");
    assert_eq!(ns0(&mut busy, 2281), Variant::UInt32(1));
    assert_eq!(ns0(&mut busy, 2277), Variant::UInt32(1), "CurrentSessionCount");
}

#[test]
fn diagnostics_summary_over_the_network() {
    let dir = temp_config("diagnostics");
    let (addr, _) = start(&dir, Setup::default());
    let mut c = session(&addr);
    assert_eq!(ns0(&mut c, 2277), Variant::UInt32(1), "CurrentSessionCount");
    assert_eq!(ns0(&mut c, 2278), Variant::UInt32(1), "CumulatedSessionCount");
    let (ty, body) = c.call(999_999, |_| {}).unwrap();
    assert_eq!(ty, ids::SERVICE_FAULT);
    assert_eq!(service_result(body), status::BAD_SERVICE_UNSUPPORTED);
    assert_eq!(ns0(&mut c, 2288), Variant::UInt32(1), "RejectedRequestsCount");
    let Variant::ExtensionObject(x) = ns0(&mut c, diagnostics::SUMMARY_NODE) else { panic!("a structure") };
    assert_eq!(x.type_id, NodeId::ns0(diagnostics::SUMMARY_ENCODING));
    assert_eq!(x.body.len(), 48, "twelve UInt32");
    let field = |i: usize| u32::from_le_bytes(x.body[i * 4..i * 4 + 4].try_into().unwrap());
    assert_eq!((field(1), field(2), field(11)), (1, 1, 1));
    c.close().unwrap();

    let mut c = session(&addr);
    assert_eq!(ns0(&mut c, 2277), Variant::UInt32(1));
    assert_eq!(ns0(&mut c, 2278), Variant::UInt32(2));
    assert_eq!(ns0(&mut c, 2294), Variant::Boolean(false), "EnabledFlag: no per-session counting by default");
    // SessionDiagnosticsArray: one structure per live session.
    let Variant::Array(a) = ns0(&mut c, 3707) else { panic!("SessionDiagnosticsArray") };
    assert_eq!(a.items.len(), 1);
    let Variant::ExtensionObject(s) = &a.items[0] else { panic!() };
    assert_eq!(s.type_id, NodeId::ns0(867));
    let mut r = Reader::new(&s.body);
    r.node_id().unwrap();
    assert_eq!(r.str().unwrap(), Some("step19"), "SessionName");
    let Variant::Array(a) = ns0(&mut c, 3708) else { panic!("SessionSecurityDiagnosticsArray") };
    let Variant::ExtensionObject(s) = &a.items[0] else { panic!() };
    assert_eq!(s.type_id, NodeId::ns0(870));
    let mut r = Reader::new(&s.body);
    r.node_id().unwrap();
    assert_eq!(r.str().unwrap(), Some("anonymous"), "ClientUserIdOfSession");
}

#[test]
fn diagnostics_counters() {
    use miniua::types::Variant;
    let d = Diagnostics::default();
    diagnostics::inc(&d.cumulated_sessions);
    diagnostics::inc(&d.current_sessions);
    diagnostics::dec(&d.current_sessions);
    diagnostics::dec(&d.current_sessions);
    assert_eq!(d.value(1), Variant::UInt32(0), "never below zero");
    assert_eq!(d.value(2), Variant::UInt32(1));
    let Variant::ExtensionObject(x) = d.summary() else { panic!() };
    assert_eq!(&x.body[8..12], &1u32.to_le_bytes(), "CumulatedSessionCount is the third field");
    assert_eq!(d.value(diagnostics::SUMMARY), d.summary());

    d.rejected(true, status::BAD_TOO_MANY_SESSIONS);
    d.rejected(true, status::BAD_USER_ACCESS_DENIED);
    d.rejected(false, status::BAD_NODE_ID_UNKNOWN);
    d.rejected(false, status::BAD_SECURITY_CHECKS_FAILED);
    let counts: Vec<Variant> = [3, 4, 10, 11].iter().map(|&i| d.value(i)).collect();
    // SecurityRejectedSessionCount, RejectedSessionCount, SecurityRejectedRequestsCount, RejectedRequestsCount
    assert_eq!(counts, [Variant::UInt32(1), Variant::UInt32(2), Variant::UInt32(1), Variant::UInt32(2)]);
    assert!(diagnostics::is_security_error(status::BAD_USER_ACCESS_DENIED));
    assert!(!diagnostics::is_security_error(status::BAD_TOO_MANY_SESSIONS));
    assert_eq!(diagnostics::FIELD_NODES[1], 2277);
    assert_eq!(diagnostics::service_slot(ids::READ_REQUEST), Some(0));
    assert_eq!(diagnostics::service_slot(ids::GET_ENDPOINTS_REQUEST), None, "discovery is not counted");

    // Concurrent increments are never lost.
    let d = Arc::new(Diagnostics::default());
    let threads: Vec<_> = (0..4)
        .map(|_| {
            let d = d.clone();
            std::thread::spawn(move || {
                for _ in 0..10_000 {
                    diagnostics::inc(&d.cumulated_sessions);
                }
            })
        })
        .collect();
    threads.into_iter().for_each(|t| t.join().unwrap());
    assert_eq!(d.value(2), Variant::UInt32(40_000));
}

#[test]
fn reload_is_visible_to_connected_clients() {
    let dir = temp_config("reload");
    let (addr, store) = start(&dir, Setup::default());
    let mut c = session(&addr);
    let oven = NodeId::Numeric(3, 1);
    assert_eq!(c.read(&[(oven.clone(), 13)]).unwrap()[0].status, Some(status::BAD_NODE_ID_UNKNOWN));
    c.write(&[(NodeId::Numeric(2, 2), Variant::Int32(7))]).unwrap();
    std::fs::write(
        dir.join("oven.json"),
        r#"{"Namespace":"urn:oven","Subscriptions":[{"Name":"G","Items":[{"Name":"T","NodeId":"i=1","Type":"Double"}]}]}"#,
    )
    .unwrap();
    store.reload().unwrap();
    // The same connection and session see the new snapshot at their next request.
    assert_eq!(value(&mut c, oven), Variant::Double(0.0));
    assert_eq!(value(&mut c, NodeId::Numeric(2, 2)), Variant::Int32(7), "values survive");
}
