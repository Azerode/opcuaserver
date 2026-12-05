//! Step 12: users. User name and password identity tokens (in clear inside
//! an encrypted channel, or encrypted with the server certificate), and
//! the rights of each user.

use fastua::client::{service_result, skip_response_header, Client};
use fastua::codec::Reader;
use fastua::crypto::{Mode, Policy, PrivateKey};
use fastua::types::{NodeId, Variant};
use miniua::server::{Access, Config, Server, User};
use std::net::TcpListener;
use std::sync::OnceLock;

struct Certs {
    server: (Vec<u8>, Vec<u8>),
    client: (Vec<u8>, Vec<u8>),
}

fn certs() -> &'static Certs {
    static CERTS: OnceLock<Certs> = OnceLock::new();
    CERTS.get_or_init(|| {
        let make = |uri| fastua::pki::generate_self_signed(uri, "localhost").unwrap();
        Certs { server: make("urn:miniua:server"), client: make("urn:test:client") }
    })
}

fn start(anonymous: Option<Access>) -> String {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap().to_string();
    let mut config = Config::new(&format!("opc.tcp://{addr}"));
    config.certificate = Some(certs().server.clone());
    config.anonymous = anonymous;
    config.users = vec![
        User { name: "alice".into(), password: "wonderland".into(), access: Access::ReadWrite },
        User { name: "bob".into(), password: "builder".into(), access: Access::ReadOnly },
    ];
    let server = Server::new(config);
    std::thread::spawn(move || server.serve(listener));
    addr
}

fn connect(addr: &str, mode: Mode) -> Client {
    let c = certs();
    let url = format!("opc.tcp://{addr}");
    Client::connect_secure(addr, &url, Policy::Basic256Sha256, mode, &c.client.0, &c.client.1, &c.server.0).unwrap()
}

fn setpoint() -> NodeId {
    NodeId::String(1, "Demo.Setpoint".into())
}

const GOOD: u32 = 0;
const BAD_USER_ACCESS_DENIED: u32 = 0x801F_0000;
const RSA_SHA256: &str = "http://www.w3.org/2001/04/xmldsig-more#rsa-sha256";
const RSA_OAEP: &str = "http://www.w3.org/2001/04/xmlenc#rsa-oaep";

#[test]
fn read_write_user() {
    let addr = start(Some(Access::ReadOnly));
    let mut c = connect(&addr, Mode::SignAndEncrypt);
    c.create_session_as("alice", Some(("alice", "wonderland"))).unwrap();
    assert_eq!(c.write(&[(setpoint(), Variant::Double(1.0))]).unwrap(), vec![GOOD]);
    assert_eq!(c.read(&[(setpoint(), 18)]).unwrap()[0].value, Some(Variant::Byte(3)), "UserAccessLevel");
}

#[test]
fn read_only_user() {
    let addr = start(Some(Access::ReadOnly));
    let mut c = connect(&addr, Mode::SignAndEncrypt);
    c.create_session_as("bob", Some(("bob", "builder"))).unwrap();
    assert_eq!(c.write(&[(setpoint(), Variant::Double(1.0))]).unwrap(), vec![BAD_USER_ACCESS_DENIED]);
    let dvs = c.read(&[(setpoint(), 13), (setpoint(), 17), (setpoint(), 18)]).unwrap();
    assert_eq!(dvs[0].value, Some(Variant::Double(20.0)), "reading is allowed");
    assert_eq!(dvs[1].value, Some(Variant::Byte(3)), "AccessLevel: the variable is writable");
    assert_eq!(dvs[2].value, Some(Variant::Byte(1)), "UserAccessLevel: not by this user");
}

#[test]
fn wrong_password_or_user() {
    let addr = start(Some(Access::ReadOnly));
    for (user, password) in [("alice", "nope"), ("mallory", "wonderland"), ("", "")] {
        let mut c = connect(&addr, Mode::SignAndEncrypt);
        let err = c.create_session_as("x", Some((user, password))).unwrap_err();
        assert!(err.to_string().contains("801F0000"), "{user}: {err}");
    }
}

#[test]
fn clear_password_needs_an_encrypted_channel() {
    let addr = start(Some(Access::ReadOnly));
    let mut c = connect(&addr, Mode::Sign);
    let err = c.create_session_as("x", Some(("alice", "wonderland"))).unwrap_err();
    assert!(err.to_string().contains("80210000"), "{err}");
    let mut c = Client::connect(&addr, &format!("opc.tcp://{addr}")).unwrap();
    let err = c.create_session_as("x", Some(("alice", "wonderland"))).unwrap_err();
    assert!(err.to_string().contains("80210000"), "{err}");
}

