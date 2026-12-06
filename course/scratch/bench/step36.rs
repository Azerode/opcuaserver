//! Benchmark of step 36: hot reload. A full reload of a configuration of
//! 10 000 variables (parse, build, swap), the time from a file renamed into
//! the directory to the new snapshot being served (the watcher, its quiet
//! period and the reload), and what a request pays to check that its
//! cached snapshot is current. For your crate (`miniua`) and for fastua.
//! `cargo course scratch bench 36`.

mod common;

use common::{best_of, black_box, ns_per_op, report, Row};
use std::path::Path;
use std::time::{Duration, Instant};

const VARIABLES: u32 = 10_000;

/// A namespace of `n` Double variables, `i=<base>` upwards.
fn config(n: u32, base: u32) -> String {
    let items: Vec<String> =
        (0..n).map(|i| format!(r#"{{"Name":"v{i}","NodeId":"i={}","Type":"Double"}}"#, base + i)).collect();
    format!(r#"{{"Name":"B","Namespace":"urn:bench","Subscriptions":[{{"Name":"G","Items":[{}]}}]}}"#, items.join(","))
}

fn write(dir: &Path, text: &str) {
    let tmp = dir.join(".b.tmp");
    std::fs::write(&tmp, text).unwrap();
    std::fs::rename(tmp, dir.join("b.json")).unwrap();
}

macro_rules! measure {
    ($ua:ident) => {{
        use $ua::reload::Store;
        let dir = std::env::temp_dir().join(format!("course-bench36-{}-{}", stringify!($ua), std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        write(&dir, &config(VARIABLES, 1));
        let store = Store::open(&dir, Default::default()).unwrap();
        // A full reload, by hand.
        let reload = ns_per_op(10, || {
            store.reload().unwrap();
        });
        // A file change, seen by the watcher.
        store.watch().unwrap();
        let mut total = Duration::ZERO;
        let rounds = 5u32;
        for r in 0..rounds {
            let before = store.load().generation;
            let text = config(VARIABLES, 1 + (r + 1) * VARIABLES);
            let start = Instant::now();
            write(&dir, &text);
            while store.load().generation == before {
                std::thread::sleep(Duration::from_micros(200));
            }
            total += start.elapsed();
            std::thread::sleep(Duration::from_millis(300));
        }
        let detect = total.as_nanos() as f64 / rounds as f64;
        // A request's check of its cached snapshot.
        let mut cache = None;
        store.cached(&mut cache);
        let cached = ns_per_op(10_000_000, || {
            black_box(store.cached(black_box(&mut cache)).len());
        });
        let _ = std::fs::remove_dir_all(&dir);
        [reload / 1e6, detect / 1e6, cached]
    }};
}

fn main() {
    let (yours, fastua) = (measure!(miniua), measure!(fastua));
    let (yours, fastua) = (best_of(yours, measure!(miniua)), best_of(fastua, measure!(fastua)));
    let what = [
        ("reload of 10 000 variables (parse, build, swap)", "ms"),
        ("file renamed -> new snapshot served", "ms"),
        ("request: is my cached snapshot current?", "ns"),
    ];
    let rows: Vec<Row> = what
        .iter()
        .zip(yours.iter().zip(fastua))
        .map(|(&(what, unit), (&yours, fastua))| Row { what, unit, yours, fastua })
        .collect();
    report("Step 36: hot reload", &rows);
    println!("\nThe second line includes the watcher's quiet period (50 ms) and, outside Linux, its polling (250 ms).");
}
