//! Step 33: alarms and conditions. Conditions in process (limit levels with
//! a deadband, acknowledge and confirm, retain, enable, shelving and its
//! timer, branches, suppression, out of service, silence, latch), then over
//! the network: limit and off-normal alarms raised by writes, the condition
//! methods through Call, ConditionRefresh, a reload that keeps the state,
//! and a dialog condition.

use fastua::client::{Client, FilterOperand, MonitorSpec};
use fastua::types::status::*;
use fastua::types::*;
use miniua::alarms::types::*;
use miniua::events::types::*;
use std::net::TcpListener;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

// ------------------------------------------------------------ in process

fn limits() -> miniua::alarms::AlarmConfig {
    use miniua::alarms::{AlarmConfig, AlarmKind};
    AlarmConfig {
        kind: AlarmKind::Limit { low_low: Some(0.0), low: Some(10.0), high: Some(80.0), high_high: Some(95.0) },
        severity: 700,
        message: None,
        deadband: 2.0,
        max_time_shelved_ms: Some(60_000.0),
        latching: false,
    }
}

/// Fields the in-process tests watch on the bus.
const WATCHED: [&str; 7] =
    ["EventId", "ActiveState/Id", "AckedState/Id", "Retain", "LimitState/CurrentState", "BranchId", "Message"];

/// An event item on `bus` selecting [`WATCHED`] (filter bytes as a client
/// encodes them).
fn watch(bus: &Arc<miniua::events::EventBus>) -> miniua::events::EventItem {
    let spec = MonitorSpec::events(NodeId::ns0(2253), 1, &WATCHED);
    let bytes = spec.read_event_details(0, 0, 0)[20..].to_vec();
    let (filter, r) = miniua::events::parse_filter(&bytes).unwrap();
    assert!(r.is_good(), "{:?}", r.select);
    let node = miniua::types::NodeId::ns0(2253);
    miniua::events::EventItem::new(1, 1, miniua::subscription::MODE_REPORTING, node, filter, 100, true, bus.clone())
}

/// The events the item received since the last call.
fn events(item: &mut miniua::events::EventItem) -> Vec<Vec<miniua::types::Variant>> {
    item.poll();
    let mut buf = Vec::new();
    let n = item.write(&mut miniua::codec::Writer::new(&mut buf), 1000, 1 << 20);
    let mut r = miniua::codec::Reader::new(&buf);
    (0..n)
        .map(|_| {
            r.u32().unwrap();
            r.array(1, |r| r.variant()).unwrap()
        })
        .collect()
}

fn event_id(e: &[miniua::types::Variant]) -> Vec<u8> {
    match &e[0] {
        miniua::types::Variant::ByteString(Some(b)) => b.to_vec(),
        v => panic!("{v:?}"),
    }
}

fn condition(cfg: miniua::alarms::AlarmConfig) -> (Arc<miniua::events::EventBus>, miniua::alarms::Condition) {
    use miniua::types::NodeId;
    let bus = Arc::new(miniua::events::EventBus::default());
    let c = miniua::alarms::Condition::new(NodeId::Numeric(2, 1000), NodeId::Numeric(2, 1), "Temp", cfg, bus.clone());
    (bus, c)
}

