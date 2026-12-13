//! Benchmark of step 39: the scoreboard. Three hot paths, timed and with
//! their heap allocations counted, for your crate (`miniua`) and for
//! fastua: a Read of 10 values and a Write through the service dispatcher,
//! and a publish cycle of a subscription of 100 items where 50 change. The
//! last line times what a heap allocation costs, the cost the hot paths
//! avoid. `cargo course scratch bench 39`.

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

use common::{best_of, black_box, ns_per_op, report, Row};
use std::alloc::{GlobalAlloc, Layout, System};
use std::path::Path;
use std::sync::atomic::{AtomicUsize, Ordering};

/// Counts every allocation of the process (the benchmark has one thread).
struct Counting;
static ALLOCS: AtomicUsize = AtomicUsize::new(0);

unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, l: Layout) -> *mut u8 {
        ALLOCS.fetch_add(1, Ordering::Relaxed);
        unsafe { System.alloc(l) }
    }
    unsafe fn dealloc(&self, p: *mut u8, l: Layout) {
        unsafe { System.dealloc(p, l) }
    }
    unsafe fn realloc(&self, p: *mut u8, l: Layout, n: usize) -> *mut u8 {
        ALLOCS.fetch_add(1, Ordering::Relaxed);
        unsafe { System.realloc(p, l, n) }
    }
}

#[global_allocator]
static A: Counting = Counting;

/// Allocations per call of `f`, over `n` calls.
fn allocs_per_op(n: usize, mut f: impl FnMut()) -> f64 {
    let before = ALLOCS.load(Ordering::Relaxed);
    for _ in 0..n {
        f();
    }
    (ALLOCS.load(Ordering::Relaxed) - before) as f64 / n as f64
}

