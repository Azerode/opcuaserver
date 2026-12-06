//! Instruction counts of the hot paths, for the CI performance gate.
//!
//! Wall-clock benchmarks on shared CI runners move by several percent from one
//! run to the next; the number of instructions executed does not. This example
//! runs one hot operation `N` times; `tools/icount.py` runs it under
//! callgrind (valgrind), which counts only the `N` operations (client
//! requests reset the counters after setup and warm-up, and stop them after),
//! and divides by `N`. The count is the same from one run to the next, so
//! comparing two builds shows any change, even of one instruction.
//!
//! ```text
//! cargo run --release --example icount -- DIR setup        # once: namespace and certificates
//! cargo run --release --example icount -- DIR list         # measures and their N
//! cargo run --release --example icount -- DIR MEASURE [N]  # run MEASURE N times
//! ```
//!
//! `DIR` keeps the certificates between runs: generating keys is random and
//! would make every run count differently.

use fastua::address_space::ServerInfo;
use fastua::channel::Security;
use fastua::client::Client;
use fastua::codec::{Reader, Writer};
use fastua::crypto::{Mode, Policy};
use fastua::ecc::{Cipher, Curve, Suite};
use fastua::pki::Pki;
use fastua::reload::Store;
use fastua::server::{Limits, Server, ServerConfig};
use fastua::services;
use fastua::types::*;
use fastua::users::{Access, Users};
use std::hint::black_box;
use std::net::TcpListener;
use std::path::Path;
use std::sync::atomic::Ordering;
use std::sync::Arc;

/// Variables in the namespace (Doubles `ns=2;i=0..ITEMS`).
const ITEMS: u32 = 1_000;

/// Secure channel measures: (name, policy, mode), 2 000 round trips each.
const CHANNELS: [(&str, Policy, Mode); 8] = [
    ("loopback-none", Policy::None, Mode::None),
    ("loopback-basic256sha256-sign", Policy::Basic256Sha256, Mode::Sign),
    ("loopback-basic256sha256-encrypt", Policy::Basic256Sha256, Mode::SignAndEncrypt),
    ("loopback-aes256rsapss-encrypt", Policy::Aes256Sha256RsaPss, Mode::SignAndEncrypt),
    (
        "loopback-nistp256-aesgcm-sign",
        Policy::Ecc(Suite { curve: Curve::NistP256, cipher: Cipher::AesGcm }),
        Mode::Sign,
    ),
    (
        "loopback-nistp256-aesgcm-encrypt",
        Policy::Ecc(Suite { curve: Curve::NistP256, cipher: Cipher::AesGcm }),
        Mode::SignAndEncrypt,
    ),
    (
        "loopback-curve25519-chachapoly-sign",
        Policy::Ecc(Suite { curve: Curve::Curve25519, cipher: Cipher::ChaChaPoly }),
        Mode::Sign,
    ),
    (
        "loopback-curve25519-chachapoly-encrypt",
        Policy::Ecc(Suite { curve: Curve::Curve25519, cipher: Cipher::ChaChaPoly }),
        Mode::SignAndEncrypt,
    ),
];

/// In-process measures (no socket, one thread): (name, default N).
const LOCAL: [(&str, usize); 7] = [
    ("read-x1", 20_000),
    ("read-x100", 500),
    ("write-x1", 20_000),
    ("subscription-unchanged", 2_000),
    ("subscription-changed", 50),
    ("event-emit", 50),
    ("history-write", 50_000),
];

/// Round trips per secure channel measure.
const ROUND_TRIPS: usize = 2_000;

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let (dir, what) = match &args[..] {
        [dir, what, ..] => (Path::new(dir), what.as_str()),
        _ => {
            eprintln!("usage: icount DIR setup | list | MEASURE [N]");
            std::process::exit(2);
        }
    };
    match what {
        "setup" => return setup(dir),
        "list" => {
            LOCAL.iter().for_each(|(m, n)| println!("{m} {n}"));
            CHANNELS.iter().for_each(|c| println!("{} {ROUND_TRIPS}", c.0));
            return;
        }
        _ => {}
    }
    let default = LOCAL.iter().find(|m| m.0 == what).map_or(ROUND_TRIPS, |m| m.1);
    let n: usize = args.get(2).map_or(default, |s| s.parse().expect("N"));
    let store = Store::open(dir, ServerInfo::default()).unwrap();
    let pki = Pki::open(&dir.join("pki"), "urn:icount", "localhost", false).unwrap();
    if let Some(&(_, policy, mode)) = CHANNELS.iter().find(|c| c.0 == what) {
        return loopback(dir, store, pki, policy, mode, n);
    }
    match what {
        "read-x1" => service(&server(store, pki), &read_request(1), n),
        "read-x100" => service(&server(store, pki), &read_request(100), n),
        "write-x1" => service(&server(store, pki), &write_request(), n),
        "subscription-unchanged" => subscription(&store, false, n),
        "subscription-changed" => subscription(&store, true, n),
        "event-emit" => events(&store, n),
        "history-write" => history_write(n),
        _ => {
            eprintln!("unknown measure {what}");
            std::process::exit(2);
        }
    }
}

