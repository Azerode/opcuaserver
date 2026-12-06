//! The timing harness shared by the benchmarks of the course. `cargo course
//! scratch bench` copies it into `examples/common/` of your crate, next to
//! the benchmark of the step.
#![allow(dead_code)]

use std::time::Instant;

#[allow(unused_imports)]
pub use std::hint::black_box;

/// Nanoseconds per call of `f`: the best of 7 rounds of `iters` calls,
/// after a warm-up. The best round is the one the operating system
/// disturbed least; the code itself does the same work in every round.
pub fn ns_per_op(iters: u64, mut f: impl FnMut()) -> f64 {
    for _ in 0..iters.min(10_000) {
        f();
    }
    let mut best = f64::MAX;
    for _ in 0..7 {
        let t = Instant::now();
        for _ in 0..iters {
            f();
        }
        best = best.min(t.elapsed().as_nanos() as f64 / iters as f64);
    }
    best
}

/// One line of a comparison: what is measured, the unit, your number and
/// fastua's.
pub struct Row {
    pub what: &'static str,
    pub unit: &'static str,
    pub yours: f64,
    pub fastua: f64,
}

/// Prints the comparison table of a step. A line where your number is more
/// than 25 % above fastua's is marked: that is where to look.
pub fn report(title: &str, rows: &[Row]) {
    println!("\n{title}\n");
    println!("{:<44} {:>12} {:>12} {:>8}", "", "yours", "fastua", "ratio");
    for r in rows {
        // A target of zero (no allocation, for example) has no ratio: any
        // count above it is marked.
        let (ratio, above) = if r.fastua > 0.0 {
            let ratio = r.yours / r.fastua;
            (format!("{ratio:.2}x"), ratio > 1.25)
        } else {
            ("-".to_string(), r.yours > 0.0)
        };
        let mark = if above { "  <- above the target" } else { "" };
        println!("{:<44} {:>9.1} {:<2} {:>9.1} {:<2} {:>8}{mark}", r.what, r.yours, r.unit, r.fastua, r.unit, ratio);
    }
    println!("\nRelease build, best of 7 rounds. Run it twice: a difference under ~10 % is noise.");
}

/// Keeps, line by line, the smaller of two runs. The benchmarks measure
/// your crate and fastua twice, alternating, so that neither gets the
/// advantage of running second (warm caches, a faster CPU clock).
pub fn best_of<const N: usize>(a: [f64; N], b: [f64; N]) -> [f64; N] {
    std::array::from_fn(|i| a[i].min(b[i]))
}
