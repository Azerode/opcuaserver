//! Step 30: events. EventFilters (select and where clauses) in process, the
//! event bus and event monitored items with their overflow rules, then over
//! the network: session and write audit events, server events raised by the
//! configuration store, and event items created, modified, disabled and
//! refused through the MonitoredItem services.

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

use fastua::client::{service_result, skip_response_header, Client, FilterOperand, MonitorSpec};
use fastua::codec::Reader;
use fastua::types::*;
use miniua::events::types::*;
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

// ------------------------------------------------------------ in process

/// Operators of a where clause (Part 4 §7.7.3).
const EQUALS: u32 = 0;
const IS_NULL: u32 = 1;
const GREATER_THAN_OR_EQUAL: u32 = 4;
const LIKE: u32 = 6;
const NOT: u32 = 7;
const BETWEEN: u32 = 8;
const IN_LIST: u32 = 9;
const AND: u32 = 10;
const OR: u32 = 11;
const OF_TYPE: u32 = 14;
const RELATED_TO: u32 = 15;
const BITWISE_AND: u32 = 16;

fn lit(v: Variant) -> FilterOperand {
    FilterOperand::Literal(v)
}

fn fld(name: &str) -> FilterOperand {
    FilterOperand::Field(name.into())
}

fn of_type(t: u32) -> FilterOperand {
    lit(Variant::NodeId(Box::new(NodeId::ns0(t))))
}

/// The encoded EventFilter of an event item that selects `select` with the
/// where clause `where_`: the bytes the server receives.
fn filter_bytes(select: &[&str], where_: Vec<(u32, Vec<FilterOperand>)>) -> Vec<u8> {
    let mut spec = MonitorSpec::events(NodeId::ns0(2253), 1, select);
    spec.event_where = where_;
    // ReadEventDetails = numValuesPerNode (4) + start (8) + end (8) + filter.
    spec.read_event_details(0, 0, 0)[20..].to_vec()
}

fn filter(select: &[&str], where_: Vec<(u32, Vec<FilterOperand>)>) -> miniua::events::EventFilter {
    let (f, r) = miniua::events::parse_filter(&filter_bytes(select, where_)).unwrap();
    assert!(r.is_good(), "{:?} {:?}", r.select, r.elements);
    f
}

fn ev(type_id: u32, source_name: &str, message: &str, severity: u16) -> miniua::events::Event {
    miniua::events::Event::new(type_id, miniua::types::NodeId::ns0(2253), source_name, message, severity)
}

/// The selected fields of `e`, through the encoding a HistoryRead uses.
fn fields(f: &miniua::events::EventFilter, e: &miniua::events::Event) -> Vec<miniua::types::Variant> {
    let mut buf = Vec::new();
    f.write_fields(e, &mut miniua::codec::Writer::new(&mut buf));
    miniua::codec::Reader::new(&buf).array(1, |r| r.variant()).unwrap()
}

