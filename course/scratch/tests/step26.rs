//! Step 26: the session services over every security policy: CreateSession
//! and ActivateSession with their signatures (RSA, channel-bound ECC),
//! anonymous, user name (clear, RSA-encrypted, EccEncryptedSecret) and
//! X.509 user tokens, sessions moving between channels, CloseSession.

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

use fastua::client::{service_result, skip_response_header, Client};
use fastua::codec::Reader;
use fastua::crypto::{Mode, Policy, PrivateKey};
use fastua::types::{ids, status, NodeId, Variant};
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

const CLIENT_URI: &str = "urn:fastua:test-client";

fn temp(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("miniua-step26-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

/// Starts a server with every endpoint (the deprecated ECC ones too),
/// anonymous read-only, user `operator` / `s3cret` and X.509 users with
/// write access. Returns its address and PKI directory.
fn start(name: &str) -> (String, PathBuf) {
    use miniua::server::{Server, ServerConfig};
    let dir = temp(name);
    let users = dir.join("users.json");
    let hash = miniua::users::hash_password("s3cret");
    let text = format!(r#"{{ "users": [ {{ "name": "operator", "password": "{hash}", "write": true }} ] }}"#);
    std::fs::write(&users, text).unwrap();
    let config_dir = Path::new(crate_dir!()).join("config");
    let info = miniua::address_space::ServerInfo { application_uri: "urn:test:step26".into(), ..Default::default() };
    let store = miniua::reload::Store::open(&config_dir, info).unwrap();
    let pki = miniua::pki::Pki::open(&dir.join("pki"), "urn:test:step26", "localhost", true).unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap().to_string();
    let mut config = ServerConfig::all_endpoints(addr.clone(), format!("opc.tcp://{addr}"));
    for s in miniua::ecc::Suite::LEGACY {
        config.endpoints.push((miniua::crypto::Policy::Ecc(s), miniua::crypto::Mode::Sign));
        config.endpoints.push((miniua::crypto::Policy::Ecc(s), miniua::crypto::Mode::SignAndEncrypt));
    }
    config.anonymous = Some(miniua::users::Access::ReadOnly);
    config.x509_users = miniua::users::Access::ReadWrite;
    let server = Server::new(store, config, pki, miniua::users::Users::load(&users).unwrap());
    std::thread::spawn(move || server.serve(listener));
    (addr, dir.join("pki"))
}

fn rsa_client() -> &'static (Vec<u8>, Vec<u8>) {
    static C: OnceLock<(Vec<u8>, Vec<u8>)> = OnceLock::new();
    C.get_or_init(|| fastua::pki::generate_self_signed(CLIENT_URI, "localhost").unwrap())
}

fn ecc_client(curve: fastua::ecc::Curve) -> (Vec<u8>, Vec<u8>) {
    fastua::pki::generate_self_signed_ecc(curve, CLIENT_URI, "localhost").unwrap()
}

fn server_cert(pki: &Path, policy: Policy) -> Vec<u8> {
    let name = match policy.ecc().map(|s| s.curve) {
        None => "fastua".to_string(),
        Some(fastua::ecc::Curve::NistP256) => "fastua_nistP256".to_string(),
        Some(fastua::ecc::Curve::NistP384) => "fastua_nistP384".to_string(),
        Some(fastua::ecc::Curve::Curve25519) => "fastua_curve25519".to_string(),
    };
    std::fs::read(pki.join(format!("own/certs/{name}.der"))).unwrap()
}

fn connect(addr: &str, pki: &Path, policy: Policy, mode: Mode, client: &(Vec<u8>, Vec<u8>)) -> Client {
    let url = format!("opc.tcp://{addr}");
    if policy == Policy::None {
        return Client::connect(addr, &url).unwrap();
    }
    Client::connect_secure(addr, &url, policy, mode, &client.0, &client.1, &server_cert(pki, policy))
        .unwrap_or_else(|e| panic!("{policy:?} {mode:?}: {e}"))
}

const SPEED: NodeId = NodeId::Numeric(2, 1);

fn count() -> NodeId {
    NodeId::String(2, "Demo.Count".into())
}

fn every_endpoint() -> Vec<(Policy, Mode)> {
    let mut all = vec![(Policy::None, Mode::None)];
    let ecc = fastua::ecc::Suite::every().map(Policy::Ecc);
    for p in Policy::SECURE.into_iter().chain(ecc) {
        all.push((p, Mode::Sign));
        all.push((p, Mode::SignAndEncrypt));
    }
    all
}

#[test]
fn sessions_on_every_policy() {
    let (addr, pki) = start("every");
    for (policy, mode) in every_endpoint() {
        let client = match policy.ecc() {
            Some(s) => ecc_client(s.curve),
            None => rsa_client().clone(),
        };
        let what = format!("{policy:?} {mode:?}");
        // Anonymous: read-only.
        let mut c = connect(&addr, &pki, policy, mode, &client);
        c.create_session("anonymous").unwrap_or_else(|e| panic!("{what}: {e}"));
        assert_eq!(c.read(&[(SPEED, 13)]).unwrap()[0].value, Some(Variant::Double(0.0)), "{what}");
        assert_eq!(c.write(&[(count(), Variant::Int32(1))]).unwrap(), [status::BAD_USER_ACCESS_DENIED], "{what}");
        c.close().unwrap();

        // A user name. The client sends the password in clear on RSA
        // channels (allowed in SignAndEncrypt only) and as an
        // EccEncryptedSecret on ECC channels.
        let mut c = connect(&addr, &pki, policy, mode, &client);
        let login = c.create_session_as("user", Some(("operator", "s3cret")));
        if policy.is_ecc() || mode == Mode::SignAndEncrypt {
            login.unwrap_or_else(|e| panic!("{what}: {e}"));
            assert_eq!(c.write(&[(count(), Variant::Int32(2))]).unwrap(), [status::GOOD], "{what}");
            let mut c = connect(&addr, &pki, policy, mode, &client);
            let wrong = c.create_session_as("user", Some(("operator", "nope"))).unwrap_err();
            assert!(wrong.to_string().contains("801F0000"), "{what}: {wrong}"); // Bad_UserAccessDenied
        } else {
            let refused = login.unwrap_err();
            assert!(refused.to_string().contains("80200000"), "{what}: {refused}");
            // Bad_IdentityTokenInvalid
        }
    }
}

/// What a test needs from a CreateSessionResponse.
struct Created {
    token: NodeId,
    timeout: f64,
    nonce: Vec<u8>,
    server_cert: Vec<u8>,
    signature: Vec<u8>,
}

/// CreateSession written by hand: `sig_len` is the server signature's
/// length (0 when none is expected).
fn create(
    c: &mut Client,
    app_uri: &str,
    nonce: &[u8],
    cert: Option<&[u8]>,
    timeout: f64,
    sig_len: usize,
) -> Result<Created, u32> {
    let (ty, body) = c
        .call(ids::CREATE_SESSION_REQUEST, |w| {
            w.string(app_uri);
            w.str(None);
            w.text("step 26");
            w.i32(1); // Client
            w.str(None);
            w.str(None);
            w.null_array();
            w.str(None);
            w.str(None);
            w.string("by hand");
            w.bytes(Some(nonce));
            w.bytes(cert);
            w.f64(timeout);
            w.u32(0);
        })
        .unwrap();
    if ty != ids::CREATE_SESSION_RESPONSE {
        return Err(service_result(body));
    }
    let mut r = Reader::new(body);
    skip_response_header(&mut r).unwrap();
    r.node_id().unwrap();
    let token = r.node_id().unwrap();
    let timeout = r.f64().unwrap();
    let nonce = r.bytes().unwrap().unwrap().to_vec();
    let server_cert = r.bytes().unwrap().unwrap_or(&[]).to_vec();
    // The tail: SignatureData (algorithm, signature), then maxRequestMessageSize.
    let n = body.len();
    let signature = body[n - 4 - sig_len..n - 4].to_vec();
    let len = i32::from_le_bytes(body[n - 8 - sig_len..n - 4 - sig_len].try_into().unwrap());
    assert_eq!(len, if sig_len == 0 { -1 } else { sig_len as i32 }, "signature length");
    Ok(Created { token, timeout, nonce, server_cert, signature })
}

enum Token<'a> {
    Anonymous,
    User { name: &'a str, secret: Vec<u8>, algorithm: Option<&'a str> },
    X509 { cert: &'a [u8] },
}

type Signature<'a> = Option<(&'a str, Vec<u8>)>;

/// ActivateSession written by hand; the new server nonce, or the status.
fn activate(c: &mut Client, client_sig: Signature, token: Token, user_sig: Signature) -> Result<Vec<u8>, u32> {
    let (ty, body) = c
        .call(ids::ACTIVATE_SESSION_REQUEST, |w| {
            let signature = |w: &mut fastua::codec::Writer, s: &Signature| match s {
                Some((alg, sig)) => {
                    w.string(alg);
                    w.bytes(Some(sig));
                }
                None => {
                    w.str(None);
                    w.bytes(None);
                }
            };
            signature(w, &client_sig);
            w.empty_array();
            w.empty_array();
            match &token {
                Token::Anonymous => {
                    let at = w.begin_extension_object(ids::ANONYMOUS_IDENTITY_TOKEN_ENCODING);
                    w.string("anonymous");
                    w.end_extension_object(at);
                }
                Token::User { name, secret, algorithm } => {
                    let at = w.begin_extension_object(ids::USERNAME_IDENTITY_TOKEN_ENCODING);
                    w.string("username");
                    w.string(name);
                    w.bytes(Some(secret));
                    w.str(*algorithm);
                    w.end_extension_object(at);
                }
                Token::X509 { cert } => {
                    let at = w.begin_extension_object(ids::X509_IDENTITY_TOKEN_ENCODING);
                    w.string("certificate");
                    w.bytes(Some(cert));
                    w.end_extension_object(at);
                }
            }
            signature(w, &user_sig);
        })
        .unwrap();
    if ty != ids::ACTIVATE_SESSION_RESPONSE {
        return Err(service_result(body));
    }
    let mut r = Reader::new(body);
    skip_response_header(&mut r).unwrap();
    Ok(r.bytes().unwrap().unwrap().to_vec())
}

fn rsa_key(pkcs8: &[u8]) -> PrivateKey {
    PrivateKey::from_pkcs8(pkcs8).unwrap()
}

/// The client's proof of possession: its signature over the server
/// certificate followed by the server nonce.
fn client_signature(policy: Policy, key: &[u8], server_cert: &[u8], nonce: &[u8]) -> Signature<'static> {
    let sig = policy.asym_sign(&rsa_key(key).sign, &[server_cert, nonce].concat()).unwrap();
    Some((policy.asym_signature_uri(), sig))
}