#[test]
fn limit_alarm_in_process() {
    use miniua::types::{status, Variant as V};
    let (bus, c) = condition(limits());
    let mut item = watch(&bus);
    let temp = |v: f64, t: i64| c.evaluate(&V::Double(v), status::GOOD, t);
    temp(50.0, 1);
    assert!(events(&mut item).is_empty(), "normal: no event");
    // (active, acked, confirmed, enabled)
    assert_eq!(c.summary(), (false, true, true, true));
    temp(85.0, 2);
    let ev = events(&mut item);
    assert_eq!(ev.len(), 1);
    assert_eq!((&ev[0][1], &ev[0][2], &ev[0][3]), (&V::Boolean(true), &V::Boolean(false), &V::Boolean(true)));
    assert_eq!(ev[0][4], V::LocalizedText(Box::new(miniua::types::LocalizedText::new("High"))));
    assert_eq!(c.summary(), (true, false, false, true));
    // Inside the deadband: no change; beyond HighHigh: a new event.
    temp(79.0, 3);
    assert!(events(&mut item).is_empty());
    temp(97.0, 4);
    let ev = events(&mut item);
    assert_eq!(ev[0][4], V::LocalizedText(Box::new(miniua::types::LocalizedText::new("HighHigh"))));
    // Only the last EventId is acknowledged.
    let id = event_id(&ev[0]);
    assert_eq!(c.acknowledge(b"nope", "", "bob"), Err(BAD_EVENT_ID_UNKNOWN));
    assert_eq!(c.acknowledge(&id, "seen", "bob"), Ok(()));
    let ev = events(&mut item);
    assert_eq!(ev[0][2], V::Boolean(true));
    let id = event_id(&ev[0]);
    assert_eq!(c.acknowledge(&id, "", "bob"), Err(BAD_CONDITION_BRANCH_ALREADY_ACKED));
    assert_eq!(c.confirm(&id, "", "bob"), Ok(()));
    let id = event_id(&events(&mut item)[0]);
    assert_eq!(c.confirm(&id, "", "bob"), Err(BAD_CONDITION_BRANCH_ALREADY_CONFIRMED));
    assert_eq!(c.summary(), (true, true, true, true));
    // Back to normal, acknowledged and confirmed: no longer retained.
    temp(50.0, 5);
    let ev = events(&mut item);
    assert_eq!((&ev[0][1], &ev[0][3]), (&V::Boolean(false), &V::Boolean(false)));
    // Enable and Disable.
    assert_eq!(c.enable(true, "bob"), Err(BAD_CONDITION_ALREADY_ENABLED));
    assert_eq!(c.enable(false, "bob"), Ok(()));
    let id = event_id(&events(&mut item)[0]);
    assert_eq!(c.add_comment(&id, "x", "bob"), Err(BAD_CONDITION_DISABLED));
    temp(99.0, 6);
    assert!(events(&mut item).is_empty(), "disabled: no event");
    assert_eq!(c.enable(true, "bob"), Ok(()));
    // Enabled again, the current value counts.
    let ev = events(&mut item);
    assert_eq!(ev.last().unwrap()[1], V::Boolean(true));
    // Off-normal: active while the value differs from Normal.
    use miniua::alarms::{AlarmConfig, AlarmKind};
    let (bus, valve) = condition(AlarmConfig {
        kind: AlarmKind::OffNormal { normal: 0.0 },
        message: Some("Valve open".into()),
        ..limits()
    });
    let mut item = watch(&bus);
    valve.evaluate(&V::Boolean(true), status::GOOD, 1);
    let ev = events(&mut item);
    assert_eq!(ev[0][6], V::LocalizedText(Box::new(miniua::types::LocalizedText::new("Valve open"))));
    assert_eq!(valve.type_id(), OFF_NORMAL_ALARM_TYPE);
}

