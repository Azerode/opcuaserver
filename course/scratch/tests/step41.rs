//! Step 41: the client's services (Read, Write, Browse, subscriptions,
//! history) and its HTTPS transport, against fastua's server. Then
//! `cargo course scratch final` runs fastua's whole test suite on a crate
//! that is entirely yours.

use miniua::client::{Client, MonitorSpec, Publish};
use miniua::codec::Writer;
use miniua::types::*;
use std::net::TcpListener;
use std::path::PathBuf;
use std::time::{Duration, Instant};

const MACHINE: &str = r#"{ "Name": "Press", "Namespace": "urn:press",
  "Subscriptions": [ { "Name": "DATA", "Items": [
    { "Name": "Speed", "NodeId": "ns=7;i=1", "Type": "Double", "Historizing": true },
    { "Name": "Count", "NodeId": "ns=7;i=2", "Type": "Int32" },
    { "Name": "Label", "NodeId": "ns=7;s=Label", "Type": "String" } ] } ] }"#;

const SPEED: NodeId = NodeId::Numeric(2, 1);
const COUNT: NodeId = NodeId::Numeric(2, 2);

struct Running {
    addr: String,
    https_addr: String,
    cert: Vec<u8>,
    _dir: PathBuf,
}

/// fastua's server on opc.tcp and HTTPS, anonymous read/write.
fn start(name: &str) -> Running {
    use fastua::address_space::ServerInfo;
    use fastua::server::{Server, ServerConfig};
    let dir = std::env::temp_dir().join(format!("miniua-step41-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("config")).unwrap();
    std::fs::write(dir.join("config/m.json"), MACHINE).unwrap();
    let store = fastua::reload::Store::open(&dir.join("config"), ServerInfo::default()).unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let https_listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap().to_string();
    let https_addr = https_listener.local_addr().unwrap().to_string();
    let mut config = ServerConfig::all_endpoints(addr.clone(), format!("opc.tcp://{addr}"));
    config.anonymous = Some(fastua::users::Access::ReadWrite);
    config.https_url = Some(format!("opc.https://{https_addr}"));
    let pki = fastua::pki::Pki::open(&dir.join("pki"), "urn:test:step41", "localhost", false).unwrap();
    let cert = pki.certificate_for(fastua::crypto::Policy::None).to_vec();
    let key = std::fs::read(dir.join("pki/own/private/fastua.pk8")).unwrap();
    let tls = fastua::https::tls_config(&cert, &key, fastua::https::ClientAuth::Optional).unwrap();
    let server = Server::new(store, config, pki, fastua::users::Users::default());
    let s = server.clone();
    std::thread::spawn(move || fastua::https::serve(s, https_listener, tls));
    std::thread::spawn(move || server.serve(listener));
    Running { addr, https_addr, cert, _dir: dir }
}

fn client(addr: &str) -> Client {
    let mut c = Client::connect(addr, &format!("opc.tcp://{addr}")).unwrap();
    c.create_session("step41").unwrap();
    c
}

#[test]
fn read_write_and_browse() {
    let s = start("rw");
    let mut c = client(&s.addr);
    let label = NodeId::String(2, "Label".into());
    let res = c
        .write(&[
            (SPEED, Variant::Double(12.5)),
            (label.clone(), Variant::string("hello")),
            (NodeId::Numeric(2, 99), Variant::Int32(1)),
        ])
        .unwrap();
    assert_eq!(res, vec![status::GOOD, status::GOOD, status::BAD_NODE_ID_UNKNOWN]);
    let dv = c
        .read(&[(SPEED, 13), (label.clone(), 13), (SPEED, 3), (NodeId::ns0(ids::SERVER_NAMESPACE_ARRAY), 13)])
        .unwrap();
    assert_eq!(dv[0].value, Some(Variant::Double(12.5)));
    assert_eq!(dv[1].value, Some(Variant::string("hello")));
    assert_eq!(dv[2].value, Some(Variant::QualifiedName(Box::new(QualifiedName { ns: 2, name: "Speed".into() }))));
    let Some(Variant::Array(a)) = &dv[3].value else { panic!("{:?}", dv[3]) };
    assert_eq!(a.items[2], Variant::string("urn:press"));
    // An index range on a String writes characters (Part 4 §7.27).
    let res = c.write_ranges(&[(label.clone(), Some("0:1"), Variant::string("HE"))]).unwrap();
    assert_eq!(res, vec![status::GOOD]);
    assert_eq!(c.read(&[(label, 13)]).unwrap()[0].value, Some(Variant::string("HEllo")));
    // Twenty Reads written at once, then twenty responses read.
    let all = c.read_pipelined(&[(SPEED, 13)], 20).unwrap();
    assert_eq!(all.len(), 20);
    assert!(all.iter().all(|v| v[0].value == Some(Variant::Double(12.5))));

    // Browse the Objects folder one reference at a time.
    let (st, mut cp, mut refs) = c.browse(&NodeId::ns0(ids::OBJECTS_FOLDER), 1).unwrap();
    assert_eq!(st, status::GOOD);
    assert_eq!(refs.len(), 1);
    while let Some(p) = cp {
        let (st, next, more) = c.browse_next(&p).unwrap();
        assert_eq!(st, status::GOOD);
        refs.extend(more);
        cp = next;
    }
    assert!(refs.contains(&NodeId::ns0(ids::SERVER)), "{refs:?}");
    assert!(refs.len() >= 2, "{refs:?}");
}

/// Publishes until a message with data arrives (keep-alives are skipped).
fn next_data(c: &mut Client, acks: &[(u32, u32)]) -> Publish {
    let deadline = Instant::now() + Duration::from_secs(5);
    let mut acks = acks.to_vec();
    loop {
        let p = c.publish(&acks).unwrap();
        assert_eq!(p.fault, 0, "Publish fault 0x{:08X}", p.fault);
        if !p.message.data.is_empty() {
            return p;
        }
        acks.clear();
        assert!(Instant::now() < deadline, "no notification");
    }
}

#[test]
fn subscriptions() {
    let s = start("subs");
    let mut c = client(&s.addr);
    let (sub, interval, _, _) = c.create_subscription(5.0, 300, 10).unwrap();
    assert_eq!(interval, 5.0);
    let r = c.monitor(sub, &[MonitorSpec::value(SPEED, 1), MonitorSpec::value(NodeId::Numeric(2, 99), 2)]).unwrap();
    assert_eq!(r[0].0, status::GOOD);
    assert_eq!(r[1].0, status::BAD_NODE_ID_UNKNOWN);

    // The initial value, then a change.
    let p = next_data(&mut c, &[]);
    assert_eq!(p.subscription, sub);
    assert_eq!(p.message.data[0].0, 1);
    assert_eq!(p.message.data[0].1.status, Some(status::UNCERTAIN_INITIAL_VALUE));
    let first = p.message.seq;
    c.write(&[(SPEED, Variant::Double(3.5))]).unwrap();
    let p = next_data(&mut c, &[(sub, first)]);
    assert_eq!(p.ack_results, vec![status::GOOD]);
    assert_eq!(p.message.data, vec![(1, p.message.data[0].1.clone())]);
    assert_eq!(p.message.data[0].1.value, Some(Variant::Double(3.5)));
    // Not acknowledged yet: Republish returns it.
    let m = c.republish(sub, p.message.seq).unwrap().unwrap();
    assert_eq!(m.seq, p.message.seq);
    assert_eq!(m.data.len(), 1);
    assert_eq!(c.republish(sub, first).unwrap().unwrap_err(), status::BAD_MESSAGE_NOT_AVAILABLE);
}

#[test]
fn history() {
    let s = start("history");
    let mut c = client(&s.addr);
    let begin = now_ticks();
    for v in [1.0, 2.0, 3.0] {
        assert_eq!(c.write(&[(SPEED, Variant::Double(v))]).unwrap(), vec![status::GOOD]);
        std::thread::sleep(Duration::from_millis(5));
    }
    let mut details = Vec::new();
    let mut w = Writer::new(&mut details);
    w.bool(false); // not modified values
    w.i64(begin);
    w.i64(now_ticks() + 10_000_000);
    w.u32(0); // no limit
    w.bool(false); // no bounds
    let r = c
        .history_read(ids::READ_RAW_MODIFIED_DETAILS_ENCODING, &details, 2, false, &[(SPEED, None), (COUNT, None)])
        .unwrap()
        .unwrap();
    assert_eq!(r[0].status, status::GOOD);
    let values: Vec<_> = r[0].values.iter().map(|d| d.value.clone()).collect();
    assert_eq!(values, [1.0, 2.0, 3.0].map(|v| Some(Variant::Double(v))));
    assert_eq!(r[1].status, status::BAD_HISTORY_OPERATION_UNSUPPORTED, "Count is not historized");
}

#[test]
fn https_binary_and_json() {
    let s = start("https");
    let mut c = Client::connect_https(&s.https_addr, "localhost", &s.cert).unwrap();
    c.create_session("https").unwrap();
    assert_eq!(c.write(&[(COUNT, Variant::Int32(7))]).unwrap(), vec![status::GOOD]);
    assert_eq!(c.read(&[(COUNT, 13)]).unwrap()[0].value, Some(Variant::Int32(7)));
    // The same transport with JSON bodies: GetEndpoints, sessionless.
    let mut j = Client::connect_https(&s.https_addr, "localhost", &s.cert).unwrap();
    let out = j.call_json(r#"{"TypeId":"i=426","Body":{"RequestHeader":{}}}"#).unwrap();
    let v: serde_json::Value = serde_json::from_str(&out).unwrap_or_else(|e| panic!("{e}: {out}"));
    assert_eq!(v["TypeId"], "i=429", "{v}");
    assert!(v["Body"]["Endpoints"].as_array().is_some_and(|e| !e.is_empty()), "{v}");
}
