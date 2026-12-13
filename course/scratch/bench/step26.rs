//! Benchmark of step 26: what it costs to get a session, from TCP connect to
//! the ActivateSession response, over loopback with fastua's client, against
//! your server (`miniua`) and fastua's: no security, RSA, two ECC curves,
//! and a user name sent as an EccEncryptedSecret. `cargo course scratch bench 26`.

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

use common::{best_of, ns_per_op, report, Row};
use fastua::client::Client;
use fastua::crypto::{Mode, Policy};
use fastua::ecc::{Cipher, Curve, Suite};
use std::net::TcpListener;
use std::path::{Path, PathBuf};

macro_rules! serve {
    ($ua:ident, $users:expr) => {{
        use $ua::server::*;
        let config_dir = Path::new(crate_dir!()).join("config");
        let store = $ua::reload::Store::open(&config_dir, $ua::address_space::ServerInfo::default()).unwrap();
        let pki_dir = std::env::temp_dir().join(format!("course-bench26-{}-{}", stringify!($ua), std::process::id()));
        let _ = std::fs::remove_dir_all(&pki_dir);
        let pki = $ua::pki::Pki::open(&pki_dir, "urn:bench", "localhost", true).unwrap();
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap().to_string();
        let config = ServerConfig::all_endpoints(addr.clone(), format!("opc.tcp://{addr}"));
        let server = Server::new(store, config, pki, $ua::users::Users::load($users).unwrap());
        std::thread::spawn(move || server.serve(listener));
        (addr, pki_dir)
    }};
}

const CLIENT_URI: &str = "urn:fastua:test-client";

fn measure(addr: &str, pki: &Path) -> [f64; 5] {
    let url = format!("opc.tcp://{addr}");
    let rsa = fastua::pki::generate_self_signed(CLIENT_URI, "localhost").unwrap();
    let rsa_server = std::fs::read(pki.join("own/certs/fastua.der")).unwrap();
    let session = |policy: Policy, client: &(Vec<u8>, Vec<u8>), server: &[u8], user: Option<(&str, &str)>| {
        let mut c = if policy == Policy::None {
            Client::connect(addr, &url).unwrap()
        } else {
            let mode = Mode::SignAndEncrypt;
            Client::connect_secure(addr, &url, policy, mode, &client.0, &client.1, server).unwrap()
        };
        c.create_session_as("bench", user).unwrap();
        c.close().unwrap();
    };
    let ms = |ns: f64| ns / 1e6;
    let none = ns_per_op(50, || session(Policy::None, &rsa, &rsa_server, None));
    let basic = ns_per_op(10, || session(Policy::Basic256Sha256, &rsa, &rsa_server, None));
    let ecc = |curve: Curve, name: &str, user: Option<(&str, &str)>, iters| {
        let client = fastua::pki::generate_self_signed_ecc(curve, CLIENT_URI, "localhost").unwrap();
        let server = std::fs::read(pki.join(format!("own/certs/fastua_{name}.der"))).unwrap();
        let policy = Policy::Ecc(Suite { curve, cipher: Cipher::AesGcm });
        ns_per_op(iters, || session(policy, &client, &server, user))
    };
    let p256 = ecc(Curve::NistP256, "nistP256", None, 20);
    let x25519 = ecc(Curve::Curve25519, "curve25519", None, 20);
    let user = ecc(Curve::NistP256, "nistP256", Some(("operator", "s3cret")), 3);
    [ms(none), ms(basic), ms(p256), ms(x25519), ms(user)]
}

fn users_file() -> PathBuf {
    let path = std::env::temp_dir().join(format!("course-bench26-users-{}.json", std::process::id()));
    // A low PBKDF2 cost would flatter the last line: the stored hash is the server's normal one.
    let hash = fastua::users::hash_password("s3cret");
    std::fs::write(&path, format!(r#"{{ "users": [ {{ "name": "operator", "password": "{hash}" }} ] }}"#)).unwrap();
    path
}

fn main() {
    let users = users_file();
    let (fast_addr, fast_pki) = serve!(fastua, &users);
    let (your_addr, your_pki) = serve!(miniua, &users);
    let fastua = measure(&fast_addr, &fast_pki);
    let yours = measure(&your_addr, &your_pki);
    let (yours, fastua) =
        (best_of(yours, measure(&your_addr, &your_pki)), best_of(fastua, measure(&fast_addr, &fast_pki)));
    let what = [
        ("connect + session, no security", "ms"),
        ("the same, Basic256Sha256 SignAndEncrypt", "ms"),
        ("the same, ECC_nistP256_AesGcm", "ms"),
        ("the same, ECC_curve25519_AesGcm", "ms"),
        ("nistP256 with a user name and password", "ms"),
    ];
    let rows: Vec<Row> = what
        .iter()
        .zip(yours.iter().zip(fastua))
        .map(|(&(what, unit), (&yours, fastua))| Row { what, unit, yours, fastua })
        .collect();
    report("Step 26: getting a session", &rows);
    println!("\nThe client's own work (key generation, signatures) is in both columns. The last line includes the");
    println!("server's PBKDF2 password check, slow on purpose: it is what makes a stolen users file hard to crack.");
    let _ = std::fs::remove_file(&users);
}
