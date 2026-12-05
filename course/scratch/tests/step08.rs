//! Step 8: the Read service.

use fastua::client::{service_result, skip_response_header, Client};
use fastua::codec::Reader;
use fastua::types::{DataValue, LocalizedText, NodeId, QualifiedName, Variant};
use miniua::server::{Config, Server};
use std::net::TcpListener;

fn start() -> String {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap().to_string();
    let server = Server::new(Config::new(&format!("opc.tcp://{addr}")));
    std::thread::spawn(move || server.serve(listener));
    addr
}

fn session(addr: &str) -> Client {
    let mut c = Client::connect(addr, &format!("opc.tcp://{addr}")).unwrap();
    c.create_session("read").unwrap();
    c
}

fn demo(name: &str) -> NodeId {
    NodeId::String(1, format!("Demo.{name}").into())
}

fn value(c: &mut Client, id: NodeId, attribute: u32) -> DataValue {
    c.read(&[(id, attribute)]).unwrap().remove(0)
}

const BAD_NODE_ID_UNKNOWN: u32 = 0x8034_0000;
const BAD_ATTRIBUTE_ID_INVALID: u32 = 0x8035_0000;
const BAD_TIMESTAMPS_TO_RETURN_INVALID: u32 = 0x802B_0000;
const BAD_NOTHING_TO_DO: u32 = 0x800F_0000;

#[test]
fn namespace_array() {
    let addr = start();
    let mut c = session(&addr);
    let dv = value(&mut c, NodeId::ns0(2255), 13);
    let Some(Variant::Array(a)) = dv.value else { panic!("{dv:?}") };
    assert_eq!(a.type_id, 12, "an array of String");
    assert_eq!(a.items, vec![Variant::string("http://opcfoundation.org/UA/"), Variant::string("urn:miniua:demo")]);
}

#[test]
fn demo_values() {
    let addr = start();
    let mut c = session(&addr);
    let items = [(demo("Setpoint"), 13), (demo("Count"), 13), (demo("Message"), 13), (demo("SerialNumber"), 13)];
    let dvs = c.read(&items).unwrap();
    assert_eq!(dvs[0].value, Some(Variant::Double(20.0)));
    assert_eq!(dvs[1].value, Some(Variant::Int32(0)));
    assert_eq!(dvs[2].value, Some(Variant::string("hello")));
    assert_eq!(dvs[3].value, Some(Variant::string("MINI-0001")));
    // The client asks for both timestamps.
    assert!(dvs[0].source_timestamp.is_some());
    assert!(dvs[0].server_timestamp.is_some());
    assert_eq!(dvs[0].status, None, "Good is left out");
    let dv = value(&mut c, demo("Temperatures"), 13);
    let Some(Variant::Array(a)) = dv.value else { panic!("{dv:?}") };
    assert_eq!(a.items, vec![Variant::Double(20.5), Variant::Double(21.0), Variant::Double(19.8)]);
}

#[test]
fn attributes_of_a_variable() {
    let addr = start();
    let mut c = session(&addr);
    let id = demo("Setpoint");
    let attrs: Vec<_> = [1, 2, 3, 4, 14, 15, 17, 18, 20].iter().map(|&a| (id.clone(), a)).collect();
    let dvs = c.read(&attrs).unwrap();
    let v: Vec<_> = dvs.into_iter().map(|d| d.value.unwrap()).collect();
    assert_eq!(v[0], Variant::NodeId(Box::new(id.clone())));
    assert_eq!(v[1], Variant::Int32(2), "NodeClass Variable");
    assert_eq!(v[2], Variant::QualifiedName(Box::new(QualifiedName { ns: 1, name: "Setpoint".into() })));
    assert_eq!(v[3], Variant::LocalizedText(Box::new(LocalizedText::new("Setpoint"))));
    assert_eq!(v[4], Variant::NodeId(Box::new(NodeId::ns0(11))), "DataType Double");
    assert_eq!(v[5], Variant::Int32(-1), "ValueRank scalar");
    assert_eq!(v[6], Variant::Byte(3), "AccessLevel CurrentRead | CurrentWrite");
    assert_eq!(v[7], Variant::Byte(3), "UserAccessLevel");
    assert_eq!(v[8], Variant::Boolean(false), "Historizing");
    assert_eq!(value(&mut c, demo("SerialNumber"), 17).value, Some(Variant::Byte(1)), "read-only");
    assert_eq!(value(&mut c, demo("Temperatures"), 15).value, Some(Variant::Int32(1)), "ValueRank array");
}