#[test]
fn select_and_where_clauses() {
    use miniua::types::{LocalizedText, Variant as V};
    // Select: BaseEventType fields, a field of a subtype, an unknown field.
    let f = filter(&["Severity", "Message", "SessionId", "Nope", "SourceName"], vec![]);
    assert_eq!(f.select_len(), 5);
    let model = ev(BASE_MODEL_CHANGE_EVENT_TYPE, "Server", "reloaded", 300);
    let got = fields(&f, &model);
    assert_eq!(got[0], V::UInt16(300));
    assert_eq!(got[1], V::LocalizedText(Box::new(LocalizedText::new("reloaded"))));
    // SessionId belongs to AuditSessionEventType: null for a model change.
    assert_eq!(got[2], V::Empty);
    assert_eq!(got[3], V::Empty);
    assert_eq!(got[4], V::string("Server"));
    let session = miniua::types::NodeId::Numeric(1, 42);
    let audit = ev(AUDIT_CREATE_SESSION_EVENT_TYPE, "Session/CreateSession", "x", 100)
        .with(SESSION_ID, V::NodeId(Box::new(session.clone())));
    assert_eq!(fields(&f, &audit)[2], V::NodeId(Box::new(session)));
    assert!(miniua::events::is_subtype(AUDIT_CREATE_SESSION_EVENT_TYPE, AUDIT_EVENT_TYPE));
    assert!(miniua::events::is_subtype(AUDIT_WRITE_UPDATE_EVENT_TYPE, BASE_EVENT_TYPE));
    assert!(!miniua::events::is_subtype(SYSTEM_EVENT_TYPE, AUDIT_EVENT_TYPE));

    // No where clause: every event.
    assert!(f.matches(&model));
    // Severity >= 500 AND OfType(SystemEventType).
    let f = filter(
        &["Severity"],
        vec![
            (AND, vec![FilterOperand::Element(1), FilterOperand::Element(2)]),
            (GREATER_THAN_OR_EQUAL, vec![fld("Severity"), lit(Variant::Int32(500))]),
            (OF_TYPE, vec![of_type(SYSTEM_EVENT_TYPE)]),
        ],
    );
    assert!(f.matches(&ev(SYSTEM_EVENT_TYPE, "Server", "rejected", 700)));
    assert!(!f.matches(&ev(SYSTEM_EVENT_TYPE, "Server", "ok", 100)));
    assert!(!f.matches(&ev(BASE_MODEL_CHANGE_EVENT_TYPE, "Server", "reloaded", 900)));
    // OfType includes subtypes.
    let f = filter(&["Severity"], vec![(OF_TYPE, vec![of_type(AUDIT_SESSION_EVENT_TYPE)])]);
    assert!(f.matches(&audit));
    assert!(!f.matches(&model));
    // LIKE with %, _ and a character set, on a String and a LocalizedText.
    let f = filter(&["Severity"], vec![(LIKE, vec![fld("SourceName"), lit(Variant::string("Session/%"))])]);
    assert!(f.matches(&audit));
    assert!(!f.matches(&model));
    let f = filter(&["Severity"], vec![(LIKE, vec![fld("Message"), lit(Variant::string("re[a-z]oade_"))])]);
    assert!(f.matches(&model));
    let f = filter(&["Severity"], vec![(LIKE, vec![fld("Message"), lit(Variant::string("[^r]%"))])]);
    assert!(!f.matches(&model));
    // InList and Between widen numbers: UInt16 against UInt32 and Double.
    let f = filter(
        &["Severity"],
        vec![(IN_LIST, vec![fld("Severity"), lit(Variant::UInt32(100)), lit(Variant::Double(300.0))])],
    );
    assert!(f.matches(&model));
    assert!(!f.matches(&ev(SYSTEM_EVENT_TYPE, "Server", "x", 200)));
    let f = filter(
        &["Severity"],
        vec![(BETWEEN, vec![fld("Severity"), lit(Variant::Int32(200)), lit(Variant::Int64(300))])],
    );
    assert!(f.matches(&model));
    assert!(!f.matches(&ev(SYSTEM_EVENT_TYPE, "Server", "x", 301)));
    // Three-valued logic: a null operand makes a comparison null, NOT null
    // is null, null OR true is true.
    let f = filter(
        &["Severity"],
        vec![(NOT, vec![FilterOperand::Element(1)]), (EQUALS, vec![fld("SessionId"), lit(Variant::Int32(1))])],
    );
    assert!(!f.matches(&model));
    let f = filter(
        &["Severity"],
        vec![
            (OR, vec![FilterOperand::Element(1), FilterOperand::Element(2)]),
            (EQUALS, vec![fld("SessionId"), lit(Variant::Int32(1))]),
            (EQUALS, vec![fld("Severity"), lit(Variant::UInt16(300))]),
        ],
    );
    assert!(f.matches(&model));
    let f = filter(&["Severity"], vec![(IS_NULL, vec![fld("SessionId")])]);
    assert!(f.matches(&model));
    assert!(!f.matches(&audit));
    // BitwiseAnd gives an integer, compared to a literal.
    let f = filter(
        &["Severity"],
        vec![
            (EQUALS, vec![FilterOperand::Element(1), lit(Variant::Int64(4))]),
            (BITWISE_AND, vec![fld("Severity"), lit(Variant::UInt16(0x0F))]),
        ],
    );
    assert!(f.matches(&ev(SYSTEM_EVENT_TYPE, "Server", "x", 0x34)));
    assert!(!f.matches(&ev(SYSTEM_EVENT_TYPE, "Server", "x", 0x35)));
}

