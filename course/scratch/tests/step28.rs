//! Step 28: the subscription services over the network: Create, Modify,
//! SetPublishingMode and DeleteSubscriptions; Create, Modify,
//! SetMonitoringMode, SetTriggering and DeleteMonitoredItems with filters,
//! index ranges and timestamps decoded from the wire; Publish and
//! Republish, with the connection thread driving the engine of step 27.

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

use fastua::client::{service_result, skip_response_header, Client, MonitorSpec, Publish};
use fastua::codec::{Reader, Writer};
use fastua::crypto::{Mode, Policy};
use fastua::types::*;
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

fn temp_config(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("miniua-step28-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let demo = Path::new(crate_dir!()).join("config/demo.json");
    std::fs::copy(demo, dir.join("demo.json")).unwrap();
    dir
}

/// A server on the demo configuration, anonymous users may write. Returns
/// its address and PKI directory.
fn start(name: &str, limits: miniua::server::Limits) -> (String, PathBuf) {
    use miniua::server::{Server, ServerConfig};
    let dir = temp_config(name);
    let info = miniua::address_space::ServerInfo { limits: limits.clone(), ..Default::default() };
    let store = miniua::reload::Store::open(&dir, info).unwrap();
    let pki = miniua::pki::Pki::open(&dir.join("pki"), "urn:test:step28", "localhost", true).unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap().to_string();
    let mut config = ServerConfig::all_endpoints(addr.clone(), format!("opc.tcp://{addr}"));
    config.limits = limits;
    config.anonymous = Some(miniua::users::Access::ReadWrite);
    let server = Server::new(store, config, pki, miniua::users::Users::default());
    std::thread::spawn(move || server.serve(listener));
    (addr, dir.join("pki"))
}

fn limits() -> miniua::server::Limits {
    miniua::server::Limits::default()
}

fn client(addr: &str) -> Client {
    let mut c = Client::connect(addr, &format!("opc.tcp://{addr}")).unwrap();
    c.create_session("step28").unwrap();
    c
}

const SPEED: NodeId = NodeId::Numeric(2, 1);

fn demo(name: &str) -> NodeId {
    NodeId::String(2, format!("Demo.{name}").into())
}

/// Publishes until a message with data (or a status change) arrives.
fn next_data(c: &mut Client, acks: &[(u32, u32)]) -> Publish {
    let deadline = Instant::now() + Duration::from_secs(5);
    let mut acks = acks.to_vec();
    loop {
        let p = c.publish(&acks).unwrap();
        assert_eq!(p.fault, 0, "publish fault {:08X}", p.fault);
        if !p.message.is_keep_alive() {
            return p;
        }
        acks.clear();
        assert!(Instant::now() < deadline, "no notification");
    }
}

/// Sends a request and returns the results array of its response (UInt32
/// codes), or the service fault.
fn codes(c: &mut Client, request: u32, body: impl FnOnce(&mut Writer)) -> Result<Vec<u32>, u32> {
    let (ty, body) = c.call(request, body).unwrap();
    if ty == ids::SERVICE_FAULT {
        return Err(service_result(body));
    }
    let mut r = Reader::new(body);
    skip_response_header(&mut r).unwrap();
    Ok(r.array(4, |r| r.u32()).unwrap())
}

fn id_list(w: &mut Writer, list: &[u32]) {
    w.i32(list.len() as i32);
    list.iter().for_each(|&i| w.u32(i));
}

/// One MonitoredItemCreateRequest written by hand.
struct Raw<'a> {
    node: NodeId,
    attribute: u32,
    range: Option<&'a str>,
    encoding: Option<&'a str>,
    handle: u32,
    /// None: no filter; Some((type id, body)).
    filter: Option<(u32, Vec<u8>)>,
}

fn raw(node: NodeId, handle: u32) -> Raw<'static> {
    Raw { node, attribute: 13, range: None, encoding: None, handle, filter: None }
}

