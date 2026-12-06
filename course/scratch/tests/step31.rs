//! Step 31: history. The in-memory history of a variable (staged writes,
//! raw and modified reads with bounds and paging, values at given times,
//! updates and deletes), HistoryRead and HistoryUpdate over the network,
//! the event history of the Server object, the audit events of
//! HistoryUpdate, and the history files that survive a restart.

use fastua::client::{Client, FilterOperand, HistoryResult, MonitorSpec};
use fastua::codec::Writer;
use fastua::types::*;
use miniua::history::{UPDATE_INSERT, UPDATE_REPLACE, UPDATE_UPDATE};
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

// ------------------------------------------------------------ in process

fn s(ts: i64, v: f64) -> miniua::value::Sample {
    use miniua::types::{status, Variant};
    miniua::value::Sample { value: Variant::Double(v), status: status::GOOD, source_ts: ts, server_ts: ts }
}

fn hist(points: &[(i64, f64)]) -> miniua::history::History {
    let h = miniua::history::History::new(miniua::types::builtin::DOUBLE, 100);
    for &(t, v) in points {
        h.record(s(t, v));
    }
    h
}

fn q(start: i64, end: i64, max: usize, bounds: bool) -> miniua::history::RawQuery {
    miniua::history::RawQuery { modified: false, start, end, max, bounds }
}

fn ts(e: &[miniua::history::Entry]) -> Vec<i64> {
    e.iter().map(|e| e.sample.source_ts).collect()
}

#[test]
fn raw_reads_in_process() {
    use miniua::types::status;
    // Out of order values are sorted; the capacity drops the oldest.
    let h = miniua::history::History::new(miniua::types::builtin::DOUBLE, 3);
    for t in [10, 30, 20, 40] {
        h.record(s(t, t as f64));
    }
    assert_eq!(ts(&h.read_raw(&q(1, 100, 0, false), None).unwrap().0), vec![20, 30, 40]);
    assert_eq!(h.len(), 3);

    let h = hist(&[(10, 1.0), (20, 2.0), (30, 3.0), (40, 4.0), (50, 5.0)]);
    // Forward, the end excluded; reverse; one exact time.
    assert_eq!(ts(&h.read_raw(&q(20, 40, 0, false), None).unwrap().0), vec![20, 30]);
    assert_eq!(ts(&h.read_raw(&q(40, 20, 0, false), None).unwrap().0), vec![40, 30]);
    assert_eq!(ts(&h.read_raw(&q(30, 30, 0, false), None).unwrap().0), vec![30]);
    // Bounds: the values just outside, or a BadBoundNotFound placeholder.
    assert_eq!(ts(&h.read_raw(&q(25, 45, 0, true), None).unwrap().0), vec![20, 30, 40, 50]);
    let (e, _) = h.read_raw(&q(5, 60, 0, true), None).unwrap();
    assert_eq!(ts(&e), vec![5, 10, 20, 30, 40, 50, 60]);
    assert_eq!(e[0].sample.status, status::BAD_BOUND_NOT_FOUND);
    assert_eq!(e[6].sample.status, status::BAD_BOUND_NOT_FOUND);
    // Only a start (oldest first) or only an end (newest first) needs a maximum.
    assert_eq!(ts(&h.read_raw(&q(25, 0, 2, false), None).unwrap().0), vec![30, 40]);
    assert_eq!(ts(&h.read_raw(&q(0, 35, 2, false), None).unwrap().0), vec![30, 20]);
    assert_eq!(h.read_raw(&q(0, 0, 2, false), None).unwrap_err(), status::BAD_INVALID_TIMESTAMP_ARGUMENT);
    assert_eq!(h.read_raw(&q(10, 0, 0, false), None).unwrap_err(), status::BAD_INVALID_TIMESTAMP_ARGUMENT);
    // Paging, forward and backward, with bounds.
    for (query, want) in [
        (q(1, 100, 2, false), vec![10, 20, 30, 40, 50]),
        (q(100, 1, 2, false), vec![50, 40, 30, 20, 10]),
        (q(15, 45, 2, true), vec![10, 20, 30, 40, 50]),
        (q(45, 15, 1, true), vec![50, 40, 30, 20, 10]),
    ] {
        let mut all = Vec::new();
        let mut resume = None;
        loop {
            let (e, more) = h.read_raw(&query, resume).unwrap();
            assert!(e.len() <= query.max);
            all.extend(ts(&e));
            match more {
                Some(m) => resume = Some(m),
                None => break,
            }
        }
        assert_eq!(all, want, "{query:?}");
    }
    // Paging over equal timestamps: no value repeated or skipped.
    let h = hist(&[(10, 1.0), (10, 2.0), (10, 3.0), (20, 4.0)]);
    let mut values = Vec::new();
    let mut resume = None;
    loop {
        let (e, more) = h.read_raw(&q(1, 100, 1, false), resume).unwrap();
        values.extend(e.iter().map(|e| e.sample.value.clone()));
        match more {
            Some(m) => resume = Some(m),
            None => break,
        }
    }
    let want: Vec<_> = [1.0, 2.0, 3.0, 4.0].into_iter().map(miniua::types::Variant::Double).collect();
    assert_eq!(values, want);
}

