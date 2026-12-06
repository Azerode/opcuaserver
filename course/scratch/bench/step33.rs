//! Benchmark of step 33: alarms and conditions, in process. A write of a
//! Double variable with a limit alarm whose value stays in its band (the
//! hook's cost when nothing changes), a write that crosses a limit every
//! time (a state change and its event, nobody listening), the same with one
//! event item receiving the events, and a ConditionRefresh per retained
//! condition. For your crate (`miniua`) and for fastua.
//! `cargo course scratch bench 33`.

mod common;

use common::{best_of, black_box, ns_per_op, report, Row};

/// Conditions in the refresh measure.
const N: u32 = 100;

macro_rules! measure {
    ($ua:ident) => {{
        use std::sync::Arc;
        use $ua::alarms::{AlarmConfig, AlarmKind, Alarms, Condition};
        use $ua::events::{parse_filter, EventBus, EventItem};
        use $ua::types::{builtin, status, NodeId, Variant};
        use $ua::value::ValueCell;
        let cfg = || AlarmConfig {
            kind: AlarmKind::Limit { low_low: None, low: None, high: Some(80.0), high_high: None },
            severity: 700,
            message: None,
            deadband: 0.0,
            max_time_shelved_ms: None,
            latching: false,
        };
        // The filter bytes a client sends: EventId, Message, ActiveState/Id.
        let spec = fastua::client::MonitorSpec::events(
            fastua::types::NodeId::ns0(2253),
            1,
            &["EventId", "Message", "ActiveState/Id"],
        );
        let bytes = spec.read_event_details(0, 0, 0)[20..].to_vec();
        let new_item = |bus: &Arc<EventBus>| {
            let (filter, _) = parse_filter(&bytes).unwrap();
            let server = NodeId::ns0(2253);
            EventItem::new(1, 1, $ua::subscription::MODE_REPORTING, server, filter, 10_000, true, bus.clone())
        };
        let bus = Arc::new(EventBus::default());
        let cell = ValueCell::new(builtin::DOUBLE, 0);
        let c = Arc::new(Condition::new(NodeId::Numeric(2, 1000), NodeId::Numeric(2, 1), "Temp", cfg(), bus.clone()));
        cell.set_alarm(Some(c));
        let mut t = 0i64;
        // In the band: 50, 51, 50, 51... never above 80.
        let normal = ns_per_op(1_000_000, || {
            t += 1;
            cell.write(black_box(&Variant::Double(50.0 + (t & 1) as f64)), status::GOOD, t, t);
        });
        // Crossing: 50, 90, 50, 90... every write changes ActiveState.
        let crossing = ns_per_op(200_000, || {
            t += 1;
            cell.write(black_box(&Variant::Double(50.0 + 40.0 * (t & 1) as f64)), status::GOOD, t, t);
        });
        // The same with one event item that pulls the event.
        let mut item = new_item(&bus);
        let listened = ns_per_op(200_000, || {
            t += 1;
            cell.write(black_box(&Variant::Double(50.0 + 40.0 * (t & 1) as f64)), status::GOOD, t, t);
            item.poll();
            item.clear();
        });
        // ConditionRefresh: N active conditions, framed by start and end.
        let alarms = Alarms::default();
        let rbus = Arc::new(EventBus::default());
        for i in 0..N {
            let (c, _) = alarms.upsert(NodeId::Numeric(2, 1000 + i), NodeId::Numeric(2, i), "V", cfg(), &rbus);
            c.evaluate(&Variant::Double(90.0), status::GOOD, 1);
        }
        let mut refreshed = new_item(&rbus);
        refreshed.subscription = 7;
        let refresh = ns_per_op(2_000, || {
            alarms.refresh(&rbus, (7, 0));
            refreshed.poll();
            refreshed.clear();
        }) / N as f64;
        [normal, crossing, listened, refresh]
    }};
}

fn main() {
    let (yours, fastua) = (measure!(miniua), measure!(fastua));
    let (yours, fastua) = (best_of(yours, measure!(miniua)), best_of(fastua, measure!(fastua)));
    let what = [
        ("Write in the band (alarm hook)", "ns"),
        ("Write crossing a limit, no listener", "ns"),
        ("Write crossing a limit, one event item", "ns"),
        ("ConditionRefresh, per condition", "ns"),
    ];
    let rows: Vec<Row> = what
        .iter()
        .zip(yours.iter().zip(fastua))
        .map(|(&(what, unit), (&yours, fastua))| Row { what, unit, yours, fastua })
        .collect();
    report("Step 33: alarms and conditions, in process", &rows);
}
