//! Step 32: aggregates. The aggregate functions over one interval in
//! process (averages, extremes, time-weighted values, bounds, quality,
//! statistics), the intervals of a processed read, HistoryRead with
//! ReadProcessedDetails over the network, the AggregateFunctions folders,
//! and monitored items with an AggregateFilter.

use fastua::client::{Client, MonitorSpec};
use fastua::codec::Writer;
use fastua::types::*;
use miniua::aggregates::{compute, id, intervals, Config, Interval, Window};
use std::net::TcpListener;
use std::path::PathBuf;
use std::time::{Duration, Instant};

// ------------------------------------------------------------ in process

const S: i64 = 10_000_000; // one second in ticks

fn s(t: i64, v: f64, st: u32) -> miniua::value::Sample {
    miniua::value::Sample { value: miniua::types::Variant::Double(v), status: st, source_ts: t * S, server_ts: t * S }
}

/// `agg` over `[start, end)` seconds of `data`, with the values around it
/// as bounds, the server's default configuration.
fn run(agg: u32, data: &[miniua::value::Sample], start: i64, end: i64) -> miniua::value::Sample {
    run_with(agg, data, start, end, &Config::default())
}

fn run_with(agg: u32, data: &[miniua::value::Sample], start: i64, end: i64, cfg: &Config) -> miniua::value::Sample {
    let before = data.iter().rfind(|x| x.source_ts < start * S);
    let after = data.iter().find(|x| x.source_ts >= end * S);
    let values: Vec<_> = data.iter().filter(|x| x.source_ts >= start * S && x.source_ts < end * S).cloned().collect();
    let w = Window { before, values: &values, after };
    let iv = Interval { start: start * S, end: end * S, partial: false, ts: start * S };
    compute(agg, miniua::types::builtin::DOUBLE, false, cfg, iv, &w)
}

fn val(s: &miniua::value::Sample) -> f64 {
    miniua::value::variant_as_f64(&s.value).unwrap()
}

#[test]
fn intervals_of_a_processed_read() {
    let v: Vec<_> = intervals(0, 25 * S, 10_000.0).collect();
    assert_eq!(v, vec![(0, 10 * S, false, 0), (10 * S, 20 * S, false, 10 * S), (20 * S, 25 * S, true, 20 * S)]);
    // Backwards: from the start time back, the timestamp is the interval's end.
    let r: Vec<_> = intervals(25 * S, 0, 10_000.0).collect();
    assert_eq!(r[0], (15 * S, 25 * S, false, 25 * S));
    assert_eq!(r[2], (0, 5 * S, true, 5 * S));
    // An interval of 0 (or longer than the range) is the whole range.
    assert_eq!(intervals(0, 25 * S, 0.0).count(), 1);
    assert_eq!(intervals(0, 25 * S, 60_000.0).collect::<Vec<_>>(), vec![(0, 25 * S, false, 0)]);
    assert_eq!(miniua::aggregates::interval_count(0, 25 * S, 10_000.0), 3);
    assert_eq!(miniua::aggregates::interval_count(25 * S, 0, 10_000.0), 3);
}

