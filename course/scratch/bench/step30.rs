//! Benchmark of step 30: events, in process. Raising an event when nobody
//! subscribes, raising one for one and for ten event items, and the work of
//! an event item per event: pulling it from the bus, evaluating a where
//! clause, copying the selected fields, encoding the EventFieldList. For
//! your crate (`miniua`) and for fastua. `cargo course scratch bench 30`.

mod common;

use common::{best_of, black_box, ns_per_op, report, Row};

/// SystemEventType, the Server object.
const SYSTEM: u32 = 2130;
const SERVER: u32 = 2253;

/// An EventFilter selecting four fields, where Severity >= 500 AND
/// OfType(SystemEventType), as the client encodes it.
fn filter_bytes() -> Vec<u8> {
    use fastua::client::{FilterOperand as O, MonitorSpec};
    use fastua::types::{NodeId, Variant};
    let mut spec = MonitorSpec::events(NodeId::ns0(SERVER), 1, &["EventId", "Severity", "Message", "SourceName"]);
    spec.event_where = vec![
        (10, vec![O::Element(1), O::Element(2)]),
        (4, vec![O::Field("Severity".into()), O::Literal(Variant::UInt16(500))]),
        (14, vec![O::Literal(Variant::NodeId(Box::new(NodeId::ns0(SYSTEM))))]),
    ];
    spec.read_event_details(0, 0, 0)[20..].to_vec()
}

macro_rules! measure {
    ($ua:ident, $filter:expr) => {{
        use $ua::codec::Writer;
        use $ua::events::{parse_filter, Event, EventBus, EventItem};
        use $ua::types::NodeId;
        let server = || NodeId::ns0(SERVER);
        let event = |severity: u16| Event::new(SYSTEM, server(), "Server", "configuration rejected", severity);
        let item = |bus: &std::sync::Arc<EventBus>, queue: usize| {
            let f = parse_filter($filter).unwrap().0;
            EventItem::new(1, 1, 2, server(), f, queue, true, bus.clone())
        };
        let bus = std::sync::Arc::new(EventBus::default());
        // Nobody listens: the event is not even built (`active()` first).
        let idle = ns_per_op(1_000_000, || {
            if bus.active() {
                bus.emit(event(700));
            }
        });
        // Built and kept in the ring for one, then ten, items that pull it.
        let mut one = item(&bus, 64);
        let emit_one = ns_per_op(100_000, || {
            bus.emit(black_box(event(700)));
            one.poll();
            one.clear();
        });
        let mut ten: Vec<_> = (0..9).map(|_| item(&bus, 64)).collect();
        let emit_ten = ns_per_op(20_000, || {
            bus.emit(black_box(event(700)));
            one.poll();
            one.clear();
            for it in &mut ten {
                it.poll();
                it.clear();
            }
        });
        drop(ten);
        // Per event and item: 1 000 events emitted, then pulled by the item
        // (where clause + selected fields), then encoded.
        let events: Vec<Event> = (0..1000).map(|i| if i % 2 == 0 { event(700) } else { event(100) }).collect();
        let mut out = Vec::with_capacity(1 << 20);
        let mut poll = f64::MAX;
        let mut write = f64::MAX;
        let mut it = item(&bus, 1000);
        for _ in 0..20 {
            for e in &events {
                bus.emit(Event { type_id: e.type_id, fields: e.fields.clone(), target: None });
            }
            let t = std::time::Instant::now();
            it.poll();
            poll = poll.min(t.elapsed().as_nanos() as f64 / 1000.0);
            out.clear();
            let t = std::time::Instant::now();
            let n = it.write(&mut Writer::new(&mut out), u32::MAX, usize::MAX);
            write = write.min(t.elapsed().as_nanos() as f64 / n as f64);
        }
        drop(one);
        [idle, emit_one, emit_ten, poll, write]
    }};
}

fn main() {
    let f = filter_bytes();
    let (yours, fastua) = (measure!(miniua, &f), measure!(fastua, &f));
    let (yours, fastua) = (best_of(yours, measure!(miniua, &f)), best_of(fastua, measure!(fastua, &f)));
    let what = [
        ("Raise an event, nobody subscribes", "ns"),
        ("Raise an event, 1 event item", "ns"),
        ("Raise an event, 10 event items", "ns"),
        ("Pull + where clause, per event", "ns"),
        ("Encode an EventFieldList, per event", "ns"),
    ];
    let rows: Vec<Row> = what
        .iter()
        .zip(yours.iter().zip(fastua))
        .map(|(&(what, unit), (&yours, fastua))| Row { what, unit, yours, fastua })
        .collect();
    report("Step 30: events, in process", &rows);
}
