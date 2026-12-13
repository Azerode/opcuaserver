//! Benchmark of step 41: the services, from the client's side. One fastua
//! server on opc.tcp and HTTPS; your client (`miniua::client`) and fastua's
//! in turn measure the round trip of a Read, a Read of 100 values, a
//! Write, pipelined Reads and a Read over HTTPS. The server's work is the
//! same for both: a difference is the client's encoding, decoding and
//! waiting. `cargo course scratch bench 41`.

/// The directory of the crate under test: yours when `cargo course` runs
/// these tests from outside it (`COURSE_CRATE_DIR`), the reference's in CI.
macro_rules! crate_dir {
    () => {
        match option_env!("COURSE_CRATE_DIR") {
            Some(d) => d,
            None => env!("CARGO_MANIFEST_DIR"),
        }
    };
}

mod common;

use common::{best_of, black_box, ns_per_op, report, Row};
use std::net::TcpListener;
use std::path::{Path, PathBuf};

struct Target {
    addr: String,
    https_addr: String,
    cert: Vec<u8>,
    dir: PathBuf,
}

fn start() -> Target {
    use fastua::server::{Server, ServerConfig};
    let dir = std::env::temp_dir().join(format!("course-bench41-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("config")).unwrap();
    let demo = Path::new(crate_dir!()).join("config/demo.json");
    std::fs::copy(demo, dir.join("config/demo.json")).unwrap();
    let store = fastua::reload::Store::open(&dir.join("config"), fastua::address_space::ServerInfo::default()).unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let https_listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap().to_string();
    let https_addr = https_listener.local_addr().unwrap().to_string();
    let mut config = ServerConfig::all_endpoints(addr.clone(), format!("opc.tcp://{addr}"));
    config.anonymous = Some(fastua::users::Access::ReadWrite);
    config.https_url = Some(format!("opc.https://{https_addr}"));
    let pki = fastua::pki::Pki::open(&dir.join("pki"), "urn:bench", "localhost", false).unwrap();
    let cert = pki.certificate_for(fastua::crypto::Policy::None).to_vec();
    let key = std::fs::read(dir.join("pki/own/private/fastua.pk8")).unwrap();
    let tls = fastua::https::tls_config(&cert, &key, fastua::https::ClientAuth::Optional).unwrap();
    let server = Server::new(store, config, pki, fastua::users::Users::default());
    let s = server.clone();
    std::thread::spawn(move || fastua::https::serve(s, https_listener, tls));
    std::thread::spawn(move || server.serve(listener));
    Target { addr, https_addr, cert, dir }
}

macro_rules! measure {
    ($ua:ident, $t:expr) => {{
        use $ua::client::Client;
        use $ua::types::{NodeId, Variant};
        let t: &Target = $t;
        let us = |iters: u64, f: &mut dyn FnMut()| ns_per_op(iters, f) / 1000.0;
        let speed = NodeId::Numeric(2, 1);
        let mut c = Client::connect(&t.addr, &format!("opc.tcp://{}", t.addr)).unwrap();
        c.create_session("bench").unwrap();
        let hundred: Vec<_> = (0..100).map(|_| (speed.clone(), 13)).collect();
        let mut results = Vec::new();
        results.push(us(20_000, &mut || {
            black_box(c.read(&[(speed.clone(), 13)]).unwrap());
        }));
        results.push(us(5_000, &mut || {
            black_box(c.read(&hundred).unwrap());
        }));
        results.push(us(20_000, &mut || {
            black_box(c.write(&[(speed.clone(), Variant::Double(1.5))]).unwrap());
        }));
        results.push(
            us(1_000, &mut || {
                black_box(c.read_pipelined(&[(speed.clone(), 13)], 20).unwrap());
            }) / 20.0,
        );
        let mut h = Client::connect_https(&t.https_addr, "localhost", &t.cert).unwrap();
        h.create_session("bench").unwrap();
        results.push(us(5_000, &mut || {
            black_box(h.read(&[(speed.clone(), 13)]).unwrap());
        }));
        <[f64; 5]>::try_from(results).unwrap()
    }};
}

fn main() {
    let t = start();
    let (yours, fastua) = (measure!(miniua, &t), measure!(fastua, &t));
    let (yours, fastua) = (best_of(yours, measure!(miniua, &t)), best_of(fastua, measure!(fastua, &t)));
    let what = [
        ("Read x1, round trip (opc.tcp, None)", "us"),
        ("Read x100 Values, round trip", "us"),
        ("Write x1, round trip", "us"),
        ("20 pipelined Reads, per Read", "us"),
        ("Read x1, round trip over HTTPS", "us"),
    ];
    let rows: Vec<Row> = what
        .iter()
        .zip(yours.iter().zip(fastua))
        .map(|(&(what, unit), (&yours, fastua))| Row { what, unit, yours, fastua })
        .collect();
    report("Step 41: the services, your client and fastua's against fastua's server", &rows);
    let _ = std::fs::remove_dir_all(&t.dir);
}
