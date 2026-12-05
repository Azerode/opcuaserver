//! Benchmark of step 17: building the address space, finding a node,
//! walking references, for your crate (`miniua`) and for fastua; then the
//! lookups part 1 used, for comparison. `cargo course scratch bench 17`.

mod common;

use common::{best_of, black_box, ns_per_op, report, Row};
use std::alloc::{GlobalAlloc, Layout, System};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Instant;

struct Counting;
static BYTES: AtomicUsize = AtomicUsize::new(0);

unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, l: Layout) -> *mut u8 {
        BYTES.fetch_add(l.size(), Ordering::Relaxed);
        System.alloc(l)
    }
    unsafe fn dealloc(&self, p: *mut u8, l: Layout) {
        BYTES.fetch_sub(l.size(), Ordering::Relaxed);
        System.dealloc(p, l)
    }
}

#[global_allocator]
static A: Counting = Counting;

/// A fixed pseudo-random sequence of indexes (the same for both crates).
fn shuffled(n: usize) -> Vec<usize> {
    let mut x = 0x2545_f491_4f6c_dd1du64;
    (0..4096)
        .map(|_| {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            (x % n as u64) as usize
        })
        .collect()
}

macro_rules! measure {
    ($ua:ident) => {{
        use $ua::address_space::*;
        use $ua::types::*;
        let info = Arc::new(ServerInfo::default());
        let mut best = f64::MAX;
        for _ in 0..10 {
            let mut reg = NamespaceRegistry::new("urn:bench");
            let t = Instant::now();
            black_box(build(&[], &mut reg, None, info.clone(), 0).unwrap());
            best = best.min(t.elapsed().as_nanos() as f64 / 1e6);
        }
        let b0 = BYTES.load(Ordering::Relaxed);
        let space = build(&[], &mut NamespaceRegistry::new("urn:bench"), None, info.clone(), 0).unwrap();
        let bytes = BYTES.load(Ordering::Relaxed) - b0;
        let ids: Vec<NodeId> = shuffled(space.len()).into_iter().map(|i| space.nodes[i].id.clone()).collect();
        let find = ns_per_op(2_000, || {
            for id in &ids {
                black_box(space.find(black_box(id)));
            }
        }) / ids.len() as f64;
        let server = space.find(&NodeId::ns0(ids::SERVER)).unwrap();
        let children = ns_per_op(1_000_000, || {
            let n = space.node(black_box(server));
            let c = n
                .refs
                .iter()
                .filter(|r| r.forward && ref_type_matches(r.type_id, ids::HIERARCHICAL_REFERENCES, true))
                .count();
            black_box(c);
        });
        [best, bytes as f64 / 1024.0 / 1024.0, find, children]
    }};
}

fn main() {
    let (yours, fastua) = (measure!(miniua), measure!(fastua));
    let (yours, fastua) = (best_of(yours, measure!(miniua)), best_of(fastua, measure!(fastua)));
    let what = [
        ("build() of namespace 0", "ms"),
        ("memory of the address space", "MiB"),
        ("find() of a namespace 0 NodeId", "ns"),
        ("hierarchical children of Server", "ns"),
    ];
    let rows: Vec<Row> = what
        .iter()
        .zip(yours.iter().zip(fastua))
        .map(|(&(what, unit), (&yours, fastua))| Row { what, unit, yours, fastua })
        .collect();
    report("Step 17: the indexed address space", &rows);

    // The same lookups through hash maps: FxHash (fastua's sparse
    // namespaces) and SipHash with whole nodes as values (part 1).
    use fastua::types::{FxHashMap, NodeId};
    let space = fastua::address_space::build(
        &[],
        &mut fastua::address_space::NamespaceRegistry::new("urn:bench"),
        None,
        Arc::new(fastua::address_space::ServerInfo::default()),
        0,
    )
    .unwrap();
    let fx: FxHashMap<NodeId, u32> = space.nodes.iter().enumerate().map(|(i, n)| (n.id.clone(), i as u32)).collect();
    let sip: std::collections::HashMap<NodeId, u32> = fx.iter().map(|(k, v)| (k.clone(), *v)).collect();
    let ids: Vec<NodeId> = shuffled(space.len()).into_iter().map(|i| space.nodes[i].id.clone()).collect();
    let fx_ns = ns_per_op(2_000, || {
        for id in &ids {
            black_box(fx.get(black_box(id)));
        }
    }) / ids.len() as f64;
    let sip_ns = ns_per_op(2_000, || {
        for id in &ids {
            black_box(sip.get(black_box(id)));
        }
    }) / ids.len() as f64;
    println!(
        "\nFor comparison, the same NodeIds through FxHashMap {fx_ns:.1} ns, std HashMap (SipHash) {sip_ns:.1} ns."
    );
}