#[test]
fn shelving_branches_and_states_in_process() {
    use miniua::alarms::ShelveRequest::*;
    use miniua::types::{now_ticks, status, NodeId, Variant as V};
    let alarms = miniua::alarms::Alarms::default();
    let bus = Arc::new(miniua::events::EventBus::default());
    let (c, new) = alarms.upsert(NodeId::Numeric(2, 1000), NodeId::Numeric(2, 1), "Temp", limits(), &bus);
    assert!(new);
    let mut item = watch(&bus);
    assert_eq!(c.shelve(Unshelve, "", "bob"), Err(BAD_CONDITION_NOT_SHELVED));
    // MaxTimeShelved is 60 s.
    assert_eq!(c.shelve(Timed(0.0), "", "bob"), Err(BAD_SHELVING_TIME_OUT_OF_RANGE));
    assert_eq!(c.shelve(Timed(120_000.0), "", "bob"), Err(BAD_SHELVING_TIME_OUT_OF_RANGE));
    assert_eq!(c.shelve(Timed(1_000.0), "maintenance", "bob"), Ok(()));
    assert!(c.shelved());
    assert_eq!(c.shelve(Timed(1_000.0), "", "bob"), Err(BAD_CONDITION_ALREADY_SHELVED));
    // The server's 1 s timer ends a timed shelve.
    alarms.tick(now_ticks());
    assert!(c.shelved());
    alarms.tick(now_ticks() + 20_000_000);
    assert!(!c.shelved());
    assert_eq!(events(&mut item).len(), 2);
    // One-shot: until the alarm returns to normal.
    assert_eq!(c.shelve(OneShot, "", "bob"), Ok(()));
    c.evaluate(&V::Double(90.0), status::GOOD, 1);
    assert!(c.shelved());
    c.evaluate(&V::Double(50.0), status::GOOD, 2);
    assert!(!c.shelved());

    // Branches: active, normal but unacknowledged, active again: the first
    // occurrence becomes a branch with its own BranchId and EventIds.
    let (_, c) = condition(limits());
    let bus = Arc::new(miniua::events::EventBus::default());
    let (c2, _) = alarms.upsert(NodeId::Numeric(2, 2000), NodeId::Numeric(2, 2), "Level", limits(), &bus);
    drop(c);
    let c = c2;
    let mut item = watch(&bus);
    c.evaluate(&V::Double(90.0), status::GOOD, 1);
    let first = event_id(&events(&mut item)[0]);
    c.evaluate(&V::Double(50.0), status::GOOD, 2);
    assert_eq!(c.branch_count(), 0);
    events(&mut item);
    c.evaluate(&V::Double(90.0), status::GOOD, 3);
    assert_eq!(c.branch_count(), 1);
    let ev = events(&mut item);
    let null = V::NodeId(Box::new(miniua::types::NodeId::NULL));
    let branch = ev.iter().find(|e| e[5] != null).expect("a branch event");
    assert_eq!(branch[3], V::Boolean(true));
    assert_eq!(c.acknowledge(&first, "", "bob"), Err(BAD_EVENT_ID_UNKNOWN));
    assert_eq!(c.acknowledge(&event_id(branch), "old one", "bob"), Ok(()));
    // The branch is acknowledged on its own; the condition is not.
    assert_eq!(c.summary(), (true, false, false, true));
    let ev = events(&mut item);
    assert_eq!(ev[0][5], branch[5]);
    assert_eq!(c.confirm(&event_id(&ev[0]), "", "bob"), Ok(()));
    assert_eq!(c.branch_count(), 0);
    // Acknowledged and confirmed: reported once more, not retained.
    let ev = events(&mut item);
    assert_eq!((&ev[0][5], &ev[0][3]), (&branch[5], &V::Boolean(false)));

    // ConditionRefresh: framed by RefreshStart and RefreshEnd, for one
    // subscription only; conditions that are not retained are left out.
    let mut refreshed = watch(&bus);
    refreshed.subscription = 7;
    alarms.refresh(&bus, (7, 0));
    let ev = events(&mut refreshed);
    // Both conditions of the map are still retained (Temp is unacknowledged
    // since the one-shot shelve, Level is active), so: start, 2, end.
    assert_eq!(ev.len(), 4, "start, the two retained conditions, end");
    assert!(events(&mut item).is_empty(), "another subscription sees nothing");

    // Suppression, out of service, silence, latch.
    let (_, c) = condition(miniua::alarms::AlarmConfig { latching: true, ..limits() });
    assert_eq!(c.set_state(SUPPRESS2, "night", "bob"), Ok(()));
    assert_eq!(c.set_state(REMOVE_FROM_SERVICE, "", "bob"), Ok(()));
    // (suppressed, out of service, silenced, latched)
    assert_eq!(c.states(), (true, true, false, false));
    assert_eq!(c.set_state(UNSUPPRESS, "", "bob"), Ok(()));
    assert_eq!(c.set_state(PLACE_IN_SERVICE2, "", "bob"), Ok(()));
    c.evaluate(&V::Double(90.0), status::GOOD, 1);
    assert_eq!(c.set_state(SILENCE, "", "bob"), Ok(()));
    assert_eq!(c.states(), (false, false, true, true));
    // Latched: active after the value returns to normal, until Reset.
    assert_eq!(c.set_state(RESET, "", "bob"), Err(BAD_INVALID_STATE));
    c.evaluate(&V::Double(50.0), status::GOOD, 2);
    assert!(c.summary().0);
    assert_eq!(c.set_state(RESET2, "ok", "bob"), Ok(()));
    assert!(!c.summary().0);
    c.evaluate(&V::Double(90.0), status::GOOD, 3);
    assert_eq!(c.states(), (false, false, false, true), "a new occurrence is not silenced");
}