#[test]
fn anonymous_rights() {
    let addr = start(Some(Access::ReadOnly));
    let mut c = connect(&addr, Mode::Sign);
    c.create_session("anonymous").unwrap();
    assert_eq!(c.write(&[(setpoint(), Variant::Double(1.0))]).unwrap(), vec![BAD_USER_ACCESS_DENIED]);

    let addr = start(None);
    let mut c = connect(&addr, Mode::Sign);
    let err = c.create_session("anonymous").unwrap_err();
    assert!(err.to_string().contains("80210000"), "anonymous refused: {err}");
}

#[test]
fn endpoints_offer_the_user_name_token() {
    let addr = start(None);
    let mut c = Client::connect(&addr, &format!("opc.tcp://{addr}")).unwrap();
    let (_, body) = c
        .call(428, |w| {
            w.str(None);
            w.null_array();
            w.null_array();
        })
        .unwrap();
    let mut r = Reader::new(body);
    skip_response_header(&mut r).unwrap();
    let all = r.array(1, endpoint_tokens).unwrap();
    for tokens in all {
        assert!(!tokens.iter().any(|t| t.1 == 0), "no anonymous token when anonymous is refused");
        let user = tokens.iter().find(|t| t.1 == 1).expect("a UserName token policy");
        assert_eq!(user.2.as_deref(), Some("http://opcfoundation.org/UA/SecurityPolicy#Basic256Sha256"));
    }
}

/// The user token policies of one EndpointDescription: (id, type, security policy).
fn endpoint_tokens(r: &mut Reader) -> fastua::codec::DResult<Vec<(String, u32, Option<String>)>> {
    r.str()?;
    r.str()?;
    r.str()?;
    r.localized_text()?;
    r.u32()?;
    r.str()?;
    r.str()?;
    r.skip_string_array()?;
    r.bytes()?;
    r.u32()?;
    r.str()?;
    let tokens = r.array(4, |r| {
        let id = r.str()?.unwrap_or("").to_string();
        let kind = r.u32()?;
        r.str()?;
        r.str()?;
        Ok((id, kind, r.str()?.map(String::from)))
    })?;
    r.str()?;
    r.u8()?;
    Ok(tokens)
}

/// A password encrypted for the server: RSA-OAEP of length, password,
/// server nonce (Part 4 §7.41.2.2).
fn encrypted_password(password: &str, server_nonce: &[u8]) -> Vec<u8> {
    let mut plain = ((password.len() + server_nonce.len()) as u32).to_le_bytes().to_vec();
    plain.extend_from_slice(password.as_bytes());
    plain.extend_from_slice(server_nonce);
    let info = fastua::pki::inspect(&certs().server.0).unwrap();
    let mut out = Vec::new();
    Policy::Basic256Sha256.asym_encrypt(&info.spki, &plain, &mut out).unwrap();
    out
}

/// CreateSession then ActivateSession by hand, with an encrypted password.
/// `nonce_ok` false encrypts another nonce than the server's.
fn activate_encrypted(mode: Mode, user: &str, password: &str, nonce_ok: bool) -> (u32, u32) {
    let addr = start(None);
    let mut c = connect(&addr, mode);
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
            w.bytes(Some(&[5u8; 32]));
            w.bytes(Some(&cert));
            w.f64(60_000.0);
            w.u32(0);
        })
        .unwrap();
    assert_eq!(ty, 464);
    let mut r = Reader::new(body);
    skip_response_header(&mut r).unwrap();
    r.node_id().unwrap();
    let token = r.node_id().unwrap();
    r.f64().unwrap();
    let nonce = r.bytes().unwrap().unwrap().to_vec();
    c.auth_token = token;
    let key = PrivateKey::from_pkcs8(&certs().client.1).unwrap();
    let signature = Policy::Basic256Sha256.asym_sign(&key.sign, &[&certs().server.0[..], &nonce].concat()).unwrap();
    let secret = encrypted_password(password, if nonce_ok { &nonce } else { &[1u8; 32] });
    let (ty, body) = c
        .call(467, |w| {
            w.string(RSA_SHA256);
            w.bytes(Some(&signature));
            w.empty_array();
            w.empty_array();
            let at = w.begin_extension_object(324);
            w.string("username");
            w.string(user);
            w.bytes(Some(&secret));
            w.string(RSA_OAEP);
            w.end_extension_object(at);
            w.str(None);
            w.bytes(None);
        })
        .unwrap();
    (ty, service_result(body))
}

#[test]
fn encrypted_passwords() {
    assert_eq!(activate_encrypted(Mode::Sign, "alice", "wonderland", true), (470, 0), "encrypted: fine in Sign mode");
    assert_eq!(activate_encrypted(Mode::SignAndEncrypt, "bob", "builder", true), (470, 0));
    assert_eq!(activate_encrypted(Mode::Sign, "alice", "nope", true), (397, BAD_USER_ACCESS_DENIED));
    let (ty, code) = activate_encrypted(Mode::Sign, "alice", "wonderland", false);
    assert_eq!(ty, 397, "the nonce proves the password was encrypted for this session");
    assert_ne!(code, GOOD);
}
