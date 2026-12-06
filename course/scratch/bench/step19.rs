//! Benchmark of step 19: what the server object costs per request and per
//! session, for your crate (`miniua`) and for fastua: finding a session,
//! creating and removing one, the coarse clock of the session timeouts,
//! answering GetEndpoints, checking a password. `cargo course scratch bench 19`.

mod common;

use common::{best_of, black_box, ns_per_op, report, Row};
use std::path::{Path, PathBuf};
use std::time::Instant;

fn temp(name: &str) -> PathBuf {
    std::env::temp_dir().join(format!("course-bench19-{name}-{}", std::process::id()))
}

macro_rules! measure {
    ($ua:ident, $dir:expr, $pki:expr, $users:expr) => {{
        use $ua::address_space::ServerInfo;
        use $ua::server::*;
        let dir: &Path = $dir;
        let store = $ua::reload::Store::open(dir, ServerInfo::default()).unwrap();
        let pki = $ua::pki::Pki::open($pki, "urn:bench", "localhost", true).unwrap();
        let config = ServerConfig::all_endpoints("127.0.0.1:0".into(), "opc.tcp://localhost:4840".into());
        let users = $ua::users::Users::load($users).unwrap();
        let server = Server::new(store, config, pki, $ua::users::Users::default());
        let new_session = |name: &str| NewSession {
            name: name.into(),
            channel_id: 1,
            timeout_ms: 60_000.0,
            security: $ua::channel::Security::NONE,
            server_nonce: vec![0; 32],
            client_nonce: vec![0; 32],
            diag: SessionDiag::new(&[], None, None, 0),
        };
        // 50 sessions: look one of them up, as every request does.
        let sessions: Vec<_> = (0..50).map(|i| server.create_session(new_session(&format!("s{i}"))).unwrap()).collect();
        let token = sessions[37].token.clone();
        let find = ns_per_op(1_000_000, || {
            black_box(server.find_session(black_box(&token)));
        });
        let create = ns_per_op(20_000, || {
            let s = server.create_session(new_session("bench")).unwrap();
            server.remove_session(&s.token);
        });
        let uptime = ns_per_op(5_000_000, || {
            black_box(server.uptime_ms());
        });
        let mut buf = Vec::with_capacity(64 * 1024);
        let endpoints = ns_per_op(200_000, || {
            buf.clear();
            server.write_endpoints(&mut $ua::codec::Writer::new(&mut buf), [true; 3]);
            black_box(&buf);
        });
        let t = Instant::now();
        let n = 3;
        for _ in 0..n {
            black_box(users.authenticate("op", b"s3cret"));
        }
        let password = t.elapsed().as_nanos() as f64 / n as f64 / 1e6;
        [find, create, uptime, endpoints, password]
    }};
}

fn main() {
    let dir = temp("config");
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let users_file = temp("users.json");
    let hash = fastua::users::hash_password("s3cret");
    std::fs::write(&users_file, format!(r#"{{"users":[{{"name":"op","password":"{hash}","write":true}}]}}"#)).unwrap();
    let (pki_a, pki_b) = (temp("pki-yours"), temp("pki-fastua"));

    let (yours, fastua) =
        (measure!(miniua, &dir, &pki_a, &users_file), measure!(fastua, &dir, &pki_b, &users_file));
    let (yours, fastua) = (
        best_of(yours, measure!(miniua, &dir, &pki_a, &users_file)),
        best_of(fastua, measure!(fastua, &dir, &pki_b, &users_file)),
    );
    let what = [
        ("find_session among 50", "ns"),
        ("create_session + remove_session", "ns"),
        ("uptime_ms() (coarse clock)", "ns"),
        ("write_endpoints() (GetEndpoints body)", "ns"),
        ("Users::authenticate (PBKDF2)", "ms"),
    ];
    let rows: Vec<Row> = what
        .iter()
        .zip(yours.iter().zip(fastua))
        .map(|(&(what, unit), (&yours, fastua))| Row { what, unit, yours, fastua })
        .collect();
    report("Step 19: the server", &rows);

    let precise = ns_per_op(5_000_000, || {
        black_box(std::time::Instant::now());
    });
    println!("\nFor comparison, Instant::now() (the precise monotonic clock): {precise:.1} ns.");
    for d in [&dir, &pki_a, &pki_b] {
        let _ = std::fs::remove_dir_all(d);
    }
    let _ = std::fs::remove_file(&users_file);
}