/// A DataChangeFilter body: trigger, deadband type, deadband.
fn data_change(trigger: u32, kind: u32, deadband: f64) -> Option<(u32, Vec<u8>)> {
    let mut b = Vec::new();
    let mut w = Writer::new(&mut b);
    w.u32(trigger);
    w.u32(kind);
    w.f64(deadband);
    Some((ids::DATA_CHANGE_FILTER_ENCODING, b))
}

/// CreateMonitoredItems: per item (status, id, revised sampling, revised queue).
fn create_items(c: &mut Client, sub: u32, ttr: u32, items: &[Raw]) -> Result<Vec<(u32, u32, f64, u32)>, u32> {
    let (ty, body) = c
        .call(ids::CREATE_MONITORED_ITEMS_REQUEST, |w| {
            w.u32(sub);
            w.u32(ttr);
            w.i32(items.len() as i32);
            for it in items {
                w.node_id(&it.node);
                w.u32(it.attribute);
                w.str(it.range);
                w.u16(0);
                w.str(it.encoding);
                w.u32(2); // Reporting
                w.u32(it.handle);
                w.f64(0.0);
                match &it.filter {
                    None => w.null_extension_object(),
                    Some((type_id, body)) => {
                        let at = w.begin_extension_object(*type_id);
                        w.raw(body);
                        w.end_extension_object(at);
                    }
                }
                w.u32(1);
                w.bool(true);
            }
        })
        .unwrap();
    if ty != ids::CREATE_MONITORED_ITEMS_RESPONSE {
        return Err(service_result(body));
    }
    let mut r = Reader::new(body);
    skip_response_header(&mut r).unwrap();
    Ok(r.array(1, |r| {
        let v = (r.u32()?, r.u32()?, r.f64()?, r.u32()?);
        r.extension_object_raw()?;
        Ok(v)
    })
    .unwrap())
}

/// CreateSubscription with every parameter: (id, interval, lifetime, keep-alive) or the fault.
fn create_subscription(
    c: &mut Client,
    interval: f64,
    lifetime: u32,
    keepalive: u32,
    max_notifications: u32,
    enabled: bool,
) -> Result<(u32, f64, u32, u32), u32> {
    let (ty, body) = c
        .call(ids::CREATE_SUBSCRIPTION_REQUEST, |w| {
            w.f64(interval);
            w.u32(lifetime);
            w.u32(keepalive);
            w.u32(max_notifications);
            w.bool(enabled);
            w.u8(0);
        })
        .unwrap();
    if ty != ids::CREATE_SUBSCRIPTION_RESPONSE {
        return Err(service_result(body));
    }
    let mut r = Reader::new(body);
    skip_response_header(&mut r).unwrap();
    Ok((r.u32().unwrap(), r.f64().unwrap(), r.u32().unwrap(), r.u32().unwrap()))
}

fn values(p: &Publish, handle: u32) -> Vec<Option<Variant>> {
    p.message.data.iter().filter(|(h, _)| *h == handle).map(|(_, d)| d.value.clone()).collect()
}