macro_rules! measure {
    ($ua:ident) => {{
        use $ua::address_space::{NodeKind, ServerInfo, ValueSource};
        use $ua::codec::{Reader, Writer};
        use $ua::reload::Store;
        use $ua::server::*;
        use $ua::services::{dispatch, ConnState, Ctx};
        use $ua::subscription::{ItemParams, NewItem, PublishRequest, SessionSubs, SubParams, Subscription};
        use $ua::types::*;
        let tag = format!("course-bench39-{}-{}", stringify!($ua), std::process::id());
        let dir = std::env::temp_dir().join(tag);
        let _ = std::fs::remove_dir_all(&dir);
        let mut results = Vec::new();

        // Read and Write through the dispatcher, on the demo configuration.
        let config = dir.join("config");
        std::fs::create_dir_all(&config).unwrap();
        let demo = Path::new(crate_dir!()).join("config/demo.json");
        std::fs::copy(demo, config.join("demo.json")).unwrap();
        let store = Store::open(&config, ServerInfo::default()).unwrap();
        let pki = $ua::pki::Pki::open(&dir.join("pki"), "urn:bench", "localhost", true).unwrap();
        let endpoints = ServerConfig::all_endpoints("127.0.0.1:0".into(), "opc.tcp://localhost:4840".into());
        let server = Server::new(store, endpoints, pki, $ua::users::Users::default());
        let session = server
            .create_session(NewSession {
                name: "bench".into(),
                channel_id: 1,
                timeout_ms: 60_000.0,
                security: $ua::channel::Security::NONE,
                server_nonce: vec![0; 32],
                client_nonce: vec![0; 32],
                diag: SessionDiag::new(&[], None, None, 0),
            })
            .unwrap();
        session.activated.store(true, Ordering::Release);
        session.can_write.store(true, Ordering::Relaxed);
        let request = |type_id: u32, body: &dyn Fn(&mut Writer)| {
            let mut b = Vec::new();
            let mut w = Writer::new(&mut b);
            w.node_id(&NodeId::ns0(type_id));
            w.node_id(&session.token);
            w.i64(0);
            w.u32(1);
            w.u32(0);
            w.str(None);
            w.u32(0);
            w.null_extension_object();
            body(&mut w);
            b
        };
        let speed = NodeId::Numeric(2, 1);
        let read = request(ids::READ_REQUEST, &|w| {
            w.f64(0.0);
            w.u32(2);
            w.i32(10);
            for _ in 0..10 {
                w.node_id(&speed);
                w.u32(13);
                w.str(None);
                w.u16(0);
                w.str(None);
            }
        });
        let write = request(ids::WRITE_REQUEST, &|w| {
            w.i32(1);
            w.node_id(&speed);
            w.u32(13);
            w.str(None);
            w.data_value(&DataValue::value(Variant::Double(1.5)));
        });
        let mut cached = Some(session.clone());
        let mut space = None;
        let mut conn = ConnState::new(1 << 24);
        let security = $ua::channel::Security::NONE;
        let mut out = Vec::with_capacity(1 << 16);
        let mut handle = |req: &[u8]| {
            out.clear();
            let mut ctx = Ctx {
                server: &server,
                channel_id: 1,
                security: &security,
                session: &mut cached,
                space: &mut space,
                conn: &mut conn,
            };
            black_box(dispatch(&mut ctx, &mut Reader::new(req), &mut Writer::new(&mut out)));
        };
        results.push(ns_per_op(500_000, || handle(&read)));
        results.push(allocs_per_op(10_000, || handle(&read)));
        results.push(ns_per_op(1_000_000, || handle(&write)));
        results.push(allocs_per_op(10_000, || handle(&write)));

        // A publish cycle: 100 monitored items, 50 change every cycle.
        let subs = dir.join("subs");
        std::fs::create_dir_all(&subs).unwrap();
        let items: Vec<String> =
            (1..=100).map(|i| format!(r#"{{ "Name": "V{i}", "NodeId": "ns=2;i={i}", "Type": "Double" }}"#)).collect();
        let items = items.join(",");
        let json = format!(
            r#"{{ "Name": "M", "Namespace": "urn:m", "Subscriptions": [ {{ "Name": "G", "Items": [{items}] }} ] }}"#
        );
        std::fs::write(subs.join("m.json"), json).unwrap();
        let store = Store::open(&subs, ServerInfo::default()).unwrap();
        let space = store.load_full();
        let cells: Vec<_> = (1..=100)
            .map(|i| match &space.get(&NodeId::Numeric(2, i)).unwrap().kind {
                NodeKind::Variable { value: ValueSource::Cell(c), .. } => c.clone(),
                _ => unreachable!(),
            })
            .collect();
        let l = Limits::default();
        let mut st = SessionSubs::default();
        let mut sub = Subscription::new(1, SubParams::revise(&l, 1.0, 1000, 10, 0, 0), true, 0);
        for i in 0..100u32 {
            let p = ItemParams {
                client_handle: i,
                sampling_ms: 1.0,
                filter: Default::default(),
                percent_deadband: false,
                filter_present: false,
                queue_size: 4,
                discard_oldest: true,
            };
            let item = NewItem {
                node: NodeId::Numeric(2, i + 1),
                attribute: 13,
                range: None,
                mode: 2,
                ts: (true, true),
                can_write: true,
            };
            sub.create_item(&l, &space, item, &p, 0).unwrap();
        }
        st.subs.push(sub);
        let mut out: Vec<u8> = Vec::with_capacity(1 << 16);
        let (mut now, mut round, mut seq_to_ack) = (0u64, 0usize, None);
        let mut cycle = || {
            for (i, c) in cells.iter().enumerate() {
                if i % 2 == round % 2 {
                    c.write(&Variant::Double((round * 1000 + i) as f64), status::GOOD, 1, 2);
                }
            }
            round += 1;
            now += 1_000_000;
            let mut acks = st.ack_buffer();
            if let Some(seq) = seq_to_ack.take() {
                acks.push(st.acknowledge(1, seq));
            }
            let publish = PublishRequest { request_id: 1, channel_id: 1, handle: 1, deadline: u64::MAX, acks };
            assert!(st.queue(&l, publish).is_ok());
            st.tick(now, &space);
            out.clear();
            black_box(st.write_next(&l, now, 1, 1 << 20, &mut Writer::new(&mut out), true));
            let n = u32::from_le_bytes(out[36..40].try_into().unwrap()) as usize;
            let at = 40 + 4 * n + 1;
            seq_to_ack = Some(u32::from_le_bytes(out[at..at + 4].try_into().unwrap()));
            st.keep_sent(&mut out, true);
        };
        results.push(ns_per_op(20_000, &mut cycle));
        results.push(allocs_per_op(1_000, &mut cycle));

        // What the hot paths avoid: one allocation and its free.
        results.push(ns_per_op(1_000_000, || {
            black_box(Vec::<u8>::with_capacity(black_box(64)));
        }));
        let _ = std::fs::remove_dir_all(&dir);
        <[f64; 7]>::try_from(results).unwrap()
    }};
}

fn main() {
    let (yours, fastua) = (measure!(miniua), measure!(fastua));
    let (yours, fastua) = (best_of(yours, measure!(miniua)), best_of(fastua, measure!(fastua)));
    let what = [
        ("Read x10 Values (dispatch)", "ns"),
        ("  heap allocations per Read", ""),
        ("Write x1 Double (dispatch)", "ns"),
        ("  heap allocations per Write", ""),
        ("publish cycle, 100 items, 50 changed", "ns"),
        ("  heap allocations per cycle", ""),
        ("one allocation and free, 64 bytes", "ns"),
    ];
    let rows: Vec<Row> = what
        .iter()
        .zip(yours.iter().zip(fastua))
        .map(|(&(what, unit), (&yours, fastua))| Row { what, unit, yours, fastua })
        .collect();
    report("Step 39: the scoreboard (time and heap allocations of the hot paths)", &rows);
}