/// `len | password | server nonce`, RSA-OAEP encrypted for the server.
fn encrypted_password(policy: Policy, server_cert: &[u8], password: &[u8], nonce: &[u8], pad: usize) -> Vec<u8> {
    let mut plain = ((password.len() + nonce.len()) as u32).to_le_bytes().to_vec();
    plain.extend_from_slice(password);
    plain.extend_from_slice(nonce);
    plain.extend(std::iter::repeat_n(0xAA, pad));
    let spki = fastua::pki::inspect(server_cert).unwrap().spki;
    let mut out = Vec::new();
    policy.asym_encrypt(&spki, &plain, &mut out).unwrap();
    out
}

#[test]
fn create_session_checks_and_signatures() {
    let (addr, pki) = start("create");
    let client = rsa_client();
    let policy = Policy::Basic256Sha256;
    let mut c = connect(&addr, &pki, policy, Mode::SignAndEncrypt, client);
    let nonce = [7u8; 32];
    let cert = Some(client.0.as_slice());

    // The session certificate and ApplicationUri must be the channel's, the nonce 32 bytes or more.
    let (other, _) = fastua::pki::generate_self_signed(CLIENT_URI, "elsewhere").unwrap();
    let err = |r: Result<Created, u32>| r.err().unwrap();
    assert_eq!(err(create(&mut c, CLIENT_URI, &nonce, Some(&other), 0.0, 256)), status::BAD_SECURITY_CHECKS_FAILED);
    assert_eq!(err(create(&mut c, CLIENT_URI, &nonce, None, 0.0, 256)), status::BAD_SECURITY_CHECKS_FAILED);
    assert_eq!(err(create(&mut c, "urn:someone:else", &nonce, cert, 0.0, 256)), status::BAD_CERTIFICATE_URI_INVALID);
    assert_eq!(err(create(&mut c, CLIENT_URI, &nonce[..16], cert, 0.0, 256)), status::BAD_NONCE_INVALID);

    // The server signs the client certificate and nonce with its own key.
    let s = create(&mut c, CLIENT_URI, &nonce, cert, 0.0, 256).unwrap();
    assert_eq!(s.server_cert, server_cert(&pki, policy));
    assert_eq!(s.nonce.len(), 32);
    assert_eq!(s.timeout, 60_000.0, "no timeout requested: one minute");
    let server = fastua::pki::inspect(&s.server_cert).unwrap();
    policy.asym_verify(&server.rsa_public_key, &[&client.0[..], &nonce].concat(), &s.signature).unwrap();
    let long = create(&mut c, CLIENT_URI, &nonce, cert, 1e12, 256).unwrap();
    assert_eq!(long.timeout, miniua::server::Limits::default().max_session_timeout_ms);
    let short = create(&mut c, CLIENT_URI, &nonce, cert, 1.0, 256).unwrap();
    assert_eq!(short.timeout, miniua::server::Limits::default().min_session_timeout_ms);

    // Not activated yet: no Read.
    c.auth_token = s.token.clone();
    let (ty, body) = c
        .call(ids::READ_REQUEST, |w| {
            w.f64(0.0);
            w.u32(0);
            w.i32(1);
            w.node_id(&SPEED);
            w.u32(13);
            w.str(None);
            w.u16(0);
            w.str(None);
        })
        .unwrap();
    assert_eq!((ty, service_result(body)), (ids::SERVICE_FAULT, status::BAD_SESSION_NOT_ACTIVATED));

    // ActivateSession: the client signature over the server certificate and nonce.
    let bad = Some((policy.asym_signature_uri(), vec![0u8; 256]));
    assert_eq!(activate(&mut c, bad, Token::Anonymous, None), Err(status::BAD_APPLICATION_SIGNATURE_INVALID));
    let wrong_alg = client_signature(policy, &client.1, &s.server_cert, &s.nonce).map(|(_, sig)| ("urn:x", sig));
    assert_eq!(activate(&mut c, wrong_alg, Token::Anonymous, None), Err(status::BAD_APPLICATION_SIGNATURE_INVALID));
    let good = client_signature(policy, &client.1, &s.server_cert, &s.nonce);
    let next = activate(&mut c, good.clone(), Token::Anonymous, None).unwrap();
    assert_ne!(next, s.nonce, "each ActivateSession issues a new nonce");
    assert_eq!(c.read(&[(SPEED, 13)]).unwrap()[0].value, Some(Variant::Double(0.0)));
    // The old signature does not activate again: it signed the old nonce.
    assert_eq!(activate(&mut c, good, Token::Anonymous, None), Err(status::BAD_APPLICATION_SIGNATURE_INVALID));
    activate(&mut c, client_signature(policy, &client.1, &s.server_cert, &next), Token::Anonymous, None).unwrap();
}