#[test]
fn aggregate_functions() {
    use miniua::history::{CALCULATED, INTERPOLATED, MULTI_VALUE};
    use miniua::types::status;
    let g = status::GOOD;
    let d = [s(0, 0.0, g), s(2, 10.0, g), s(4, 20.0, g), s(6, 20.0, g), s(10, 40.0, g)];
    let avg = run(id::AVERAGE, &d, 0, 10);
    // Average of 0, 10, 20, 20; a computed value, at the interval's start.
    assert_eq!((val(&avg), avg.status, avg.source_ts), (12.5, CALCULATED, 0));
    assert_eq!(val(&run(id::MINIMUM, &d, 0, 10)), 0.0);
    let max = run(id::MAXIMUM, &d, 0, 10);
    assert_eq!(val(&max), 20.0);
    // 20 twice: MultiValue.
    assert_eq!(max.status & MULTI_VALUE, MULTI_VALUE);
    assert_eq!(run(id::MAXIMUM_ACTUAL_TIME, &d, 0, 10).source_ts, 4 * S);
    assert_eq!(val(&run(id::RANGE, &d, 0, 10)), 20.0);
    assert_eq!(run(id::COUNT, &d, 0, 10).value, miniua::types::Variant::Int32(4));
    assert_eq!(val(&run(id::START, &d, 1, 10)), 10.0);
    assert_eq!(run(id::START, &d, 1, 10).source_ts, 2 * S);
    assert_eq!(val(&run(id::END, &d, 0, 10)), 20.0);
    assert_eq!(val(&run(id::DELTA, &d, 0, 10)), 20.0);
    assert_eq!(run(id::NUMBER_OF_TRANSITIONS, &d, 0, 10).value, miniua::types::Variant::Int32(2));
    // Interpolative at t = 1 s: between 0 and 10.
    let i = run(id::INTERPOLATIVE, &d, 1, 10);
    assert_eq!((val(&i), i.status), (5.0, INTERPOLATED));
    // A raw value at the start is not interpolated.
    assert_eq!(run(id::INTERPOLATIVE, &d, 2, 10).status, status::GOOD);
    // TimeAverage over [0, 10): trapezoids 10 + 30 + 40 + 120 = 200, / 10 s.
    assert_eq!(val(&run(id::TIME_AVERAGE, &d, 0, 10)), 20.0);
    assert_eq!(val(&run(id::TOTAL, &d, 0, 10)), 200.0);
    assert_eq!(val(&run(id::TIME_AVERAGE2, &d, 0, 10)), 20.0);
    assert_eq!(val(&run(id::TOTAL2, &d, 0, 10)), 200.0);
    // Bounds: the values at the start and end of [1, 5), interpolated.
    assert_eq!(val(&run(id::START_BOUND, &d, 1, 5)), 5.0);
    assert_eq!(val(&run(id::END_BOUND, &d, 1, 5)), 20.0);
    assert_eq!(val(&run(id::DELTA_BOUNDS, &d, 1, 5)), 15.0);
    // Minimum2 includes the interpolated start bound.
    assert_eq!(val(&run(id::MINIMUM2, &d, 1, 5)), 5.0);
    assert_eq!(val(&run(id::MINIMUM, &d, 1, 5)), 10.0);
    // Statistics of 0, 10, 20, 20.
    assert_eq!(val(&run(id::VARIANCE_POPULATION, &d, 0, 10)), 68.75);
    assert_eq!(val(&run(id::VARIANCE_SAMPLE, &d, 0, 10)), 275.0 / 3.0);
    assert_eq!(val(&run(id::STANDARD_DEVIATION_POPULATION, &d, 0, 10)), 68.75f64.sqrt());
    // No value in the interval.
    assert_eq!(run(id::AVERAGE, &d, 20, 30).status, status::BAD_NO_DATA);
    assert_eq!(run(id::COUNT, &d, 20, 30).value, miniua::types::Variant::Int32(0));
    assert_eq!(run(9999, &d, 0, 10).status, status::BAD_AGGREGATE_NOT_SUPPORTED);
}