#[test]
fn subscription_set() {
    let l = miniua::server::Limits { max_subscriptions_per_session: 3, ..limits() };
    let (addr, _) = start("set", l);
    let mut c = client(&addr);
    // Revised parameters come back.
    let (sub, interval, lifetime, keepalive) = create_subscription(&mut c, 0.0, 2, 0, 0, true).unwrap();
    assert_eq!((interval, lifetime, keepalive), (1.0, 3, 1));
    let (ty, body) = c
        .call(ids::MODIFY_SUBSCRIPTION_REQUEST, |w| {
            w.u32(sub);
            w.f64(250.0);
            w.u32(30);
            w.u32(10);
            w.u32(0);
            w.u8(1);
        })
        .unwrap();
    assert_eq!(ty, ids::MODIFY_SUBSCRIPTION_RESPONSE);
    let mut r = Reader::new(body);
    skip_response_header(&mut r).unwrap();
    assert_eq!((r.f64().unwrap(), r.u32().unwrap(), r.u32().unwrap()), (250.0, 30, 10));
    let (ty, body) = c
        .call(ids::MODIFY_SUBSCRIPTION_REQUEST, |w| {
            w.u32(sub + 100);
            w.f64(250.0);
            w.u32(30);
            w.u32(10);
            w.u32(0);
            w.u8(1);
        })
        .unwrap();
    assert_eq!((ty, service_result(body)), (ids::SERVICE_FAULT, status::BAD_SUBSCRIPTION_ID_INVALID));

    // The session's subscription limit.
    let second = create_subscription(&mut c, 10.0, 300, 10, 0, true).unwrap().0;
    let third = create_subscription(&mut c, 10.0, 300, 10, 0, false).unwrap().0;
    assert_eq!(create_subscription(&mut c, 10.0, 300, 10, 0, true), Err(status::BAD_TOO_MANY_SUBSCRIPTIONS));
    assert!(sub != second && second != third, "subscription ids are unique");

    // SetPublishingMode and DeleteSubscriptions: one result per id.
    let set = |c: &mut Client, enabled: bool, list: &[u32]| {
        codes(c, ids::SET_PUBLISHING_MODE_REQUEST, |w| {
            w.bool(enabled);
            id_list(w, list);
        })
    };
    assert_eq!(set(&mut c, true, &[third, 999]), Ok(vec![status::GOOD, status::BAD_SUBSCRIPTION_ID_INVALID]));
    assert_eq!(set(&mut c, true, &[]), Err(status::BAD_NOTHING_TO_DO));
    let delete = |c: &mut Client, list: &[u32]| codes(c, ids::DELETE_SUBSCRIPTIONS_REQUEST, |w| id_list(w, list));
    assert_eq!(
        delete(&mut c, &[sub, second, sub]),
        Ok(vec![status::GOOD, status::GOOD, status::BAD_SUBSCRIPTION_ID_INVALID])
    );
    assert_eq!(delete(&mut c, &[]), Err(status::BAD_NOTHING_TO_DO));
    // Room again for a new one.
    assert!(create_subscription(&mut c, 10.0, 300, 10, 0, true).is_ok());

    // Another session does not see this session's subscriptions.
    let mut other = client(&addr);
    assert_eq!(delete(&mut other, &[third]), Ok(vec![status::BAD_SUBSCRIPTION_ID_INVALID]));
}