#[test]
fn rsa_encrypted_passwords() {
    let (addr, pki) = start("password");
    let client = rsa_client();
    let rsa = server_cert(&pki, Policy::Basic256Sha256);
    for (policy, mode) in [
        (Policy::None, Mode::None),
        (Policy::Basic256Sha256, Mode::Sign),
        (Policy::Aes128Sha256RsaOaep, Mode::Sign),
        (Policy::Aes256Sha256RsaPss, Mode::SignAndEncrypt),
    ] {
        let what = format!("{policy:?} {mode:?}");
        // On an unsecured channel the token policy is Basic256Sha256's.
        let token_policy = if policy == Policy::None { Policy::Basic256Sha256 } else { policy };
        let login = |password: &[u8], algorithm: Option<&str>, tamper: bool, pad: usize| {
            let mut c = connect(&addr, &pki, policy, mode, client);
            let secure = policy != Policy::None;
            let cert = secure.then_some(client.0.as_slice());
            let s = create(&mut c, CLIENT_URI, &[9u8; 32], cert, 0.0, if secure { 256 } else { 0 }).unwrap();
            c.auth_token = s.token.clone();
            let mut nonce = s.nonce.clone();
            if tamper {
                nonce[0] ^= 1;
            }
            let secret = encrypted_password(token_policy, &rsa, password, &nonce, pad);
            let sig = if secure { client_signature(policy, &client.1, &s.server_cert, &s.nonce) } else { None };
            let token = Token::User { name: "operator", secret, algorithm };
            activate(&mut c, sig, token, None).map(|_| c)
        };
        let alg = Some(token_policy.asym_encryption_uri());
        let mut c = login(b"s3cret", alg, false, 0).unwrap_or_else(|e| panic!("{what}: {e:08X}"));
        assert_eq!(c.write(&[(count(), Variant::Int32(3))]).unwrap(), [status::GOOD], "{what}");
        assert!(login(b"s3cret", alg, false, 31).is_ok(), "{what}: padding after the nonce is ignored");
        assert_eq!(login(b"nope", alg, false, 0).err(), Some(status::BAD_USER_ACCESS_DENIED), "{what}");
        assert_eq!(login(b"s3cret", alg, true, 0).err(), Some(status::BAD_IDENTITY_TOKEN_INVALID), "{what}: nonce");
        let other = Some("http://www.w3.org/2001/04/xmlenc#rsa-1_5");
        assert_eq!(login(b"s3cret", other, false, 0).err(), Some(status::BAD_IDENTITY_TOKEN_INVALID), "{what}");
    }
}

