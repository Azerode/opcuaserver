//! Benchmark of step 40: what a connection costs the client. One fastua
//! server; your client (`miniua::client`) and fastua's connect to it in
//! turn: TCP + Hello + OpenSecureChannel, then a session, without security,
//! with RSA (Basic256Sha256) and with ECC (nistP256, AES-GCM), and a token
//! renewal. `cargo course scratch bench 40`.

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
    url: String,
    dir: PathBuf,
    /// Client certificates and keys (RSA, ECC nistP256), trusted by the
    /// server; the same for both clients.
    rsa: (Vec<u8>, Vec<u8>),
    ecc: (Vec<u8>, Vec<u8>),
}

fn start() -> Target {
    use fastua::server::{Server, ServerConfig};
    let dir = std::env::temp_dir().join(format!("course-bench40-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("config")).unwrap();
    let demo = Path::new(crate_dir!()).join("config/demo.json");
    std::fs::copy(demo, dir.join("config/demo.json")).unwrap();
    let store = fastua::reload::Store::open(&dir.join("config"), fastua::address_space::ServerInfo::default()).unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap().to_string();
    let url = format!("opc.tcp://{addr}");
    let mut config = ServerConfig::all_endpoints(addr.clone(), url.clone());
    config.anonymous = Some(fastua::users::Access::ReadWrite);
    let pki = fastua::pki::Pki::open(&dir.join("pki"), "urn:bench", "localhost", false).unwrap();
    let server = Server::new(store, config, pki, fastua::users::Users::default());
    std::thread::spawn(move || server.serve(listener));
    let trusted = dir.join("pki/trusted/certs");
    std::fs::create_dir_all(&trusted).unwrap();
    let uri = "urn:fastua:test-client";
    let rsa = fastua::pki::generate_self_signed(uri, "localhost").unwrap();
    let ecc = fastua::pki::generate_self_signed_ecc(fastua::ecc::Curve::NistP256, uri, "localhost").unwrap();
    std::fs::write(trusted.join("rsa.der"), &rsa.0).unwrap();
    std::fs::write(trusted.join("ecc.der"), &ecc.0).unwrap();
    Target { addr, url, dir, rsa, ecc }
}

macro_rules! measure {
    ($ua:ident, $t:expr) => {{
        use $ua::client::Client;
        use $ua::crypto::{Mode, Policy};
        use $ua::ecc::{Cipher, Curve, Suite};
        let t: &Target = $t;
        let (rsa, rsa_key) = (&t.rsa.0, &t.rsa.1);
        let (ecc, ecc_key) = (&t.ecc.0, &t.ecc.1);
        let rsa_server = std::fs::read(t.dir.join("pki/own/certs/fastua.der")).unwrap();
        let ecc_server = std::fs::read(t.dir.join("pki/own/certs/fastua_nistP256.der")).unwrap();
        let ecc_policy = Policy::Ecc(Suite { curve: Curve::NistP256, cipher: Cipher::AesGcm });
        let mode = Mode::SignAndEncrypt;
        let us = |iters: u64, f: &mut dyn FnMut()| ns_per_op(iters, f) / 1000.0;
        let mut results = Vec::new();
        results.push(us(500, &mut || {
            black_box(Client::connect(&t.addr, &t.url).unwrap());
        }));
        results.push(us(500, &mut || {
            let mut c = Client::connect(&t.addr, &t.url).unwrap();
            c.create_session("bench").unwrap();
            c.close().unwrap();
        }));
        results.push(us(20, &mut || {
            let mut c =
                Client::connect_secure(&t.addr, &t.url, Policy::Basic256Sha256, mode, rsa, rsa_key, &rsa_server)
                    .unwrap();
            c.create_session("bench").unwrap();
            c.close().unwrap();
        }));
        results.push(us(200, &mut || {
            let mut c = Client::connect_secure(&t.addr, &t.url, ecc_policy, mode, ecc, ecc_key, &ecc_server).unwrap();
            c.create_session("bench").unwrap();
            c.close().unwrap();
        }));
        let mut c = Client::connect_secure(&t.addr, &t.url, ecc_policy, mode, ecc, ecc_key, &ecc_server).unwrap();
        results.push(us(1000, &mut || c.open(1).unwrap()));
        <[f64; 5]>::try_from(results).unwrap()
    }};
}

fn main() {
    let t = start();
    let (yours, fastua) = (measure!(miniua, &t), measure!(fastua, &t));
    let (yours, fastua) = (best_of(yours, measure!(miniua, &t)), best_of(fastua, measure!(fastua, &t)));
    let what = [
        ("connect: TCP, Hello, OpenSecureChannel (None)", "us"),
        ("connect + session + close (None)", "us"),
        ("same, Basic256Sha256 SignAndEncrypt", "us"),
        ("same, ECC nistP256 AES-GCM SignAndEncrypt", "us"),
        ("token renewal (ECC nistP256)", "us"),
    ];
    let rows: Vec<Row> = what
        .iter()
        .zip(yours.iter().zip(fastua))
        .map(|(&(what, unit), (&yours, fastua))| Row { what, unit, yours, fastua })
        .collect();
    report("Step 40: connecting, your client and fastua's against fastua's server", &rows);
    let _ = std::fs::remove_dir_all(&t.dir);
}