#[test]
fn at_time_updates_and_deletes_in_process() {
    use miniua::history::{RawQuery, INTERPOLATED};
    use miniua::types::{status, Variant};
    let h = hist(&[(10, 1.0), (20, 3.0)]);
    let v = h.read_at_time(&[5, 10, 15, 25], false);
    assert_eq!(v[0].status, status::BAD_NO_DATA);
    assert_eq!((v[1].value.clone(), v[1].status), (Variant::Double(1.0), status::GOOD));
    assert_eq!((v[2].value.clone(), v[2].status, v[2].source_ts), (Variant::Double(2.0), INTERPOLATED, 15));
    assert_eq!(
        (v[3].value.clone(), v[3].status),
        (Variant::Double(3.0), status::UNCERTAIN_DATA_SUB_NORMAL | INTERPOLATED)
    );
    // Stepped interpolation keeps the previous value.
    assert_eq!(h.read_at_time(&[15], true)[0].value, Variant::Double(1.0));

    let h = hist(&[(10, 1.0), (20, 2.0)]);
    let u: Arc<str> = "bob".into();
    assert_eq!(h.update(UPDATE_INSERT, s(10, 9.0), &u, 1), status::BAD_ENTRY_EXISTS);
    assert_eq!(h.update(UPDATE_INSERT, s(15, 1.5), &u, 1), status::GOOD_ENTRY_INSERTED);
    assert_eq!(h.update(UPDATE_REPLACE, s(30, 3.0), &u, 1), status::BAD_NO_ENTRY_EXISTS);
    assert_eq!(h.update(UPDATE_REPLACE, s(20, 2.5), &u, 2), status::GOOD_ENTRY_REPLACED);
    assert_eq!(h.update(UPDATE_UPDATE, s(30, 3.0), &u, 3), status::GOOD_ENTRY_INSERTED);
    let (e, _) = h.read_raw(&q(1, 100, 0, false), None).unwrap();
    assert_eq!(ts(&e), vec![10, 15, 20, 30]);
    assert_eq!(e[2].sample.value, Variant::Double(2.5));
    // The modified history: what was inserted, and the old value of what
    // was replaced, with when and by whom.
    let modified = RawQuery { modified: true, ..q(1, 100, 0, false) };
    let (m, _) = h.read_raw(&modified, None).unwrap();
    assert_eq!(ts(&m), vec![15, 20, 30]);
    assert_eq!(m[1].sample.value, Variant::Double(2.0));
    assert_eq!(m[1].modification, Some((2, UPDATE_REPLACE, u.clone())));
    assert_eq!(h.delete_at(15, &u, 4), status::GOOD);
    assert_eq!(h.delete_at(15, &u, 4), status::BAD_NO_ENTRY_EXISTS);
    assert_eq!(h.delete_raw(false, 20, 100, &u, 5), 2);
    assert_eq!(ts(&h.read_raw(&q(1, 100, 0, false), None).unwrap().0), vec![10]);
    // The modified values of a range can be deleted too.
    assert_eq!(h.delete_raw(true, 1, 100, &u, 6), 6);
    // The window an aggregate (step 32) reads: values and their neighbours.
    let h = hist(&[(10, 1.0), (20, 2.0), (30, 3.0)]);
    let (before, values, after) = h.window(15, 30);
    assert_eq!((before.unwrap().source_ts, values.len(), after.unwrap().source_ts), (10, 1, 30));
}