#[test]
fn x509_user_tokens() {
    let (addr, pki) = start("x509");
    let client = rsa_client();
    let policy = Policy::Basic256Sha256;
    let (user, user_key) = fastua::pki::generate_self_signed("urn:test:operator", "operator").unwrap();
    let login = |user_sig: &dyn Fn(&Created) -> Signature<'static>| {
        let mut c = connect(&addr, &pki, policy, Mode::SignAndEncrypt, client);
        let s = create(&mut c, CLIENT_URI, &[3u8; 32], Some(&client.0), 0.0, 256).unwrap();
        c.auth_token = s.token.clone();
        let sig = client_signature(policy, &client.1, &s.server_cert, &s.nonce);
        activate(&mut c, sig, Token::X509 { cert: &user }, user_sig(&s)).map(|_| c)
    };
    let proof = |s: &Created| client_signature(policy, &user_key, &s.server_cert, &s.nonce);

    // Unknown user certificate: rejected, and copied to users/rejected.
    assert_eq!(login(&proof).err(), Some(status::BAD_IDENTITY_TOKEN_REJECTED));
    assert!(pki.join("users/rejected/certs").read_dir().unwrap().next().is_some());
    std::thread::sleep(std::time::Duration::from_millis(20));
    std::fs::write(pki.join("users/trusted/certs/operator.der"), &user).unwrap();

    // Trusted: the token signature proves the user holds the key.
    let mut c = login(&proof).unwrap();
    assert_eq!(c.write(&[(count(), Variant::Int32(4))]).unwrap(), [status::GOOD], "X.509 users may write");
    let with_client_key = |s: &Created| client_signature(policy, &client.1, &s.server_cert, &s.nonce);
    assert_eq!(login(&with_client_key).err(), Some(status::BAD_USER_SIGNATURE_INVALID));
    assert_eq!(login(&|_| None).err(), Some(status::BAD_USER_SIGNATURE_INVALID));
    let other_alg = |s: &Created| proof(s).map(|(_, sig)| ("urn:x", sig));
    assert_eq!(login(&other_alg).err(), Some(status::BAD_USER_SIGNATURE_INVALID));
}