#[test]
fn quality_and_configuration() {
    use miniua::types::{builtin, status, Variant};
    let (g, b) = (status::GOOD, 0x8000_0000);
    let d = [s(0, 1.0, g), s(4, 2.0, b), s(6, 3.0, g)];
    assert_eq!(val(&run(id::DURATION_GOOD, &d, 0, 10)), 8000.0);
    assert_eq!(val(&run(id::DURATION_BAD, &d, 0, 10)), 2000.0);
    assert_eq!(val(&run(id::PERCENT_GOOD, &d, 0, 10)), 80.0);
    assert_eq!(val(&run(id::PERCENT_BAD, &d, 0, 10)), 20.0);
    assert_eq!(run(id::WORST_QUALITY, &d, 0, 10).value, Variant::StatusCode(b));
    // The bad value is left out: Average of 1 and 3, and with the default
    // 100 % good required, the result is Uncertain.
    let avg = run(id::AVERAGE, &d, 0, 10);
    assert_eq!(val(&avg), 2.0);
    assert_eq!(avg.status & 0xFFFF_0000, status::UNCERTAIN_DATA_SUB_NORMAL);
    // With PercentGood 60: 2 of 3 values are good, the result is Good.
    let lenient = Config { use_server_defaults: false, percent_bad: 50, percent_good: 60, ..Config::default() };
    assert_eq!(lenient.revise(), Ok(lenient));
    assert_eq!(run_with(id::AVERAGE, &d, 0, 10, &lenient).status & 0xFFFF_0000, status::GOOD);
    // Uncertain values count as bad unless configured otherwise.
    let u = [s(0, 1.0, g), s(4, 5.0, status::UNCERTAIN_DATA_SUB_NORMAL)];
    assert_eq!(run(id::COUNT, &u, 0, 10).value, Variant::Int32(1));
    let keep = Config { use_server_defaults: false, treat_uncertain_as_bad: false, ..Config::default() };
    assert_eq!(run_with(id::COUNT, &u, 0, 10, &keep).value, Variant::Int32(2));
    // DurationInState on a 0 / 1 signal.
    let zero = [s(0, 0.0, g), s(3, 1.0, g), s(5, 0.0, g)];
    assert_eq!(val(&run(id::DURATION_IN_STATE_ZERO, &zero, 0, 10)), 8000.0);
    assert_eq!(val(&run(id::DURATION_IN_STATE_NON_ZERO, &zero, 0, 10)), 2000.0);
    // NaN values are not extremes; all NaN is no data.
    let nan = [s(1, f64::NAN, g), s(2, 5.0, g), s(3, 2.0, g)];
    assert_eq!(val(&run(id::MINIMUM, &nan, 0, 10)), 2.0);
    assert_eq!(val(&run(id::MAXIMUM, &nan, 0, 10)), 5.0);
    let all_nan = [s(1, f64::NAN, g), s(2, f64::NAN, g)];
    for agg in [id::MINIMUM, id::MAXIMUM_ACTUAL_TIME, id::RANGE, id::MINIMUM_ACTUAL_TIME2, id::MAXIMUM2] {
        assert_eq!(run(agg, &all_nan, 0, 10).status & 0xFFFF_0000, status::BAD_NO_DATA, "aggregate {agg}");
    }
    // Configurations: good + bad must cover 100 %.
    let bad = Config { use_server_defaults: false, percent_bad: 40, percent_good: 50, ..Config::default() };
    assert_eq!(bad.revise(), Err(status::BAD_AGGREGATE_CONFIGURATION_REJECTED));
    let defaults = Config { percent_good: 7, ..Config::default() };
    assert_eq!(defaults.revise(), Ok(Config::default()));
    // Which aggregates accept which types.
    assert!(miniua::aggregates::accepts(id::AVERAGE, builtin::DOUBLE));
    assert!(miniua::aggregates::accepts(id::AVERAGE, builtin::BOOLEAN));
    assert!(!miniua::aggregates::accepts(id::AVERAGE, builtin::STRING));
    assert!(miniua::aggregates::accepts(id::COUNT, builtin::STRING));
    assert!(!miniua::aggregates::accepts(id::DURATION_IN_STATE_ZERO, builtin::STRING));
    assert_eq!(miniua::aggregates::supported(&miniua::types::NodeId::ns0(2342)), Some(id::AVERAGE));
    assert_eq!(miniua::aggregates::supported(&miniua::types::NodeId::Numeric(1, 2342)), None);
    // Strings: Count and NumberOfTransitions look at the raw values.
    let st = |t: i64, v: &str| miniua::value::Sample {
        value: Variant::string(v),
        status: g,
        source_ts: t * S,
        server_ts: t * S,
    };
    let values = [st(1, "on"), st(2, "on"), st(3, "off"), st(4, "on")];
    let before = st(0, "off");
    let w = Window { before: Some(&before), values: &values, after: None };
    let iv = Interval { start: 0, end: 10 * S, partial: true, ts: 0 };
    let count = compute(id::COUNT, builtin::STRING, true, &Config::default(), iv, &w);
    assert_eq!(count.value, Variant::Int32(4));
    // A partial interval (the last one, shorter) is marked.
    assert_eq!(count.status & miniua::history::PARTIAL, miniua::history::PARTIAL);
    let transitions = compute(id::NUMBER_OF_TRANSITIONS, builtin::STRING, true, &Config::default(), iv, &w);
    assert_eq!(transitions.value, Variant::Int32(3));
}

