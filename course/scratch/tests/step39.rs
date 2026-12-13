//! Step 39: measuring and proving. The hot paths of the server do not touch
//! the heap once warmed up: a Read and a Write handled by the service
//! dispatcher, and a publish cycle of a subscription (sample, queue,
//! encode, acknowledge). An allocator that counts, per thread, the
//! allocations made by the code under test proves it.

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

use miniua::address_space::{NodeKind, ServerInfo, ValueSource};
use miniua::codec::{Reader, Writer};
use miniua::reload::Store;
use miniua::server::{Limits, NewSession, Server, ServerConfig, SessionDiag};
use miniua::services::{dispatch, ConnState, Ctx};
use miniua::subscription::{ItemParams, NewItem, PublishRequest, SessionSubs, SubParams, Subscription};
use miniua::types::*;
use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;
use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering;

/// Counts the allocations of the current thread: the tests of this file
/// run in parallel, each on its own thread, and must not see each other's.
struct Counting;

thread_local! {
    static ALLOCS: Cell<usize> = const { Cell::new(0) };
}

fn count() {
    // `try_with`: the thread-local may already be gone while a thread exits.
    let _ = ALLOCS.try_with(|n| n.set(n.get() + 1));
}

unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, l: Layout) -> *mut u8 {
        count();
        unsafe { System.alloc(l) }
    }
    unsafe fn alloc_zeroed(&self, l: Layout) -> *mut u8 {
        count();
        unsafe { System.alloc_zeroed(l) }
    }
    unsafe fn dealloc(&self, p: *mut u8, l: Layout) {
        unsafe { System.dealloc(p, l) }
    }
    unsafe fn realloc(&self, p: *mut u8, l: Layout, n: usize) -> *mut u8 {
        count();
        unsafe { System.realloc(p, l, n) }
    }
}

#[global_allocator]
static A: Counting = Counting;

/// Allocations made by `f` on this thread.
fn allocations(f: impl FnOnce()) -> usize {
    let before = ALLOCS.with(Cell::get);
    f();
    ALLOCS.with(Cell::get) - before
}

