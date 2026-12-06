//! Benchmark of step 16: decoding namespace 0 from the embedded NodeSet,
//! its time and its memory, for your crate (`miniua`) and for fastua.
//! `cargo course scratch bench 16`.

mod common;

use common::{best_of, black_box, report, Row};
use std::alloc::{GlobalAlloc, Layout, System};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Instant;

/// Counts the bytes and the number of allocations.
struct Counting;
static BYTES: AtomicUsize = AtomicUsize::new(0);
static COUNT: AtomicUsize = AtomicUsize::new(0);

unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, l: Layout) -> *mut u8 {
        BYTES.fetch_add(l.size(), Ordering::Relaxed);
        COUNT.fetch_add(1, Ordering::Relaxed);
        System.alloc(l)
    }
    unsafe fn dealloc(&self, p: *mut u8, l: Layout) {
        BYTES.fetch_sub(l.size(), Ordering::Relaxed);
        System.dealloc(p, l)
    }
}

#[global_allocator]
static A: Counting = Counting;

macro_rules! measure {
    ($ua:ident) => {{
        let mut best = f64::MAX;
        for _ in 0..20 {
            let t = Instant::now();
            black_box($ua::ns0::nodes());
            best = best.min(t.elapsed().as_nanos() as f64 / 1e6);
        }
        let (b0, c0) = (BYTES.load(Ordering::Relaxed), COUNT.load(Ordering::Relaxed));
        let nodes = $ua::ns0::nodes();
        let (b1, c1) = (BYTES.load(Ordering::Relaxed), COUNT.load(Ordering::Relaxed));
        let refs: usize = nodes.iter().map(|n| n.refs.len()).sum();
        [
            best,
            (b1 - b0) as f64 / 1024.0,
            (c1 - c0) as f64 / 1000.0,
            nodes.len() as f64,
            refs as f64,
            std::mem::size_of::<$ua::address_space::Node>() as f64,
        ]
    }};
}

fn main() {
    let (yours, fastua) = (measure!(miniua), measure!(fastua));
    let (yours, fastua) = (best_of(yours, measure!(miniua)), best_of(fastua, measure!(fastua)));
    let what = [
        ("decode namespace 0 (best of 20)", "ms"),
        ("memory of the decoded nodes", "KiB"),
        ("allocations (thousands)", "k"),
        ("nodes", ""),
        ("references (both directions)", ""),
        ("size_of::<Node>()", "B"),
    ];
    let rows: Vec<Row> = what
        .iter()
        .zip(yours.iter().zip(fastua))
        .map(|(&(what, unit), (&yours, fastua))| Row { what, unit, yours, fastua })
        .collect();
    report("Step 16: namespace 0 from the compiled NodeSet", &rows);
}
