//! Step 10: subscriptions. CreateSubscription, CreateMonitoredItems,
//! Publish (data changes and keep-alives), acknowledgements, and deletion.

use fastua::client::{service_result, Client, MonitorSpec, Publish};
use fastua::types::{NodeId, Variant};
use miniua::server::{Config, Server};
use std::net::TcpListener;
use std::time::{Duration, Instant};

fn start() -> String {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap().to_string();
    let server = Server::new(Config::new(&format!("opc.tcp://{addr}")));
    std::thread::spawn(move || server.serve(listener));
    addr
}

fn session(addr: &str) -> Client {
    let mut c = Client::connect(addr, &format!("opc.tcp://{addr}")).unwrap();
    c.create_session("subscriptions").unwrap();
    c
}

fn demo(name: &str) -> NodeId {
    NodeId::String(1, format!("Demo.{name}").into())
}

/// Publishes until a message with data arrives (keep-alives are skipped).
fn next_data(c: &mut Client, acks: &[(u32, u32)]) -> Publish {
    for _ in 0..20 {
        let p = c.publish(acks).unwrap();
        assert_eq!(p.fault, 0, "Publish failed: 0x{:08X}", p.fault);
        if !p.message.is_keep_alive() {
            return p;
        }
    }
    panic!("no data change notification");
}

const GOOD: u32 = 0;
const BAD_NODE_ID_UNKNOWN: u32 = 0x8034_0000;
const BAD_ATTRIBUTE_ID_INVALID: u32 = 0x8035_0000;
const BAD_SUBSCRIPTION_ID_INVALID: u32 = 0x8028_0000;
const BAD_NO_SUBSCRIPTION: u32 = 0x8079_0000;
const BAD_SEQUENCE_NUMBER_UNKNOWN: u32 = 0x807A_0000;

#[test]
fn revised_parameters() {
    let addr = start();
    let mut c = session(&addr);
    let (id, interval, lifetime, keep_alive) = c.create_subscription(100.0, 30, 5).unwrap();
    assert_ne!(id, 0);
    assert_eq!((interval, lifetime, keep_alive), (100.0, 30, 5));
    let (id2, interval, lifetime, keep_alive) = c.create_subscription(1.0, 2, 0).unwrap();
    assert_ne!(id, id2);
    assert_eq!(interval, 50.0, "the fastest interval we grant");
    assert_eq!(keep_alive, 10, "0 means: the server chooses");
    assert!(lifetime >= 3 * keep_alive, "lifetime is at least 3 keep-alives");
}

#[test]
fn initial_value_then_changes() {
    let addr = start();
    let mut c = session(&addr);
    let (sub, ..) = c.create_subscription(50.0, 100, 10).unwrap();
    let items =
        c.monitor(sub, &[MonitorSpec::value(demo("Setpoint"), 7), MonitorSpec::value(demo("Count"), 8)]).unwrap();
    assert_eq!(items.len(), 2);
    assert_eq!(items[0].0, GOOD);
    assert_ne!(items[0].1, items[1].1, "distinct item ids");

    // First: the current value of every item.
    let p = next_data(&mut c, &[]);
    assert_eq!(p.subscription, sub);
    let mut data = p.message.data.clone();
    data.sort_by_key(|d| d.0);
    assert_eq!(data[0].0, 7);
    assert_eq!(data[0].1.value, Some(Variant::Double(20.0)));
    assert_eq!(data[1].0, 8);
    assert_eq!(data[1].1.value, Some(Variant::Int32(0)));
    assert!(p.available.contains(&p.message.seq), "kept until acknowledged");

    // Then only what changes.
    c.write(&[(demo("Setpoint"), Variant::Double(7.5))]).unwrap();
    let q = next_data(&mut c, &[(sub, p.message.seq)]);
    assert_eq!(q.ack_results, vec![GOOD]);
    assert_eq!(q.message.data.len(), 1);
    assert_eq!(q.message.data[0].0, 7);
    assert_eq!(q.message.data[0].1.value, Some(Variant::Double(7.5)));
    assert_eq!(q.message.seq, p.message.seq + 1);
    assert!(!q.available.contains(&p.message.seq), "acknowledged");
}

#[test]
fn keep_alive_when_nothing_changes() {
    let addr = start();
    let mut c = session(&addr);
    let (sub, ..) = c.create_subscription(50.0, 100, 3).unwrap();
    c.monitor(sub, &[MonitorSpec::value(demo("Message"), 1)]).unwrap();
    let first = next_data(&mut c, &[]);
    let t = Instant::now();
    let p = c.publish(&[(sub, first.message.seq)]).unwrap();
    let waited = t.elapsed();
    assert!(p.message.is_keep_alive(), "{p:?}");
    assert_eq!(p.subscription, sub);
    assert_eq!(p.message.seq, first.message.seq + 1, "a keep-alive carries the next sequence number");
    assert!(waited >= Duration::from_millis(100), "about 3 cycles of 50 ms, got {waited:?}");
    assert!(waited < Duration::from_secs(2), "{waited:?}");
}