#[test]
fn attributes_of_an_object() {
    let addr = start();
    let mut c = session(&addr);
    let dvs =
        c.read(&[(NodeId::ns0(85), 2), (NodeId::ns0(85), 3), (NodeId::ns0(85), 13), (NodeId::ns0(85), 14)]).unwrap();
    assert_eq!(dvs[0].value, Some(Variant::Int32(1)), "NodeClass Object");
    assert_eq!(dvs[1].value, Some(Variant::QualifiedName(Box::new(QualifiedName { ns: 0, name: "Objects".into() }))));
    assert_eq!((dvs[2].value.clone(), dvs[2].status), (None, Some(BAD_ATTRIBUTE_ID_INVALID)), "no Value");
    assert_eq!(dvs[3].status, Some(BAD_ATTRIBUTE_ID_INVALID), "no DataType");
}

#[test]
fn errors_are_per_item() {
    let addr = start();
    let mut c = session(&addr);
    let dvs = c.read(&[(NodeId::Numeric(1, 404), 13), (demo("Setpoint"), 999), (demo("Setpoint"), 13)]).unwrap();
    assert_eq!(dvs[0].status, Some(BAD_NODE_ID_UNKNOWN));
    assert_eq!(dvs[0].value, None);
    assert_eq!(dvs[1].status, Some(BAD_ATTRIBUTE_ID_INVALID));
    assert_eq!(dvs[2].value, Some(Variant::Double(20.0)), "the others are still read");
}

#[test]
fn server_status() {
    let addr = start();
    let mut c = session(&addr);
    let state = value(&mut c, NodeId::ns0(2259), 13);
    assert_eq!(state.value, Some(Variant::Int32(0)), "Running");
    let Some(Variant::DateTime(t1)) = value(&mut c, NodeId::ns0(2258), 13).value else { panic!() };
    std::thread::sleep(std::time::Duration::from_millis(20));
    let Some(Variant::DateTime(t2)) = value(&mut c, NodeId::ns0(2258), 13).value else { panic!() };
    assert!(t2 > t1, "CurrentTime is the time of the read");
    let Some(Variant::DateTime(start)) = value(&mut c, NodeId::ns0(2257), 13).value else { panic!() };
    assert!(start <= t1);
    // ServerStatus itself: a ServerStatusDataType structure.
    let Some(Variant::ExtensionObject(e)) = value(&mut c, NodeId::ns0(2256), 13).value else { panic!() };
    assert_eq!(e.type_id, NodeId::ns0(864));
    let mut r = Reader::new(&e.body);
    assert_eq!(r.i64().unwrap(), start);
    assert!(r.i64().unwrap() >= t2);
    assert_eq!(r.i32().unwrap(), 0);
}

/// Read with a chosen TimestampsToReturn: the service result, and the
/// DataValue if the service succeeded.
fn read_ttr(c: &mut Client, ttr: u32, items: &[(NodeId, u32)]) -> (u32, Vec<DataValue>) {
    let (ty, body) = c
        .call(631, |w| {
            w.f64(0.0);
            w.u32(ttr);
            w.i32(items.len() as i32);
            for (id, a) in items {
                w.node_id(id);
                w.u32(*a);
                w.str(None);
                w.u16(0);
                w.str(None);
            }
        })
        .unwrap();
    if ty != 634 {
        return (service_result(body), Vec::new());
    }
    let mut r = Reader::new(body);
    skip_response_header(&mut r).unwrap();
    (0, r.array(1, |r| r.data_value()).unwrap())
}

#[test]
fn timestamps_to_return() {
    let addr = start();
    let mut c = session(&addr);
    let item = [(demo("Setpoint"), 13)];
    let stamps = |dv: &DataValue| (dv.source_timestamp.is_some(), dv.server_timestamp.is_some());
    assert_eq!(stamps(&read_ttr(&mut c, 0, &item).1[0]), (true, false), "Source");
    assert_eq!(stamps(&read_ttr(&mut c, 1, &item).1[0]), (false, true), "Server");
    assert_eq!(stamps(&read_ttr(&mut c, 2, &item).1[0]), (true, true), "Both");
    assert_eq!(stamps(&read_ttr(&mut c, 3, &item).1[0]), (false, false), "Neither");
    assert_eq!(read_ttr(&mut c, 4, &item).0, BAD_TIMESTAMPS_TO_RETURN_INVALID);
    assert_eq!(read_ttr(&mut c, 2, &[]).0, BAD_NOTHING_TO_DO);
    // Attributes other than Value carry no timestamps.
    assert_eq!(stamps(&read_ttr(&mut c, 2, &[(demo("Setpoint"), 3)]).1[0]), (false, false));
}
