//! Step 27: the subscription engine, in process: revision rules, sampling
//! groups, filters and deadbands, queues and overflow, monitoring modes and
//! triggering, NotificationMessages (limits, priority, retransmission
//! queue), keep-alives, lifetimes, Publish requests and configuration
//! reloads. No network: the tests drive `SessionSubs` with a fake clock and
//! decode the Publish responses it writes.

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

use fastua::client::{parse_publish, Publish};
use fastua::types as ft;
use miniua::address_space::{AddressSpace, NodeKind, ServerInfo, ValueSource};
use miniua::codec::{Reader, Writer};
use miniua::reload::Store;
use miniua::server::Limits;
use miniua::subscription::*;
use miniua::types::{now_ticks, status, NodeId, Variant};
use miniua::value::ValueCell;
use std::path::{Path, PathBuf};
use std::sync::Arc;

const MS: u64 = 1_000_000;
/// The fake monotonic clock starts here (any value > 0 works).
const T0: u64 = 1_000 * MS;

fn speed() -> NodeId {
    NodeId::Numeric(2, 1)
}

fn demo(name: &str) -> NodeId {
    NodeId::String(2, format!("Demo.{name}").into())
}

/// A copy of the course's demo configuration in a directory of its own.
fn config(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("miniua-step27-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let demo = Path::new(crate_dir!()).join("config/demo.json");
    std::fs::copy(demo, dir.join("demo.json")).unwrap();
    dir
}

fn open(dir: &Path) -> Arc<Store> {
    Store::open(dir, ServerInfo::default()).unwrap()
}

fn cell(space: &AddressSpace, id: &NodeId) -> Arc<ValueCell> {
    match &space.get(id).unwrap().kind {
        NodeKind::Variable { value: ValueSource::Cell(c), .. } => c.clone(),
        _ => panic!("{id:?} has no value cell"),
    }
}

/// Writes a value as the Write service does: Good, source timestamp `src`.
fn write(space: &AddressSpace, id: &NodeId, v: Variant, src: i64) {
    cell(space, id).write(&v, status::GOOD, src, now_ticks());
}

/// Value attribute, Reporting, both timestamps.
fn value_item(node: NodeId) -> NewItem {
    NewItem { node, attribute: 13, range: None, mode: MODE_REPORTING, ts: (true, true), can_write: true }
}

/// Fastest sampling, queue of one, no filter.
fn params(handle: u32) -> ItemParams {
    ItemParams {
        client_handle: handle,
        sampling_ms: 0.0,
        filter: Filter::default(),
        percent_deadband: false,
        filter_present: false,
        queue_size: 1,
        discard_oldest: true,
    }
}

fn filtered(handle: u32, trigger: u32, deadband: f64, percent: bool) -> ItemParams {
    ItemParams {
        filter: Filter { trigger, deadband },
        percent_deadband: percent,
        filter_present: true,
        ..params(handle)
    }
}

/// One session's subscriptions on a fake clock; every Publish request is
/// on channel 1.
struct Run {
    l: Limits,
    space: Arc<AddressSpace>,
    st: SessionSubs,
    now: u64,
    handle: u32,
}

impl Run {
    fn new(store: &Store, l: Limits) -> Run {
        Run { l, space: store.load_full(), st: SessionSubs::default(), now: T0, handle: 0 }
    }

    /// A new subscription created now; returns its id.
    fn subscribe(&mut self, interval_ms: f64, keepalive: u32, lifetime: u32, max: u32, priority: u8) -> u32 {
        let id = self.st.subs.len() as u32 + 1;
        let p = SubParams::revise(&self.l, interval_ms, lifetime, keepalive, max, priority);
        self.st.subs.push(Subscription::new(id, p, true, self.now));
        id
    }

    fn add(&mut self, sub: u32, item: NewItem, p: &ItemParams) -> Result<(u32, f64, u32), u32> {
        let (l, space, now) = (&self.l, &self.space, self.now);
        self.st.find(sub).unwrap().create_item(l, space, item, p, now)
    }

    fn sub(&mut self, id: u32) -> &mut Subscription {
        self.st.find(id).unwrap()
    }

    /// Queues a Publish request (unless one is already waiting).
    fn request(&mut self) {
        if self.st.queued_requests() == 0 {
            self.handle += 1;
            let acks = self.st.ack_buffer();
            let r = PublishRequest {
                request_id: self.handle,
                channel_id: 1,
                handle: self.handle,
                deadline: u64::MAX,
                acks,
            };
            assert!(self.st.queue(&self.l, r).is_ok());
        }
    }

    /// Answers the waiting Publish request if anything is ready, now.
    fn answer(&mut self) -> Option<Publish> {
        let mut out = Vec::new();
        self.st.write_next(&self.l, self.now, 1, 1 << 20, &mut Writer::new(&mut out), false)?;
        Some(decode(&out))
    }

    /// Moves the clock `ms` forward with a Publish request waiting, runs the
    /// timers and answers if anything is ready.
    fn step(&mut self, ms: u64) -> Option<Publish> {
        self.request();
        self.now += ms * MS;
        self.st.tick(self.now, &self.space);
        self.answer()
    }

    /// `step`, keeping only the data notifications: (handle, value).
    fn data(&mut self, ms: u64) -> Vec<(u32, Option<ft::Variant>)> {
        match self.step(ms) {
            Some(p) => p.message.data.into_iter().map(|(h, d)| (h, d.value)).collect(),
            None => Vec::new(),
        }
    }
}

/// A Publish response body as `write_next` writes it: type id first.
fn decode(out: &[u8]) -> Publish {
    let mut r = Reader::new(out);
    let ty = r.node_id().unwrap().as_ns0().unwrap();
    parse_publish(ty, r.rest()).unwrap()
}

fn d(x: f64) -> Option<ft::Variant> {
    Some(ft::Variant::Double(x))
}

fn i(x: i32) -> Option<ft::Variant> {
    Some(ft::Variant::Int32(x))
}

#[test]
fn revision_rules() {
    let l = Limits::default();
    let p = SubParams::revise(&l, 0.0, 1, 0, 0, 3);
    assert_eq!(p.interval_ms, l.min_publishing_interval_ms);
    assert_eq!(p.keepalive, 1, "a keep-alive count of 0 becomes 1");
    assert_eq!(p.lifetime, 3, "the lifetime is at least three keep-alive periods");
    assert_eq!(p.max_notifications, l.max_notifications_per_publish, "0 = no limit = the server's");
    assert_eq!(p.priority, 3);
    let p = SubParams::revise(&l, f64::NAN, 100, 10, 5, 0);
    assert_eq!(
        (p.interval_ms, p.lifetime, p.keepalive, p.max_notifications),
        (l.min_publishing_interval_ms, 100, 10, 5)
    );
    let p = SubParams::revise(&l, 1e12, 30, u32::MAX, u32::MAX, 0);
    assert_eq!(p.interval_ms, l.max_publishing_interval_ms);
    assert_eq!(p.keepalive, l.max_keep_alive_count);
    assert_eq!(p.max_notifications, l.max_notifications_per_publish);
    assert!(p.lifetime >= 3 * p.keepalive);
    assert_eq!(SubParams::revise(&l, 250.0, 1_000_000_000, 10, 0, 0).lifetime, l.max_lifetime_count);

    // Monitored items: sampling and queue size.
    let store = open(&config("revise"));
    let mut run = Run::new(&store, l.clone());
    let sub = run.subscribe(100.0, 10, 30, 0, 0);
    let revised = |run: &mut Run, sampling_ms: f64, queue_size: u32| {
        let p = ItemParams { sampling_ms, queue_size, ..params(1) };
        let (_, s, q) = run.add(sub, value_item(speed()), &p).unwrap();
        (s, q)
    };
    assert_eq!(revised(&mut run, 0.0, 1), (l.min_sampling_interval_ms, 1));
    assert_eq!(revised(&mut run, -1.0, 0), (100.0, 1), "negative: the publishing interval; queue 0: one");
    assert_eq!(revised(&mut run, f64::NAN, 5), (100.0, 5));
    assert_eq!(revised(&mut run, 1e12, u32::MAX), (l.max_sampling_interval_ms, l.max_queue_size));
    assert_eq!(revised(&mut run, 25.0, 3), (25.0, 3));
}

#[test]
fn initial_values_and_keep_alives() {
    let store = open(&config("initial"));
    let mut run = Run::new(&store, Limits::default());
    let sub = run.subscribe(10.0, 3, 30, 0, 0);
    assert_eq!(run.add(sub, value_item(speed()), &params(1)), Ok((1, 1.0, 1)));
    assert_eq!(run.add(sub, value_item(demo("Message")), &params(2)).unwrap().0, 2);
    let browse_name = NewItem { attribute: 3, ..value_item(speed()) };
    assert_eq!(run.add(sub, browse_name, &params(3)).unwrap().0, 3);
    // Errors are per item; the ids of the good ones keep counting.
    assert_eq!(run.add(sub, value_item(NodeId::Numeric(2, 99)), &params(4)), Err(status::BAD_NODE_ID_UNKNOWN));
    let objects = value_item(NodeId::Numeric(0, 85));
    assert_eq!(run.add(sub, objects, &params(5)), Err(status::BAD_ATTRIBUTE_ID_INVALID));
    let bad_mode = NewItem { mode: 3, ..value_item(speed()) };
    assert_eq!(run.add(sub, bad_mode, &params(6)), Err(status::BAD_MONITORING_MODE_INVALID));
    assert_eq!(run.sub(sub).item_count(), 3);
    assert!(run.st.next_deadline() <= T0 + 10 * MS, "sampling or publishing is due within one interval");

    // Before the first publishing interval ends: nothing to answer.
    assert!(run.step(5).is_none());
    assert_eq!(run.st.queued_requests(), 1, "the request waits");
    // The first message: the initial values, sampled when the items were created.
    let p = run.step(5).expect("first message");
    assert_eq!((p.subscription, p.message.seq, p.available.clone()), (sub, 1, vec![1]));
    let mut handles: Vec<u32> = p.message.data.iter().map(|(h, _)| *h).collect();
    handles.sort();
    assert_eq!(handles, [1, 2, 3]);
    let first = |h: u32| p.message.data.iter().find(|(x, _)| *x == h).unwrap().1.clone();
    assert_eq!(first(1).value, d(0.0));
    assert_eq!(first(1).status, Some(status::UNCERTAIN_INITIAL_VALUE), "never written");
    assert!(first(1).source_timestamp.is_some() && first(1).server_timestamp.is_some());
    assert!(matches!(first(3).value, Some(ft::Variant::QualifiedName(_))));
    assert_eq!(first(3).source_timestamp, None, "only the Value attribute has a source timestamp");

    // Nothing changes: a keep-alive after 3 publishing intervals, carrying
    // the sequence number of the next message without using it.
    assert!(run.step(10).is_none());
    assert!(run.step(10).is_none());
    let p = run.step(10).expect("keep-alive");
    assert!(p.message.is_keep_alive());
    assert_eq!((p.message.seq, p.available.clone()), (2, vec![1]));
    assert_eq!(run.st.acknowledge(sub, 1), status::GOOD);
    assert_eq!(run.st.acknowledge(sub, 1), status::BAD_SEQUENCE_NUMBER_UNKNOWN);
    assert_eq!(run.st.acknowledge(sub + 7, 1), status::BAD_SUBSCRIPTION_ID_INVALID);

    write(&run.space, &speed(), Variant::Double(12.5), now_ticks());
    let p = run.step(10).expect("data change");
    assert_eq!(p.message.seq, 2);
    assert!(p.available.is_empty() || p.available == [2]);
    assert_eq!(p.message.data.len(), 1);
    assert_eq!(p.message.data[0].0, 1);
    assert_eq!(p.message.data[0].1.value, d(12.5));
    assert_eq!(p.message.data[0].1.status, None, "Good is not encoded");

    // The same value again is not a change (trigger StatusValue).
    write(&run.space, &speed(), Variant::Double(12.5), now_ticks());
    assert!(run.step(10).is_none());
}

#[test]
fn filters_and_deadbands() {
    let store = open(&config("filters"));
    let mut run = Run::new(&store, Limits::default());
    let sub = run.subscribe(10.0, 1000, 3000, 0, 0);
    run.add(sub, value_item(demo("Count")), &filtered(1, TRIGGER_STATUS_VALUE, 5.0, false)).unwrap();
    run.add(sub, value_item(speed()), &filtered(2, TRIGGER_STATUS, 0.0, false)).unwrap();
    // 10 % of the EURange [0, 100]: an absolute deadband of 10.
    run.add(sub, value_item(demo("Setpoint")), &filtered(3, TRIGGER_STATUS_VALUE, 10.0, true)).unwrap();
    let pieces = NodeId::Numeric(2, 2);
    run.add(sub, value_item(pieces.clone()), &filtered(4, TRIGGER_STATUS_VALUE_TIMESTAMP, 0.0, false)).unwrap();

    // Filters the server refuses, item by item.
    let refused = |run: &mut Run, item: NewItem, p: ItemParams| run.add(sub, item, &p).unwrap_err();
    let count = value_item(demo("Count"));
    assert_eq!(refused(&mut run, count, filtered(9, 1, 10.0, true)), status::BAD_FILTER_NOT_ALLOWED, "no EURange");
    let msg = value_item(demo("Message"));
    assert_eq!(refused(&mut run, msg, filtered(9, 1, 1.0, false)), status::BAD_FILTER_NOT_ALLOWED, "not a number");
    let neg = filtered(9, 1, -1.0, false);
    assert_eq!(refused(&mut run, value_item(speed()), neg), status::BAD_DEADBAND_FILTER_INVALID);
    let trigger = filtered(9, 3, 0.0, false);
    assert_eq!(refused(&mut run, value_item(speed()), trigger), status::BAD_MONITORED_ITEM_FILTER_INVALID);
    let attr = NewItem { attribute: 3, ..value_item(speed()) };
    assert_eq!(refused(&mut run, attr, filtered(9, 1, 0.0, false)), status::BAD_FILTER_NOT_ALLOWED);
    let ranged = NewItem { range: Some((0, 1)), ..value_item(speed()) };
    assert_eq!(refused(&mut run, ranged, filtered(9, 1, 1.0, false)), status::BAD_FILTER_NOT_ALLOWED);

    assert_eq!(run.data(10).len(), 4, "initial values");
    let mut count = Vec::new();
    let mut setpoint = Vec::new();
    for (k, v) in [2, 4, 8, 10, 2].into_iter().enumerate() {
        write(&run.space, &demo("Count"), Variant::Int32(v), now_ticks());
        write(&run.space, &demo("Setpoint"), Variant::Double(v as f64 * 4.0), now_ticks());
        for (h, value) in run.data(10) {
            match h {
                1 => count.push(value),
                3 => setpoint.push(value),
                _ => panic!("unexpected notification for {h} at write {k}"),
            }
        }
    }
    // The first write changes the status (UncertainInitialValue -> Good),
    // then only |new - last reported| > deadband counts.
    assert_eq!(count, [i(2), i(8), i(2)]);
    assert_eq!(setpoint, [d(8.0), d(32.0), d(8.0)]);

    // Trigger Status: the value alone is not a change, the status is.
    write(&run.space, &speed(), Variant::Double(1.0), now_ticks());
    let first = run.data(10);
    assert_eq!(first, [(2, d(1.0))], "UncertainInitialValue -> Good");
    write(&run.space, &speed(), Variant::Double(2.0), now_ticks());
    assert!(run.data(10).is_empty());
    cell(&run.space, &speed()).write(
        &Variant::Double(2.0),
        status::UNCERTAIN_DATA_SUB_NORMAL,
        now_ticks(),
        now_ticks(),
    );
    assert_eq!(run.data(10), [(2, d(2.0))]);

    // StatusValueTimestamp: a new source timestamp is a change.
    write(&run.space, &pieces, Variant::UInt32(5), 1000);
    assert_eq!(run.data(10), [(4, Some(ft::Variant::UInt32(5)))]);
    write(&run.space, &pieces, Variant::UInt32(5), 1000);
    assert!(run.data(10).is_empty(), "same value, same timestamp");
    write(&run.space, &pieces, Variant::UInt32(5), 2000);
    assert_eq!(run.data(10), [(4, Some(ft::Variant::UInt32(5)))]);
}

#[test]
fn queues_and_overflow() {
    let store = open(&config("queues"));
    let mut run = Run::new(&store, Limits::default());
    // Ten sampling intervals per publishing interval: samples accumulate.
    let sub = run.subscribe(100.0, 1000, 3000, 0, 0);
    let queue = |h: u32, size: u32, discard_oldest: bool| ItemParams {
        sampling_ms: 10.0,
        queue_size: size,
        discard_oldest,
        ..params(h)
    };
    let speed_id = run.add(sub, value_item(speed()), &queue(1, 3, true)).unwrap().0;
    run.add(sub, value_item(demo("Count")), &queue(2, 3, false)).unwrap();
    run.add(sub, value_item(demo("Setpoint")), &queue(3, 1, true)).unwrap();
    assert_eq!(run.data(100).len(), 3, "initial values");

    for k in 1..=5 {
        write(&run.space, &speed(), Variant::Double(k as f64), now_ticks());
        write(&run.space, &demo("Count"), Variant::Int32(k), now_ticks());
        write(&run.space, &demo("Setpoint"), Variant::Double(k as f64), now_ticks());
        assert!(run.step(10).is_none(), "nothing before the publishing interval ends");
    }
    let p = run.step(50).expect("the queued samples");
    let of = |h: u32| -> Vec<(Option<ft::Variant>, u32)> {
        let items = p.message.data.iter().filter(|(x, _)| *x == h);
        items.map(|(_, dv)| (dv.value.clone(), dv.status.unwrap_or(0))).collect()
    };
    const OVERFLOW: u32 = 0x0480;
    // DiscardOldest: the oldest kept sample carries the Overflow bit.
    assert_eq!(of(1), [(d(3.0), OVERFLOW), (d(4.0), 0), (d(5.0), 0)]);
    // DiscardNewest: the newest is replaced, and the replacement carries the bit.
    assert_eq!(of(2), [(i(1), 0), (i(2), 0), (i(5), OVERFLOW)]);
    // A queue of one: the last value, never an Overflow bit.
    assert_eq!(of(3), [(d(5.0), 0)]);

    // Shrinking a queue keeps the samples the discard policy keeps.
    for k in 6..=8 {
        write(&run.space, &speed(), Variant::Double(k as f64), now_ticks());
        assert!(run.step(10).is_none());
    }
    let (l, space, now) = (run.l.clone(), run.space.clone(), run.now);
    let revised = run.sub(sub).modify_item(&l, &space, speed_id, (true, true), &queue(1, 1, true), now);
    assert_eq!(revised, Ok((10.0, 1)));
    assert_eq!(run.data(80), [(1, d(8.0))]);
    let gone = run.sub(sub).modify_item(&l, &space, 999, (true, true), &queue(1, 1, true), now);
    assert_eq!(gone, Err(status::BAD_MONITORED_ITEM_ID_INVALID));
}

#[test]
fn sampling_groups() {
    let store = open(&config("groups"));
    let mut run = Run::new(&store, Limits::default());
    let sub = run.subscribe(100.0, 1000, 3000, 0, 0);
    let every = |h: u32, sampling_ms: f64| ItemParams { sampling_ms, queue_size: 20, ..params(h) };
    assert_eq!(run.add(sub, value_item(speed()), &every(1, 10.0)).unwrap().1, 10.0);
    assert_eq!(run.add(sub, value_item(speed()), &every(2, 50.0)).unwrap().1, 50.0);
    assert_eq!(run.add(sub, value_item(speed()), &every(3, -1.0)).unwrap().1, 100.0);
    assert_eq!(run.data(100).len(), 3, "initial values");
    // After a pass, the next deadline is the 10 ms group's.
    assert_eq!(run.st.next_deadline(), run.now + 10 * MS);

    for k in 1..=10 {
        write(&run.space, &speed(), Variant::Double(k as f64), now_ticks());
        if k < 10 {
            assert!(run.step(10).is_none());
        }
    }
    let p = run.step(10).expect("one publishing interval of samples");
    let of = |h: u32| -> Vec<Option<ft::Variant>> {
        p.message.data.iter().filter(|(x, _)| *x == h).map(|(_, dv)| dv.value.clone()).collect()
    };
    // One item, three intervals: each group samples at its own pace.
    assert_eq!(of(1), (1..=10).map(|k| d(k as f64)).collect::<Vec<_>>());
    assert_eq!(of(2), [d(5.0), d(10.0)]);
    assert_eq!(of(3), [d(10.0)]);
}

#[test]
fn modes_and_triggering() {
    let store = open(&config("modes"));
    let mut run = Run::new(&store, Limits::default());
    let sub = run.subscribe(10.0, 1000, 3000, 0, 0);
    let trigger = run.add(sub, value_item(speed()), &params(1)).unwrap().0;
    let sampling = NewItem { mode: MODE_SAMPLING, ..value_item(demo("Count")) };
    let linked = run.add(sub, sampling, &params(2)).unwrap().0;
    run.add(sub, value_item(demo("Setpoint")), &params(3)).unwrap();
    let mut first: Vec<u32> = run.data(10).into_iter().map(|(h, _)| h).collect();
    first.sort();
    assert_eq!(first, [1, 3], "a Sampling item samples but does not report");

    let s = run.sub(sub);
    assert_eq!(s.link(trigger, linked, true), Ok(()));
    assert_eq!(s.link(trigger, linked, true), Ok(()), "adding a link twice is not an error");
    assert_eq!(s.link(trigger, 999, true), Err(status::BAD_MONITORED_ITEM_ID_INVALID));
    assert_eq!(s.link(999, linked, true), Err(status::BAD_MONITORED_ITEM_ID_INVALID));

    write(&run.space, &demo("Count"), Variant::Int32(7), now_ticks());
    assert!(run.data(10).is_empty(), "the linked item waits for its trigger");
    write(&run.space, &speed(), Variant::Double(1.0), now_ticks());
    assert_eq!(run.data(10), [(1, d(1.0)), (2, i(7))]);
    write(&run.space, &speed(), Variant::Double(2.0), now_ticks());
    assert_eq!(run.data(10), [(1, d(2.0))], "the linked item's queue is empty");

    // Disabled: nothing is sampled or reported; re-enabled: a new initial value.
    let space = run.space.clone();
    assert_eq!(run.sub(sub).set_mode(trigger, MODE_DISABLED, &space), Ok(()));
    write(&run.space, &speed(), Variant::Double(3.0), now_ticks());
    assert!(run.data(10).is_empty());
    assert_eq!(run.sub(sub).set_mode(trigger, MODE_REPORTING, &space), Ok(()));
    assert_eq!(run.data(10), [(1, d(3.0))]);
    assert_eq!(run.sub(sub).set_mode(trigger, 3, &space), Err(status::BAD_MONITORING_MODE_INVALID));
    assert_eq!(run.sub(sub).set_mode(999, MODE_SAMPLING, &space), Err(status::BAD_MONITORED_ITEM_ID_INVALID));

    // Sampling -> Reporting reports what the queue holds.
    write(&run.space, &demo("Count"), Variant::Int32(8), now_ticks());
    assert!(run.data(10).is_empty());
    assert_eq!(run.sub(sub).set_mode(linked, MODE_REPORTING, &space), Ok(()));
    assert_eq!(run.data(10), [(2, i(8))]);

    // Deleting an item deletes the links to it.
    let s = run.sub(sub);
    assert_eq!(s.delete_item(linked), Ok(()));
    assert_eq!(s.delete_item(linked), Err(status::BAD_MONITORED_ITEM_ID_INVALID));
    assert_eq!(s.link(trigger, linked, false), Err(status::BAD_MONITORED_ITEM_ID_INVALID));
    assert_eq!(s.item_count(), 2);
    assert!(s.item(trigger).is_some() && s.item(linked).is_none());
}

#[test]
fn message_limits_priority_and_republish() {
    let store = open(&config("messages"));
    let l = Limits { max_retransmission_queue: 2, ..Limits::default() };
    let mut run = Run::new(&store, l);
    let sub = run.subscribe(10.0, 1000, 3000, 2, 0);
    for h in 1..=5 {
        run.add(sub, value_item(speed()), &params(h)).unwrap();
    }
    // At most two notifications per message: the rest follows at once.
    let p = run.step(10).unwrap();
    assert_eq!((p.message.seq, p.message.data.len(), p.more), (1, 2, true));
    run.request();
    let p = run.answer().expect("more notifications are answered without waiting");
    assert_eq!((p.message.seq, p.message.data.len(), p.more), (2, 2, true));
    run.request();
    let p = run.answer().unwrap();
    assert_eq!((p.message.seq, p.message.data.len(), p.more), (3, 1, false));
    // The retransmission queue holds two messages: 1 is gone.
    assert_eq!(p.available, [2, 3]);
    let s = run.sub(sub);
    assert!(s.republish(1).is_none());
    let msg = s.republish(3).expect("kept for Republish");
    assert_eq!(u32::from_le_bytes(msg[..4].try_into().unwrap()), 3, "a NotificationMessage starts with its seq");
    assert_eq!(s.acknowledge(2), status::GOOD);
    assert_eq!(s.available().collect::<Vec<_>>(), [3]);
    assert_eq!(s.sequence(), 4);

    // Two subscriptions with something to send: the higher priority first.
    let store = open(&config("priority"));
    let mut run = Run::new(&store, Limits::default());
    let low = run.subscribe(10.0, 5, 3000, 0, 10);
    let high = run.subscribe(10.0, 1000, 3000, 0, 200);
    run.add(low, value_item(speed()), &params(1)).unwrap();
    run.add(high, value_item(speed()), &params(2)).unwrap();
    assert_eq!(run.step(10).unwrap().subscription, high);
    run.request();
    assert_eq!(run.answer().unwrap().subscription, low);

    // Publishing disabled: samples wait, keep-alives go out.
    run.sub(low).publishing_enabled = false;
    write(&run.space, &speed(), Variant::Double(4.0), now_ticks());
    let p = run.step(10).unwrap();
    assert_eq!(p.subscription, high);
    for _ in 0..999 {
        if let Some(p) = run.step(10) {
            assert_eq!(p.subscription, low);
            assert!(p.message.is_keep_alive(), "keep-alive while publishing is disabled");
            break;
        }
    }
    run.sub(low).publishing_enabled = true;
    let p = run.step(10).unwrap();
    assert_eq!((p.subscription, p.message.data[0].1.value.clone()), (low, d(4.0)));
}

#[test]
fn publish_requests_lifetime_and_status_changes() {
    let store = open(&config("requests"));
    let l = Limits { max_publish_requests: 2, ..Limits::default() };
    let mut run = Run::new(&store, l.clone());
    let req = |handle: u32, channel_id: u32, deadline: u64| PublishRequest {
        request_id: handle,
        channel_id,
        handle,
        deadline,
        acks: Vec::new(),
    };
    // No subscription: the request fails at once.
    assert!(run.st.queue(&l, req(1, 1, u64::MAX)).is_ok());
    assert_eq!(run.answer().unwrap().fault, status::BAD_NO_SUBSCRIPTION);
    // Too many requests.
    let sub = run.subscribe(10.0, 1000, 3000, 0, 0);
    assert!(run.st.queue(&l, req(2, 1, u64::MAX)).is_ok());
    assert!(run.st.queue(&l, req(3, 1, u64::MAX)).is_ok());
    match run.st.queue(&l, req(4, 1, u64::MAX)) {
        Err((code, r)) => assert_eq!((code, r.handle), (status::BAD_TOO_MANY_PUBLISH_REQUESTS, 4)),
        Ok(()) => panic!("a third request is over the limit"),
    }
    // Cancel answers the request with Bad_RequestCancelledByClient.
    assert_eq!(run.st.cancel(3), 1);
    assert_eq!(run.st.cancel(3), 0);
    assert_eq!(run.answer().unwrap().fault, status::BAD_REQUEST_CANCELLED_BY_CLIENT);
    assert_eq!(run.st.request_position(2, 1), Some(0));
    // Requests of a channel the session left are dropped, not answered.
    let mut out = Vec::new();
    assert!(run.st.write_next(&l, run.now, 9, 1 << 20, &mut Writer::new(&mut out), false).is_none());
    assert_eq!(run.st.queued_requests(), 0);
    // The timeout hint: Bad_Timeout once the deadline passes.
    assert!(run.st.queue(&l, req(5, 1, run.now + 5 * MS)).is_ok());
    assert_eq!(run.st.next_deadline(), run.now + 5 * MS, "the request's deadline comes first");
    run.now += 5 * MS;
    assert_eq!(run.answer().unwrap().fault, status::BAD_TIMEOUT);

    // The lifetime: three publishing intervals without a Publish request.
    let short = run.subscribe(10.0, 1, 3, 0, 0);
    assert!(run.st.remove(sub).is_some());
    for _ in 0..3 {
        run.now += 10 * MS;
        run.st.tick(run.now, &run.space);
    }
    assert!(run.st.subs.is_empty(), "expired");
    assert!(run.st.has_status_changes());
    let p = run.step(0).expect("the status change waits for a request");
    assert_eq!((p.subscription, p.message.status_change), (short, Some(status::BAD_TIMEOUT)));
    assert_eq!(run.step(0).unwrap().fault, status::BAD_NO_SUBSCRIPTION);
    assert!(run.st.is_idle());
}

#[test]
fn reload_rebinds_items() {
    let dir = config("reload");
    let store = open(&dir);
    let mut run = Run::new(&store, Limits::default());
    let sub = run.subscribe(10.0, 1000, 3000, 0, 0);
    run.add(sub, value_item(speed()), &params(1)).unwrap();
    run.add(sub, value_item(demo("Count")), &params(2)).unwrap();
    assert_eq!(run.data(10).len(), 2);

    // Count leaves the configuration; Speed stays.
    let text = std::fs::read_to_string(dir.join("demo.json")).unwrap();
    let line = text.lines().find(|l| l.contains("Demo.Count")).unwrap();
    std::fs::write(dir.join("demo.json"), text.replace(line, "")).unwrap();
    store.reload().unwrap();
    run.space = store.load_full();
    let p = run.step(10).expect("the item of a removed node reports it");
    assert_eq!(p.message.data.len(), 1);
    assert_eq!(p.message.data[0].0, 2);
    assert_eq!(p.message.data[0].1.status, Some(status::BAD_NODE_ID_UNKNOWN));
    // Speed is sampled from the new address space.
    write(&run.space, &speed(), Variant::Double(9.0), now_ticks());
    assert_eq!(run.data(10), [(1, d(9.0))]);
}