#[test]
fn first_message_of_an_empty_subscription_is_a_keep_alive() {
    let addr = start();
    let mut c = session(&addr);
    let (sub, ..) = c.create_subscription(50.0, 100, 50).unwrap();
    let t = Instant::now();
    let p = c.publish(&[]).unwrap();
    assert_eq!(p.subscription, sub);
    assert!(p.message.is_keep_alive());
    assert!(t.elapsed() < Duration::from_secs(1), "sent at the end of the first cycle");
}

#[test]
fn acknowledgement_results() {
    let addr = start();
    let mut c = session(&addr);
    let (sub, ..) = c.create_subscription(50.0, 100, 10).unwrap();
    c.monitor(sub, &[MonitorSpec::value(demo("Count"), 1)]).unwrap();
    let p = next_data(&mut c, &[]);
    c.write(&[(demo("Count"), Variant::Int32(1))]).unwrap();
    let q = next_data(&mut c, &[(sub, p.message.seq), (sub, 999), (sub + 1000, 1)]);
    assert_eq!(q.ack_results, vec![GOOD, BAD_SEQUENCE_NUMBER_UNKNOWN, BAD_SUBSCRIPTION_ID_INVALID]);
}

#[test]
fn item_errors() {
    let addr = start();
    let mut c = session(&addr);
    let (sub, ..) = c.create_subscription(100.0, 100, 10).unwrap();
    let r = c
        .monitor(sub, &[MonitorSpec::value(NodeId::Numeric(1, 404), 1), MonitorSpec::value(NodeId::ns0(85), 2)])
        .unwrap();
    assert_eq!(r[0].0, BAD_NODE_ID_UNKNOWN);
    assert_eq!(r[1].0, BAD_ATTRIBUTE_ID_INVALID, "an object has no Value");
    let err = c.monitor(sub + 1000, &[MonitorSpec::value(demo("Count"), 1)]).unwrap_err();
    assert!(err.to_string().contains("80280000"), "{err}");
}

#[test]
fn publish_without_subscription() {
    let addr = start();
    let mut c = session(&addr);
    let p = c.publish(&[]).unwrap();
    assert_eq!(p.fault, BAD_NO_SUBSCRIPTION);
}

#[test]
fn delete_subscriptions() {
    let addr = start();
    let mut c = session(&addr);
    let (sub, ..) = c.create_subscription(100.0, 100, 10).unwrap();
    let delete = |c: &mut Client| {
        let (ty, body) = c
            .call(847, |w| {
                w.i32(1);
                w.u32(sub);
            })
            .unwrap();
        assert_eq!(ty, 850, "0x{:08X}", service_result(body));
        let mut r = fastua::codec::Reader::new(body);
        fastua::client::skip_response_header(&mut r).unwrap();
        r.array(4, |r| r.u32()).unwrap()
    };
    assert_eq!(delete(&mut c), vec![GOOD]);
    assert_eq!(delete(&mut c), vec![BAD_SUBSCRIPTION_ID_INVALID]);
    assert_eq!(c.publish(&[]).unwrap().fault, BAD_NO_SUBSCRIPTION);
}

#[test]
fn parked_publish_does_not_block_other_requests() {
    let addr = start();
    let mut c = session(&addr);
    let (sub, ..) = c.create_subscription(1000.0, 1000, 1000).unwrap();
    c.monitor(sub, &[MonitorSpec::value(demo("Count"), 1)]).unwrap();
    next_data(&mut c, &[]);
    // Parked until something changes...
    c.send_publish(&[]).unwrap();
    // ...meanwhile the connection still serves other requests.
    c.write(&[(demo("Count"), Variant::Int32(42))]).unwrap();
    let p = c.receive_publish().unwrap();
    assert_eq!(p.message.data[0].1.value, Some(Variant::Int32(42)));
}

#[test]
fn values_from_other_connections() {
    let addr = start();
    let mut c = session(&addr);
    let mut other = session(&addr);
    let (sub, ..) = c.create_subscription(50.0, 100, 10).unwrap();
    c.monitor(sub, &[MonitorSpec::value(demo("Message"), 3)]).unwrap();
    let p = next_data(&mut c, &[]);
    other.write(&[(demo("Message"), Variant::string("from elsewhere"))]).unwrap();
    let q = next_data(&mut c, &[(sub, p.message.seq)]);
    assert_eq!(q.message.data[0].1.value, Some(Variant::string("from elsewhere")));
}