#[test]
fn invalid_filters() {
    use miniua::types::status::*;
    let parse = |select: &[&str], where_| miniua::events::parse_filter(&filter_bytes(select, where_)).unwrap().1;
    // An unknown field is valid (null values); a type that is not an event
    // type is not; a field of a subtype is valid.
    let r = parse(&["Nope", "58:Severity", "2071:RevisedSessionTimeout"], vec![]);
    assert_eq!(r.select, vec![GOOD, BAD_TYPE_DEFINITION_INVALID, GOOD]);
    assert!(!r.is_good());
    // An empty select list leaves no select result.
    let r = parse(&[], vec![]);
    assert!(r.select.is_empty());
    let r = parse(
        &["Severity"],
        vec![
            (EQUALS, vec![fld("Severity")]),
            (RELATED_TO, vec![lit(Variant::Int32(1)), lit(Variant::Int32(1))]),
            (99, vec![]),
            // Elements may only point forward: no cycle.
            (NOT, vec![FilterOperand::Element(0)]),
            (OF_TYPE, vec![lit(Variant::Int32(2041))]),
            (NOT, vec![FilterOperand::Element(9)]),
        ],
    );
    let codes: Vec<u32> = r.elements.iter().map(|e| e.0).collect();
    assert_eq!(
        codes,
        vec![
            BAD_FILTER_OPERAND_COUNT_MISMATCH,
            BAD_FILTER_OPERATOR_UNSUPPORTED,
            BAD_FILTER_OPERATOR_INVALID,
            BAD_FILTER_OPERAND_INVALID,
            BAD_FILTER_OPERAND_INVALID,
            BAD_FILTER_OPERAND_INVALID
        ]
    );
    // Per operand results: the backward reference is the bad one.
    assert_eq!(r.elements[3].1, vec![BAD_FILTER_OPERAND_INVALID]);
    assert_eq!(r.elements[0].1, vec![GOOD]);
    // The EventFilterResult on the wire.
    let mut buf = Vec::new();
    r.write(&mut miniua::codec::Writer::new(&mut buf));
    let mut rd = Reader::new(&buf);
    let (type_id, _, body) = rd.extension_object_raw().unwrap();
    assert_eq!(type_id, NodeId::ns0(miniua::events::EVENT_FILTER_RESULT_ENCODING));
    let mut b = Reader::new(body);
    assert_eq!(b.array(4, |r| r.u32()).unwrap(), vec![GOOD]);
    assert_eq!(b.i32().unwrap(), 0); // selectClauseDiagnosticInfos
    assert_eq!(b.i32().unwrap(), 6);
    // Not decodable at all.
    assert!(miniua::events::parse_filter(&[1, 0, 0, 0, 7]).is_err());
}

/// The event field lists an item writes: (client handle, fields).
fn drain(item: &mut miniua::events::EventItem) -> Vec<(u32, Vec<miniua::types::Variant>)> {
    let mut buf = Vec::new();
    let n = item.write(&mut miniua::codec::Writer::new(&mut buf), 1000, 1 << 20);
    let mut r = miniua::codec::Reader::new(&buf);
    (0..n).map(|_| (r.u32().unwrap(), r.array(1, |r| r.variant()).unwrap())).collect()
}