#[test]
fn data_changes_acknowledge_and_republish() {
    let (addr, _) = start("data", limits());
    let mut c = client(&addr);
    let (sub, ..) = c.create_subscription(5.0, 300, 10).unwrap();
    let mut browse_name = MonitorSpec::value(SPEED, 3);
    browse_name.attribute = 3;
    let r = c
        .monitor(
            sub,
            &[
                MonitorSpec::value(SPEED, 1),
                MonitorSpec::value(demo("Message"), 2),
                browse_name,
                MonitorSpec::value(NodeId::Numeric(2, 99), 4),
            ],
        )
        .unwrap();
    assert_eq!(r[0], (status::GOOD, r[0].1, 1.0, 1), "sampling 0 is revised to the server minimum");
    assert_eq!(r[1].0, status::GOOD);
    assert_eq!(r[2].0, status::GOOD);
    assert_eq!(r[3].0, status::BAD_NODE_ID_UNKNOWN);

    let p = next_data(&mut c, &[]);
    assert_eq!((p.subscription, p.message.seq, p.available.clone()), (sub, 1, vec![1]));
    let mut handles: Vec<u32> = p.message.data.iter().map(|(h, _)| *h).collect();
    handles.sort();
    assert_eq!(handles, [1, 2, 3]);

    // Nothing changes: keep-alives carry the next sequence number.
    let p = c.publish(&[(sub, 1)]).unwrap();
    assert_eq!(p.ack_results, [status::GOOD]);
    assert!(p.message.is_keep_alive());
    assert_eq!(p.message.seq, 2);
    assert!(p.available.is_empty());

    // Another client writes; the notification arrives without any request
    // from this client but the Publish it already sent: the connection's
    // thread runs the timers.
    let mut writer = client(&addr);
    c.send_publish(&[]).unwrap();
    std::thread::sleep(Duration::from_millis(20));
    writer.write(&[(SPEED, Variant::Double(12.5)), (demo("Message"), Variant::string("x"))]).unwrap();
    let mut p = c.receive_publish().unwrap();
    while p.message.is_keep_alive() {
        p = c.publish(&[]).unwrap();
    }
    assert_eq!(p.message.seq, 2);
    assert_eq!(values(&p, 1), [Some(Variant::Double(12.5))]);
    assert_eq!(values(&p, 2), [Some(Variant::string("x"))]);

    // Republish returns the same message until it is acknowledged.
    let m = c.republish(sub, 2).unwrap().unwrap();
    assert_eq!((m.seq, m.data.len()), (2, 2));
    assert_eq!(c.republish(sub, 1).unwrap().unwrap_err(), status::BAD_MESSAGE_NOT_AVAILABLE);
    assert_eq!(c.republish(sub + 1000, 2).unwrap().unwrap_err(), status::BAD_SUBSCRIPTION_ID_INVALID);
    let p = c.publish(&[(sub, 2), (sub, 77), (sub + 1000, 1)]).unwrap();
    let want = [status::GOOD, status::BAD_SEQUENCE_NUMBER_UNKNOWN, status::BAD_SUBSCRIPTION_ID_INVALID];
    assert_eq!(p.ack_results, want);
    assert_eq!(c.republish(sub, 2).unwrap().unwrap_err(), status::BAD_MESSAGE_NOT_AVAILABLE);
}

#[test]
fn monitored_item_requests() {
    let (addr, _) = start("items", limits());
    let mut c = client(&addr);
    let (sub, ..) = c.create_subscription(5.0, 300, 10).unwrap();
    // Service faults: the whole request is refused.
    assert_eq!(create_items(&mut c, sub + 50, 2, &[raw(SPEED, 1)]), Err(status::BAD_SUBSCRIPTION_ID_INVALID));
    assert_eq!(create_items(&mut c, sub, 4, &[raw(SPEED, 1)]), Err(status::BAD_TIMESTAMPS_TO_RETURN_INVALID));
    assert_eq!(create_items(&mut c, sub, 2, &[]), Err(status::BAD_NOTHING_TO_DO));

    // Per item results.
    let encoding = Raw { encoding: Some("Default Binary"), ..raw(SPEED, 1) };
    let attr_encoding = Raw { attribute: 3, encoding: Some("Default Binary"), ..raw(SPEED, 2) };
    let bad_range = Raw { range: Some("5:2"), ..raw(demo("Message"), 3) };
    let unknown_filter = Raw { filter: Some((ids::READ_REQUEST, Vec::new())), ..raw(SPEED, 4) };
    let deadband_type = Raw { filter: data_change(1, 3, 1.0), ..raw(SPEED, 5) };
    let percent_over = Raw { filter: data_change(1, 2, 150.0), ..raw(demo("Setpoint"), 6) };
    let no_eurange = Raw { filter: data_change(1, 2, 10.0), ..raw(demo("Count"), 7) };
    let on_attribute = Raw { attribute: 3, filter: data_change(1, 0, 0.0), ..raw(SPEED, 8) };
    let r = create_items(
        &mut c,
        sub,
        2,
        &[encoding, attr_encoding, bad_range, unknown_filter, deadband_type, percent_over, no_eurange, on_attribute],
    )
    .unwrap();
    let got: Vec<u32> = r.iter().map(|x| x.0).collect();
    assert_eq!(
        got,
        [
            status::BAD_DATA_ENCODING_UNSUPPORTED,
            status::BAD_DATA_ENCODING_INVALID,
            status::BAD_INDEX_RANGE_INVALID,
            status::BAD_MONITORED_ITEM_FILTER_INVALID,
            status::BAD_DEADBAND_FILTER_INVALID,
            status::BAD_DEADBAND_FILTER_INVALID,
            status::BAD_FILTER_NOT_ALLOWED,
            status::BAD_FILTER_NOT_ALLOWED,
        ]
    );
    assert!(r.iter().all(|x| x.1 == 0), "a refused item gets no id");

    // Timestamps: server only (1), then neither (3); an index range.
    let ranged = Raw { range: Some("1:2"), ..raw(demo("Message"), 11) };
    let percent = Raw { filter: data_change(1, 2, 10.0), ..raw(demo("Setpoint"), 12) };
    let r = create_items(&mut c, sub, 1, &[raw(SPEED, 10), ranged, percent]).unwrap();
    assert!(r.iter().all(|x| x.0 == status::GOOD), "{r:?}");
    let r = create_items(&mut c, sub, 3, &[raw(demo("Count"), 13)]).unwrap();
    assert_eq!(r[0].0, status::GOOD);
    let mut w = client(&addr);
    w.write(&[(demo("Message"), Variant::string("abcd"))]).unwrap();
    let mut seen = Vec::new();
    let ranged_value =
        |seen: &Vec<(u32, DataValue)>| seen.iter().rev().find(|(h, _)| *h == 11).map(|(_, d)| d.value.clone());
    let deadline = Instant::now() + Duration::from_secs(5);
    while ranged_value(&seen) != Some(Some(Variant::string("bc"))) {
        assert!(Instant::now() < deadline, "the ranged item did not report: {seen:?}");
        seen.extend(next_data(&mut c, &[]).message.data);
    }
    let get = |h: u32| seen.iter().filter(|(x, _)| *x == h).map(|(_, d)| d.clone()).next_back().unwrap();
    let speed = get(10);
    assert!(speed.source_timestamp.is_none() && speed.server_timestamp.is_some(), "server timestamp only");
    let count = get(13);
    assert!(count.source_timestamp.is_none() && count.server_timestamp.is_none(), "no timestamps");
    assert_eq!(get(11).value, Some(Variant::string("bc")), "the index range applies to reported values");
}