// ------------------------------------------------------------ network

const OVEN: &str = r#"{ "Name": "Oven", "Namespace": "urn:oven",
  "Subscriptions": [ { "Name": "Data", "Items": [
    { "Name": "Temp", "NodeId": "i=1", "Type": "Double", "Historizing": true, "HistoryCapacity": 100000 },
    { "Name": "Mode", "NodeId": "s=Mode", "Type": "String", "Historizing": true },
    { "Name": "Plain", "NodeId": "i=3", "Type": "Double" } ] } ] }"#;

const TEMP: NodeId = NodeId::Numeric(2, 1);
const PLAIN: NodeId = NodeId::Numeric(2, 3);

fn mode() -> NodeId {
    NodeId::String(2, "Mode".into())
}

fn start(name: &str) -> (String, PathBuf) {
    use miniua::server::{Server, ServerConfig};
    let dir = std::env::temp_dir().join(format!("miniua-step32-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("config")).unwrap();
    std::fs::write(dir.join("config/oven.json"), OVEN).unwrap();
    let store = miniua::reload::Store::open(&dir.join("config"), Default::default()).unwrap();
    let pki = miniua::pki::Pki::open(&dir.join("pki"), "urn:test:step32", "localhost", true).unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap().to_string();
    let mut config = ServerConfig::all_endpoints(addr.clone(), format!("opc.tcp://{addr}"));
    config.anonymous = Some(miniua::users::Access::ReadWrite);
    let server = Server::new(store, config, pki, miniua::users::Users::default());
    std::thread::spawn(move || server.serve(listener));
    (addr, dir)
}

fn client(addr: &str) -> Client {
    let mut c = Client::connect(addr, &format!("opc.tcp://{addr}")).unwrap();
    c.create_session("step32").unwrap();
    c
}

fn encode(f: impl FnOnce(&mut Writer)) -> Vec<u8> {
    let mut buf = Vec::new();
    f(&mut Writer::new(&mut buf));
    buf
}

const T0: i64 = 133_000_000_000_000_000;

/// ReadProcessedDetails with an AggregateConfiguration.
fn processed(start: i64, end: i64, interval_ms: f64, aggs: &[u32], cfg: (bool, u8, u8)) -> Vec<u8> {
    encode(|w| {
        w.i64(start);
        w.i64(end);
        w.f64(interval_ms);
        w.i32(aggs.len() as i32);
        for &a in aggs {
            w.node_id(&NodeId::ns0(a));
        }
        w.bool(cfg.0); // useServerCapabilitiesDefaults
        w.bool(true);
        w.u8(cfg.1);
        w.u8(cfg.2);
        w.bool(false);
    })
}

const DEFAULTS: (bool, u8, u8) = (true, 100, 100);

fn values(r: &fastua::client::HistoryResult) -> Vec<Variant> {
    r.values.iter().map(|d| d.value.clone().unwrap_or(Variant::Empty)).collect()
}

#[test]
fn processed_history() {
    let (addr, dir) = start("processed");
    let mut c = client(&addr);
    let pts: Vec<(i64, f64)> = (0..10).map(|i| (T0 + i * S, i as f64)).collect();
    let body = encode(|w| {
        w.node_id(&TEMP);
        w.u32(1);
        w.i32(pts.len() as i32);
        for &(t, v) in &pts {
            w.data_value(&DataValue { source_timestamp: Some(t), ..DataValue::value(Variant::Double(v)) });
        }
    });
    c.history_update(&[(ids::UPDATE_DATA_DETAILS_ENCODING, body)]).unwrap().unwrap();
    c.write(&[(mode(), Variant::string("auto"))]).unwrap();

    let read = |c: &mut Client, details: &[u8], nodes: &[NodeId]| {
        let nodes: Vec<_> = nodes.iter().map(|n| (n.clone(), None)).collect();
        c.history_read(ids::READ_PROCESSED_DETAILS_ENCODING, details, 0, false, &nodes).unwrap()
    };
    // Average, Count, Maximum per 5 s interval: one aggregate per node.
    let d = processed(T0, T0 + 10 * S, 5000.0, &[2342, 2352, 2347], DEFAULTS);
    let r = read(&mut c, &d, &[TEMP, TEMP, TEMP]).unwrap();
    assert_eq!(values(&r[0]), vec![Variant::Double(2.0), Variant::Double(7.0)]);
    assert_eq!(values(&r[1]), vec![Variant::Int32(5), Variant::Int32(5)]);
    assert_eq!(values(&r[2]), vec![Variant::Double(4.0), Variant::Double(9.0)]);
    assert_eq!(r[0].values.iter().map(|d| d.source_timestamp.unwrap()).collect::<Vec<_>>(), vec![T0, T0 + 5 * S]);
    assert_eq!(r[0].values[0].status, Some(miniua::history::CALCULATED));
    assert_eq!(r[0].type_id, ids::HISTORY_DATA_ENCODING);
    // Backwards, with a partial last interval: 10 s back by 4 s.
    let d = processed(T0 + 10 * S, T0, 4000.0, &[2352], DEFAULTS);
    let r = read(&mut c, &d, &[TEMP]).unwrap();
    assert_eq!(values(&r[0]), vec![Variant::Int32(4), Variant::Int32(4), Variant::Int32(2)]);
    assert_eq!(r[0].values[0].source_timestamp, Some(T0 + 10 * S));
    let partial = r[0].values[2].status.unwrap();
    assert_eq!(partial & miniua::history::PARTIAL, miniua::history::PARTIAL);

    // Errors: a fault for the whole request, or a status per node.
    let d = processed(T0, T0 + 10 * S, 5000.0, &[2342], DEFAULTS);
    assert_eq!(read(&mut c, &d, &[TEMP, TEMP]), Err(status::BAD_AGGREGATE_LIST_MISMATCH));
    let d = processed(T0, T0, 5000.0, &[2342], DEFAULTS);
    assert_eq!(read(&mut c, &d, &[TEMP]), Err(status::BAD_INVALID_TIMESTAMP_ARGUMENT));
    let d = processed(T0, T0 + 10 * S, 5000.0, &[2342], (false, 40, 50));
    assert_eq!(read(&mut c, &d, &[TEMP]), Err(status::BAD_AGGREGATE_CONFIGURATION_REJECTED));
    let d = processed(T0, T0 + 10 * S, 5000.0, &[9999, 2342, 2352, 2342], DEFAULTS);
    let r = read(&mut c, &d, &[TEMP, mode(), mode(), PLAIN]).unwrap();
    assert_eq!(r[0].status, status::BAD_AGGREGATE_NOT_SUPPORTED);
    assert_eq!(r[1].status, status::BAD_AGGREGATE_INVALID_INPUTS);
    assert_eq!(r[2].status, status::GOOD);
    assert_eq!(r[3].status, status::BAD_HISTORY_OPERATION_UNSUPPORTED);

    // More intervals than one response holds (10 000): a continuation point.
    let d = processed(T0, T0 + 15 * S, 1.0, &[2352], DEFAULTS);
    let r = read(&mut c, &d, &[TEMP]).unwrap();
    assert_eq!(r[0].values.len(), 10_000);
    // One value in the first millisecond of each second.
    assert_eq!(r[0].values[0].value, Some(Variant::Int32(1)));
    assert_eq!(r[0].values[1].value, Some(Variant::Int32(0)));
    let cp = r[0].continuation_point.clone().expect("a continuation point");
    let r = c.history_read(ids::READ_PROCESSED_DETAILS_ENCODING, &d, 0, false, &[(TEMP, Some(cp))]).unwrap().unwrap();
    assert_eq!(r[0].values.len(), 5_000);
    assert!(r[0].continuation_point.is_none());
    assert_eq!(r[0].values[0].source_timestamp, Some(T0 + 10 * S));
    // After the last value (9 s), no values.
    assert_eq!(r[0].values[0].value, Some(Variant::Int32(0)));

    // The functions are listed under ServerCapabilities.AggregateFunctions
    // and HistoryServerCapabilities.AggregateFunctions.
    let (_, _, targets) = c.browse(&NodeId::ns0(2997), 0).unwrap();
    assert!(
        targets.contains(&NodeId::ns0(2342)) && targets.len() == miniua::aggregates::FUNCTIONS.len(),
        "{targets:?}"
    );
    let (_, _, targets) = c.browse(&NodeId::ns0(ids::HISTORY_AGGREGATE_FUNCTIONS), 0).unwrap();
    assert!(targets.contains(&NodeId::ns0(2343)));
    let v = c.read(&[(NodeId::ns0(2342), 3), (NodeId::ns0(2342), 1)]).unwrap();
    assert_eq!(v[0].value, Some(Variant::QualifiedName(Box::new(QualifiedName { ns: 0, name: "Average".into() }))));
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn aggregate_filter_on_monitored_items() {
    let (addr, dir) = start("items");
    let mut c = client(&addr);
    let (sub, ..) = c.create_subscription(20.0, 300, 10).unwrap();
    let agg = |node: NodeId, handle: u32, f: u32| MonitorSpec {
        aggregate: Some((0, f, 200.0)),
        queue_size: 10,
        ..MonitorSpec::value(node, handle)
    };
    let mut on_name = agg(TEMP, 5, 2342);
    on_name.attribute = 3;
    let r = c
        .monitor(
            sub,
            &[
                agg(TEMP, 1, 2342),
                agg(PLAIN, 2, 2342),
                agg(TEMP, 3, 9999),
                agg(TEMP, 4, 2352),
                agg(mode(), 6, 2342),
                on_name,
            ],
        )
        .unwrap();
    let codes: Vec<u32> = r.iter().map(|x| x.0).collect();
    assert_eq!(
        codes,
        vec![
            status::GOOD,
            status::BAD_MONITORED_ITEM_FILTER_UNSUPPORTED,
            status::BAD_AGGREGATE_NOT_SUPPORTED,
            status::GOOD,
            status::BAD_AGGREGATE_INVALID_INPUTS,
            status::BAD_FILTER_NOT_ALLOWED
        ],
        "{codes:08X?}"
    );
    // Sampled ten times per processing interval.
    assert!(r[0].2 <= 20.0 + 1e-9, "sampling {}", r[0].2);
    // Write during a few intervals; collect the averages and counts.
    let deadline = Instant::now() + Duration::from_millis(1500);
    let (mut avgs, mut counts) = (Vec::new(), Vec::new());
    let mut acks = Vec::new();
    let mut x = 0.0;
    while Instant::now() < deadline {
        x += 1.0;
        c.write(&[(TEMP, Variant::Double(x))]).unwrap();
        let p = c.publish(&acks).unwrap();
        acks = vec![(sub, p.message.seq)];
        for (h, dv) in &p.message.data {
            match h {
                1 => avgs.push(dv.clone()),
                4 => counts.push(dv.clone()),
                _ => {}
            }
        }
    }
    assert!(avgs.len() >= 3, "{avgs:?}");
    // One result per interval, 200 ms apart, at the interval's start.
    let ts: Vec<i64> = avgs.iter().map(|d| d.source_timestamp.unwrap()).collect();
    assert!(ts.windows(2).all(|w| w[1] - w[0] == 2_000_000), "{ts:?}");
    let good: Vec<_> = avgs.iter().filter(|d| d.status == Some(miniua::history::CALCULATED)).collect();
    assert!(good.len() >= 2, "{avgs:?}");
    assert!(counts.iter().any(|d| matches!(d.value, Some(Variant::Int32(n)) if n > 0)), "{counts:?}");
    let _ = std::fs::remove_dir_all(dir);
}
