//! Benchmark of step 38: how long a supervisor waits after a restart before
//! clients are served again, minus the process start itself: open the PKI,
//! load a configuration of 1 000 historized variables, read back their
//! history (100 values each) from disk, bind the listener. For your crate
//! (`miniua`) and for fastua. `cargo course scratch bench 38`.

mod common;

use common::{best_of, ns_per_op, report, Row};
use std::net::TcpListener;

const VARIABLES: u32 = 1_000;
const VALUES: i64 = 100;

fn config() -> String {
    let items: Vec<String> = (1..=VARIABLES)
        .map(|i| format!(r#"{{"Name":"v{i}","NodeId":"i={i}","Type":"Double","Historizing":true}}"#))
        .collect();
    format!(r#"{{"Name":"B","Namespace":"urn:bench","Subscriptions":[{{"Name":"G","Items":[{}]}}]}}"#, items.join(","))
}

macro_rules! measure {
    ($ua:ident) => {{
        use $ua::address_space::{NodeKind, ValueSource};
        use $ua::types::{status, Variant};
        let dir = std::env::temp_dir().join(format!("course-bench38-{}-{}", stringify!($ua), std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("config")).unwrap();
        std::fs::write(dir.join("config/b.json"), config()).unwrap();
        // A first run: certificates, then history written to disk.
        $ua::pki::Pki::open(&dir.join("pki"), "urn:bench", "localhost", false).unwrap();
        {
            let store = $ua::reload::Store::open(&dir.join("config"), Default::default()).unwrap();
            let space = store.load_full();
            for i in 1..=VARIABLES {
                let n = space.get(&$ua::types::NodeId::Numeric(2, i)).unwrap();
                if let NodeKind::Variable { value: ValueSource::Cell(c), .. } = &n.kind {
                    for t in 1..=VALUES {
                        c.write(&Variant::Double(t as f64), status::GOOD, t, t);
                    }
                }
            }
            let mut p = $ua::persist::Persistence::open(&dir.join("history")).unwrap();
            p.pass(&space);
        }
        // The restart.
        let restart = ns_per_op(10, || {
            let _pki = $ua::pki::Pki::open(&dir.join("pki"), "urn:bench", "localhost", false).unwrap();
            let store = $ua::reload::Store::open(&dir.join("config"), Default::default()).unwrap();
            let mut p = $ua::persist::Persistence::open(&dir.join("history")).unwrap();
            p.pass(&store.load_full());
            let _listener = TcpListener::bind("127.0.0.1:0").unwrap();
        });
        let _ = std::fs::remove_dir_all(&dir);
        [restart / 1e6]
    }};
}

fn main() {
    let (yours, fastua) = (measure!(miniua), measure!(fastua));
    let (yours, fastua) = (best_of(yours, measure!(miniua)), best_of(fastua, measure!(fastua)));
    let rows = vec![Row {
        what: "restart: PKI, config, 100 000 history values",
        unit: "ms",
        yours: yours[0],
        fastua: fastua[0],
    }];
    report("Step 38: back in service after a restart", &rows);
}