fn severities(list: &[(u32, Vec<miniua::types::Variant>)]) -> Vec<miniua::types::Variant> {
    list.iter().map(|e| e.1[0].clone()).collect()
}

#[test]
fn bus_and_event_items() {
    use miniua::events::{EventBus, EventItem};
    use miniua::subscription::{MODE_DISABLED, MODE_REPORTING};
    use miniua::types::Variant as V;
    let server = || miniua::types::NodeId::ns0(2253);
    let sev = |s: u16| ev(SYSTEM_EVENT_TYPE, "Server", "x", s);
    let bus = Arc::new(EventBus::default());
    // Nobody listens: emitting is free and nothing is kept.
    assert!(!bus.active());
    bus.emit(sev(1));
    assert_eq!(bus.head(), 0);

    let select = || filter(&["Severity", "EventType"], vec![]);
    // Discard oldest, queue of 3: the overflow event takes the oldest place.
    let mut oldest = EventItem::new(1, 7, MODE_REPORTING, server(), select(), 3, true, bus.clone());
    // Discard newest: the overflow event replaces the newest.
    let mut newest = EventItem::new(2, 8, MODE_REPORTING, server(), select(), 3, false, bus.clone());
    let mut disabled = EventItem::new(3, 9, MODE_DISABLED, server(), select(), 3, true, bus.clone());
    assert!(bus.active());
    assert!(!oldest.poll(), "no event yet");
    for s in 1..=5 {
        bus.emit(sev(s));
    }
    assert_eq!(bus.head(), 5);
    assert!(oldest.poll() && newest.poll());
    assert!(oldest.reportable());
    assert!(!disabled.poll());
    assert!(!disabled.reportable());
    let overflow = V::NodeId(Box::new(miniua::types::NodeId::ns0(EVENT_QUEUE_OVERFLOW_EVENT_TYPE)));
    let got = drain(&mut oldest);
    assert_eq!(got[0].0, 7);
    assert_eq!(got[0].1[1], overflow);
    assert_eq!(severities(&got), vec![V::UInt16(1), V::UInt16(4), V::UInt16(5)]);
    let got = drain(&mut newest);
    assert_eq!(severities(&got), vec![V::UInt16(1), V::UInt16(2), V::UInt16(1)]);
    assert_eq!(got[2].1[1], overflow);
    assert!(drain(&mut disabled).is_empty());
    // After a drain the queue is free again.
    bus.emit(sev(6));
    newest.poll();
    assert_eq!(severities(&drain(&mut newest)), vec![V::UInt16(6)]);

    // A where clause: only matching events are queued.
    let severe = filter(
        &["Severity", "EventType"],
        vec![(GREATER_THAN_OR_EQUAL, vec![fld("Severity"), lit(Variant::UInt16(500))])],
    );
    let mut late = EventItem::new(4, 10, MODE_REPORTING, server(), severe, 10, true, bus.clone());
    oldest.poll();
    drain(&mut oldest);
    // More events than the bus keeps (4096) while the item does not poll:
    // the item reports that it lost some with an overflow event.
    for _ in 0..5000 {
        bus.emit(sev(100));
    }
    bus.emit(sev(900));
    assert!(late.poll());
    let got = drain(&mut late);
    assert_eq!(got.len(), 2);
    assert_eq!(got[0].1[1], overflow);
    assert_eq!(got[1].1[0], V::UInt16(900));

    // Changing the queue size keeps the events the policy says.
    oldest.poll();
    oldest.resize(2, true);
    assert_eq!(oldest.queue_size, 2);
    assert_eq!(drain(&mut oldest).len(), 2);
    oldest.clear();
    assert!(!oldest.reportable());

    // Dropping the last item turns the bus off again.
    drop((oldest, newest, disabled, late));
    assert!(!bus.active());
    let head = bus.head();
    bus.emit(sev(1));
    assert_eq!(bus.head(), head);
}

// ------------------------------------------------------------ network