/// Iterations run before counting starts (caches, first notifications).
const WARMUP: usize = 20;

/// Runs `op` `WARMUP` times, then `n` times with callgrind counting: the
/// counters of all threads are reset before and instrumentation stops after,
/// so the count is exactly the `n` operations (plus any other thread's work
/// meanwhile, such as the server's side of a round trip).
fn measured(n: usize, mut op: impl FnMut(usize)) {
    for i in 0..WARMUP {
        op(i);
    }
    callgrind(CALLGRIND_ZERO_STATS);
    for i in WARMUP..WARMUP + n {
        op(i);
    }
    callgrind(CALLGRIND_STOP_INSTRUMENTATION);
}

const CALLGRIND_ZERO_STATS: u64 = 0x4354_0001;
const CALLGRIND_STOP_INSTRUMENTATION: u64 = 0x4354_0005;

/// A valgrind client request (valgrind.h): a no-op when not run under
/// valgrind, which recognises the rotate sequence.
#[allow(unused_variables)]
fn callgrind(request: u64) {
    let args: [u64; 6] = [request, 0, 0, 0, 0, 0];
    #[cfg(target_arch = "x86_64")]
    unsafe {
        std::arch::asm!(
            "rol rdi, 3", "rol rdi, 13", "rol rdi, 61", "rol rdi, 51", "xchg rbx, rbx",
            inout("rdx") 0u64 => _, in("rax") args.as_ptr(), out("rdi") _,
            options(nostack)
        );
    }
    #[cfg(target_arch = "aarch64")]
    unsafe {
        std::arch::asm!(
            "ror x12, x12, #3", "ror x12, x12, #13", "ror x12, x12, #51", "ror x12, x12, #61", "orr x10, x10, x10",
            inout("x3") 0u64 => _, in("x4") args.as_ptr(), out("x12") _,
            options(nostack)
        );
    }
}

