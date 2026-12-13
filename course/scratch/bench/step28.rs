//! Benchmark of step 28: subscriptions over loopback with fastua's client,
//! against your server (`miniua`) and fastua's: the delay from a Write by
//! one client to the notification received by another (1 ms publishing and
//! sampling intervals), the same with 1 000 items on the written variable,
//! and CreateMonitoredItems for 1 000 items. `cargo course scratch bench 28`.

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

use common::{best_of, report, Row};
use fastua::client::{Client, MonitorSpec};
use fastua::types::{NodeId, Variant};
use std::net::TcpListener;
use std::path::Path;
use std::time::Instant;

macro_rules! serve {
    ($ua:ident) => {{
        use $ua::server::*;
        let config_dir = Path::new(crate_dir!()).join("config");
        let store = $ua::reload::Store::open(&config_dir, $ua::address_space::ServerInfo::default()).unwrap();
        let pki_dir = std::env::temp_dir().join(format!("course-bench28-{}-{}", stringify!($ua), std::process::id()));
        let _ = std::fs::remove_dir_all(&pki_dir);
        let pki = $ua::pki::Pki::open(&pki_dir, "urn:bench", "localhost", true).unwrap();
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap().to_string();
        let mut config = ServerConfig::all_endpoints(addr.clone(), format!("opc.tcp://{addr}"));
        config.anonymous = Some($ua::users::Access::ReadWrite);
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

/// Write -> notification delays in microseconds, `items` items on Speed:
/// (median, 99th percentile).
fn write_to_notification(addr: &str, items: u32, rounds: usize) -> (f64, f64) {
    let mut sub_client = client(addr);
    let mut writer = client(addr);
    let (sub, ..) = sub_client.create_subscription(1.0, 100_000, 10_000).unwrap();
    let specs: Vec<MonitorSpec> = (0..items).map(|h| MonitorSpec::value(SPEED, h)).collect();
    for chunk in specs.chunks(1000) {
        sub_client.monitor(sub, chunk).unwrap();
    }
    let mut ack: Option<(u32, u32)> = None;
    // The initial values.
    loop {
        let p = sub_client.publish(ack.as_slice()).unwrap();
        ack = (!p.message.is_keep_alive()).then_some((sub, p.message.seq));
        if ack.is_some() && !p.more {
            break;
        }
    }
    let mut delays = Vec::with_capacity(rounds);
    for round in 0..rounds {
        sub_client.send_publish(ack.as_slice()).unwrap();
        let t = Instant::now();
        writer.write(&[(SPEED, Variant::Double(round as f64 + 1.0))]).unwrap();
        let mut got = 0;
        while got < items {
            let p = sub_client.receive_publish().unwrap();
            got += p.message.data.len() as u32;
            ack = (!p.message.is_keep_alive()).then_some((sub, p.message.seq));
            if got < items {
                sub_client.send_publish(ack.as_slice()).unwrap();
            }
        }
        delays.push(t.elapsed().as_nanos() as f64 / 1e3);
    }
    delays.sort_by(f64::total_cmp);
    (delays[rounds / 2], delays[rounds * 99 / 100])
}

/// CreateMonitoredItems of 1 000 items, per item, in nanoseconds.
fn create_items(addr: &str) -> f64 {
    let mut c = client(addr);
    let specs: Vec<MonitorSpec> = (0..1000).map(|h| MonitorSpec::value(SPEED, h)).collect();
    let mut best = f64::MAX;
    for _ in 0..20 {
        let (sub, ..) = c.create_subscription(1000.0, 100_000, 10_000).unwrap();
        let t = Instant::now();
        c.monitor(sub, &specs).unwrap();
        best = best.min(t.elapsed().as_nanos() as f64 / 1000.0);
        c.call(fastua::types::ids::DELETE_SUBSCRIPTIONS_REQUEST, |w| {
            w.i32(1);
            w.u32(sub);
        })
        .unwrap();
    }
    best
}

fn measure(addr: &str) -> [f64; 5] {
    let (p50, p99) = write_to_notification(addr, 1, 1000);
    let (p50_1000, p99_1000) = write_to_notification(addr, 1000, 200);
    [p50, p99, p50_1000, p99_1000, create_items(addr)]
}

fn main() {
    let fast_addr = serve!(fastua);
    let your_addr = serve!(miniua);
    let fastua = measure(&fast_addr);
    let yours = measure(&your_addr);
    let (yours, fastua) = (best_of(yours, measure(&your_addr)), best_of(fastua, measure(&fast_addr)));
    let what = [
        ("Write -> notification, 1 item, median", "us"),
        ("Write -> notification, 1 item, p99", "us"),
        ("Write -> notification, 1 000 items, median", "us"),
        ("Write -> notification, 1 000 items, p99", "us"),
        ("CreateMonitoredItems x1000, per item", "ns"),
    ];
    let rows: Vec<Row> = what
        .iter()
        .zip(yours.iter().zip(fastua))
        .map(|(&(what, unit), (&yours, fastua))| Row { what, unit, yours, fastua })
        .collect();
    report("Step 28: subscriptions over loopback (1 ms intervals)", &rows);
}