/// A server on the demo configuration, anonymous users may write. Returns
/// its address, its configuration store and its directory.
fn start(name: &str) -> (String, Arc<miniua::reload::Store>, PathBuf) {
    use miniua::server::{Server, ServerConfig};
    let dir = std::env::temp_dir().join(format!("miniua-step30-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("config")).unwrap();
    let demo = Path::new(crate_dir!()).join("config/demo.json");
    std::fs::copy(demo, dir.join("config/demo.json")).unwrap();
    let store = miniua::reload::Store::open(&dir.join("config"), Default::default()).unwrap();
    let pki = miniua::pki::Pki::open(&dir.join("pki"), "urn:test:step30", "localhost", true).unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap().to_string();
    let mut config = ServerConfig::all_endpoints(addr.clone(), format!("opc.tcp://{addr}"));
    config.anonymous = Some(miniua::users::Access::ReadWrite);
    let server = Server::new(store.clone(), config, pki, miniua::users::Users::default());
    std::thread::spawn(move || server.serve(listener));
    (addr, store, dir)
}

fn client(addr: &str, name: &str) -> Client {
    let mut c = Client::connect(addr, &format!("opc.tcp://{addr}")).unwrap();
    c.create_session(name).unwrap();
    c
}

const SERVER: NodeId = NodeId::Numeric(0, 2253);
const SPEED: NodeId = NodeId::Numeric(2, 1);

fn text(v: &Variant) -> String {
    match v {
        Variant::String(Some(s)) => s.to_string(),
        Variant::LocalizedText(t) => t.text.as_deref().unwrap_or("").to_string(),
        Variant::NodeId(n) => n.to_string(),
        other => format!("{other:?}"),
    }
}

/// Publishes until `n` events arrived for `handle` (or 5 s passed); returns
/// the events of every handle.
fn collect(c: &mut Client, handle: u32, n: usize) -> Vec<(u32, Vec<Variant>)> {
    let deadline = Instant::now() + Duration::from_secs(5);
    let mut out: Vec<(u32, Vec<Variant>)> = Vec::new();
    let mut acks = Vec::new();
    while out.iter().filter(|e| e.0 == handle).count() < n && Instant::now() < deadline {
        let p = c.publish(&acks).unwrap();
        assert_eq!(p.fault, 0);
        acks.clear();
        if !p.message.is_keep_alive() {
            acks.push((p.subscription, p.message.seq));
        }
        out.extend(p.message.events);
    }
    out
}

fn of(events: &[(u32, Vec<Variant>)], handle: u32) -> Vec<Vec<Variant>> {
    events.iter().filter(|e| e.0 == handle).map(|e| e.1.clone()).collect()
}

#[test]
fn session_audit_events() {
    let (addr, store, dir) = start("audit");
    let mut c = client(&addr, "watcher");
    // The Server object is an event notifier.
    assert_eq!(c.read(&[(SERVER, 12)]).unwrap()[0].value, Some(Variant::Byte(1)));
    let (sub, ..) = c.create_subscription(20.0, 300, 10).unwrap();
    let all = MonitorSpec::events(
        SERVER,
        1,
        &["EventType", "SourceName", "Severity", "Message", "SessionId", "ClientUserId", "Status"],
    );
    let mut created =
        MonitorSpec::events(SERVER, 2, &["SourceName", "RevisedSessionTimeout", "2071:ClientCertificateThumbprint"]);
    created.event_where =
        vec![(OF_TYPE, vec![lit(Variant::NodeId(Box::new(NodeId::ns0(AUDIT_CREATE_SESSION_EVENT_TYPE))))])];
    let mut severe = MonitorSpec::events(SERVER, 3, &["Message"]);
    severe.event_where = vec![(GREATER_THAN_OR_EQUAL, vec![fld("Severity"), lit(Variant::UInt16(500))])];
    let r = c.monitor(sub, &[all, created, severe]).unwrap();
    assert!(r.iter().all(|x| x.0 == status::GOOD), "{r:?}");
    // Queue size 0: the server's default.
    assert_eq!(r[0].3, 1000);

    let other = client(&addr, "worker");
    other.close().unwrap();
    store.raise(SYSTEM_EVENT_TYPE, "disk almost full", 700);

    let received = collect(&mut c, 1, 4);
    let events = of(&received, 1);
    let names: Vec<String> = events.iter().map(|e| text(&e[1])).collect();
    assert_eq!(names, vec!["Session/CreateSession", "Session/ActivateSession", "Session/CloseSession", "Server"]);
    assert_eq!(text(&events[0][0]), NodeId::ns0(AUDIT_CREATE_SESSION_EVENT_TYPE).to_string());
    assert_eq!(text(&events[1][0]), NodeId::ns0(AUDIT_ACTIVATE_SESSION_EVENT_TYPE).to_string());
    assert_eq!(text(&events[2][0]), NodeId::ns0(AUDIT_SESSION_EVENT_TYPE).to_string());
    assert!(text(&events[0][3]).contains("'worker'"), "{:?}", events[0][3]);
    // The same session in the three events.
    assert!(matches!(events[0][4], Variant::NodeId(_)));
    assert!(events.iter().take(3).all(|e| e[4] == events[0][4]));
    assert_eq!(events[1][5], Variant::string("anonymous"));
    assert_eq!(events[1][6], Variant::Boolean(true));
    assert_eq!(events[1][2], Variant::UInt16(100));
    // A server event has no SessionId nor Status: null.
    assert_eq!(text(&events[3][0]), NodeId::ns0(SYSTEM_EVENT_TYPE).to_string());
    assert_eq!(events[3][2], Variant::UInt16(700));
    assert_eq!(events[3][4], Variant::Empty);
    assert_eq!(events[3][6], Variant::Empty);

    let created = of(&received, 2);
    assert_eq!(created.len(), 1);
    assert_eq!(created[0][0], Variant::string("Session/CreateSession"));
    assert!(matches!(created[0][1], Variant::Double(t) if t > 0.0));
    // No client certificate on a None channel.
    assert_eq!(created[0][2], Variant::String(None));
    let severe = of(&received, 3);
    assert_eq!(severe.len(), 1);
    assert_eq!(text(&severe[0][0]), "disk almost full");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn server_events_survive_a_reload() {
    let (addr, store, dir) = start("reload");
    let mut c = client(&addr, "watcher");
    let (sub, ..) = c.create_subscription(20.0, 300, 10).unwrap();
    let spec = MonitorSpec::events(
        SERVER,
        1,
        &["EventType", "Message", "Severity", "EventId", "Time", "ReceiveTime", "SourceNode"],
    );
    assert_eq!(c.monitor(sub, &[spec]).unwrap()[0].0, status::GOOD);
    store.raise(SYSTEM_EVENT_TYPE, "before", 300);
    // A new snapshot of the address space: the bus (and the item's cursor)
    // must be the same.
    let text_cfg = std::fs::read_to_string(dir.join("config/demo.json")).unwrap();
    std::fs::write(dir.join("config/demo.json"), text_cfg.replace("\"Pieces\"", "\"Parts\"")).unwrap();
    assert_eq!(store.reload().unwrap(), 2);
    store.raise(BASE_MODEL_CHANGE_EVENT_TYPE, "reloaded", 100);
    std::fs::write(dir.join("config/demo.json"), "{ broken").unwrap();
    assert!(store.reload().is_err());
    store.raise(SYSTEM_EVENT_TYPE, "rejected", 700);
    let events = of(&collect(&mut c, 1, 3), 1);
    let messages: Vec<String> = events.iter().map(|e| text(&e[1])).collect();
    assert_eq!(messages, vec!["before", "reloaded", "rejected"]);
    assert_eq!(text(&events[1][0]), NodeId::ns0(BASE_MODEL_CHANGE_EVENT_TYPE).to_string());
    // EventIds are 16 bytes and unique.
    for e in &events {
        assert!(matches!(&e[3], Variant::ByteString(Some(b)) if b.len() == 16), "{:?}", e[3]);
    }
    assert_ne!(events[0][3], events[1][3]);
    assert!(matches!((&events[0][4], &events[0][5]), (Variant::DateTime(t), Variant::DateTime(r)) if t == r && *t > 0));
    assert_eq!(events[0][6], Variant::NodeId(Box::new(SERVER)));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn write_audit_events() {
    let (addr, _store, dir) = start("write");
    let mut c = client(&addr, "auditor");
    let (sub, ..) = c.create_subscription(20.0, 300, 10).unwrap();
    let mut writes = MonitorSpec::events(
        SERVER,
        1,
        &["SourceName", "AttributeId", "OldValue", "NewValue", "Status", "SourceNode", "Severity"],
    );
    writes.event_where = vec![(OF_TYPE, vec![of_type(AUDIT_UPDATE_EVENT_TYPE)])];
    assert_eq!(c.monitor(sub, &[writes]).unwrap()[0].0, status::GOOD);
    assert_eq!(c.write(&[(SPEED, Variant::Double(1.5))]).unwrap(), vec![status::GOOD]);
    assert_eq!(c.write(&[(SPEED, Variant::Double(2.5))]).unwrap(), vec![status::GOOD]);
    let serial = NodeId::String(2, "Demo.SerialNumber".into());
    assert_eq!(c.write(&[(serial, Variant::string("X"))]).unwrap(), vec![status::BAD_NOT_WRITABLE]);
    let events = of(&collect(&mut c, 1, 3), 1);
    assert_eq!(events.len(), 3, "{events:?}");
    assert_eq!(text(&events[0][0]), "Speed");
    assert_eq!(events[0][1], Variant::UInt32(13));
    assert_eq!(events[0][5], Variant::NodeId(Box::new(SPEED)));
    assert_eq!(events[1][2], Variant::Double(1.5)); // old value
    assert_eq!(events[1][3], Variant::Double(2.5)); // new value
    assert_eq!(events[1][4], Variant::Boolean(true));
    assert_eq!(events[1][6], Variant::UInt16(100));
    assert_eq!(text(&events[2][0]), "SerialNumber");
    assert_eq!(events[2][4], Variant::Boolean(false));
    assert_eq!(events[2][6], Variant::UInt16(500));
    let _ = std::fs::remove_dir_all(&dir);
}

/// ModifyMonitoredItems of one event item with a new filter and queue size:
/// (status, revised queue size).
fn modify(c: &mut Client, sub: u32, id: u32, handle: u32, filter: &[u8], queue: u32) -> (u32, u32) {
    let (ty, body) = c
        .call(ids::MODIFY_MONITORED_ITEMS_REQUEST, |w| {
            w.u32(sub);
            w.u32(2);
            w.i32(1);
            w.u32(id);
            w.u32(handle);
            w.f64(0.0);
            let at = w.begin_extension_object(ids::EVENT_FILTER_ENCODING);
            w.raw(filter);
            w.end_extension_object(at);
            w.u32(queue);
            w.bool(true);
        })
        .unwrap();
    assert_eq!(ty, ids::MODIFY_MONITORED_ITEMS_RESPONSE, "{:08X}", service_result(body));
    let mut r = Reader::new(body);
    skip_response_header(&mut r).unwrap();
    let mut v = r
        .array(1, |r| {
            let x = (r.u32()?, r.f64()?, r.u32()?);
            r.extension_object_raw()?;
            Ok((x.0, x.2))
        })
        .unwrap();
    v.pop().unwrap()
}

fn set_mode(c: &mut Client, sub: u32, mode: u32, id: u32) {
    let (ty, body) = c
        .call(ids::SET_MONITORING_MODE_REQUEST, |w| {
            w.u32(sub);
            w.u32(mode);
            w.i32(1);
            w.u32(id);
        })
        .unwrap();
    assert_eq!(ty, ids::SET_MONITORING_MODE_RESPONSE, "{:08X}", service_result(body));
}

#[test]
fn event_items_over_the_wire() {
    use fastua::types::status::*;
    let (addr, store, dir) = start("items");
    let mut c = client(&addr, "x");
    let (sub, ..) = c.create_subscription(20.0, 300, 10).unwrap();
    // Refused items: a variable, a folder that is not an event notifier, an
    // empty select list, an unsupported operator, an event filter on Value.
    let variable = MonitorSpec::events(SPEED, 1, &["Message"]);
    let folder = MonitorSpec::events(NodeId::ns0(85), 2, &["Message"]);
    let empty = MonitorSpec::events(SERVER, 3, &[]);
    let mut unsupported = MonitorSpec::events(SERVER, 4, &["Message"]);
    unsupported.event_where = vec![(RELATED_TO, vec![FilterOperand::Element(1), FilterOperand::Element(1)])];
    let mut on_value = MonitorSpec::events(SERVER, 5, &["Message"]);
    on_value.attribute = 13;
    let r = c.monitor(sub, &[variable, folder, empty, unsupported, on_value]).unwrap();
    let codes: Vec<u32> = r.iter().map(|x| x.0).collect();
    assert_eq!(
        codes,
        vec![
            BAD_ATTRIBUTE_ID_INVALID,
            BAD_FILTER_NOT_ALLOWED,
            BAD_EVENT_FILTER_INVALID,
            BAD_EVENT_FILTER_INVALID,
            BAD_FILTER_NOT_ALLOWED
        ]
    );

    // A queue of 1 is revised to 2 (room for the overflow event).
    let mut spec = MonitorSpec::events(SERVER, 6, &["Message"]);
    spec.queue_size = 1;
    let r = c.monitor(sub, &[spec]).unwrap();
    assert_eq!((r[0].0, r[0].3), (GOOD, 2));
    let id = r[0].1;
    for m in ["a", "b", "c"] {
        store.raise(SYSTEM_EVENT_TYPE, m, 100);
    }
    let got = of(&collect(&mut c, 6, 2), 6);
    assert_eq!(got.len(), 2);
    assert_eq!(text(&got[0][0]), "Event queue overflow");
    assert_eq!(text(&got[1][0]), "c");

    // Modify: another select list, a where clause and a bigger queue.
    let f = filter_bytes(
        &["Severity", "Message"],
        vec![(GREATER_THAN_OR_EQUAL, vec![fld("Severity"), lit(Variant::UInt16(500))])],
    );
    assert_eq!(modify(&mut c, sub, id, 60, &f, 5), (GOOD, 5));
    store.raise(SYSTEM_EVENT_TYPE, "minor", 100);
    store.raise(SYSTEM_EVENT_TYPE, "major", 800);
    let got = of(&collect(&mut c, 60, 1), 60);
    assert_eq!(got, vec![vec![Variant::UInt16(800), Variant::LocalizedText(Box::new(LocalizedText::new("major")))]]);
    // A modify with an invalid filter keeps the item as it was.
    let bad = filter_bytes(&[], vec![]);
    assert_eq!(modify(&mut c, sub, id, 60, &bad, 5).0, BAD_EVENT_FILTER_INVALID);

    // Disabled: events raised meanwhile are not queued.
    set_mode(&mut c, sub, 0, id);
    store.raise(SYSTEM_EVENT_TYPE, "while disabled", 900);
    std::thread::sleep(Duration::from_millis(100));
    set_mode(&mut c, sub, 2, id);
    store.raise(SYSTEM_EVENT_TYPE, "after", 900);
    let got = of(&collect(&mut c, 60, 1), 60);
    assert_eq!(got.len(), 1);
    assert_eq!(text(&got[0][1]), "after");
    let _ = std::fs::remove_dir_all(&dir);
}