#[test]
fn writes_of_a_cell_are_staged() {
    use miniua::types::{builtin, status, Variant};
    let cell = miniua::value::ValueCell::new(builtin::DOUBLE, 0);
    assert!(cell.history().is_none());
    cell.write(&Variant::Double(0.0), status::GOOD, 1, 1);
    cell.set_history(Some(500));
    // More writes than the staging buffer holds, more than the capacity.
    for t in 1..=1000i64 {
        cell.write(&Variant::Double(t as f64), status::GOOD, t, t + 1);
    }
    let h = cell.history().unwrap();
    assert_eq!(h.len(), 500);
    let (_, values, _) = h.window(0, i64::MAX);
    assert_eq!((values[0].source_ts, values[499].source_ts), (501, 1000));
    assert_eq!((values[0].value.clone(), values[0].server_ts), (Variant::Double(501.0), 502));
    // Strings take the other path, under the lock.
    let text = miniua::value::ValueCell::new(builtin::STRING, 0);
    text.set_history(Some(10));
    for t in 1..=3i64 {
        text.write(&Variant::string(&t.to_string()), status::GOOD, t, t);
    }
    assert_eq!(text.history().unwrap().window(0, i64::MAX).1[2].value, Variant::string("3"));
    // Turning history off keeps the data for when it comes back.
    cell.set_history(None);
    assert!(cell.history().is_none());
    cell.write(&Variant::Double(-1.0), status::GOOD, 2000, 2000);
    cell.set_history(Some(500));
    assert_eq!(cell.history().unwrap().len(), 500);
    // Many threads write while others read: nothing is lost or repeated.
    let cell = Arc::new(miniua::value::ValueCell::new(builtin::DOUBLE, 0));
    cell.set_history(Some(1_000_000));
    let writers: Vec<_> = (0..4)
        .map(|k| {
            let cell = cell.clone();
            std::thread::spawn(move || {
                for i in 0..10_000i64 {
                    let t = 1 + k * 10_000 + i;
                    cell.write(&Variant::Double(t as f64), status::GOOD, t, t);
                }
            })
        })
        .collect();
    let reader = {
        let cell = cell.clone();
        std::thread::spawn(move || {
            for _ in 0..100 {
                let _ = cell.history().unwrap().len();
            }
        })
    };
    writers.into_iter().for_each(|t| t.join().unwrap());
    reader.join().unwrap();
    let (_, values, _) = cell.history().unwrap().window(0, i64::MAX);
    let mut seen: Vec<i64> = values.iter().map(|s| s.source_ts).collect();
    seen.dedup();
    assert_eq!(seen, (1..=40_000).collect::<Vec<_>>());
}

// ------------------------------------------------------------ network

/// Temp and Mode are historized (Temp keeps 100 values), Fixed too but
/// read-only, Plain is not.
const OVEN: &str = r#"{ "Name": "Oven", "Namespace": "urn:oven",
  "Subscriptions": [ { "Name": "Data", "Items": [
    { "Name": "Temp", "NodeId": "i=1", "Type": "Double", "Historizing": true, "HistoryCapacity": 100 },
    { "Name": "Mode", "NodeId": "s=Mode", "Type": "String", "Historizing": true },
    { "Name": "Fixed", "NodeId": "i=2", "Type": "Int32", "Historizing": true, "Writable": false },
    { "Name": "Plain", "NodeId": "i=3", "Type": "Double" } ] } ] }"#;

const TEMP: NodeId = NodeId::Numeric(2, 1);
const FIXED: NodeId = NodeId::Numeric(2, 2);
const PLAIN: NodeId = NodeId::Numeric(2, 3);
const SERVER: NodeId = NodeId::Numeric(0, 2253);

fn mode() -> NodeId {
    NodeId::String(2, "Mode".into())
}

