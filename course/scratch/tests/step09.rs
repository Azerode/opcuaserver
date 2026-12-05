//! Step 9: the Write service.

use fastua::client::{service_result, Client};
use fastua::types::{NodeId, Variant, VariantArray};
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
    c.create_session("write").unwrap();
    c
}

fn demo(name: &str) -> NodeId {
    NodeId::String(1, format!("Demo.{name}").into())
}

fn doubles(v: &[f64]) -> Variant {
    Variant::Array(Box::new(VariantArray {
        type_id: 11,
        items: v.iter().map(|x| Variant::Double(*x)).collect(),
        dims: None,
    }))
}

const GOOD: u32 = 0;
const BAD_NODE_ID_UNKNOWN: u32 = 0x8034_0000;
const BAD_NOT_WRITABLE: u32 = 0x803B_0000;
const BAD_TYPE_MISMATCH: u32 = 0x8074_0000;
const BAD_WRITE_NOT_SUPPORTED: u32 = 0x8073_0000;
const BAD_NOTHING_TO_DO: u32 = 0x800F_0000;

#[test]
fn write_then_read() {
    let addr = start();
    let mut c = session(&addr);
    let before = c.read(&[(demo("Setpoint"), 13)]).unwrap().remove(0);
    let results = c
        .write(&[
            (demo("Setpoint"), Variant::Double(42.5)),
            (demo("Count"), Variant::Int32(-3)),
            (demo("Message"), Variant::string("bonjour")),
            (demo("Temperatures"), doubles(&[1.0, 2.0])),
        ])
        .unwrap();
    assert_eq!(results, vec![GOOD; 4]);
    let dvs = c
        .read(&[(demo("Setpoint"), 13), (demo("Count"), 13), (demo("Message"), 13), (demo("Temperatures"), 13)])
        .unwrap();
    assert_eq!(dvs[0].value, Some(Variant::Double(42.5)));
    assert_eq!(dvs[1].value, Some(Variant::Int32(-3)));
    assert_eq!(dvs[2].value, Some(Variant::string("bonjour")));
    assert_eq!(dvs[3].value, Some(doubles(&[1.0, 2.0])));
    assert!(dvs[0].source_timestamp > before.source_timestamp, "a write sets the source timestamp");
}

#[test]
fn other_connections_see_the_write() {
    let addr = start();
    let mut a = session(&addr);
    let mut b = session(&addr);
    assert_eq!(a.write(&[(demo("Count"), Variant::Int32(99))]).unwrap(), vec![GOOD]);
    assert_eq!(b.read(&[(demo("Count"), 13)]).unwrap()[0].value, Some(Variant::Int32(99)));
}

#[test]
fn errors_are_per_item() {
    let addr = start();
    let mut c = session(&addr);
    let results = c
        .write(&[
            (demo("Setpoint"), Variant::Int32(1)),        // Int32 into a Double
            (demo("SerialNumber"), Variant::string("x")), // read-only
            (NodeId::Numeric(1, 404), Variant::Int32(1)), // unknown
            (NodeId::ns0(85), Variant::Int32(1)),         // an object has no value
            (demo("Temperatures"), Variant::Double(1.0)), // scalar into an array
            (demo("Setpoint"), doubles(&[1.0])),          // array into a scalar
            (demo("Count"), Variant::Int32(5)),           // fine
        ])
        .unwrap();
    assert_eq!(
        results,
        vec![
            BAD_TYPE_MISMATCH,
            BAD_NOT_WRITABLE,
            BAD_NODE_ID_UNKNOWN,
            BAD_NOT_WRITABLE,
            BAD_TYPE_MISMATCH,
            BAD_TYPE_MISMATCH,
            GOOD
        ]
    );
    let dvs = c.read(&[(demo("Setpoint"), 13), (demo("SerialNumber"), 13), (demo("Count"), 13)]).unwrap();
    assert_eq!(dvs[0].value, Some(Variant::Double(20.0)), "unchanged");
    assert_eq!(dvs[1].value, Some(Variant::string("MINI-0001")), "unchanged");
    assert_eq!(dvs[2].value, Some(Variant::Int32(5)));
}

#[test]
fn index_ranges_are_not_supported() {
    let addr = start();
    let mut c = session(&addr);
    let r = c.write_ranges(&[(demo("Temperatures"), Some("1"), doubles(&[5.0]))]).unwrap();
    assert_eq!(r, vec![BAD_WRITE_NOT_SUPPORTED]);
}

#[test]
fn other_attributes_are_not_writable() {
    let addr = start();
    let mut c = session(&addr);
    let (ty, body) = c
        .call(673, |w| {
            w.i32(1);
            w.node_id(&demo("Setpoint"));
            w.u32(4); // DisplayName
            w.str(None);
            w.data_value(&fastua::types::DataValue::value(Variant::string("x")));
        })
        .unwrap();
    assert_eq!(ty, 676);
    let mut r = fastua::codec::Reader::new(body);
    fastua::client::skip_response_header(&mut r).unwrap();
    assert_eq!(r.array(4, |r| r.u32()).unwrap(), vec![BAD_NOT_WRITABLE]);
    let (ty, body) = c.call(673, |w| w.i32(0)).unwrap();
    assert_eq!((ty, service_result(body)), (397, BAD_NOTHING_TO_DO));
}
