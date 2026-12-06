//! Benchmark of step 18: parsing a configuration, building and rebuilding
//! the address space with its variables, getting the current snapshot, for
//! your crate (`miniua`) and for fastua; then the snapshot through a lock,
//! for comparison. `cargo course scratch bench 18`.

mod common;

use common::{best_of, black_box, ns_per_op, report, Row};
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, RwLock};
use std::time::Instant;

/// A namespace file of `n` Double variables in groups of 100.
fn config_text(n: usize) -> String {
    let groups: Vec<String> = (0..n / 100)
        .map(|g| {
            let items: Vec<String> = (0..100)
                .map(|i| {
                    let id = g * 100 + i + 1;
                    format!(r#"{{"Name":"V{id}","NodeId":"ns=2;i={id}","Type":"System.Double"}}"#)
                })
                .collect();
            format!(r#"{{"Name":"G{g}","Items":[{}]}}"#, items.join(","))
        })
        .collect();
    format!(r#"{{"Name":"Plant","Namespace":"urn:bench:plant","Subscriptions":[{}]}}"#, groups.join(","))
}

/// Best wall time of `f` in milliseconds over `rounds` runs.
fn best_ms(rounds: usize, mut f: impl FnMut()) -> f64 {
    (0..rounds)
        .map(|_| {
            let t = Instant::now();
            f();
            t.elapsed().as_nanos() as f64 / 1e6
        })
        .fold(f64::MAX, f64::min)
}

macro_rules! measure {
    ($ua:ident, $text:expr, $dir:expr) => {{
        use $ua::address_space::*;
        let text: &str = $text;
        let parse = best_ms(5, || {
            black_box($ua::config::parse_file(Path::new("plant.json"), black_box(text)).unwrap());
        });
        let cfg = [$ua::config::parse_file(Path::new("plant.json"), text).unwrap()];
        let info = Arc::new(ServerInfo::default());
        let mut reg = NamespaceRegistry::new("urn:bench");
        let first = build(&cfg, &mut reg, None, info.clone(), 1).unwrap();
        let fresh = best_ms(5, || {
            black_box(build(&cfg, &mut NamespaceRegistry::new("urn:bench"), None, info.clone(), 1).unwrap());
        });
        let rebuild = best_ms(5, || {
            black_box(build(&cfg, &mut reg, Some(&first), info.clone(), 2).unwrap());
        });
        let store = $ua::reload::Store::open($dir, ServerInfo::default()).unwrap();
        let load = ns_per_op(2_000_000, || {
            black_box(store.load().generation);
        });
        let mut cache = None;
        let cached = ns_per_op(2_000_000, || {
            black_box(store.cached(&mut cache).generation);
        });
        [parse, fresh, rebuild, load, cached]
    }};
}

fn main() {
    let text = config_text(10_000);
    let dir = std::env::temp_dir().join(format!("course-bench18-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("plant.json"), &text).unwrap();

    let (yours, fastua) = (measure!(miniua, &text, &dir), measure!(fastua, &text, &dir));
    let (yours, fastua) =
        (best_of(yours, measure!(miniua, &text, &dir)), best_of(fastua, measure!(fastua, &text, &dir)));
    let what = [
        ("parse a file of 10 000 variables", "ms"),
        ("build() with them, first time", "ms"),
        ("build() again, keeping the cells", "ms"),
        ("Store::load() (arc-swap)", "ns"),
        ("Store::cached() (generation check)", "ns"),
    ];
    let rows: Vec<Row> = what
        .iter()
        .zip(yours.iter().zip(fastua))
        .map(|(&(what, unit), (&yours, fastua))| Row { what, unit, yours, fastua })
        .collect();
    report("Step 18: configuration and snapshots", &rows);

    // The same "give me the current snapshot" through a lock, alone and
    // while three other threads do the same.
    let space = Arc::new(0u64);
    let lock = RwLock::new(space);
    let alone = ns_per_op(2_000_000, || {
        black_box(lock.read().unwrap().clone());
    });
    let store = fastua::reload::Store::open(&dir, fastua::address_space::ServerInfo::default()).unwrap();
    let stop = AtomicBool::new(false);
    let (rw_busy, cached_busy) = std::thread::scope(|s| {
        for _ in 0..3 {
            s.spawn(|| {
                let mut cache = None;
                while !stop.load(Ordering::Relaxed) {
                    black_box(lock.read().unwrap().clone());
                    black_box(store.cached(&mut cache).generation);
                }
            });
        }
        let rw = ns_per_op(500_000, || {
            black_box(lock.read().unwrap().clone());
        });
        let mut cache = None;
        let cached = ns_per_op(500_000, || {
            black_box(store.cached(&mut cache).generation);
        });
        stop.store(true, Ordering::Relaxed);
        (rw, cached)
    });
    println!(
        "\nFor comparison, RwLock<Arc<_>> read + clone: {alone:.1} ns alone, {rw_busy:.1} ns with 3 other threads \
         (Store::cached() with 3 other threads: {cached_busy:.1} ns)."
    );
    let _ = std::fs::remove_dir_all(&dir);
}
