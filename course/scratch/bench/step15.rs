//! Benchmark of step 15: reading and writing a value cell, alone and with
//! other threads on the same cell, for your crate (`miniua`) and for
//! fastua; then the same reads through an `RwLock`, as in part 1.
//! `cargo course scratch bench 15`.

mod common;

use common::{best_of, black_box, ns_per_op, report, Row};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Instant;

/// Nanoseconds per call of `read` on `readers` threads at once, while
/// `writer` (if any) runs on another thread: the best of 5 rounds, each
/// round counting the slowest reader.
fn concurrent(readers: usize, read: &(dyn Fn() + Sync), writer: Option<&(dyn Fn() + Sync)>) -> f64 {
    (0..5).map(|_| concurrent_once(readers, read, writer)).fold(f64::MAX, f64::min)
}

fn concurrent_once(readers: usize, read: &(dyn Fn() + Sync), writer: Option<&(dyn Fn() + Sync)>) -> f64 {
    const N: u64 = 1_000_000;
    let stop = AtomicBool::new(false);
    std::thread::scope(|s| {
        if let Some(w) = writer {
            let stop = &stop;
            s.spawn(move || {
                // About a million writes per second: a busy variable, far
                // more than any sensor, without saturating the cache line.
                while !stop.load(Ordering::Relaxed) {
                    w();
                    let t = Instant::now();
                    while t.elapsed().as_nanos() < 1000 {
                        std::hint::spin_loop();
                    }
                }
            });
        }
        let handles: Vec<_> = (0..readers)
            .map(|_| {
                s.spawn(|| {
                    let t = Instant::now();
                    for _ in 0..N {
                        read();
                    }
                    t.elapsed().as_nanos() as f64 / N as f64
                })
            })
            .collect();
        let per_op = handles.into_iter().map(|h| h.join().unwrap()).fold(0.0, f64::max);
        stop.store(true, Ordering::Relaxed);
        per_op
    })
}

macro_rules! measure {
    ($ua:ident) => {{
        use $ua::types::*;
        use $ua::value::*;
        let cell = ValueCell::new(builtin::DOUBLE, 0);
        cell.write(&Variant::Double(1.0), 0, 1, 1);
        let mut out = [0u8; ENCODED_MAX];
        let mut i = 0.0;
        let read = || {
            black_box(black_box(&cell).read());
        };
        let write = || {
            black_box(&cell).write(&Variant::Double(2.0), 0, 2, 2);
        };
        [
            ns_per_op(5_000_000, || {
                black_box(black_box(&cell).read());
            }),
            ns_per_op(5_000_000, || {
                black_box(black_box(&cell).encode(true, true, &mut out));
            }),
            ns_per_op(5_000_000, || {
                i += 1.0;
                cell.write(&Variant::Double(i), 0, 3, 3);
            }),
            concurrent(3, &read, None),
            concurrent(2, &read, Some(&write)),
        ]
    }};
}

fn main() {
    let (yours, fastua) = (measure!(miniua), measure!(fastua));
    let (yours, fastua) = (best_of(yours, measure!(miniua)), best_of(fastua, measure!(fastua)));
    let what = [
        ("read(), one thread", "ns"),
        ("encode() into a DataValue, one thread", "ns"),
        ("write(), one thread", "ns"),
        ("read(), 3 threads on the same cell", "ns"),
        ("read(), 2 threads, 1 thread writing 1M/s", "ns"),
    ];
    let rows: Vec<Row> = what
        .iter()
        .zip(yours.iter().zip(fastua))
        .map(|(&(what, unit), (&yours, fastua))| Row { what, unit, yours, fastua })
        .collect();
    report("Step 15: seqlock value cells", &rows);

    // Part 1 kept values in the address space behind an RwLock: a read
    // takes the lock (an atomic write to the lock's counter) and clones.
    use fastua::types::{DataValue, Variant};
    let lock = std::sync::RwLock::new(DataValue::value(Variant::Double(1.0)));
    let one = ns_per_op(5_000_000, || {
        black_box(lock.read().unwrap().clone());
    });
    let read = || {
        black_box(lock.read().unwrap().clone());
    };
    let write = || {
        lock.write().unwrap().value = Some(Variant::Double(2.0));
    };
    let three = concurrent(3, &read, None);
    let with_writer = concurrent(2, &read, Some(&write));
    println!("\nFor comparison, RwLock<DataValue> + clone: one thread {one:.1} ns, 3 threads {three:.1} ns,");
    println!("2 threads while 1 writes 1M/s {with_writer:.1} ns.");
}