#[test]
fn modify_mode_triggering_and_delete() {
    let (addr, _) = start("modify", limits());
    let mut c = client(&addr);
    let (sub, ..) = c.create_subscription(5.0, 300, 10).unwrap();
    let mut sampled = MonitorSpec::value(demo("Count"), 2);
    sampled.mode = 1;
    let r = c.monitor(sub, &[MonitorSpec::value(SPEED, 1), sampled]).unwrap();
    let (trigger, linked) = (r[0].1, r[1].1);
    assert_eq!(next_data(&mut c, &[]).message.data.len(), 1, "Sampling items do not report");

    // ModifyMonitoredItems: revised values per item.
    let (ty, body) = c
        .call(ids::MODIFY_MONITORED_ITEMS_REQUEST, |w| {
            w.u32(sub);
            w.u32(2);
            w.i32(2);
            for id in [linked, 4242] {
                w.u32(id);
                w.u32(2); // client handle
                w.f64(-1.0);
                w.null_extension_object();
                w.u32(0);
                w.bool(true);
            }
        })
        .unwrap();
    assert_eq!(ty, ids::MODIFY_MONITORED_ITEMS_RESPONSE);
    let mut r = Reader::new(body);
    skip_response_header(&mut r).unwrap();
    let results = r
        .array(1, |r| {
            let v = (r.u32()?, r.f64()?, r.u32()?);
            r.extension_object_raw()?;
            Ok(v)
        })
        .unwrap();
    assert_eq!(results, [(status::GOOD, 5.0, 1), (status::BAD_MONITORED_ITEM_ID_INVALID, 0.0, 0)]);

    // SetTriggering: removals and additions, each with its results.
    let triggering = |c: &mut Client, trigger: u32, add: &[u32], remove: &[u32]| {
        let (ty, body) = c
            .call(ids::SET_TRIGGERING_REQUEST, |w| {
                w.u32(sub);
                w.u32(trigger);
                id_list(w, add);
                id_list(w, remove);
            })
            .unwrap();
        if ty != ids::SET_TRIGGERING_RESPONSE {
            return Err(service_result(body));
        }
        let mut r = Reader::new(body);
        skip_response_header(&mut r).unwrap();
        let added = r.array(4, |r| r.u32()).unwrap();
        assert_eq!(r.i32().unwrap(), 0, "no diagnostic infos");
        Ok((added, r.array(4, |r| r.u32()).unwrap()))
    };
    assert_eq!(triggering(&mut c, trigger, &[], &[]), Err(status::BAD_NOTHING_TO_DO));
    assert_eq!(triggering(&mut c, 9999, &[linked], &[]), Err(status::BAD_MONITORED_ITEM_ID_INVALID));
    let (added, removed) = triggering(&mut c, trigger, &[linked, 9999], &[8888]).unwrap();
    assert_eq!(added, [status::GOOD, status::BAD_MONITORED_ITEM_ID_INVALID]);
    assert_eq!(removed, [status::BAD_MONITORED_ITEM_ID_INVALID]);

    c.write(&[(demo("Count"), Variant::Int32(7))]).unwrap();
    std::thread::sleep(Duration::from_millis(30));
    assert!(c.publish(&[]).unwrap().message.is_keep_alive());
    c.write(&[(SPEED, Variant::Double(1.0))]).unwrap();
    let p = next_data(&mut c, &[]);
    let mut handles: Vec<u32> = p.message.data.iter().map(|(h, _)| *h).collect();
    handles.sort();
    assert_eq!(handles, [1, 2], "the trigger reports, the linked item reports its queue");

    // SetMonitoringMode: Disabled stops the trigger.
    let mode = |c: &mut Client, mode: u32, list: &[u32]| {
        codes(c, ids::SET_MONITORING_MODE_REQUEST, |w| {
            w.u32(sub);
            w.u32(mode);
            id_list(w, list);
        })
    };
    assert_eq!(mode(&mut c, 0, &[trigger, 4242]), Ok(vec![status::GOOD, status::BAD_MONITORED_ITEM_ID_INVALID]));
    assert_eq!(mode(&mut c, 7, &[trigger]), Err(status::BAD_MONITORING_MODE_INVALID));
    c.write(&[(SPEED, Variant::Double(2.0))]).unwrap();
    std::thread::sleep(Duration::from_millis(30));
    assert!(c.publish(&[]).unwrap().message.is_keep_alive());

    // DeleteMonitoredItems.
    let delete = |c: &mut Client, sub: u32, list: &[u32]| {
        codes(c, ids::DELETE_MONITORED_ITEMS_REQUEST, |w| {
            w.u32(sub);
            id_list(w, list);
        })
    };
    assert_eq!(delete(&mut c, sub, &[linked, linked]), Ok(vec![status::GOOD, status::BAD_MONITORED_ITEM_ID_INVALID]));
    assert_eq!(delete(&mut c, sub + 9, &[trigger]), Err(status::BAD_SUBSCRIPTION_ID_INVALID));
    assert_eq!(delete(&mut c, sub, &[]), Err(status::BAD_NOTHING_TO_DO));
}

