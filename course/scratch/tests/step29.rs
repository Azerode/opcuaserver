//! Step 29: subscriptions beyond one session and one channel:
//! TransferSubscriptions between sessions of the same user, subscriptions
//! kept after CloseSession, subscriptions following their session to a new
//! channel, Cancel, the Server methods GetMonitoredItems and ResendData,
//! lifetimes over the network and the subscription diagnostics.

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
use fastua::codec::Reader;
use fastua::crypto::{Mode, Policy};
use fastua::types::*;
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

/// A server on the demo configuration: anonymous users may write; user
/// `operator` / `s3cret`. Returns its address and PKI directory.
fn start(name: &str) -> (String, PathBuf) {
    use miniua::server::{Server, ServerConfig};
    let dir = std::env::temp_dir().join(format!("miniua-step29-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("config")).unwrap();
    let demo = Path::new(crate_dir!()).join("config/demo.json");
    std::fs::copy(demo, dir.join("config/demo.json")).unwrap();
    // Outside the configuration directory, whose JSON files are namespaces.
    let users = dir.join("users.json");
    let hash = miniua::users::hash_password("s3cret");
    let text = format!(r#"{{ "users": [ {{ "name": "operator", "password": "{hash}", "write": true }} ] }}"#);
    std::fs::write(&users, text).unwrap();
    let store = miniua::reload::Store::open(&dir.join("config"), Default::default()).unwrap();
    let pki = miniua::pki::Pki::open(&dir.join("pki"), "urn:test:step29", "localhost", true).unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap().to_string();
    let mut config = ServerConfig::all_endpoints(addr.clone(), format!("opc.tcp://{addr}"));
    config.anonymous = Some(miniua::users::Access::ReadWrite);
    let server = Server::new(store, config, pki, miniua::users::Users::load(&users).unwrap());
    std::thread::spawn(move || server.serve(listener));
    (addr, dir.join("pki"))
}

fn client(addr: &str) -> Client {
    let mut c = Client::connect(addr, &format!("opc.tcp://{addr}")).unwrap();
    c.create_session("step29").unwrap();
    c
}

/// A session of user `operator` (the password needs an encrypted channel).
fn operator(addr: &str, pki: &Path) -> Client {
    let url = format!("opc.tcp://{addr}");
    let cert = fastua::pki::generate_self_signed("urn:fastua:test-client", "localhost").unwrap();
    let server = std::fs::read(pki.join("own/certs/fastua.der")).unwrap();
    let (policy, mode) = (Policy::Basic256Sha256, Mode::SignAndEncrypt);
    let mut c = Client::connect_secure(addr, &url, policy, mode, &cert.0, &cert.1, &server).unwrap();
    c.create_session_as("operator", Some(("operator", "s3cret"))).unwrap();
    c
}

const SPEED: NodeId = NodeId::Numeric(2, 1);
const SERVER: NodeId = NodeId::Numeric(0, 2253);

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

/// TransferSubscriptions: per subscription (status, available sequence numbers).
fn transfer(c: &mut Client, subs: &[u32], send_initial: bool) -> Vec<(u32, Vec<u32>)> {
    let (ty, body) = c
        .call(ids::TRANSFER_SUBSCRIPTIONS_REQUEST, |w| {
            w.i32(subs.len() as i32);
            subs.iter().for_each(|&s| w.u32(s));
            w.bool(send_initial);
        })
        .unwrap();
    assert_eq!(ty, ids::TRANSFER_SUBSCRIPTIONS_RESPONSE, "{:08X}", service_result(body));
    let mut r = Reader::new(body);
    skip_response_header(&mut r).unwrap();
    r.array(8, |r| Ok((r.u32()?, r.array(4, |r| r.u32())?))).unwrap()
}

/// CloseSession with the given deleteSubscriptions.
fn close(c: &mut Client, delete_subscriptions: bool) {
    let (ty, body) = c.call(ids::CLOSE_SESSION_REQUEST, |w| w.bool(delete_subscriptions)).unwrap();
    assert_eq!(ty, ids::CLOSE_SESSION_RESPONSE, "{:08X}", service_result(body));
}

/// Call with one object/method pair: (status, input argument results, outputs).
fn call(c: &mut Client, object: NodeId, method: u32, args: &[Variant]) -> (u32, Vec<u32>, Vec<Variant>) {
    let (ty, body) = c
        .call(ids::CALL_REQUEST, |w| {
            w.i32(1);
            w.node_id(&object);
            w.node_id(&NodeId::ns0(method));
            w.i32(args.len() as i32);
            args.iter().for_each(|a| w.variant(a));
        })
        .unwrap();
    assert_eq!(ty, ids::CALL_RESPONSE, "{:08X}", service_result(body));
    let mut r = Reader::new(body);
    skip_response_header(&mut r).unwrap();
    let mut out = r
        .array(1, |r| {
            let code = r.u32()?;
            let arg_codes = r.array(4, |r| r.u32())?;
            r.array(1, |r| r.diagnostic_info())?;
            Ok((code, arg_codes, r.array(1, |r| r.variant())?))
        })
        .unwrap();
    out.pop().unwrap()
}

fn handles(p: &Publish) -> Vec<u32> {
    let mut h: Vec<u32> = p.message.data.iter().map(|(h, _)| *h).collect();
    h.sort();
    h
}

#[test]
fn transfer_between_sessions() {
    let (addr, pki) = start("transfer");
    let mut a = client(&addr);
    let (sub, ..) = a.create_subscription(5.0, 3000, 10).unwrap();
    a.monitor(sub, &[MonitorSpec::value(SPEED, 1)]).unwrap();
    next_data(&mut a, &[]);

    // A session of another user may not take it.
    let mut op = operator(&addr, &pki);
    assert_eq!(transfer(&mut op, &[sub], true), [(status::BAD_USER_ACCESS_DENIED, vec![])]);

    // Another anonymous session may: the available sequence numbers come along.
    let mut b = client(&addr);
    let res = transfer(&mut b, &[sub, 55555], true);
    assert_eq!(res[0], (status::GOOD, vec![1]));
    assert_eq!(res[1].0, status::BAD_SUBSCRIPTION_ID_INVALID);
    // Transferring a subscription the session already has is fine too.
    assert_eq!(transfer(&mut b, &[sub], false)[0], (status::GOOD, vec![1]));

    // The old session is told where its subscription went.
    let p = a.publish(&[]).unwrap();
    assert_eq!((p.subscription, p.message.status_change), (sub, Some(status::GOOD_SUBSCRIPTION_TRANSFERRED)));
    assert_eq!(a.publish(&[]).unwrap().fault, status::BAD_NO_SUBSCRIPTION);
    // The new one gets the initial values again (sendInitialValues), then the changes.
    let p = next_data(&mut b, &[]);
    assert_eq!((p.subscription, handles(&p)), (sub, vec![1]));
    assert_eq!(b.republish(sub, 1).unwrap().map(|m| m.seq), Ok(1), "the kept messages moved too");
    b.write(&[(SPEED, Variant::Double(3.0))]).unwrap();
    let p = next_data(&mut b, &[]);
    assert_eq!(p.message.data[0].1.value, Some(Variant::Double(3.0)));
}

#[test]
fn subscriptions_outlive_a_closed_session() {
    let (addr, pki) = start("orphan");
    // deleteSubscriptions = false: the subscription waits for a new session.
    let mut a = client(&addr);
    let (kept, ..) = a.create_subscription(5.0, 3000, 10).unwrap();
    a.monitor(kept, &[MonitorSpec::value(SPEED, 1)]).unwrap();
    next_data(&mut a, &[]);
    close(&mut a, false);
    // deleteSubscriptions = true: gone.
    let mut d = client(&addr);
    let (deleted, ..) = d.create_subscription(5.0, 3000, 10).unwrap();
    close(&mut d, true);

    let mut op = operator(&addr, &pki);
    assert_eq!(transfer(&mut op, &[kept], false), [(status::BAD_USER_ACCESS_DENIED, vec![])], "another user");
    let mut b = client(&addr);
    let res = transfer(&mut b, &[kept, deleted], false);
    assert_eq!(res[0].0, status::GOOD);
    assert_eq!(res[1].0, status::BAD_SUBSCRIPTION_ID_INVALID);
    // Without sendInitialValues, only changes are reported.
    b.write(&[(SPEED, Variant::Double(4.0))]).unwrap();
    let p = next_data(&mut b, &[]);
    assert_eq!(p.subscription, kept);
    assert_eq!(p.message.data[0].1.value, Some(Variant::Double(4.0)));
    // Adopted once only.
    let mut c = client(&addr);
    assert_eq!(transfer(&mut c, &[kept], false)[0].0, status::GOOD, "taken from b, a live session");
    assert_eq!(b.publish(&[]).unwrap().message.status_change, Some(status::GOOD_SUBSCRIPTION_TRANSFERRED));
}

/// ActivateSession of an anonymous user, on a channel without security.
fn activate_anonymous(c: &mut Client) -> u32 {
    let (ty, body) = c
        .call(ids::ACTIVATE_SESSION_REQUEST, |w| {
            w.str(None);
            w.bytes(None);
            w.empty_array();
            w.empty_array();
            let at = w.begin_extension_object(ids::ANONYMOUS_IDENTITY_TOKEN_ENCODING);
            w.string("anonymous");
            w.end_extension_object(at);
            w.str(None);
            w.bytes(None);
        })
        .unwrap();
    if ty == ids::ACTIVATE_SESSION_RESPONSE {
        status::GOOD
    } else {
        service_result(body)
    }
}

#[test]
fn subscriptions_follow_the_session_to_a_new_channel() {
    let (addr, _) = start("move");
    let mut a = client(&addr);
    let (sub, ..) = a.create_subscription(5.0, 3000, 10).unwrap();
    a.monitor(sub, &[MonitorSpec::value(SPEED, 1)]).unwrap();
    next_data(&mut a, &[]);

    // A new channel (a reconnection): the session moves, its subscription with it.
    let mut b = Client::connect(&addr, &format!("opc.tcp://{addr}")).unwrap();
    b.auth_token = a.auth_token.clone();
    assert_eq!(activate_anonymous(&mut b), status::GOOD);
    b.write(&[(SPEED, Variant::Double(5.0))]).unwrap();
    let p = next_data(&mut b, &[]);
    assert_eq!((p.subscription, p.message.data[0].1.value.clone()), (sub, Some(Variant::Double(5.0))));
    // The old channel no longer reaches the session.
    let (ty, body) = a.call(ids::PUBLISH_REQUEST, |w| w.i32(0)).unwrap();
    assert_eq!((ty, service_result(body)), (ids::SERVICE_FAULT, status::BAD_SECURE_CHANNEL_ID_INVALID));
    // And the new one keeps publishing at the interval.
    b.write(&[(SPEED, Variant::Double(6.0))]).unwrap();
    assert_eq!(next_data(&mut b, &[]).message.data[0].1.value, Some(Variant::Double(6.0)));
}

#[test]
fn cancel_and_lifetime() {
    let (addr, _) = start("cancel");
    let mut c = client(&addr);
    // The first message would leave after 10 s: the requests stay queued.
    c.create_subscription(10_000.0, 300, 100).unwrap();
    let first = c.next_handle();
    c.send_publish(&[]).unwrap();
    c.send_publish(&[]).unwrap();
    let cancel = |c: &mut Client, handle: u32| {
        let (ty, body) = c.call(ids::CANCEL_REQUEST, |w| w.u32(handle)).unwrap();
        assert_eq!(ty, ids::CANCEL_RESPONSE);
        u32::from_le_bytes(body[body.len() - 4..].try_into().unwrap())
    };
    assert_eq!(cancel(&mut c, first), 1);
    let (ty, body) = c.receive().unwrap();
    assert_eq!((ty, service_result(body)), (ids::SERVICE_FAULT, status::BAD_REQUEST_CANCELLED_BY_CLIENT));
    let mut r = Reader::new(body);
    r.i64().unwrap();
    assert_eq!(r.u32().unwrap(), first, "the fault answers the cancelled request");
    assert_eq!(cancel(&mut c, first), 0, "already answered");
    assert_eq!(cancel(&mut c, 987_654), 0);

    // The lifetime: 3 cycles of 5 ms without any Publish request.
    let mut d = client(&addr);
    let (sub, _, lifetime, _) = d.create_subscription(5.0, 3, 1).unwrap();
    assert_eq!(lifetime, 3);
    std::thread::sleep(Duration::from_millis(60));
    let p = d.publish(&[]).unwrap();
    assert_eq!((p.subscription, p.message.status_change), (sub, Some(status::BAD_TIMEOUT)));
    assert_eq!(d.publish(&[]).unwrap().fault, status::BAD_NO_SUBSCRIPTION);
}

#[test]
fn server_methods() {
    let (addr, _) = start("methods");
    let mut c = client(&addr);
    let (sub, ..) = c.create_subscription(20.0, 300, 10).unwrap();
    let r = c.monitor(sub, &[MonitorSpec::value(SPEED, 11), MonitorSpec::value(SPEED, 12)]).unwrap();

    // GetMonitoredItems: server handles and client handles.
    let (code, _, out) = call(&mut c, SERVER, ids::SERVER_GET_MONITORED_ITEMS, &[Variant::UInt32(sub)]);
    assert_eq!(code, status::GOOD);
    let array = |v: &Variant| match v {
        Variant::Array(a) => a.items.clone(),
        other => panic!("{other:?}"),
    };
    assert_eq!(array(&out[0]), [Variant::UInt32(r[0].1), Variant::UInt32(r[1].1)]);
    assert_eq!(array(&out[1]), [Variant::UInt32(11), Variant::UInt32(12)]);

    // Argument and method errors.
    let get = ids::SERVER_GET_MONITORED_ITEMS;
    let (code, args, _) = call(&mut c, SERVER, get, &[Variant::Int32(1)]);
    assert_eq!((code, args), (status::BAD_INVALID_ARGUMENT, vec![status::BAD_TYPE_MISMATCH]));
    assert_eq!(call(&mut c, SERVER, get, &[]).0, status::BAD_ARGUMENTS_MISSING);
    let two = [Variant::UInt32(sub), Variant::UInt32(sub)];
    assert_eq!(call(&mut c, SERVER, get, &two).0, status::BAD_TOO_MANY_ARGUMENTS);
    assert_eq!(call(&mut c, SERVER, get, &[Variant::UInt32(sub + 99)]).0, status::BAD_SUBSCRIPTION_ID_INVALID);
    assert_eq!(call(&mut c, NodeId::ns0(85), get, &[Variant::UInt32(sub)]).0, status::BAD_METHOD_INVALID);
    assert_eq!(call(&mut c, NodeId::Numeric(2, 999), get, &[Variant::UInt32(sub)]).0, status::BAD_NODE_ID_UNKNOWN);
    // Another session's subscription is not ours.
    let mut other = client(&addr);
    assert_eq!(call(&mut other, SERVER, get, &[Variant::UInt32(sub)]).0, status::BAD_SUBSCRIPTION_ID_INVALID);

    // ResendData: the current values are reported again, unchanged.
    let first = next_data(&mut c, &[]);
    assert_eq!(handles(&first), [11, 12]);
    let (code, ..) = call(&mut c, SERVER, ids::SERVER_RESEND_DATA, &[Variant::UInt32(sub)]);
    assert_eq!(code, status::GOOD);
    let again = next_data(&mut c, &[(sub, first.message.seq)]);
    assert_eq!(handles(&again), [11, 12]);
    assert_eq!(again.message.seq, first.message.seq + 1);
}

#[test]
fn subscription_diagnostics() {
    let (addr, _) = start("diagnostics");
    let mut c = client(&addr);
    let counts = |c: &mut Client| -> (u32, u32) {
        let v = c.read(&[(NodeId::ns0(2285), 13), (NodeId::ns0(2286), 13)]).unwrap();
        match (&v[0].value, &v[1].value) {
            (Some(Variant::UInt32(a)), Some(Variant::UInt32(b))) => (*a, *b),
            other => panic!("{other:?}"),
        }
    };
    assert_eq!(counts(&mut c), (0, 0));
    let (a, ..) = c.create_subscription(50.0, 300, 10).unwrap();
    let (b, ..) = c.create_subscription(100.0, 300, 10).unwrap();
    let mut disabled = MonitorSpec::value(SPEED, 2);
    disabled.mode = 0;
    c.monitor(b, &[MonitorSpec::value(SPEED, 1), disabled]).unwrap();
    assert_eq!(counts(&mut c), (2, 2), "CurrentSubscriptionCount, CumulatedSubscriptionCount");
    let (ty, _) = c
        .call(ids::DELETE_SUBSCRIPTIONS_REQUEST, |w| {
            w.i32(1);
            w.u32(a);
        })
        .unwrap();
    assert_eq!(ty, ids::DELETE_SUBSCRIPTIONS_RESPONSE);
    assert_eq!(counts(&mut c), (1, 2));

    // SubscriptionDiagnosticsArray: one SubscriptionDiagnosticsDataType per live subscription.
    let v = c.read(&[(NodeId::ns0(2290), 13)]).unwrap().remove(0);
    let Some(Variant::Array(array)) = v.value else { panic!("{v:?}") };
    assert_eq!(array.items.len(), 1);
    let Variant::ExtensionObject(x) = &array.items[0] else { panic!() };
    let mut r = Reader::new(&x.body);
    r.node_id().unwrap(); // SessionId
    assert_eq!(r.u32().unwrap(), b, "SubscriptionId");
    assert_eq!(r.u8().unwrap(), 0, "Priority");
    assert_eq!(r.f64().unwrap(), 100.0, "PublishingInterval");
    assert_eq!((r.u32().unwrap(), r.u32().unwrap()), (10, 300), "MaxKeepAliveCount, MaxLifetimeCount");
    r.u32().unwrap(); // MaxNotificationsPerPublish
    assert!(r.bool().unwrap(), "PublishingEnabled");
    for _ in 0..14 + 4 {
        r.u32().unwrap(); // the counters fastua does not keep, the two timers, unacknowledged, discarded
    }
    assert_eq!((r.u32().unwrap(), r.u32().unwrap()), (2, 1), "MonitoredItemCount, DisabledMonitoredItemCount");
}