/// A server on the oven configuration, keeping `event_history` events.
fn start(name: &str, event_history: usize) -> (String, PathBuf) {
    use miniua::server::{Limits, Server, ServerConfig};
    let dir = std::env::temp_dir().join(format!("miniua-step31-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("config")).unwrap();
    std::fs::write(dir.join("config/oven.json"), OVEN).unwrap();
    let limits = Limits { event_history, ..Limits::default() };
    let info = miniua::address_space::ServerInfo { limits: limits.clone(), ..Default::default() };
    let store = miniua::reload::Store::open(&dir.join("config"), info).unwrap();
    let pki = miniua::pki::Pki::open(&dir.join("pki"), "urn:test:step31", "localhost", true).unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap().to_string();
    let mut config = ServerConfig::all_endpoints(addr.clone(), format!("opc.tcp://{addr}"));
    config.limits = limits;
    config.anonymous = Some(miniua::users::Access::ReadWrite);
    let server = Server::new(store, config, pki, miniua::users::Users::default());
    std::thread::spawn(move || server.serve(listener));
    (addr, dir)
}

fn client(addr: &str) -> Client {
    let mut c = Client::connect(addr, &format!("opc.tcp://{addr}")).unwrap();
    c.create_session("step31").unwrap();
    c
}

fn encode(f: impl FnOnce(&mut Writer)) -> Vec<u8> {
    let mut buf = Vec::new();
    f(&mut Writer::new(&mut buf));
    buf
}

/// ReadRawModifiedDetails.
fn raw(modified: bool, start: i64, end: i64, max: u32, bounds: bool) -> Vec<u8> {
    encode(|w| {
        w.bool(modified);
        w.i64(start);
        w.i64(end);
        w.u32(max);
        w.bool(bounds);
    })
}

/// UpdateDataDetails of Double values.
fn update(node: &NodeId, mode: u32, values: &[(i64, f64)]) -> (u32, Vec<u8>) {
    let body = encode(|w| {
        w.node_id(node);
        w.u32(mode);
        w.i32(values.len() as i32);
        for &(t, v) in values {
            w.data_value(&DataValue { source_timestamp: Some(t), ..DataValue::value(Variant::Double(v)) });
        }
    });
    (ids::UPDATE_DATA_DETAILS_ENCODING, body)
}

fn times(v: &[DataValue]) -> Vec<i64> {
    v.iter().map(|d| d.source_timestamp.unwrap()).collect()
}

const T0: i64 = 133_000_000_000_000_000;
const S: i64 = 10_000_000; // one second in ticks

fn read_raw(
    c: &mut Client,
    details: &[u8],
    ttr: u32,
    nodes: &[(NodeId, Option<Vec<u8>>)],
) -> Result<Vec<HistoryResult>, u32> {
    c.history_read(ids::READ_RAW_MODIFIED_DETAILS_ENCODING, details, ttr, false, nodes).unwrap()
}

#[test]
fn writes_are_recorded_and_read_back() {
    let (addr, dir) = start("record", 0);
    let mut c = client(&addr);
    // Historizing and AccessLevel: CurrentRead | CurrentWrite | HistoryRead | HistoryWrite.
    let v = c.read(&[(TEMP, 20), (TEMP, 17), (PLAIN, 20), (FIXED, 17), (TEMP, 18)]).unwrap();
    assert_eq!(v[0].value, Some(Variant::Boolean(true)));
    assert_eq!(v[1].value, Some(Variant::Byte(0x0F)));
    assert_eq!(v[2].value, Some(Variant::Boolean(false)));
    assert_eq!(v[3].value, Some(Variant::Byte(0x05)));

    for x in [1.0, 2.0, 3.0] {
        assert_eq!(c.write(&[(TEMP, Variant::Double(x))]).unwrap(), vec![status::GOOD]);
    }
    c.write(&[(mode(), Variant::string("auto"))]).unwrap();
    let nodes = [(TEMP, None), (mode(), None), (PLAIN, None), (NodeId::Numeric(2, 99), None)];
    let r = read_raw(&mut c, &raw(false, 1, now_ticks() + S, 0, false), 2, &nodes).unwrap();
    assert_eq!(r[0].status, status::GOOD);
    assert_eq!(r[0].type_id, ids::HISTORY_DATA_ENCODING);
    let vals: Vec<_> = r[0].values.iter().map(|d| d.value.clone().unwrap()).collect();
    assert_eq!(vals, vec![Variant::Double(1.0), Variant::Double(2.0), Variant::Double(3.0)]);
    assert!(r[0].values[0].server_timestamp.is_some() && r[0].values[0].source_timestamp.is_some());
    assert_eq!(r[1].values[0].value, Some(Variant::string("auto")));
    assert_eq!(r[2].status, status::BAD_HISTORY_OPERATION_UNSUPPORTED);
    assert_eq!(r[3].status, status::BAD_NODE_ID_UNKNOWN);
    // TimestampsToReturn: Source only.
    let r = read_raw(&mut c, &raw(false, 1, now_ticks() + S, 0, false), 0, &[(TEMP, None)]).unwrap();
    assert!(r[0].values.iter().all(|v| v.server_timestamp.is_none() && v.source_timestamp.is_some()));
    // Nothing in the range.
    let r = read_raw(&mut c, &raw(false, 1, 2, 0, false), 0, &[(TEMP, None)]).unwrap();
    assert_eq!((r[0].status, r[0].values.len()), (status::GOOD_NO_DATA, 0));

    // Bad requests: whole request, then per node.
    assert_eq!(
        read_raw(&mut c, &raw(false, 1, 2, 0, false), 3, &[(TEMP, None)]),
        Err(status::BAD_TIMESTAMPS_TO_RETURN_INVALID)
    );
    assert_eq!(read_raw(&mut c, &raw(false, 1, 2, 0, false), 2, &[]), Err(status::BAD_NOTHING_TO_DO));
    let r = read_raw(&mut c, &raw(false, 0, 0, 0, false), 2, &[(TEMP, None)]).unwrap();
    assert_eq!(r[0].status, status::BAD_INVALID_TIMESTAMP_ARGUMENT);
    let fault = c.history_read(ids::READ_EVENT_DETAILS_ENCODING, &[], 2, false, &[(TEMP, None)]).unwrap();
    assert_eq!(fault, Err(status::BAD_HISTORY_OPERATION_INVALID));
    // No event history unless configured.
    let details = MonitorSpec::events(SERVER, 0, &["Message"]).read_event_details(10, 1, 0);
    let r = c.history_read(ids::READ_EVENT_DETAILS_ENCODING, &details, 2, false, &[(SERVER, None)]).unwrap().unwrap();
    assert_eq!(r[0].status, status::BAD_HISTORY_OPERATION_UNSUPPORTED);
    assert_eq!(c.read(&[(SERVER, 12)]).unwrap()[0].value, Some(Variant::Byte(1)));
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn update_delete_paging_and_at_time() {
    let (addr, dir) = start("update", 0);
    let mut c = client(&addr);
    let pts: Vec<(i64, f64)> = (0..10).map(|i| (T0 + i * S, i as f64)).collect();
    let r = c.history_update(&[update(&TEMP, UPDATE_INSERT, &pts)]).unwrap().unwrap();
    assert_eq!(r[0].0, status::GOOD);
    assert!(r[0].1.iter().all(|&x| x == status::GOOD_ENTRY_INSERTED));
    let r = c
        .history_update(&[
            update(&TEMP, UPDATE_INSERT, &[(T0, 9.0)]),
            update(&TEMP, UPDATE_REPLACE, &[(T0 + 3 * S, 30.0), (T0 + 100 * S, 1.0)]),
            update(&TEMP, UPDATE_UPDATE, &[(T0 + 20 * S, 20.0)]),
            update(&FIXED, UPDATE_INSERT, &[(T0, 1.0)]),
            update(&PLAIN, UPDATE_INSERT, &[(T0, 1.0)]),
            update(&mode(), UPDATE_INSERT, &[(T0, 1.0)]),
            update(&TEMP, 7, &[(T0, 1.0)]),
        ])
        .unwrap()
        .unwrap();
    assert_eq!(r[0].1, vec![status::BAD_ENTRY_EXISTS]);
    assert_eq!(r[1].1, vec![status::GOOD_ENTRY_REPLACED, status::BAD_NO_ENTRY_EXISTS]);
    assert_eq!(r[2].1, vec![status::GOOD_ENTRY_INSERTED]);
    assert_eq!(r[3].0, status::BAD_NOT_WRITABLE);
    assert_eq!(r[4].0, status::BAD_HISTORY_OPERATION_UNSUPPORTED);
    // A Double into the history of a String.
    assert_eq!((r[5].0, r[5].1.clone()), (status::GOOD, vec![status::BAD_TYPE_MISMATCH]));
    assert_eq!(r[6].0, status::BAD_HISTORY_OPERATION_INVALID);

    // Paged read with bounds: 3 values per call.
    let details = raw(false, T0 + S / 2, T0 + 5 * S + S / 2, 3, true);
    let mut all = Vec::new();
    let mut cp = None;
    loop {
        let r = read_raw(&mut c, &details, 0, &[(TEMP, cp.clone())]).unwrap();
        assert!(r[0].values.len() <= 3);
        all.extend(r[0].values.clone());
        cp = r[0].continuation_point.clone();
        if cp.is_none() {
            break;
        }
    }
    let want: Vec<i64> = (0..=6).map(|i| T0 + i * S).collect();
    assert_eq!(times(&all), want);
    assert_eq!(all[3].value, Some(Variant::Double(30.0)));

    // Releasing a continuation point; one for another node is rejected.
    let r = read_raw(&mut c, &details, 0, &[(TEMP, None)]).unwrap();
    let cp = r[0].continuation_point.clone().unwrap();
    let r = c
        .history_read(ids::READ_RAW_MODIFIED_DETAILS_ENCODING, &details, 0, true, &[(TEMP, Some(cp.clone()))])
        .unwrap()
        .unwrap();
    assert_eq!((r[0].status, r[0].values.len()), (status::GOOD, 0));
    let r = read_raw(&mut c, &details, 0, &[(FIXED, Some(cp.clone()))]).unwrap();
    assert_eq!(r[0].status, status::BAD_CONTINUATION_POINT_INVALID);
    // The same continuation point is still good: it holds no server state.
    let r = read_raw(&mut c, &details, 0, &[(TEMP, Some(cp))]).unwrap();
    assert_eq!(times(&r[0].values), (3..=5).map(|i| T0 + i * S).collect::<Vec<_>>());

    // Modified values: the inserts and the replaced value, with their infos.
    let r = read_raw(&mut c, &raw(true, T0 + 2 * S, T0 + 30 * S, 0, false), 0, &[(TEMP, None)]).unwrap();
    assert_eq!(r[0].type_id, ids::HISTORY_MODIFIED_DATA_ENCODING);
    let mut want: Vec<i64> = (2..10).map(|i| T0 + i * S).chain([T0 + 3 * S, T0 + 20 * S]).collect();
    want.sort();
    assert_eq!(times(&r[0].values), want);
    assert_eq!(r[0].modifications.len(), r[0].values.len());
    let replaced = r[0].modifications.iter().position(|m| m.1 == UPDATE_REPLACE).unwrap();
    assert_eq!(r[0].values[replaced].value, Some(Variant::Double(3.0)));
    assert_eq!(r[0].modifications[replaced].2, "anonymous");

    // At time: exact, interpolated, before the first value.
    let at = encode(|w| {
        w.i32(3);
        w.i64(T0 + 4 * S);
        w.i64(T0 + 4 * S + S / 2);
        w.i64(T0 - S);
        w.bool(true);
    });
    let r = c.history_read(ids::READ_AT_TIME_DETAILS_ENCODING, &at, 0, false, &[(TEMP, None)]).unwrap().unwrap();
    let v = &r[0].values;
    assert_eq!(v[0].value, Some(Variant::Double(4.0)));
    assert_eq!((v[1].value.clone(), v[1].status), (Some(Variant::Double(4.5)), Some(miniua::history::INTERPOLATED)));
    assert_eq!(v[2].status, Some(status::BAD_NO_DATA));

    // Delete a range and single times.
    let del = encode(|w| {
        w.node_id(&TEMP);
        w.bool(false);
        w.i64(T0 + 5 * S);
        w.i64(T0 + 30 * S);
    });
    let at = encode(|w| {
        w.node_id(&TEMP);
        w.i32(2);
        w.i64(T0);
        w.i64(T0 + S / 3);
    });
    let r = c
        .history_update(&[(ids::DELETE_RAW_MODIFIED_DETAILS_ENCODING, del), (ids::DELETE_AT_TIME_DETAILS_ENCODING, at)])
        .unwrap()
        .unwrap();
    assert_eq!(r[0].0, status::GOOD);
    assert_eq!(r[1].1, vec![status::GOOD, status::BAD_NO_ENTRY_EXISTS]);
    let r = read_raw(&mut c, &raw(false, 1, T0 + 100 * S, 0, false), 0, &[(TEMP, None)]).unwrap();
    assert_eq!(times(&r[0].values), (1..5).map(|i| T0 + i * S).collect::<Vec<_>>());
    let _ = std::fs::remove_dir_all(dir);
}

/// AuditWriteUpdateEvents of Temp writes in the event history: (Time, NewValue).
fn write_events(c: &mut Client, max: u32, start: i64, end: i64, cp: Option<Vec<u8>>) -> HistoryResult {
    let mut spec = MonitorSpec::events(SERVER, 0, &["Time", "2100:NewValue"]);
    spec.event_where = vec![(14, vec![FilterOperand::Literal(Variant::NodeId(Box::new(NodeId::ns0(2100))))])];
    let details = spec.read_event_details(max, start, end);
    let mut r = c.history_read(ids::READ_EVENT_DETAILS_ENCODING, &details, 2, false, &[(SERVER, cp)]).unwrap().unwrap();
    r.remove(0)
}

fn new_values(r: &HistoryResult) -> Vec<f64> {
    r.events
        .iter()
        .map(|f| match &f[1] {
            Variant::Double(x) => *x,
            v => panic!("{v:?}"),
        })
        .collect()
}

#[test]
fn event_history_on_the_server_object() {
    let (addr, dir) = start("events", 50);
    let mut c = client(&addr);
    // The Server object announces HistoryRead in its EventNotifier, and the
    // HistoryServerCapabilities say what is supported.
    let v =
        c.read(&[(SERVER, 12), (NodeId::ns0(11242), 13), (NodeId::ns0(11274), 13), (NodeId::ns0(11193), 13)]).unwrap();
    assert_eq!(v[0].value, Some(Variant::Byte(5)));
    assert_eq!(v[1].value, Some(Variant::Boolean(true)));
    assert_eq!(v[2].value, Some(Variant::UInt32(10_000)));
    assert_eq!(v[3].value, Some(Variant::Boolean(true)));

    let before = now_ticks() - 1;
    for x in [1.0, 2.0, 3.0, 4.0, 5.0] {
        c.write(&[(TEMP, Variant::Double(x))]).unwrap();
    }
    let after = now_ticks() + 1;
    // Recorded with nobody subscribed to events.
    let r = write_events(&mut c, 0, before, after, None);
    assert_eq!(r.status, status::GOOD);
    assert_eq!(r.type_id, ids::HISTORY_EVENT_ENCODING);
    assert_eq!(new_values(&r), [1.0, 2.0, 3.0, 4.0, 5.0]);
    assert!(r.continuation_point.is_none());

    // Two per call with continuation points.
    let mut seen = Vec::new();
    let mut cp = None;
    loop {
        let r = write_events(&mut c, 2, before, after, cp);
        seen.extend(new_values(&r));
        cp = r.continuation_point;
        if cp.is_none() {
            break;
        }
    }
    assert_eq!(seen, [1.0, 2.0, 3.0, 4.0, 5.0]);
    // Reverse (start after end), the newest N with only an end time, the
    // oldest N with only a start time.
    assert_eq!(new_values(&write_events(&mut c, 0, after, before, None)), [5.0, 4.0, 3.0, 2.0, 1.0]);
    let r = write_events(&mut c, 2, 0, after, None);
    assert_eq!(new_values(&r), [5.0, 4.0]);
    assert!(r.continuation_point.is_none());
    assert_eq!(new_values(&write_events(&mut c, 2, before, 0, None)), [1.0, 2.0]);
    // Nothing in range, bad arguments, a variable is no notifier.
    assert_eq!(write_events(&mut c, 0, after, after + 10_000, None).status, status::GOOD_NO_DATA);
    assert_eq!(write_events(&mut c, 0, 0, after, None).status, status::BAD_INVALID_TIMESTAMP_ARGUMENT);
    let details = MonitorSpec::events(SERVER, 0, &["Message"]).read_event_details(0, before, after);
    let r = c.history_read(ids::READ_EVENT_DETAILS_ENCODING, &details, 2, false, &[(TEMP, None)]).unwrap().unwrap();
    assert_eq!(r[0].status, status::BAD_HISTORY_OPERATION_UNSUPPORTED);
    // The history keeps the newest 50.
    for x in 0..60 {
        c.write(&[(TEMP, Variant::Double(100.0 + x as f64))]).unwrap();
    }
    let r = write_events(&mut c, 0, before, now_ticks() + 1, None);
    assert_eq!(r.events.len(), 50);
    assert_eq!(new_values(&r)[49], 159.0);
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn history_update_audit_events() {
    let (addr, dir) = start("audit", 0);
    let mut c = client(&addr);
    let (sub, ..) = c.create_subscription(20.0, 300, 10).unwrap();
    let mut spec = MonitorSpec::events(
        SERVER,
        1,
        &[
            "EventType",
            "SourceName",
            "Status",
            "2104:ParameterDataTypeId",
            "3006:PerformInsertReplace",
            "3014:IsDeleteModified",
        ],
    );
    spec.event_where = vec![(14, vec![FilterOperand::Literal(Variant::NodeId(Box::new(NodeId::ns0(2104))))])];
    assert_eq!(c.monitor(sub, &[spec]).unwrap()[0].0, status::GOOD);
    let del = encode(|w| {
        w.node_id(&TEMP);
        w.bool(true);
        w.i64(T0);
        w.i64(T0 + S);
    });
    let r = c
        .history_update(&[
            update(&TEMP, UPDATE_INSERT, &[(T0, 1.0)]),
            update(&FIXED, UPDATE_INSERT, &[(T0, 1.0)]),
            (ids::DELETE_RAW_MODIFIED_DETAILS_ENCODING, del),
        ])
        .unwrap()
        .unwrap();
    assert_eq!(r[1].0, status::BAD_NOT_WRITABLE);
    let deadline = Instant::now() + Duration::from_secs(5);
    let mut events = Vec::new();
    let mut acks = Vec::new();
    while events.len() < 3 && Instant::now() < deadline {
        let p = c.publish(&acks).unwrap();
        acks = if p.message.is_keep_alive() { Vec::new() } else { vec![(p.subscription, p.message.seq)] };
        events.extend(p.message.events.into_iter().map(|e| e.1));
    }
    assert_eq!(events.len(), 3, "{events:?}");
    assert_eq!(events[0][0], Variant::NodeId(Box::new(NodeId::ns0(3006))));
    assert_eq!(events[0][1], Variant::string("Temp"));
    assert_eq!(events[0][2], Variant::Boolean(true));
    // UpdateDataDetails (680), the data type of the details.
    assert_eq!(events[0][3], Variant::NodeId(Box::new(NodeId::ns0(680))));
    assert_eq!(events[0][4], Variant::Int32(UPDATE_INSERT as i32));
    // A refused update is audited too.
    assert_eq!((events[1][1].clone(), events[1][2].clone()), (Variant::string("Fixed"), Variant::Boolean(false)));
    assert_eq!(events[2][0], Variant::NodeId(Box::new(NodeId::ns0(3014))));
    assert_eq!(events[2][5], Variant::Boolean(true));
    let _ = std::fs::remove_dir_all(dir);
}

// ------------------------------------------------------------ persistence

fn temp_cell(store: &miniua::reload::Store) -> Arc<miniua::value::ValueCell> {
    use miniua::address_space::{NodeKind, ValueSource};
    let space = store.load_full();
    match &space.get(&miniua::types::NodeId::Numeric(2, 1)).unwrap().kind {
        NodeKind::Variable { value: ValueSource::Cell(c), .. } => c.clone(),
        _ => unreachable!(),
    }
}

fn source_times(cell: &miniua::value::ValueCell) -> Vec<i64> {
    let (_, values, _) = cell.history().unwrap().window(0, i64::MAX);
    values.iter().map(|s| s.source_ts).collect()
}

/// The file of a variable: FNV-1a of "<namespace URI>;<identifier>".
fn file_of(dir: &Path, key: &str) -> PathBuf {
    let h = key.bytes().fold(0xcbf2_9ce4_8422_2325u64, |h, x| (h ^ x as u64).wrapping_mul(0x0100_0000_01b3));
    dir.join(format!("{h:016x}.fh"))
}

#[test]
fn history_survives_a_restart() {
    use miniua::persist::Persistence;
    use miniua::types::{status, Variant};
    let dir = std::env::temp_dir().join(format!("miniua-step31-persist-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("config")).unwrap();
    std::fs::write(dir.join("config/oven.json"), OVEN).unwrap();
    let hist = dir.join("history");
    let open = || miniua::reload::Store::open(&dir.join("config"), Default::default()).unwrap();

    // First run: 100 writes (more than the staging buffer), one pass in the middle.
    {
        let store = open();
        let mut p = Persistence::open(&hist).unwrap();
        p.pass(&store.load_full());
        let cell = temp_cell(&store);
        for t in 1..=100i64 {
            cell.write(&Variant::Double(t as f64), status::GOOD, t, t);
            if t == 50 {
                p.pass(&store.load_full());
            }
        }
        p.pass(&store.load_full());
    }
    let file = file_of(&hist, "urn:oven;i=1");
    let data = std::fs::read(&file).unwrap();
    assert!(data.starts_with(b"FUAH"), "{:?}", &data[..4]);
    // Every historized variable has its file, even without values.
    assert!(file_of(&hist, "urn:oven;s=Mode").exists());
    // Second run: everything is back (capacity 100); new writes evict the
    // oldest and are appended. A torn last record (a crash in the middle of
    // a write) is dropped.
    std::fs::OpenOptions::new().append(true).open(&file).unwrap().write_all(&[0, 1, 2]).unwrap();
    {
        let store = open();
        let mut p = Persistence::open(&hist).unwrap();
        p.pass(&store.load_full());
        let cell = temp_cell(&store);
        assert_eq!(source_times(&cell), (1..=100).collect::<Vec<_>>());
        for t in 101..=110i64 {
            cell.write(&Variant::Double(t as f64), status::GOOD, t, t);
        }
        p.pass(&store.load_full());
    }
    {
        let store = open();
        let mut p = Persistence::open(&hist).unwrap();
        p.pass(&store.load_full());
        let cell = temp_cell(&store);
        assert_eq!(source_times(&cell), (11..=110).collect::<Vec<_>>());
        let h = cell.history().unwrap();
        assert_eq!(h.window(0, i64::MAX).1[0].value, Variant::Double(11.0));
        // A HistoryUpdate delete rewrites the file.
        assert_eq!(h.delete_raw(false, 11, 61, &"op".into(), 0), 50);
        p.pass(&store.load_full());
    }
    {
        let store = open();
        Persistence::open(&hist).unwrap().pass(&store.load_full());
        let cell = temp_cell(&store);
        assert_eq!(source_times(&cell), (61..=110).collect::<Vec<_>>());
        // The deletions are in the modified history again.
        let q = miniua::history::RawQuery { modified: true, start: 1, end: 200, max: 0, bounds: false };
        let (mods, _) = cell.history().unwrap().read_raw(&q, None).unwrap();
        assert_eq!(mods.len(), 50);
        assert_eq!(mods[0].modification.as_ref().map(|m| (m.1, &*m.2)), Some((miniua::history::UPDATE_DELETE, "op")));
    }
    // A file of another variable put in its place is not trusted.
    std::fs::copy(file_of(&hist, "urn:oven;s=Mode"), &file).unwrap();
    {
        let store = open();
        Persistence::open(&hist).unwrap().pass(&store.load_full());
        assert!(source_times(&temp_cell(&store)).is_empty());
    }
    let _ = std::fs::remove_dir_all(&dir);
}

use std::io::Write as _;
