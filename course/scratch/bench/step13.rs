//! Benchmark of step 13: the size of the types, the cost of the clocks and
//! of a NodeId lookup, for your crate (`miniua`) and for fastua.
//! `cargo course scratch bench 13`.

mod common;

use common::{best_of, black_box, ns_per_op, report, Row};

/// Runs the same code on the types of a crate (`miniua` or `fastua`).
macro_rules! measure {
    ($ua:ident) => {{
        use std::mem::size_of;
        use $ua::types::*;
        let ids: Vec<NodeId> = (0..5000u32).map(|i| NodeId::Numeric(2, i * 7)).collect();
        let map: FxHashMap<NodeId, u32> = ids.iter().cloned().zip(0..).collect();
        let mut i = 0;
        let lookup = ns_per_op(1_000_000, || {
            i = (i + 1) % ids.len();
            black_box(map.get(black_box(&ids[i])));
        });
        let text = Variant::string("Pump.Speed");
        [
            size_of::<Variant>() as f64,
            size_of::<DataValue>() as f64,
            ns_per_op(1_000_000, || {
                black_box(now_ticks());
            }),
            ns_per_op(1_000_000, || {
                black_box(coarse_now_ticks());
            }),
            lookup,
            ns_per_op(1_000_000, || {
                black_box(black_box(&text).clone());
            }),
        ]
    }};
}

fn main() {
    let (yours, fastua) = (measure!(miniua), measure!(fastua));
    let (yours, fastua) = (best_of(yours, measure!(miniua)), best_of(fastua, measure!(fastua)));
    let what = [
        ("size_of::<Variant>()", "B"),
        ("size_of::<DataValue>()", "B"),
        ("now_ticks()", "ns"),
        ("coarse_now_ticks()", "ns"),
        ("FxHashMap<NodeId, _> lookup, 5000 ids", "ns"),
        ("Variant::String clone (one allocation)", "ns"),
    ];
    let rows: Vec<Row> = what
        .iter()
        .zip(yours.iter().zip(fastua))
        .map(|(&(what, unit), (&yours, fastua))| Row { what, unit, yours, fastua })
        .collect();
    report("Step 13: compact types and clocks", &rows);

    // The two costs the step avoids, for comparison.
    let ids: Vec<fastua::types::NodeId> = (0..5000u32).map(|i| fastua::types::NodeId::Numeric(2, i * 7)).collect();
    let map: std::collections::HashMap<_, u32> = ids.iter().cloned().zip(0..).collect();
    let mut i = 0;
    let sip = ns_per_op(1_000_000, || {
        i = (i + 1) % ids.len();
        black_box(map.get(black_box(&ids[i])));
    });
    let system = ns_per_op(1_000_000, || {
        black_box(std::time::SystemTime::now());
    });
    println!("\nFor comparison: std HashMap (SipHash) lookup {sip:.1} ns, SystemTime::now() {system:.1} ns.");
}