#[test]
fn sessions_move_between_channels_and_close() {
    let (addr, pki) = start("move");
    let client = rsa_client();
    let policy = Policy::Aes128Sha256RsaOaep;
    let mut a = connect(&addr, &pki, policy, Mode::SignAndEncrypt, client);
    let s = create(&mut a, CLIENT_URI, &[5u8; 32], Some(&client.0), 0.0, 256).unwrap();
    a.auth_token = s.token.clone();
    let nonce = activate(&mut a, client_signature(policy, &client.1, &s.server_cert, &s.nonce), Token::Anonymous, None)
        .unwrap();
    assert!(a.read(&[(SPEED, 13)]).is_ok());

    // Another channel with other security cannot take the session.
    let mut other = connect(&addr, &pki, policy, Mode::Sign, client);
    other.auth_token = s.token.clone();
    let sig = client_signature(policy, &client.1, &s.server_cert, &nonce);
    assert_eq!(activate(&mut other, sig, Token::Anonymous, None), Err(status::BAD_SECURITY_CHECKS_FAILED));

    // The same security and certificate: the session moves (after a reconnection, say).
    let mut b = connect(&addr, &pki, policy, Mode::SignAndEncrypt, client);
    b.auth_token = s.token.clone();
    let sig = client_signature(policy, &client.1, &s.server_cert, &nonce);
    activate(&mut b, sig, Token::Anonymous, None).unwrap();
    assert_eq!(b.read(&[(SPEED, 13)]).unwrap()[0].value, Some(Variant::Double(0.0)));
    let (ty, body) = a
        .call(ids::READ_REQUEST, |w| {
            w.f64(0.0);
            w.u32(0);
            w.i32(1);
            w.node_id(&SPEED);
            w.u32(13);
            w.str(None);
            w.u16(0);
            w.str(None);
        })
        .unwrap();
    assert_eq!((ty, service_result(body)), (ids::SERVICE_FAULT, status::BAD_SECURE_CHANNEL_ID_INVALID));

    // CloseSession: only from the session's channel; afterwards the token is unknown.
    let close = |c: &mut Client| {
        let (ty, body) = c.call(ids::CLOSE_SESSION_REQUEST, |w| w.bool(true)).unwrap();
        if ty == ids::CLOSE_SESSION_RESPONSE {
            Ok(())
        } else {
            Err(service_result(body))
        }
    };
    assert_eq!(close(&mut a), Err(status::BAD_SECURE_CHANNEL_ID_INVALID));
    close(&mut b).unwrap();
    let (ty, body) = b
        .call(ids::READ_REQUEST, |w| {
            w.f64(0.0);
            w.u32(0);
            w.i32(1);
            w.node_id(&SPEED);
            w.u32(13);
            w.str(None);
            w.u16(0);
            w.str(None);
        })
        .unwrap();
    assert_eq!((ty, service_result(body)), (ids::SERVICE_FAULT, status::BAD_SESSION_ID_INVALID));
}

