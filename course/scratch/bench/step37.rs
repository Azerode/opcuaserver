//! Benchmark of step 37: what the binary does around the server. A log
//! line written to the log file, and the two parts of start-up that take
//! time: opening the PKI when its certificates exist, and creating them on
//! the first start (an RSA key and three ECC keys). For your crate
//! (`miniua`) and for fastua. `cargo course scratch bench 37`.

mod common;

use common::{best_of, ns_per_op, report, Row};

macro_rules! measure {
    ($ua:ident) => {{
        let dir = std::env::temp_dir().join(format!("course-bench37-{}-{}", stringify!($ua), std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        // Each crate has its own log sink (a static): the first call wins.
        if !$ua::logging::is_file() {
            $ua::logging::to_file(&dir.join("bench.log")).unwrap();
        }
        let mut i = 0u64;
        let line = ns_per_op(200_000, || {
            i += 1;
            $ua::logging::line(format_args!("session 'bench' read {} values", i));
        });
        let pki_dir = dir.join("pki");
        let mut n = 0;
        let create = ns_per_op(10, || {
            n += 1;
            $ua::pki::Pki::open(&pki_dir.join(n.to_string()), "urn:bench", "localhost", false).unwrap();
        });
        let open = ns_per_op(20, || {
            $ua::pki::Pki::open(&pki_dir.join("1"), "urn:bench", "localhost", false).unwrap();
        });
        let _ = std::fs::remove_dir_all(&dir);
        [line, open / 1e6, create / 1e6]
    }};
}

fn main() {
    let (yours, fastua) = (measure!(miniua), measure!(fastua));
    let (yours, fastua) = (best_of(yours, measure!(miniua)), best_of(fastua, measure!(fastua)));
    let what = [
        ("a log line to the log file", "ns"),
        ("start-up: open the PKI (certificates exist)", "ms"),
        ("first start: create the PKI (RSA + 3 ECC)", "ms"),
    ];
    let rows: Vec<Row> = what
        .iter()
        .zip(yours.iter().zip(fastua))
        .map(|(&(what, unit), (&yours, fastua))| Row { what, unit, yours, fastua })
        .collect();
    report("Step 37: around the server", &rows);
}