// ------------------------------------------------------------ network

const PLANT: &str = r#"{ "Name": "Plant", "Namespace": "urn:plant",
  "Subscriptions": [ { "Name": "Data", "Items": [
    { "Name": "Temp", "NodeId": "i=1", "Type": "Double",
      "Alarm": { "LowLow": 0, "Low": 10, "High": 80, "HighHigh": 95, "Severity": 700, "Deadband": 2 } },
    { "Name": "Valve", "NodeId": "i=2", "Type": "Boolean",
      "Alarm": { "Normal": false, "Severity": 300, "Message": "Valve open" } },
    { "Name": "Restart", "NodeId": "i=3", "Type": "Int32",
      "Dialog": { "Prompt": "Restart the line?", "Options": ["Yes", "No"], "Default": 1, "Ok": 0, "Cancel": 1 } } ] } ] }"#;

fn start(name: &str) -> (String, Arc<miniua::reload::Store>, PathBuf) {
    use miniua::server::{Server, ServerConfig};
    let dir = std::env::temp_dir().join(format!("miniua-step33-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("config")).unwrap();
    std::fs::write(dir.join("config/plant.json"), PLANT).unwrap();
    let store = miniua::reload::Store::open(&dir.join("config"), Default::default()).unwrap();
    let pki = miniua::pki::Pki::open(&dir.join("pki"), "urn:test:step33", "localhost", true).unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap().to_string();
    let mut config = ServerConfig::all_endpoints(addr.clone(), format!("opc.tcp://{addr}"));
    config.anonymous = Some(miniua::users::Access::ReadWrite);
    let server = Server::new(store.clone(), config, pki, miniua::users::Users::default());
    std::thread::spawn(move || server.serve(listener));
    (addr, store, dir)
}

fn client(addr: &str) -> Client {
    let mut c = Client::connect(addr, &format!("opc.tcp://{addr}")).unwrap();
    c.create_session("operator").unwrap();
    c
}

const SERVER: NodeId = NodeId::Numeric(0, 2253);
const FIELDS: [&str; 11] = [
    "EventType",
    "Message",
    "Severity",
    "ConditionId",
    "EventId",
    "ActiveState/Id",
    "AckedState/Id",
    "Retain",
    "LimitState/CurrentState",
    "EnabledState/Id",
    "ClientUserId",
];

fn text(v: &Variant) -> String {
    match v {
        Variant::String(Some(s)) => s.to_string(),
        Variant::LocalizedText(t) => t.text.as_deref().unwrap_or("").to_string(),
        other => format!("{other:?}"),
    }
}

/// Publishes until `n` events arrived (or 5 s passed).
fn collect(c: &mut Client, n: usize) -> Vec<Vec<Variant>> {
    let deadline = Instant::now() + Duration::from_secs(5);
    let mut out = Vec::new();
    let mut acks = Vec::new();
    while out.len() < n && Instant::now() < deadline {
        let p = c.publish(&acks).unwrap();
        acks.clear();
        if !p.message.is_keep_alive() {
            acks.push((p.subscription, p.message.seq));
        }
        out.extend(p.message.events.into_iter().map(|e| e.1));
    }
    out
}

/// Call with one object/method pair: (status, input argument results).
fn call(c: &mut Client, object: &NodeId, method: u32, args: &[Variant]) -> (u32, Vec<u32>) {
    use fastua::codec::Reader;
    let (ty, body) = c
        .call(ids::CALL_REQUEST, |w| {
            w.i32(1);
            w.node_id(object);
            w.node_id(&NodeId::ns0(method));
            w.i32(args.len() as i32);
            args.iter().for_each(|a| w.variant(a));
        })
        .unwrap();
    assert_eq!(ty, ids::CALL_RESPONSE);
    let mut r = Reader::new(body);
    fastua::client::skip_response_header(&mut r).unwrap();
    let mut out = r
        .array(1, |r| {
            let code = r.u32()?;
            let args = r.array(4, |r| r.u32())?;
            r.array(1, |r| r.diagnostic_info())?;
            r.array(1, |r| r.variant())?;
            Ok((code, args))
        })
        .unwrap();
    out.pop().unwrap()
}

fn comment(s: &str) -> Variant {
    Variant::LocalizedText(Box::new(LocalizedText::new(s)))
}

fn is_type(e: &[Variant], t: u32) -> bool {
    e[0] == Variant::NodeId(Box::new(NodeId::ns0(t)))
}

fn of_type(t: u32) -> Vec<(u32, Vec<FilterOperand>)> {
    vec![(14, vec![FilterOperand::Literal(Variant::NodeId(Box::new(NodeId::ns0(t))))])]
}

#[test]
fn limit_alarm_acknowledge_and_refresh() {
    let (addr, store, dir) = start("limit");
    let mut c = client(&addr);
    let temp = NodeId::Numeric(2, 1);
    let valve = NodeId::Numeric(2, 2);
    let temp_alarm = NodeId::String(2, "__alarm/i=1".into());
    // The condition is a node: <name>Alarm, of type ExclusiveLimitAlarmType.
    let v = c.read(&[(temp_alarm.clone(), 3)]).unwrap();
    assert_eq!(v[0].value, Some(Variant::QualifiedName(Box::new(QualifiedName { ns: 2, name: "TempAlarm".into() }))));

    let (sub, ..) = c.create_subscription(20.0, 300, 10).unwrap();
    // Everything but the audit events of the writes: Not(OfType(AuditEventType)).
    let mut spec = MonitorSpec::events(SERVER, 1, &FIELDS);
    spec.event_where = vec![
        (7, vec![FilterOperand::Element(1)]),
        (14, vec![FilterOperand::Literal(Variant::NodeId(Box::new(NodeId::ns0(AUDIT_EVENT_TYPE))))]),
    ];
    let r = c.monitor(sub, &[spec]).unwrap();
    assert_eq!(r[0].0, status::GOOD);
    let item = r[0].1;

    assert_eq!(c.write(&[(temp.clone(), Variant::Double(50.0))]).unwrap(), vec![status::GOOD]);
    assert_eq!(c.write(&[(temp.clone(), Variant::Double(85.0))]).unwrap(), vec![status::GOOD]);
    let ev = collect(&mut c, 1);
    assert_eq!(ev.len(), 1, "{ev:?}");
    let e = &ev[0];
    assert!(is_type(e, EXCLUSIVE_LIMIT_ALARM_TYPE), "{e:?}");
    assert_eq!(e[2], Variant::UInt16(700));
    assert_eq!(e[3], Variant::NodeId(Box::new(temp_alarm.clone())));
    assert_eq!((&e[5], &e[6], &e[7]), (&Variant::Boolean(true), &Variant::Boolean(false), &Variant::Boolean(true)));
    assert_eq!(text(&e[8]), "High");
    let event_id = e[4].clone();

    c.write(&[(temp.clone(), Variant::Double(79.0))]).unwrap();
    c.write(&[(temp.clone(), Variant::Double(97.0))]).unwrap();
    let ev = collect(&mut c, 1);
    assert_eq!(ev.len(), 1);
    assert_eq!(text(&ev[0][8]), "HighHigh");
    assert_eq!(call(&mut c, &temp_alarm, ACKNOWLEDGE, &[event_id, comment("late")]).0, BAD_EVENT_ID_UNKNOWN);
    let event_id = ev[0][4].clone();
    assert_eq!(call(&mut c, &temp_alarm, ACKNOWLEDGE, &[event_id.clone(), comment("seen")]).0, status::GOOD);
    let ev = collect(&mut c, 1);
    assert_eq!(ev[0][6], Variant::Boolean(true));
    assert_eq!(text(&ev[0][10]), "anonymous");
    assert_eq!(
        call(&mut c, &temp_alarm, ACKNOWLEDGE, &[ev[0][4].clone(), comment("")]).0,
        BAD_CONDITION_BRANCH_ALREADY_ACKED
    );
    assert_eq!(call(&mut c, &temp_alarm, ACKNOWLEDGE, std::slice::from_ref(&event_id)).0, BAD_ARGUMENTS_MISSING);
    let (code, args) = call(&mut c, &temp_alarm, ACKNOWLEDGE, &[Variant::UInt32(1), comment("")]);
    assert_eq!((code, args), (BAD_INVALID_ARGUMENT, vec![status::BAD_TYPE_MISMATCH, status::GOOD]));
    assert_eq!(call(&mut c, &temp_alarm, CONFIRM, &[ev[0][4].clone(), comment("ok")]).0, status::GOOD);
    collect(&mut c, 1);

    c.write(&[(valve.clone(), Variant::Boolean(true))]).unwrap();
    let ev = collect(&mut c, 1);
    assert!(is_type(&ev[0], OFF_NORMAL_ALARM_TYPE));
    assert_eq!(text(&ev[0][1]), "Valve open");
    assert_eq!(ev[0][2], Variant::UInt16(300));

    // ConditionRefresh: start, both retained conditions, end, to this subscription.
    assert_eq!(call(&mut c, &NodeId::ns0(CONDITION_TYPE), CONDITION_REFRESH, &[Variant::UInt32(sub)]).0, status::GOOD);
    let ev = collect(&mut c, 4);
    assert_eq!(ev.len(), 4, "{ev:?}");
    assert!(is_type(&ev[0], REFRESH_START_EVENT_TYPE));
    assert!(is_type(&ev[3], REFRESH_END_EVENT_TYPE));
    let mut conditions: Vec<String> = ev[1..3].iter().map(|e| format!("{:?}", e[3])).collect();
    conditions.sort();
    assert!(conditions[0].contains("i=1") && conditions[1].contains("i=2"), "{conditions:?}");
    let r2 = [Variant::UInt32(sub), Variant::UInt32(item)];
    assert_eq!(call(&mut c, &NodeId::ns0(CONDITION_TYPE), CONDITION_REFRESH2, &r2).0, status::GOOD);
    assert_eq!(collect(&mut c, 4).len(), 4);
    let bad = [Variant::UInt32(sub), Variant::UInt32(item + 100)];
    assert_eq!(call(&mut c, &NodeId::ns0(CONDITION_TYPE), CONDITION_REFRESH2, &bad).0, BAD_MONITORED_ITEM_ID_INVALID);
    assert_eq!(
        call(&mut c, &NodeId::ns0(CONDITION_TYPE), CONDITION_REFRESH, &[Variant::UInt32(sub + 100)]).0,
        BAD_SUBSCRIPTION_ID_INVALID
    );

    // Disable: one last event (not retained), then methods are refused.
    assert_eq!(call(&mut c, &temp_alarm, DISABLE, &[]).0, status::GOOD);
    let ev = collect(&mut c, 1);
    assert_eq!((&ev[0][7], &ev[0][9]), (&Variant::Boolean(false), &Variant::Boolean(false)));
    assert_eq!(call(&mut c, &temp_alarm, DISABLE, &[]).0, BAD_CONDITION_ALREADY_DISABLED);
    assert_eq!(call(&mut c, &temp_alarm, ADD_COMMENT, &[ev[0][4].clone(), comment("x")]).0, BAD_CONDITION_DISABLED);
    c.write(&[(temp.clone(), Variant::Double(5.0))]).unwrap();
    assert_eq!(call(&mut c, &temp_alarm, ENABLE, &[]).0, status::GOOD);
    let ev = collect(&mut c, 1);
    assert_eq!(text(&ev[0][8]), "Low");
    // Methods on a node that is not a condition.
    assert_eq!(call(&mut c, &temp, ENABLE, &[]).0, BAD_METHOD_INVALID);
    assert_eq!(call(&mut c, &NodeId::Numeric(2, 999), ENABLE, &[]).0, status::BAD_NODE_ID_UNKNOWN);

    // A reload keeps the condition's state and applies the new configuration.
    std::fs::write(dir.join("config/plant.json"), PLANT.replace("700", "900")).unwrap();
    store.reload().unwrap();
    c.write(&[(temp.clone(), Variant::Double(50.0))]).unwrap();
    c.write(&[(temp.clone(), Variant::Double(5.0))]).unwrap();
    let ev = collect(&mut c, 2);
    let low = ev.iter().rfind(|e| text(&e[8]) == "Low").expect("Low event after the reload");
    assert_eq!(low[2], Variant::UInt16(900));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn shelving_and_branches() {
    let (addr, _store, dir) = start("shelve");
    let mut c = client(&addr);
    let temp = NodeId::Numeric(2, 1);
    let temp_alarm = NodeId::String(2, "__alarm/i=1".into());
    let shelving = NodeId::String(2, "__alarm/i=1/ShelvingState".into());
    let v = c.read(&[(shelving.clone(), 3)]).unwrap();
    assert_eq!(
        v[0].value,
        Some(Variant::QualifiedName(Box::new(QualifiedName { ns: 0, name: "ShelvingState".into() })))
    );

    let (sub, ..) = c.create_subscription(20.0, 300, 10).unwrap();
    let fields =
        ["EventId", "BranchId", "Retain", "SuppressedOrShelved", "ShelvingState/CurrentState", "AckedState/Id"];
    let mut spec = MonitorSpec::events(SERVER, 1, &fields);
    spec.event_where = of_type(ALARM_CONDITION_TYPE);
    assert_eq!(c.monitor(sub, &[spec]).unwrap()[0].0, status::GOOD);

    let args = [Variant::Double(60_000.0), comment("maintenance")];
    assert_eq!(call(&mut c, &shelving, TIMED_SHELVE2, &args).0, status::GOOD);
    let ev = collect(&mut c, 1);
    assert_eq!(ev[0][3], Variant::Boolean(true));
    assert_eq!(text(&ev[0][4]), "TimedShelved");
    assert_eq!(call(&mut c, &shelving, TIMED_SHELVE, &[Variant::Double(1.0)]).0, BAD_CONDITION_ALREADY_SHELVED);
    assert_eq!(call(&mut c, &shelving, TIMED_SHELVE, &[]).0, BAD_ARGUMENTS_MISSING);
    assert_eq!(call(&mut c, &shelving, UNSHELVE, &[]).0, status::GOOD);
    let ev = collect(&mut c, 1);
    assert_eq!((&ev[0][3], text(&ev[0][4]).as_str()), (&Variant::Boolean(false), "Unshelved"));
    assert_eq!(call(&mut c, &shelving, UNSHELVE2, &[comment("")]).0, BAD_CONDITION_NOT_SHELVED);
    // The AlarmConditionType's own shelving methods, on the condition.
    assert_eq!(call(&mut c, &temp_alarm, ALARM_ONE_SHOT_SHELVE, &[]).0, status::GOOD);
    assert_eq!(text(&collect(&mut c, 1)[0][4]), "OneShotShelved");
    assert_eq!(call(&mut c, &temp_alarm, ALARM_UNSHELVE, &[]).0, status::GOOD);
    collect(&mut c, 1);

    for v in [85.0, 50.0, 85.0] {
        c.write(&[(temp.clone(), Variant::Double(v))]).unwrap();
    }
    let ev = collect(&mut c, 4);
    assert_eq!(ev.len(), 4, "{ev:?}");
    let null = Variant::NodeId(Box::new(NodeId::NULL));
    let branch = ev.iter().find(|e| e[1] != null).expect("branch event");
    assert_eq!(branch[2], Variant::Boolean(true));
    assert_eq!(ev.last().unwrap()[1], null);
    assert_eq!(call(&mut c, &temp_alarm, ACKNOWLEDGE, &[branch[0].clone(), comment("")]).0, status::GOOD);
    let ev = collect(&mut c, 1);
    assert_eq!((&ev[0][1], &ev[0][5]), (&branch[1], &Variant::Boolean(true)));
    assert_eq!(call(&mut c, &temp_alarm, CONFIRM, &[ev[0][0].clone(), comment("")]).0, status::GOOD);
    let ev = collect(&mut c, 1);
    assert_eq!((&ev[0][1], &ev[0][2]), (&branch[1], &Variant::Boolean(false)));
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn suppression_and_out_of_service() {
    let (addr, _store, dir) = start("suppress");
    let mut c = client(&addr);
    let temp_alarm = NodeId::String(2, "__alarm/i=1".into());
    let (sub, ..) = c.create_subscription(20.0, 300, 10).unwrap();
    let fields = ["SuppressedOrShelved", "SuppressedState/Id", "OutOfServiceState", "SilenceState/Id"];
    let mut spec = MonitorSpec::events(SERVER, 1, &fields);
    spec.event_where = of_type(ALARM_CONDITION_TYPE);
    assert_eq!(c.monitor(sub, &[spec]).unwrap()[0].0, status::GOOD);

    assert_eq!(call(&mut c, &temp_alarm, SUPPRESS2, &[comment("night shift")]).0, status::GOOD);
    let ev = collect(&mut c, 1);
    assert_eq!((&ev[0][0], &ev[0][1]), (&Variant::Boolean(true), &Variant::Boolean(true)));
    assert_eq!(call(&mut c, &temp_alarm, UNSUPPRESS, &[]).0, status::GOOD);
    assert_eq!(collect(&mut c, 1)[0][0], Variant::Boolean(false));
    assert_eq!(call(&mut c, &temp_alarm, REMOVE_FROM_SERVICE, &[]).0, status::GOOD);
    let ev = collect(&mut c, 1);
    assert_eq!((&ev[0][0], text(&ev[0][2]).as_str()), (&Variant::Boolean(true), "Out of Service"));
    assert_eq!(call(&mut c, &temp_alarm, SUPPRESS, &[comment("x")]).0, BAD_TOO_MANY_ARGUMENTS);
    assert_eq!(call(&mut c, &temp_alarm, RESET, &[]).0, BAD_INVALID_STATE);
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn dialog_condition() {
    let (addr, _store, dir) = start("dialog");
    let mut c = client(&addr);
    let restart = NodeId::Numeric(2, 3);
    let dialog = NodeId::String(2, "__alarm/i=3".into());
    let name = c.read(&[(dialog.clone(), 3)]).unwrap();
    assert_eq!(
        name[0].value,
        Some(Variant::QualifiedName(Box::new(QualifiedName { ns: 2, name: "RestartDialog".into() })))
    );
    let (sub, ..) = c.create_subscription(20.0, 300, 10).unwrap();
    let fields = ["EventId", "DialogState/Id", "Prompt", "ResponseOptionSet", "LastResponse", "Retain"];
    let mut spec = MonitorSpec::events(SERVER, 1, &fields);
    spec.event_where = of_type(DIALOG_CONDITION_TYPE);
    assert_eq!(c.monitor(sub, &[spec]).unwrap()[0].0, status::GOOD);

    assert_eq!(call(&mut c, &dialog, RESPOND, &[Variant::Int32(0)]).0, BAD_DIALOG_NOT_ACTIVE);
    // The application asks: a negative value raises the dialog.
    c.write(&[(restart.clone(), Variant::Int32(-1))]).unwrap();
    let ev = collect(&mut c, 1);
    assert_eq!((&ev[0][1], text(&ev[0][2]).as_str()), (&Variant::Boolean(true), "Restart the line?"));
    assert_eq!(ev[0][5], Variant::Boolean(true));
    assert!(matches!(&ev[0][3], Variant::Array(a) if a.items.len() == 2), "{:?}", ev[0][3]);
    assert_eq!(call(&mut c, &dialog, RESPOND, &[Variant::Int32(5)]).0, BAD_DIALOG_RESPONSE_INVALID);
    assert_eq!(call(&mut c, &dialog, RESPOND2, &[Variant::Int32(0), comment("go")]).0, status::GOOD);
    let ev = collect(&mut c, 1);
    assert_eq!(
        (&ev[0][1], &ev[0][4], &ev[0][5]),
        (&Variant::Boolean(false), &Variant::Int32(0), &Variant::Boolean(false))
    );
    // The answer is in the variable.
    assert_eq!(c.read(&[(restart, 13)]).unwrap()[0].value, Some(Variant::Int32(0)));
    let _ = std::fs::remove_dir_all(dir);
}