fn temp_dir(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("miniua-step39-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

/// Type id and RequestHeader (the layout of the fast path of step 22),
/// then the body.
fn request(token: &NodeId, type_id: u32, body: impl Fn(&mut Writer)) -> Vec<u8> {
    let mut b = Vec::new();
    let mut w = Writer::new(&mut b);
    w.node_id(&NodeId::ns0(type_id));
    w.node_id(token);
    w.i64(0);
    w.u32(1);
    w.u32(0);
    w.str(None);
    w.u32(0);
    w.null_extension_object();
    body(&mut w);
    b
}

#[test]
fn the_counter_counts() {
    let n = allocations(|| {
        std::hint::black_box(vec![1u8; 100]);
    });
    assert_eq!(n, 1);
    assert_eq!(allocations(|| ()), 0);
}

#[test]
fn read_and_write_do_not_allocate() {
    let dir = temp_dir("services");
    let config = dir.join("config");
    std::fs::create_dir_all(&config).unwrap();
    std::fs::copy(Path::new(crate_dir!()).join("config/demo.json"), config.join("demo.json")).unwrap();
    let store = Store::open(&config, ServerInfo::default()).unwrap();
    let pki = miniua::pki::Pki::open(&dir.join("pki"), "urn:test:step39", "localhost", true).unwrap();
    let server = Server::new(
        store,
        ServerConfig::all_endpoints("127.0.0.1:0".into(), "opc.tcp://localhost:4840".into()),
        pki,
        miniua::users::Users::default(),
    );
    let session = server
        .create_session(NewSession {
            name: "step39".into(),
            channel_id: 1,
            timeout_ms: 60_000.0,
            security: miniua::channel::Security::NONE,
            server_nonce: vec![0; 32],
            client_nonce: vec![0; 32],
            diag: SessionDiag::new(&[], None, None, 0),
        })
        .unwrap();
    session.activated.store(true, Ordering::Release);
    session.can_write.store(true, Ordering::Relaxed);
    let token = session.token.clone();
    let speed = NodeId::Numeric(2, 1);
    let read = request(&token, ids::READ_REQUEST, |w| {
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
    let write = request(&token, ids::WRITE_REQUEST, |w| {
        w.i32(1);
        w.node_id(&speed);
        w.u32(13);
        w.str(None);
        w.data_value(&DataValue::value(Variant::Double(1.5)));
    });

    let mut cached = Some(session);
    let mut space = None;
    let mut conn = ConnState::new(1 << 24);
    let security = miniua::channel::Security::NONE;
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
        dispatch(&mut ctx, &mut Reader::new(req), &mut Writer::new(&mut out));
        assert!(out.len() > 30, "a response is written");
    };
    // Warm-up: the cached address space, the session's counters.
    for _ in 0..100 {
        handle(&read);
        handle(&write);
    }
    let n = allocations(|| {
        for _ in 0..1000 {
            handle(&read);
        }
    });
    assert_eq!(n, 0, "{n} allocations in 1000 Read requests of 10 values");
    let n = allocations(|| {
        for _ in 0..1000 {
            handle(&write);
        }
    });
    assert_eq!(n, 0, "{n} allocations in 1000 Write requests");
}

#[test]
fn steady_state_publishing_does_not_allocate() {
    let dir = temp_dir("publish");
    let mut items = String::new();
    for i in 0..100 {
        if i > 0 {
            items.push(',');
        }
        items.push_str(&format!(r#"{{ "Name": "V{i}", "NodeId": "ns=2;i={}", "Type": "Double" }}"#, i + 1));
    }
    std::fs::write(
        dir.join("m.json"),
        format!(
            r#"{{ "Name": "M", "Namespace": "urn:m", "Subscriptions": [ {{ "Name": "G", "Items": [{items}] }} ] }}"#
        ),
    )
    .unwrap();
    let store = Store::open(&dir, ServerInfo::default()).unwrap();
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
    let mut now = 0u64;
    let mut seq_to_ack = None;
    let mut run = |rounds: usize, st: &mut SessionSubs| {
        for round in 0..rounds {
            // Half of the values change every millisecond.
            for (i, c) in cells.iter().enumerate() {
                if i % 2 == round % 2 {
                    c.write(&Variant::Double((round * 1000 + i) as f64), status::GOOD, 1, 2);
                }
            }
            now += 1_000_000;
            let mut acks = st.ack_buffer();
            if let Some(seq) = seq_to_ack.take() {
                acks.push(st.acknowledge(1, seq));
            }
            let publish = PublishRequest { request_id: 1, channel_id: 1, handle: 1, deadline: u64::MAX, acks };
            assert!(st.queue(&l, publish).is_ok());
            st.tick(now, &space);
            out.clear();
            let ready = st.write_next(&l, now, 1, 1 << 20, &mut Writer::new(&mut out), true);
            assert!(ready.is_some());
            assert!(out.len() > 50 * 25, "50 notifications expected, {} bytes", out.len());
            // The sequence number follows the type id (4), the response
            // header (28), the subscription id (4), the available
            // sequence numbers and `more`.
            let n = u32::from_le_bytes(out[36..40].try_into().unwrap()) as usize;
            let at = 40 + 4 * n + 1;
            seq_to_ack = Some(u32::from_le_bytes(out[at..at + 4].try_into().unwrap()));
            // Sent: the buffer is kept for Republish, as the connection
            // thread does.
            assert!(st.keep_sent(&mut out, true));
        }
    };
    run(200, &mut st); // warm-up: queues, pools and buffers reach their size
    let n = allocations(|| run(1000, &mut st));
    assert_eq!(n, 0, "{n} allocations in 1000 publish cycles");
}
