//! Benchmark of step 21: the channel, measured end to end on loopback with
//! fastua's test client against a server of your crate (`miniua`) and one
//! of fastua, both started in this process: a small request, a response of
//! many chunks, pipelined requests, Basic256Sha256 per message and per
//! renewal. `cargo course scratch bench 21`.

mod common;

use common::{best_of, report, Row};
use fastua::client::Client;
use fastua::types::{ids, NodeId};
use std::net::TcpListener;
use std::time::Instant;

fn percentile(v: &mut [f64], p: f64) -> f64 {
    v.sort_by(f64::total_cmp);
    v[((v.len() - 1) as f64 * p) as usize]
}

/// Microseconds per call of `f`, median of `n` calls after a warm-up.
fn median_us(n: usize, mut f: impl FnMut()) -> f64 {
    for _ in 0..n / 10 {
        f();
    }
    let mut t: Vec<f64> = (0..n)
        .map(|_| {
            let s = Instant::now();
            f();
            s.elapsed().as_nanos() as f64 / 1000.0
        })
        .collect();
    percentile(&mut t, 0.5)
}

struct Client2 {
    plain: Client,
    secure: Client,
}

fn clients(addr: &str, server_cert: &[u8]) -> Client2 {
    use fastua::crypto::{Mode, Policy};
    static CERT: std::sync::OnceLock<(Vec<u8>, Vec<u8>)> = std::sync::OnceLock::new();
    let (cert, key) =
        CERT.get_or_init(|| fastua::pki::generate_self_signed("urn:fastua:test-client", "localhost").unwrap());
    let url = format!("opc.tcp://{addr}");
    let mut plain = Client::connect(addr, &url).unwrap();
    plain.create_session("bench").unwrap();
    let mut secure =
        Client::connect_secure(addr, &url, Policy::Basic256Sha256, Mode::SignAndEncrypt, cert, key, server_cert)
            .unwrap();
    secure.create_session("bench-secure").unwrap();
    Client2 { plain, secure }
}

macro_rules! measure {
    ($ua:ident, $name:expr) => {{
        use $ua::server::*;
        let dir = std::env::temp_dir().join(format!("course-bench21-{}-{}", $name, std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let store = $ua::reload::Store::open(&dir, $ua::address_space::ServerInfo::default()).unwrap();
        let pki = $ua::pki::Pki::open(&dir.join("pki"), "urn:bench", "localhost", true).unwrap();
        let cert = pki.cert_der.clone();
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap().to_string();
        let mut config = ServerConfig::all_endpoints(addr.clone(), format!("opc.tcp://{addr}"));
        config.anonymous = Some($ua::users::Access::ReadWrite);
        let server = Server::new(store, config, pki, $ua::users::Users::default());
        std::thread::spawn(move || server.serve(listener));
        let mut c = clients(&addr, &cert);
        let state = [(NodeId::ns0(ids::SERVER_SERVER_STATUS_STATE), 13)];
        let one = median_us(5000, || {
            c.plain.read(&state).unwrap();
        });
        let secure = median_us(5000, || {
            c.secure.read(&state).unwrap();
        });
        let big: Vec<_> = (0..3000).map(|_| (NodeId::ns0(ids::SERVER_SERVER_STATUS), 13)).collect();
        let chunks = median_us(50, || {
            c.plain.read(&big).unwrap();
        });
        let pipelined = median_us(200, || {
            c.plain.read_pipelined(&state, 64).unwrap();
        }) * 1000.0
            / 64.0;
        let renew = median_us(20, || {
            c.secure.open(1).unwrap();
        });
        let _ = std::fs::remove_dir_all(&dir);
        [one, secure, chunks, pipelined, renew]
    }};
}

fn main() {
    let (yours, fastua) = (measure!(miniua, "yours"), measure!(fastua, "fastua"));
    let (yours, fastua) = (best_of(yours, measure!(miniua, "yours2")), best_of(fastua, measure!(fastua, "fastua2")));
    let what = [
        ("Read x1 round trip p50, None", "us"),
        ("Read x1 round trip p50, Basic256Sha256 S&E", "us"),
        ("Read of 3000 ServerStatus (~250 KB, chunks)", "us"),
        ("64 pipelined Reads, per request", "ns"),
        ("renew the token, Basic256Sha256 (RSA)", "us"),
    ];
    let rows: Vec<Row> = what
        .iter()
        .zip(yours.iter().zip(fastua))
        .map(|(&(what, unit), (&yours, fastua))| Row { what, unit, yours, fastua })
        .collect();
    report("Step 21: the channel, end to end on loopback", &rows);
    println!("\nRound trips include the client's own work and two thread wake-ups: compare the two columns, not the absolute values.");
}