#[test]
fn publish_errors_and_limits() {
    let l = miniua::server::Limits { max_publish_requests: 2, ..limits() };
    let (addr, _) = start("publish", l);
    let mut c = client(&addr);
    assert_eq!(c.publish(&[]).unwrap().fault, status::BAD_NO_SUBSCRIPTION);

    // Queued requests are answered Bad_NoSubscription once the last
    // subscription is deleted; a third queued request is one too many.
    let (sub, ..) = c.create_subscription(1000.0, 300, 100).unwrap();
    c.send_publish(&[]).unwrap(); // the first cycle: a message after 1 s
    c.send_publish(&[]).unwrap();
    c.send_publish(&[]).unwrap();
    c.send(ids::DELETE_SUBSCRIPTIONS_REQUEST, |w| id_list(w, &[sub])).unwrap();
    let mut faults = Vec::new();
    let mut deleted = false;
    for _ in 0..4 {
        let (ty, body) = c.receive().unwrap();
        if ty == ids::DELETE_SUBSCRIPTIONS_RESPONSE {
            deleted = true;
        } else {
            faults.push(service_result(body));
        }
    }
    assert!(deleted);
    faults.sort();
    let mut want = [status::BAD_TOO_MANY_PUBLISH_REQUESTS, status::BAD_NO_SUBSCRIPTION, status::BAD_NO_SUBSCRIPTION];
    want.sort();
    assert_eq!(faults, want);

    // maxNotificationsPerPublish: the rest follows in the next responses.
    let (sub, ..) = create_subscription(&mut c, 5.0, 300, 10, 2, true).unwrap();
    let five: Vec<MonitorSpec> = (1..=5).map(|h| MonitorSpec::value(SPEED, h)).collect();
    c.monitor(sub, &five).unwrap();
    let p = next_data(&mut c, &[]);
    assert_eq!((p.message.data.len(), p.more), (2, true));
    let p = c.publish(&[]).unwrap();
    assert_eq!((p.message.data.len(), p.more), (2, true));
    let p = c.publish(&[]).unwrap();
    assert_eq!((p.message.data.len(), p.more), (1, false));
    assert_eq!(p.available, [1, 2, 3]);

    // Publishing disabled: keep-alives only, then the data once enabled.
    codes(&mut c, ids::SET_PUBLISHING_MODE_REQUEST, |w| {
        w.bool(false);
        id_list(w, &[sub]);
    })
    .unwrap();
    c.write(&[(SPEED, Variant::Double(6.0))]).unwrap();
    std::thread::sleep(Duration::from_millis(30));
    assert!(c.publish(&[]).unwrap().message.is_keep_alive());
    codes(&mut c, ids::SET_PUBLISHING_MODE_REQUEST, |w| {
        w.bool(true);
        id_list(w, &[sub]);
    })
    .unwrap();
    let p = next_data(&mut c, &[]);
    assert_eq!(values(&p, 1), [Some(Variant::Double(6.0))]);
}

