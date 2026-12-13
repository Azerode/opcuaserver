//! Benchmark of step 29: the services around a subscription of 1 000
//! items, over loopback with fastua's client, against your server
//! (`miniua`) and fastua's: TransferSubscriptions back and forth between
//! two sessions, the Server method GetMonitoredItems, and ResendData up to
//! the notification of the 1 000 values. `cargo course scratch bench 29`.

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

mod common;

use common::{best_of, ns_per_op, report, Row};
use fastua::client::{Client, MonitorSpec};
use fastua::types::{ids, NodeId, Variant};
use std::net::TcpListener;
use std::path::Path;

macro_rules! serve {
    ($ua:ident) => {{
        use $ua::server::*;
        let config_dir = Path::new(crate_dir!()).join("config");
        let store = $ua::reload::Store::open(&config_dir, $ua::address_space::ServerInfo::default()).unwrap();
        let pki_dir = std::env::temp_dir().join(format!("course-bench29-{}-{}", stringify!($ua), std::process::id()));
        let _ = std::fs::remove_dir_all(&pki_dir);
        let pki = $ua::pki::Pki::open(&pki_dir, "urn:bench", "localhost", true).unwrap();
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap().to_string();
        let config = ServerConfig::all_endpoints(addr.clone(), format!("opc.tcp://{addr}"));
        let server = Server::new(store, config, pki, $ua::users::Users::default());
        std::thread::spawn(move || server.serve(listener));
        addr
    }};
}

const SPEED: NodeId = NodeId::Numeric(2, 1);

fn client(addr: &str) -> Client {
    let mut c = Client::connect(addr, &format!("opc.tcp://{addr}")).unwrap();
    c.create_session("bench").unwrap();
    c
}

fn transfer(c: &mut Client, sub: u32) {
    let (ty, _) = c
        .call(ids::TRANSFER_SUBSCRIPTIONS_REQUEST, |w| {
            w.i32(1);
            w.u32(sub);
            w.bool(false);
        })
        .unwrap();
    assert_eq!(ty, ids::TRANSFER_SUBSCRIPTIONS_RESPONSE);
}

fn call(c: &mut Client, method: u32, sub: u32) {
    let (ty, _) = c
        .call(ids::CALL_REQUEST, |w| {
            w.i32(1);
            w.node_id(&NodeId::ns0(ids::SERVER));
            w.node_id(&NodeId::ns0(method));
            w.i32(1);
            w.variant(&Variant::UInt32(sub));
        })
        .unwrap();
    assert_eq!(ty, ids::CALL_RESPONSE);
}

/// Microseconds per operation: [transfer, GetMonitoredItems, ResendData to notification].
fn measure(addr: &str) -> [f64; 3] {
    let mut a = client(addr);
    let mut b = client(addr);
    // A long publishing interval: the transfers do not race the timers.
    let (sub, ..) = a.create_subscription(60_000.0, 100, 10).unwrap();
    let specs: Vec<MonitorSpec> = (0..1000).map(|h| MonitorSpec::value(SPEED, h)).collect();
    a.monitor(sub, &specs).unwrap();
    let mut at_b = false;
    let transfers = ns_per_op(200, || {
        // Each transfer leaves a StatusChangeNotification in the other
        // session: nobody publishes there, so they simply accumulate.
        if at_b {
            transfer(&mut a, sub);
        } else {
            transfer(&mut b, sub);
        }
        at_b = !at_b;
    });
    let mut owner = if at_b { b } else { a };
    let get = ns_per_op(1000, || call(&mut owner, ids::SERVER_GET_MONITORED_ITEMS, sub));
    // ResendData then the notification of the 1 000 values, on a fast subscription.
    let (fast, ..) = owner.create_subscription(1.0, 100_000, 10_000).unwrap();
    owner.monitor(fast, &specs).unwrap();
    let mut ack = Vec::new();
    let drain = |c: &mut Client, ack: &mut Vec<(u32, u32)>| {
        let mut got = 0;
        while got < 1000 {
            let p = c.publish(ack).unwrap();
            ack.clear();
            if p.subscription == fast && !p.message.is_keep_alive() {
                ack.push((fast, p.message.seq));
            }
            got += p.message.data.len();
        }
    };
    drain(&mut owner, &mut ack);
    let resend = ns_per_op(50, || {
        call(&mut owner, ids::SERVER_RESEND_DATA, fast);
        drain(&mut owner, &mut ack);
    });
    [transfers / 1e3, get / 1e3, resend / 1e3]
}

fn main() {
    let fast_addr = serve!(fastua);
    let your_addr = serve!(miniua);
    let fastua = measure(&fast_addr);
    let yours = measure(&your_addr);
    let (yours, fastua) = (best_of(yours, measure(&your_addr)), best_of(fastua, measure(&fast_addr)));
    let what = [
        ("TransferSubscriptions, 1 000 items", "us"),
        ("Call GetMonitoredItems, 1 000 items", "us"),
        ("ResendData -> 1 000 values received", "us"),
    ];
    let rows: Vec<Row> = what
        .iter()
        .zip(yours.iter().zip(fastua))
        .map(|(&(what, unit), (&yours, fastua))| Row { what, unit, yours, fastua })
        .collect();
    report("Step 29: transfer, methods and resend, over loopback", &rows);
}
