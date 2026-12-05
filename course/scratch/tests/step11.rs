//! Step 11: SecurityPolicy Basic256Sha256, in Sign and SignAndEncrypt
//! modes: certificates, the asymmetric OpenSecureChannel, the symmetric
//! keys of every message, and the session signatures.

use fastua::client::{service_result, skip_response_header, Client};
use fastua::codec::Reader;
use fastua::crypto::{Mode, Policy};
use fastua::types::{NodeId, Variant};
use miniua::server::{Config, Server};
use std::net::TcpListener;
use std::sync::OnceLock;

struct Certs {
    server: (Vec<u8>, Vec<u8>),
    client: (Vec<u8>, Vec<u8>),
    other: (Vec<u8>, Vec<u8>),
}

/// Certificates and keys (DER, PKCS#8), made once: RSA keys are slow to generate.
fn certs() -> &'static Certs {
    static CERTS: OnceLock<Certs> = OnceLock::new();
    CERTS.get_or_init(|| {
        let make = |uri| fastua::pki::generate_self_signed(uri, "localhost").unwrap();
        Certs { server: make("urn:miniua:server"), client: make("urn:test:client"), other: make("urn:test:other") }
    })
}

fn start() -> String {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap().to_string();
    let mut config = Config::new(&format!("opc.tcp://{addr}"));
    config.certificate = Some(certs().server.clone());
    let server = Server::new(config);
    std::thread::spawn(move || server.serve(listener));
    addr
}

fn connect(addr: &str, mode: Mode) -> std::io::Result<Client> {
    let c = certs();
    let url = format!("opc.tcp://{addr}");
    Client::connect_secure(addr, &url, Policy::Basic256Sha256, mode, &c.client.0, &c.client.1, &c.server.0)
}

fn demo(name: &str) -> NodeId {
    NodeId::String(1, format!("Demo.{name}").into())
}

const BASIC256SHA256: &str = "http://opcfoundation.org/UA/SecurityPolicy#Basic256Sha256";
const RSA_SHA256: &str = "http://www.w3.org/2001/04/xmldsig-more#rsa-sha256";
const BAD_APPLICATION_SIGNATURE_INVALID: u32 = 0x8058_0000;

#[test]
fn read_and_write_in_both_modes() {
    let addr = start();
    for (mode, value) in [(Mode::Sign, 1.5), (Mode::SignAndEncrypt, 2.5)] {
        let mut c = connect(&addr, mode).unwrap();
        c.create_session("secure").unwrap();
        assert_eq!(c.write(&[(demo("Setpoint"), Variant::Double(value))]).unwrap(), vec![0], "{mode:?}");
        assert_eq!(c.read(&[(demo("Setpoint"), 13)]).unwrap()[0].value, Some(Variant::Double(value)));
        // Messages of many sizes: every padding length is used.
        for n in 1..40 {
            let items = vec![(demo("Count"), 13); n];
            assert_eq!(c.read(&items).unwrap().len(), n, "{mode:?} {n}");
        }
        c.open(1).unwrap(); // renew: new nonces, new keys
        assert_eq!(c.read(&[(demo("Setpoint"), 13)]).unwrap()[0].value, Some(Variant::Double(value)));
    }
}

#[test]
fn none_still_works() {
    let addr = start();
    let mut c = Client::connect(&addr, &format!("opc.tcp://{addr}")).unwrap();
    c.create_session("plain").unwrap();
    assert_eq!(c.read(&[(demo("Count"), 13)]).unwrap()[0].value, Some(Variant::Int32(0)));
}

#[test]
fn endpoints_carry_the_certificate() {
    let addr = start();
    let mut c = Client::connect(&addr, &format!("opc.tcp://{addr}")).unwrap();
    let (ty, body) = c
        .call(428, |w| {
            w.str(None);
            w.null_array();
            w.null_array();
        })
        .unwrap();
    assert_eq!(ty, 431);
    let mut r = Reader::new(body);
    skip_response_header(&mut r).unwrap();
    let endpoints = r
        .array(1, |r| {
            r.str()?;
            skip_application(r)?;
            let cert = r.bytes()?.map(<[u8]>::to_vec);
            let mode = r.u32()?;
            let policy = r.str()?.unwrap_or("").to_string();
            r.array(4, |r| {
                r.str()?;
                r.u32()?;
                r.str()?;
                r.str()?;
                r.str().map(|_| ())
            })?;
            r.str()?;
            let level = r.u8()?;
            Ok((policy, mode, cert, level))
        })
        .unwrap();
    let secure: Vec<_> = endpoints.iter().filter(|e| e.0 == BASIC256SHA256).collect();
    let modes: Vec<u32> = secure.iter().map(|e| e.1).collect();
    assert!(modes.contains(&2) && modes.contains(&3), "Sign and SignAndEncrypt: {modes:?}");
    for e in &endpoints {
        assert_eq!(e.2.as_deref(), Some(&certs().server.0[..]), "every endpoint carries the server certificate");
    }
    let none = endpoints.iter().find(|e| e.1 == 1).unwrap();
    assert!(secure.iter().all(|e| e.3 > none.3), "secure endpoints rank higher");
}