#[test]
fn the_server_asks_for_nothing_it_cannot_check() {
    // Anonymous disabled: only users get in.
    use miniua::server::{Server, ServerConfig};
    let dir = temp("no-anonymous");
    let config_dir = Path::new(crate_dir!()).join("config");
    let store = miniua::reload::Store::open(&config_dir, Default::default()).unwrap();
    let pki = miniua::pki::Pki::open(&dir.join("pki"), "urn:test:step26", "localhost", true).unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap().to_string();
    let mut config = ServerConfig::all_endpoints(addr.clone(), format!("opc.tcp://{addr}"));
    config.anonymous = None;
    let server = Server::new(store, config, pki, miniua::users::Users::default());
    std::thread::spawn(move || server.serve(listener));
    let mut c = Client::connect(&addr, &format!("opc.tcp://{addr}")).unwrap();
    let s = create(&mut c, CLIENT_URI, &[1u8; 32], None, 0.0, 0).unwrap();
    assert!(s.server_cert.len() > 100, "the server certificate is sent even without security");
    c.auth_token = s.token.clone();
    assert_eq!(activate(&mut c, None, Token::Anonymous, None), Err(status::BAD_IDENTITY_TOKEN_REJECTED));
    // No users configured: a user name token is invalid, whatever its password.
    let token = Token::User { name: "operator", secret: b"x".to_vec(), algorithm: None };
    assert_eq!(activate(&mut c, None, token, None), Err(status::BAD_IDENTITY_TOKEN_INVALID));
}
