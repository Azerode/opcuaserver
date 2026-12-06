//! Step 40: the client's connection, secure channel and session. Your
//! client (`miniua::client`) talks to fastua's server: an implementation
//! written by someone else, so a misreading of the specification shared by
//! your client and your server cannot hide here.

use miniua::client::{service_result, skip_response_header, Client};
use miniua::codec::Reader;
use miniua::crypto::{Mode, Policy};
use miniua::types::*;
use std::net::TcpListener;
use std::path::{Path, PathBuf};

const MACHINE: &str = r#"{ "Name": "Press", "Namespace": "urn:press",
  "Subscriptions": [ { "Name": "DATA", "Items": [
    { "Name": "Speed", "NodeId": "ns=7;i=1", "Type": "Double" },
    { "Name": "Count", "NodeId": "ns=7;i=2", "Type": "Int32" } ] } ] }"#;

fn temp_dir(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("miniua-step40-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("config")).unwrap();
    std::fs::write(dir.join("config/m.json"), MACHINE).unwrap();
    dir
}

/// Starts fastua's server on every endpoint (the deprecated ECC ones too);
/// anonymous read/write, or only the users of `users` when given.
fn start(dir: &Path, users: Option<&Path>) -> String {
    use fastua::address_space::ServerInfo;
    use fastua::server::{Server, ServerConfig};
    let store = fastua::reload::Store::open(&dir.join("config"), ServerInfo::default()).unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap().to_string();
    let mut config = ServerConfig::all_endpoints(addr.clone(), format!("opc.tcp://{addr}"));
    config.anonymous = if users.is_some() { None } else { Some(fastua::users::Access::ReadWrite) };
    for s in fastua::ecc::Suite::LEGACY {
        config.endpoints.push((fastua::crypto::Policy::Ecc(s), fastua::crypto::Mode::Sign));
        config.endpoints.push((fastua::crypto::Policy::Ecc(s), fastua::crypto::Mode::SignAndEncrypt));
    }
    let pki = fastua::pki::Pki::open(&dir.join("pki"), "urn:test:step40", "localhost", false).unwrap();
    let users = users.map_or_else(fastua::users::Users::default, |p| fastua::users::Users::load(p).unwrap());
    let server = Server::new(store, config, pki, users);
    std::thread::spawn(move || server.serve(listener));
    addr
}

/// A Read of one Value with `call`, decoded by hand: the services of step
/// 41 are not needed for this step.
fn read_raw(c: &mut Client, id: &NodeId) -> Option<Variant> {
    let (ty, body) = c
        .call(ids::READ_REQUEST, |w| {
            w.f64(0.0);
            w.u32(2);
            w.i32(1);
            w.node_id(id);
            w.u32(13);
            w.str(None);
            w.u16(0);
            w.str(None);
        })
        .unwrap();
    assert_eq!(ty, ids::READ_RESPONSE, "0x{:08X}", service_result(body));
    let mut r = Reader::new(body);
    assert_eq!(skip_response_header(&mut r).unwrap(), status::GOOD);
    assert_eq!(r.i32().unwrap(), 1);
    r.data_value().unwrap().value
}

fn write_raw(c: &mut Client, id: &NodeId, v: Variant) -> u32 {
    let (ty, body) = c
        .call(ids::WRITE_REQUEST, |w| {
            w.i32(1);
            w.node_id(id);
            w.u32(13);
            w.str(None);
            w.data_value(&DataValue::value(v));
        })
        .unwrap();
    assert_eq!(ty, ids::WRITE_RESPONSE, "0x{:08X}", service_result(body));
    let mut r = Reader::new(body);
    assert_eq!(skip_response_header(&mut r).unwrap(), status::GOOD);
    assert_eq!(r.i32().unwrap(), 1);
    r.u32().unwrap()
}

const SPEED: NodeId = NodeId::Numeric(2, 1);

#[test]
fn hello_channel_and_session() {
    let dir = temp_dir("none");
    let addr = start(&dir, None);
    let url = format!("opc.tcp://{addr}");
    let mut c = Client::connect(&addr, &url).unwrap();
    // A request before CreateSession: the server answers with a fault.
    let (ty, body) = c
        .call(ids::READ_REQUEST, |w| {
            w.f64(0.0);
            w.u32(2);
            w.i32(0);
        })
        .unwrap();
    assert_eq!(ty, ids::SERVICE_FAULT);
    assert_eq!(service_result(body), status::BAD_SESSION_ID_INVALID);
    c.create_session("step40").unwrap();
    assert_ne!(c.auth_token, NodeId::NULL);
    assert_eq!(write_raw(&mut c, &SPEED, Variant::Double(42.5)), status::GOOD);
    assert_eq!(read_raw(&mut c, &SPEED), Some(Variant::Double(42.5)));
    c.close().unwrap();

    // A second connection sees the value: the session wrote to the server.
    let mut c = Client::connect(&addr, &url).unwrap();
    c.create_session("again").unwrap();
    assert_eq!(read_raw(&mut c, &SPEED), Some(Variant::Double(42.5)));
}

#[test]
fn pipelined_requests_and_renewal() {
    let dir = temp_dir("pipeline");
    let addr = start(&dir, None);
    let mut c = Client::connect(&addr, &format!("opc.tcp://{addr}")).unwrap();
    c.create_session("pipeline").unwrap();
    // Three requests sent before any response is read: the responses come
    // back in order, each with the request handle it answers.
    let first = c.next_handle();
    for _ in 0..3 {
        c.send(ids::READ_REQUEST, |w| {
            w.f64(0.0);
            w.u32(2);
            w.i32(1);
            w.node_id(&SPEED);
            w.u32(13);
            w.str(None);
            w.u16(0);
            w.str(None);
        })
        .unwrap();
    }
    assert_eq!(c.next_handle(), first + 3);
    for i in 0..3 {
        let (ty, body) = c.receive().unwrap();
        assert_eq!(ty, ids::READ_RESPONSE);
        let mut r = Reader::new(body);
        r.i64().unwrap();
        assert_eq!(r.u32().unwrap(), first + i, "request handle");
    }
    // Token renewal on the same channel, then the session still works.
    c.open(1).unwrap();
    assert_eq!(write_raw(&mut c, &SPEED, Variant::Double(1.0)), status::GOOD);
}

/// Every RSA policy and mode, then every ECC suite and mode, with a
/// self-signed client certificate the server trusts.
#[test]
fn every_secure_channel() {
    use miniua::ecc::{Curve, Suite};
    let dir = temp_dir("secure");
    let addr = start(&dir, None);
    let url = format!("opc.tcp://{addr}");
    let trusted = dir.join("pki/trusted/certs");
    std::fs::create_dir_all(&trusted).unwrap();
    let (cert, key) = miniua::pki::generate_self_signed("urn:fastua:test-client", "localhost").unwrap();
    std::fs::write(trusted.join("rsa.der"), &cert).unwrap();
    let server_cert = std::fs::read(dir.join("pki/own/certs/fastua.der")).unwrap();
    let id = NodeId::Numeric(2, 2);
    let mut n = 0;
    for policy in Policy::SECURE {
        for mode in [Mode::Sign, Mode::SignAndEncrypt] {
            let mut c = Client::connect_secure(&addr, &url, policy, mode, &cert, &key, &server_cert)
                .unwrap_or_else(|e| panic!("{policy:?} {mode:?}: {e}"));
            c.create_session("rsa").unwrap_or_else(|e| panic!("{policy:?} {mode:?}: {e}"));
            assert_eq!(write_raw(&mut c, &id, Variant::Int32(n)), status::GOOD, "{policy:?} {mode:?}");
            assert_eq!(read_raw(&mut c, &id), Some(Variant::Int32(n)));
            c.open(1).unwrap_or_else(|e| panic!("renew {policy:?} {mode:?}: {e}"));
            assert_eq!(read_raw(&mut c, &id), Some(Variant::Int32(n)));
            n += 1;
        }
    }
    for curve in [Curve::NistP256, Curve::NistP384, Curve::Curve25519] {
        let (cert, key) = miniua::pki::generate_self_signed_ecc(curve, "urn:fastua:test-client", "localhost").unwrap();
        std::fs::write(trusted.join(format!("ecc-{n}.der")), &cert).unwrap();
        let name = match curve {
            Curve::NistP256 => "nistP256",
            Curve::NistP384 => "nistP384",
            Curve::Curve25519 => "curve25519",
        };
        let server_cert = std::fs::read(dir.join(format!("pki/own/certs/fastua_{name}.der"))).unwrap();
        for suite in Suite::every().filter(|s| s.curve == curve) {
            for mode in [Mode::Sign, Mode::SignAndEncrypt] {
                let policy = Policy::Ecc(suite);
                let mut c = Client::connect_secure(&addr, &url, policy, mode, &cert, &key, &server_cert)
                    .unwrap_or_else(|e| panic!("{suite:?} {mode:?}: {e}"));
                c.create_session("ecc").unwrap_or_else(|e| panic!("{suite:?} {mode:?}: {e}"));
                assert_eq!(write_raw(&mut c, &id, Variant::Int32(n)), status::GOOD, "{suite:?} {mode:?}");
                assert_eq!(read_raw(&mut c, &id), Some(Variant::Int32(n)));
                c.open(1).unwrap_or_else(|e| panic!("renew {suite:?} {mode:?}: {e}"));
                assert_eq!(read_raw(&mut c, &id), Some(Variant::Int32(n)));
                n += 1;
            }
        }
    }
}

#[test]
fn an_untrusted_or_wrong_certificate_is_refused() {
    let dir = temp_dir("refused");
    let addr = start(&dir, None);
    let url = format!("opc.tcp://{addr}");
    let server_cert = std::fs::read(dir.join("pki/own/certs/fastua.der")).unwrap();
    let (cert, key) = miniua::pki::generate_self_signed("urn:fastua:test-client", "localhost").unwrap();
    // Not in the trusted list: the server closes the channel with an error.
    let policy = Policy::Basic256Sha256;
    let err = Client::connect_secure(&addr, &url, policy, Mode::SignAndEncrypt, &cert, &key, &server_cert)
        .err()
        .expect("an untrusted client certificate is refused");
    // ERR message with Bad_CertificateUntrusted.
    assert!(err.to_string().contains("801A0000"), "{err}");
    // A key that does not belong to the certificate: refused too.
    std::fs::create_dir_all(dir.join("pki/trusted/certs")).unwrap();
    std::fs::write(dir.join("pki/trusted/certs/c.der"), &cert).unwrap();
    let (_, other_key) = miniua::pki::generate_self_signed("urn:other", "localhost").unwrap();
    let wrong = Client::connect_secure(&addr, &url, policy, Mode::SignAndEncrypt, &cert, &other_key, &server_cert);
    assert!(wrong.is_err(), "a request signed with another key is refused");
    // The right pair works.
    let mut c = Client::connect_secure(&addr, &url, policy, Mode::SignAndEncrypt, &cert, &key, &server_cert).unwrap();
    c.create_session("trusted").unwrap();
}

#[test]
fn user_names_and_passwords() {
    use miniua::ecc::Suite;
    let dir = temp_dir("users");
    let users = dir.join("users.json");
    let hash = fastua::users::hash_password("s3cret");
    std::fs::write(
        &users,
        format!(r#"{{ "users": [ {{ "name": "operator", "password": "{hash}", "write": true }} ] }}"#),
    )
    .unwrap();
    let addr = start(&dir, Some(&users));
    let url = format!("opc.tcp://{addr}");
    // No anonymous access on this server.
    let mut c = Client::connect(&addr, &url).unwrap();
    assert!(c.create_session("anonymous").is_err());
    // On every ECC suite, the password travels as an EccEncryptedSecret.
    let trusted = dir.join("pki/trusted/certs");
    std::fs::create_dir_all(&trusted).unwrap();
    for (i, suite) in Suite::every().enumerate() {
        let (cert, key) =
            miniua::pki::generate_self_signed_ecc(suite.curve, "urn:fastua:test-client", "localhost").unwrap();
        std::fs::write(trusted.join(format!("client-{i}.der")), &cert).unwrap();
        let name = match suite.curve {
            miniua::ecc::Curve::NistP256 => "nistP256",
            miniua::ecc::Curve::NistP384 => "nistP384",
            miniua::ecc::Curve::Curve25519 => "curve25519",
        };
        let server_cert = std::fs::read(dir.join(format!("pki/own/certs/fastua_{name}.der"))).unwrap();
        let policy = Policy::Ecc(suite);
        let connect = || Client::connect_secure(&addr, &url, policy, Mode::SignAndEncrypt, &cert, &key, &server_cert);
        let mut c = connect().unwrap();
        c.create_session_as("user", Some(("operator", "s3cret"))).unwrap_or_else(|e| panic!("{suite:?}: {e}"));
        assert_eq!(write_raw(&mut c, &SPEED, Variant::Double(i as f64)), status::GOOD);
        assert!(connect().unwrap().create_session_as("user", Some(("operator", "nope"))).is_err(), "{suite:?}");
    }
}