/// Namespace file, server and client certificates (trusted by the server).
fn setup(dir: &Path) {
    std::fs::create_dir_all(dir).unwrap();
    let items: Vec<String> =
        (0..ITEMS).map(|i| format!(r#"{{"Name":"v{i}","NodeId":"i={i}","Type":"Double"}}"#)).collect();
    let ns = format!(r#"{{"Namespace":"urn:icount","Subscriptions":[{{"Name":"G","Items":[{}]}}]}}"#, items.join(","));
    std::fs::write(dir.join("icount.json"), ns).unwrap();
    Pki::open(&dir.join("pki"), "urn:icount", "localhost", false).unwrap();
    let trusted = dir.join("pki/trusted/certs");
    std::fs::create_dir_all(&trusted).unwrap();
    let clients = dir.join("clients");
    std::fs::create_dir_all(&clients).unwrap();
    let save = |name: &str, (cert, key): (Vec<u8>, Vec<u8>)| {
        std::fs::write(trusted.join(format!("{name}.der")), &cert).unwrap();
        std::fs::write(clients.join(format!("{name}.der")), &cert).unwrap();
        std::fs::write(clients.join(format!("{name}.key")), &key).unwrap();
    };
    save("rsa", fastua::pki::generate_self_signed("urn:fastua:test-client", "localhost").unwrap());
    for curve in [Curve::NistP256, Curve::NistP384, Curve::Curve25519] {
        let pair = fastua::pki::generate_self_signed_ecc(curve, "urn:fastua:test-client", "localhost").unwrap();
        save(&format!("{curve:?}"), pair);
    }
}

fn server(store: Arc<Store>, pki: Arc<Pki>) -> Arc<Server> {
    let mut config = ServerConfig::all_endpoints("127.0.0.1:0".into(), "opc.tcp://127.0.0.1:0".into());
    config.anonymous = Some(Access::ReadWrite);
    Server::new(store, config, pki, Users::default())
}

/// Read / Write requests through `services::dispatch`, as the connection
/// thread calls it: decode, look up, read or write the cell, encode.
fn service(server: &Arc<Server>, request: &dyn Fn(&NodeId) -> Vec<u8>, n: usize) {
    let session = server
        .create_session(fastua::server::NewSession {
            name: "icount".into(),
            channel_id: 1,
            timeout_ms: 60_000.0,
            security: Security::NONE,
            server_nonce: vec![],
            client_nonce: vec![],
            diag: fastua::server::SessionDiag::new(&[], None, None, 0),
        })
        .unwrap();
    session.activated.store(true, Ordering::Release);
    let req = request(&session.token);
    let mut cache = Some(session.clone());
    let mut space = None;
    let mut conn = services::ConnState::new(1 << 20);
    let mut out = Vec::with_capacity(65536);
    measured(n, |_| {
        out.clear();
        let mut ctx = services::Ctx {
            server,
            channel_id: 1,
            security: &Security::NONE,
            session: &mut cache,
            space: &mut space,
            conn: &mut conn,
        };
        black_box(services::dispatch(&mut ctx, &mut Reader::new(black_box(&req)), &mut Writer::new(&mut out)));
    });
}

fn request_header(w: &mut Writer, type_id: u32, token: &NodeId) {
    w.node_id(&NodeId::ns0(type_id));
    w.node_id(token);
    w.i64(0);
    w.u32(1);
    w.u32(0);
    w.str(None);
    w.u32(0);
    w.null_extension_object();
}

fn read_request(batch: usize) -> impl Fn(&NodeId) -> Vec<u8> {
    move |token| {
        let mut req = Vec::new();
        let mut w = Writer::new(&mut req);
        request_header(&mut w, ids::READ_REQUEST, token);
        w.f64(0.0);
        w.u32(2);
        w.i32(batch as i32);
        for i in 0..batch {
            w.node_id(&NodeId::Numeric(2, (i * 97) as u32 % ITEMS));
            w.u32(13);
            w.str(None);
            w.u16(0);
            w.str(None);
        }
        req
    }
}

fn write_request() -> impl Fn(&NodeId) -> Vec<u8> {
    |token| {
        let mut req = Vec::new();
        let mut w = Writer::new(&mut req);
        request_header(&mut w, ids::WRITE_REQUEST, token);
        w.i32(1);
        w.node_id(&NodeId::Numeric(2, 42));
        w.u32(13);
        w.str(None);
        w.data_value(&DataValue { value: Some(Variant::Double(1.5)), ..Default::default() });
        req
    }
}

/// Read x1 round trips over loopback TCP on a secure channel: both sides
/// (client and server, all threads) are counted.
fn loopback(dir: &Path, store: Arc<Store>, pki: Arc<Pki>, policy: Policy, mode: Mode, n: usize) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap().to_string();
    let url = format!("opc.tcp://{addr}");
    let mut config = ServerConfig::all_endpoints(addr.clone(), url.clone());
    config.anonymous = Some(Access::ReadWrite);
    let server_cert = pki.certificate_for(policy).to_vec();
    let server = Server::new(store, config, pki, Users::default());
    std::thread::spawn(move || server.serve(listener));
    let mut c = match policy {
        Policy::None => Client::connect(&addr, &url).unwrap(),
        _ => {
            let name = match policy.ecc() {
                Some(s) => format!("{:?}", s.curve),
                None => "rsa".into(),
            };
            let cert = std::fs::read(dir.join(format!("clients/{name}.der"))).unwrap();
            let key = std::fs::read(dir.join(format!("clients/{name}.key"))).unwrap();
            Client::connect_secure(&addr, &url, policy, mode, &cert, &key, &server_cert).unwrap()
        }
    };
    c.create_session("icount").unwrap();
    let node = [(NodeId::Numeric(2, 42), 13)];
    measured(n, |_| {
        black_box(c.read(&node).unwrap());
    });
}

/// One publish cycle of a subscription with every variable monitored:
/// sampling pass, then (when `changed`) one notification per item.
fn subscription(store: &Store, changed: bool, n: usize) {
    use fastua::address_space::{NodeKind, ValueSource};
    use fastua::subscription::{ItemParams, NewItem, PublishRequest, SessionSubs, SubParams, Subscription};
    let space = store.load_full();
    let l = Limits::default();
    let cells: Vec<_> = (0..ITEMS)
        .map(|i| match &space.get(&NodeId::Numeric(2, i)).unwrap().kind {
            NodeKind::Variable { value: ValueSource::Cell(c), .. } => c.clone(),
            _ => unreachable!(),
        })
        .collect();
    let mut st = SessionSubs::default();
    let mut sub = Subscription::new(1, SubParams::revise(&l, 1.0, 1_000_000, 10, 0, 0), true, 0);
    for i in 0..ITEMS {
        let p = ItemParams {
            client_handle: i,
            sampling_ms: 1.0,
            filter: Default::default(),
            percent_deadband: false,
            filter_present: false,
            queue_size: 1,
            discard_oldest: true,
        };
        let item = NewItem {
            node: NodeId::Numeric(2, i),
            attribute: 13,
            range: None,
            mode: 2,
            ts: (true, true),
            can_write: true,
        };
        sub.create_item(&l, &space, item, &p, 0).unwrap();
    }
    st.subs.push(sub);
    let mut out = Vec::with_capacity(1 << 20);
    let mut now = 0u64;
    let mut seq = None;
    measured(n, |round| {
        if changed {
            for c in &cells {
                c.write(&Variant::Double(round as f64), status::GOOD, 1, 2);
            }
        }
        let mut acks = st.ack_buffer();
        if let Some(q) = seq.take() {
            acks.push(st.acknowledge(1, q));
        }
        let _ = st.queue(&l, PublishRequest { request_id: 1, channel_id: 1, handle: 1, deadline: u64::MAX, acks });
        now += 1_000_000;
        st.tick(now, &space);
        out.clear();
        st.write_next(&l, now, 1, 64 << 20, &mut Writer::new(&mut out), true);
        if st.keep_sent(&mut out, true) {
            seq = Some(st.subs[0].sequence().wrapping_sub(1));
        }
    });
}

/// 100 server events per publish cycle -> EventFieldLists (6 select
/// clauses, a where clause).
fn events(store: &Store, n: usize) {
    use fastua::events::{types::*, Event, LITERAL_OPERAND, SIMPLE_ATTRIBUTE_OPERAND};
    use fastua::subscription::{ItemParams, PublishRequest, SessionSubs, SubParams, Subscription};
    let space = store.load_full();
    let l = Limits::default();
    let mut body = Vec::new();
    let mut w = Writer::new(&mut body);
    let field = |w: &mut Writer, name: &str| {
        w.node_id(&NodeId::ns0(BASE_EVENT_TYPE));
        w.i32(1);
        w.qualified_name(&QualifiedName { ns: 0, name: name.into() });
        w.u32(13);
        w.str(None);
    };
    let fields = ["EventId", "EventType", "SourceName", "Time", "Message", "Severity"];
    w.i32(fields.len() as i32);
    for f in fields {
        field(&mut w, f);
    }
    w.i32(1);
    w.u32(4); // GreaterThanOrEqual
    w.i32(2);
    let at = w.begin_extension_object(SIMPLE_ATTRIBUTE_OPERAND);
    field(&mut w, "Severity");
    w.end_extension_object(at);
    let at = w.begin_extension_object(LITERAL_OPERAND);
    w.variant(&Variant::UInt16(100));
    w.end_extension_object(at);
    let (filter, _) = fastua::events::parse_filter(&body).unwrap();
    let mut st = SessionSubs::default();
    let mut sub = Subscription::new(1, SubParams::revise(&l, 1.0, 1_000_000, 10, 0, 0), true, 0);
    let p = ItemParams {
        client_handle: 1,
        sampling_ms: 0.0,
        filter: Default::default(),
        percent_deadband: false,
        filter_present: true,
        queue_size: 10_000,
        discard_oldest: true,
    };
    sub.create_event_item(&l, &space, NodeId::ns0(2253), 2, &p, filter).unwrap();
    st.subs.push(sub);
    let mut out = Vec::with_capacity(1 << 20);
    let mut now = 0;
    measured(n, |_| {
        for i in 0..100 {
            let ev = Event::new(BASE_MODEL_CHANGE_EVENT_TYPE, NodeId::ns0(2253), "Server", "reloaded", 100 + i as u16);
            space.events.emit(ev);
        }
        let acks = st.ack_buffer();
        let _ = st.queue(&l, PublishRequest { request_id: 1, channel_id: 1, handle: 1, deadline: u64::MAX, acks });
        now += 1_000_000;
        st.tick(now, &space);
        out.clear();
        st.write_next(&l, now, 1, 64 << 20, &mut Writer::new(&mut out), true);
        st.keep_sent(&mut out, true);
        let seq = st.subs[0].sequence().wrapping_sub(1);
        st.acknowledge(1, seq);
    });
}

/// A write to a historized cell (seqlock + staging buffer).
fn history_write(n: usize) {
    let cell = fastua::value::ValueCell::new(builtin::DOUBLE, 0);
    cell.set_history(Some(10_000));
    measured(n, |i| {
        cell.write(black_box(&Variant::Double(i as f64)), status::GOOD, i as i64 + 1, 2);
    });
}
