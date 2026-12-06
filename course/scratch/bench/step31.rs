//! Benchmark of step 31: history, in process. A write of a Double variable
//! without and with history (the staging buffer), a historized String
//! write (the store's lock every time), a raw read and a read at given
//! times per value returned, and the persistence pass per value appended
//! to disk. For your crate (`miniua`) and for fastua.
//! `cargo course scratch bench 31`.

mod common;

use common::{best_of, black_box, ns_per_op, report, Row};

const N: i64 = 10_000;

macro_rules! measure {
    ($ua:ident, $dir:expr) => {{
        use $ua::history::RawQuery;
        use $ua::types::{builtin, status, Variant};
        use $ua::value::ValueCell;
        let plain = ValueCell::new(builtin::DOUBLE, 0);
        let mut t = 0i64;
        let write_plain = ns_per_op(1_000_000, || {
            t += 1;
            plain.write(black_box(&Variant::Double(t as f64)), status::GOOD, t, t);
        });
        let hist = ValueCell::new(builtin::DOUBLE, 0);
        hist.set_history(Some(N as usize));
        let write_hist = ns_per_op(1_000_000, || {
            t += 1;
            hist.write(black_box(&Variant::Double(t as f64)), status::GOOD, t, t);
        });
        let text = ValueCell::new(builtin::STRING, 0);
        text.set_history(Some(N as usize));
        let v = Variant::string("running");
        let write_text = ns_per_op(200_000, || {
            t += 1;
            text.write(black_box(&v), status::GOOD, t, t);
        });
        // Reads over the 10 000 values kept.
        let h = hist.history().unwrap();
        let (first, last) = {
            let (_, values, _) = h.window(0, i64::MAX);
            (values[0].source_ts, values[values.len() - 1].source_ts)
        };
        let q = RawQuery { modified: false, start: first, end: last + 1, max: 0, bounds: false };
        let raw = ns_per_op(20, || {
            let mut n = 0u32;
            h.read_raw_with(&q, None, |s, _| n = n.wrapping_add(black_box(s).status)).unwrap();
        }) / N as f64;
        let times: Vec<i64> = (0..N).map(|i| first + i).collect();
        let at = ns_per_op(20, || {
            black_box(h.read_at_time(&times, false));
        }) / N as f64;
        // Persistence: 10 000 values appended per pass.
        let dir: &std::path::Path = $dir;
        let _ = std::fs::remove_dir_all(dir);
        std::fs::create_dir_all(dir.join("config")).unwrap();
        let cfg = r#"{ "Name": "B", "Namespace": "urn:bench", "Subscriptions": [ { "Name": "G", "Items": [
            { "Name": "V", "NodeId": "i=1", "Type": "Double", "Historizing": true, "HistoryCapacity": 100000 } ] } ] }"#;
        std::fs::write(dir.join("config/b.json"), cfg).unwrap();
        let store = $ua::reload::Store::open(&dir.join("config"), Default::default()).unwrap();
        let space = store.load_full();
        let cell = match &space.get(&$ua::types::NodeId::Numeric(2, 1)).unwrap().kind {
            $ua::address_space::NodeKind::Variable { value: $ua::address_space::ValueSource::Cell(c), .. } => c.clone(),
            _ => unreachable!(),
        };
        let mut p = $ua::persist::Persistence::open(&dir.join("history")).unwrap();
        p.pass(&space);
        let mut persist = f64::MAX;
        for _ in 0..5 {
            for _ in 0..N {
                t += 1;
                cell.write(&Variant::Double(t as f64), status::GOOD, t, t);
            }
            let start = std::time::Instant::now();
            p.pass(&space);
            persist = persist.min(start.elapsed().as_nanos() as f64 / N as f64);
        }
        [write_plain, write_hist, write_text, raw, at, persist]
    }};
}

fn main() {
    let dir = std::env::temp_dir().join(format!("course-bench31-{}", std::process::id()));
    let (yours, fastua) = (measure!(miniua, &dir), measure!(fastua, &dir));
    let (yours, fastua) = (best_of(yours, measure!(miniua, &dir)), best_of(fastua, measure!(fastua, &dir)));
    let _ = std::fs::remove_dir_all(&dir);
    let what = [
        ("Write a Double, no history", "ns"),
        ("Write a Double, historized", "ns"),
        ("Write a String, historized", "ns"),
        ("Raw read, per value", "ns"),
        ("Read at time (interpolated), per value", "ns"),
        ("Persistence pass, per value appended", "ns"),
    ];
    let rows: Vec<Row> = what
        .iter()
        .zip(yours.iter().zip(fastua))
        .map(|(&(what, unit), (&yours, fastua))| Row { what, unit, yours, fastua })
        .collect();
    report("Step 31: history, in process", &rows);
}