fn skip_application(r: &mut Reader) -> fastua::codec::DResult<()> {
    r.str()?;
    r.str()?;
    r.localized_text()?;
    r.u32()?;
    r.str()?;
    r.str()?;
    r.skip_string_array()
}

#[test]
fn wrong_server_certificate_is_refused() {
    let addr = start();
    let c = certs();
    let url = format!("opc.tcp://{addr}");
    // Encrypted for another certificate: the server cannot read it.
    let r =
        Client::connect_secure(&addr, &url, Policy::Basic256Sha256, Mode::Sign, &c.client.0, &c.client.1, &c.other.0);
    assert!(r.is_err());
}

#[test]
fn other_policies_are_rejected() {
    let addr = start();
    let c = certs();
    let url = format!("opc.tcp://{addr}");
    let r = Client::connect_secure(
        &addr,
        &url,
        Policy::Aes128Sha256RsaOaep,
        Mode::Sign,
        &c.client.0,
        &c.client.1,
        &c.server.0,
    );
    let err = r.err().expect("only Basic256Sha256 is offered");
    assert!(err.to_string().contains("80550000"), "{err}");
}

/// CreateSession by hand on a secure channel: (token, server nonce,
/// server certificate, signature algorithm, signature).
fn create_session(c: &mut Client, client_nonce: &[u8]) -> (NodeId, Vec<u8>, Vec<u8>, String, Vec<u8>) {
    let cert = certs().client.0.clone();
    let (ty, body) = c
        .call(461, |w| {
            w.string("urn:test:client");
            w.str(None);
            w.text("test");
            w.u32(1);
            w.str(None);
            w.str(None);
            w.null_array();
            w.str(None);
            w.str(None);
            w.string("s");
            w.bytes(Some(client_nonce));
            w.bytes(Some(&cert));
            w.f64(60_000.0);
            w.u32(0);
        })
        .unwrap();
    assert_eq!(ty, 464, "0x{:08X}", service_result(body));
    let mut r = Reader::new(body);
    skip_response_header(&mut r).unwrap();
    r.node_id().unwrap();
    let token = r.node_id().unwrap();
    r.f64().unwrap();
    let nonce = r.bytes().unwrap().unwrap().to_vec();
    let server_cert = r.bytes().unwrap().unwrap_or(&[]).to_vec();
    r.array(1, |r| {
        r.str()?;
        skip_application(r)?;
        r.bytes()?;
        r.u32()?;
        r.str()?;
        r.array(4, |r| {
            r.str()?;
            r.u32()?;
            r.str()?;
            r.str()?;
            r.str().map(|_| ())
        })?;
        r.str()?;
        r.u8().map(|_| ())
    })
    .unwrap();
    r.array(1, |r| {
        r.bytes()?;
        r.bytes().map(|_| ())
    })
    .unwrap();
    let alg = r.str().unwrap().unwrap_or("").to_string();
    let sig = r.bytes().unwrap().unwrap_or(&[]).to_vec();
    (token, nonce, server_cert, alg, sig)
}

#[test]
fn server_signs_client_certificate_and_nonce() {
    let addr = start();
    let mut c = connect(&addr, Mode::SignAndEncrypt).unwrap();
    let client_nonce = [9u8; 32];
    let (_, nonce, server_cert, alg, sig) = create_session(&mut c, &client_nonce);
    assert!(nonce.len() >= 32);
    assert_eq!(server_cert, certs().server.0);
    assert_eq!(alg, RSA_SHA256);
    let info = fastua::pki::inspect(&server_cert).unwrap();
    let data = [&certs().client.0[..], &client_nonce].concat();
    Policy::Basic256Sha256.asym_verify(&info.rsa_public_key, &data, &sig).expect("valid server signature");
}

#[test]
fn client_signature_is_checked() {
    let addr = start();
    let mut c = connect(&addr, Mode::Sign).unwrap();
    let (token, ..) = create_session(&mut c, &[3u8; 32]);
    c.auth_token = token;
    let (ty, body) = c
        .call(467, |w| {
            w.string(RSA_SHA256);
            w.bytes(Some(&[0u8; 256])); // not a signature
            w.empty_array();
            w.empty_array();
            let at = w.begin_extension_object(321);
            w.string("anonymous");
            w.end_extension_object(at);
            w.str(None);
            w.bytes(None);
        })
        .unwrap();
    assert_eq!((ty, service_result(body)), (397, BAD_APPLICATION_SIGNATURE_INVALID));
}
