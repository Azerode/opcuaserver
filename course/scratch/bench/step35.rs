//! Benchmark of step 35: the HTTPS transport over loopback, with fastua's
//! client, against your server (`miniua`) and fastua's: a one-value Read
//! over opc.tcp, over HTTPS in binary and over HTTPS in JSON, and the cost
//! of a new HTTPS connection (TCP, TLS handshake, first GetEndpoints).
//! `cargo course scratch bench 35`.

/// The directory of the crate under test: yours when `cargo course` runs
/// these tests from outside it (`COURSE_CRATE_DIR`), the reference's in CI.
macro_rules! crate_dir {
    () => {
        match option_env!("COURSE_CRATE_DIR") {
            Some(d) => d,
            None => env!("CARGO_MANIFEST_DIR"),
        }
    };
}

mod common;

use common::{best_of, ns_per_op, report, Row};
use fastua::client::Client;
use fastua::types::{NodeId, Variant};
use std::net::TcpListener;
use std::path::{Path, PathBuf};

const SETPOINT: &str = "Demo.Setpoint";

macro_rules! serve {
    ($ua:ident) => {{
        use $ua::server::*;
        let config_dir = Path::new(crate_dir!()).join("config");
        let store = $ua::reload::Store::open(&config_dir, $ua::address_space::ServerInfo::default()).unwrap();
        let dir = std::env::temp_dir().join(format!("course-bench35-{}-{}", stringify!($ua), std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let pki = $ua::pki::Pki::open(&dir, "urn:bench", "localhost", false).unwrap();
        let cert = pki.certificate_for($ua::crypto::Policy::None).to_vec();
        let key = std::fs::read(dir.join("own/private/fastua.pk8")).unwrap();
        let tls = $ua::https::tls_config(&cert, &key, $ua::https::ClientAuth::Off).unwrap();
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let https_listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap().to_string();
        let https_addr = https_listener.local_addr().unwrap().to_string();
        let mut config = ServerConfig::all_endpoints(addr.clone(), format!("opc.tcp://{addr}"));
        config.anonymous = Some($ua::users::Access::ReadWrite);
        config.https_url = Some(format!("opc.https://{https_addr}"));
        let server = Server::new(store, config, pki, $ua::users::Users::default());
        let s = server.clone();
        std::thread::spawn(move || $ua::https::serve(s, https_listener, tls));
        std::thread::spawn(move || server.serve(listener));
        Target { addr, https_addr, cert, dir }
    }};
}

struct Target {
    addr: String,
    https_addr: String,
    cert: Vec<u8>,
    dir: PathBuf,
}

fn measure(t: &Target) -> [f64; 4] {
    let node = NodeId::String(2, SETPOINT.into());
    let us = |ns: f64| ns / 1e3;
    let mut tcp = Client::connect(&t.addr, &format!("opc.tcp://{}", t.addr)).unwrap();
    tcp.create_session("tcp").unwrap();
    let read_tcp = ns_per_op(5_000, || {
        tcp.read(&[(node.clone(), 13)]).unwrap();
    });
    let mut https = Client::connect_https(&t.https_addr, "localhost", &t.cert).unwrap();
    https.create_session("https").unwrap();
    assert!(matches!(https.read(&[(node.clone(), 13)]).unwrap()[0].value, Some(Variant::Double(_))));
    let read_https = ns_per_op(5_000, || {
        https.read(&[(node.clone(), 13)]).unwrap();
    });
    // The session's token as the JSON encoding writes it (a Guid in ns=1).
    let token = match &https.auth_token {
        NodeId::Guid(ns, g) => format!("ns={ns};g={}", fastua::types::format_guid(g)),
        NodeId::Opaque(ns, b) => format!("ns={ns};b={}", fastua::json::encode_base64(b)),
        other => panic!("{other:?}"),
    };
    let json = format!(
        r#"{{"TypeId":"i=629","Body":{{"RequestHeader":{{"AuthenticationToken":"{token}"}},
        "NodesToRead":[{{"NodeId":"nsu=urn:miniua:demo;s={SETPOINT}","AttributeId":13}}]}}}}"#
    );
    assert!(https.call_json(&json).unwrap().contains("\"UaType\":11"));
    let read_json = ns_per_op(5_000, || {
        https.call_json(&json).unwrap();
    });
    let connect = ns_per_op(200, || {
        let mut c = Client::connect_https(&t.https_addr, "localhost", &t.cert).unwrap();
        c.call_json(r#"{"TypeId":"i=426","Body":{}}"#).unwrap();
    });
    [us(read_tcp), us(read_https), us(read_json), us(connect)]
}

fn main() {
    let (fast, yours) = (serve!(fastua), serve!(miniua));
    let (y, f) = (measure(&yours), measure(&fast));
    let (y, f) = (best_of(y, measure(&yours)), best_of(f, measure(&fast)));
    let what = [
        ("Read x1, opc.tcp (no security)", "us"),
        ("Read x1, HTTPS binary", "us"),
        ("Read x1, HTTPS JSON", "us"),
        ("new HTTPS connection + GetEndpoints", "us"),
    ];
    let rows: Vec<Row> = what
        .iter()
        .zip(y.iter().zip(f))
        .map(|(&(what, unit), (&yours, fastua))| Row { what, unit, yours, fastua })
        .collect();
    report("Step 35: HTTPS, loopback", &rows);
    println!("\nRound trips with fastua's client: its own TLS and JSON work is in both columns.");
    for d in [&yours.dir, &fast.dir] {
        let _ = std::fs::remove_dir_all(d);
    }
}