#[test]
fn republish_on_secure_channels() {
    let l = limits();
    let (addr, pki) = start("secure", l);
    let url = format!("opc.tcp://{addr}");
    let client_cert = fastua::pki::generate_self_signed("urn:fastua:test-client", "localhost").unwrap();
    let server_cert = std::fs::read(pki.join("own/certs/fastua.der")).unwrap();
    // Sign leaves the response body intact (the message is kept without a
    // copy); SignAndEncrypt encrypts it in place (it is copied first).
    for mode in [Mode::Sign, Mode::SignAndEncrypt] {
        let policy = Policy::Aes128Sha256RsaOaep;
        let mut c =
            Client::connect_secure(&addr, &url, policy, mode, &client_cert.0, &client_cert.1, &server_cert).unwrap();
        c.create_session("secure").unwrap();
        let (sub, ..) = c.create_subscription(5.0, 300, 10).unwrap();
        c.monitor(sub, &[MonitorSpec::value(SPEED, 1), MonitorSpec::value(demo("Message"), 2)]).unwrap();
        let mut sent = vec![next_data(&mut c, &[]).message];
        for k in 0..3 {
            c.write(&[(demo("Message"), Variant::string(&"x".repeat(1000 * (k + 1))))]).unwrap();
            sent.push(next_data(&mut c, &[]).message);
        }
        for m in &sent {
            let again = c.republish(sub, m.seq).unwrap().unwrap();
            assert_eq!(again.seq, m.seq, "{mode:?}");
            assert_eq!(again.data.len(), m.data.len(), "{mode:?}");
            for (a, b) in again.data.iter().zip(&m.data) {
                assert_eq!((a.0, &a.1.value), (b.0, &b.1.value), "{mode:?}: the kept message is the one sent");
            }
        }
    }
}
