//! Step 24: the PKI: certificate chains, the trusted, issuers and rejected
//! stores, validity periods, key usage, revocation lists, user
//! certificates, and a server that only talks to clients it trusts.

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

use aws_lc_rs::encoding::AsDer;
use miniua::pki::{generate_self_signed, hex, inspect, split_chain, Pki, TrustStore};
use miniua::types::status::*;
use rcgen::*;
use std::path::{Path, PathBuf};
use std::time::Duration;

fn tmp(name: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("miniua-step24-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    d
}

fn rsa_key() -> (KeyPair, Vec<u8>) {
    let kp = aws_lc_rs::rsa::KeyPair::generate(aws_lc_rs::rsa::KeySize::Rsa2048).unwrap();
    let der = kp.as_der().unwrap().as_ref().to_vec();
    (KeyPair::from_pkcs8_der_and_sign_algo(&der.as_slice().into(), &PKCS_RSA_SHA256).unwrap(), der)
}

/// A certificate authority (ECDSA P-256, rcgen's default key).
struct Ca {
    der: Vec<u8>,
    issuer: Issuer<'static, KeyPair>,
}

fn new_ca(name: &str, valid: bool) -> Ca {
    let key = KeyPair::generate().unwrap();
    let mut params = CertificateParams::new(Vec::<String>::new()).unwrap();
    params.distinguished_name.push(DnType::CommonName, name);
    params.is_ca = IsCa::Ca(BasicConstraints::Unconstrained);
    params.key_usages = vec![KeyUsagePurpose::KeyCertSign, KeyUsagePurpose::CrlSign];
    if !valid {
        let now = time::OffsetDateTime::now_utc();
        params.not_before = now - time::Duration::days(30);
        params.not_after = now - time::Duration::days(1);
    }
    let der = params.self_signed(&key).unwrap().der().to_vec();
    Ca { der, issuer: Issuer::new(params, key) }
}

/// An intermediate CA signed by `parent`.
fn intermediate(name: &str, parent: &Ca, serial: u8) -> Ca {
    let key = KeyPair::generate().unwrap();
    let mut params = CertificateParams::new(Vec::<String>::new()).unwrap();
    params.distinguished_name.push(DnType::CommonName, name);
    params.is_ca = IsCa::Ca(BasicConstraints::Unconstrained);
    params.key_usages = vec![KeyUsagePurpose::KeyCertSign, KeyUsagePurpose::CrlSign];
    params.serial_number = Some(SerialNumber::from_slice(&[serial]));
    let der = params.signed_by(&key, &parent.issuer).unwrap().der().to_vec();
    Ca { der, issuer: Issuer::new(params, key) }
}

struct Leaf {
    uri: &'static str,
    serial: u8,
    usages: Vec<KeyUsagePurpose>,
    expired: bool,
}

impl Leaf {
    fn app(uri: &'static str, serial: u8) -> Leaf {
        Leaf {
            uri,
            serial,
            usages: vec![
                KeyUsagePurpose::DigitalSignature,
                KeyUsagePurpose::KeyEncipherment,
                KeyUsagePurpose::DataEncipherment,
            ],
            expired: false,
        }
    }

    fn params(&self) -> CertificateParams {
        let mut p = CertificateParams::new(vec!["localhost".to_string()]).unwrap();
        p.distinguished_name.push(DnType::CommonName, self.uri);
        p.subject_alt_names.push(SanType::URI(self.uri.try_into().unwrap()));
        p.key_usages = self.usages.clone();
        p.serial_number = Some(SerialNumber::from_slice(&[self.serial]));
        if self.expired {
            let now = time::OffsetDateTime::now_utc();
            p.not_before = now - time::Duration::days(30);
            p.not_after = now - time::Duration::days(1);
        }
        p
    }

    fn signed_by(&self, ca: &Ca) -> Vec<u8> {
        self.params().signed_by(&rsa_key().0, &ca.issuer).unwrap().der().to_vec()
    }

    fn self_signed(&self) -> Vec<u8> {
        self.params().self_signed(&rsa_key().0).unwrap().der().to_vec()
    }
}

fn crl(ca: &Ca, revoked: &[u8]) -> Vec<u8> {
    let now = time::OffsetDateTime::now_utc();
    CertificateRevocationListParams {
        this_update: now - time::Duration::hours(1),
        next_update: now + time::Duration::days(30),
        crl_number: SerialNumber::from_slice(&[1]),
        issuing_distribution_point: None,
        revoked_certs: revoked
            .iter()
            .map(|&s| RevokedCertParams {
                serial_number: SerialNumber::from_slice(&[s]),
                revocation_time: now - time::Duration::minutes(1),
                reason_code: None,
                invalidity_date: None,
            })
            .collect(),
        key_identifier_method: KeyIdMethod::Sha256,
    }
    .signed_by(&ca.issuer)
    .unwrap()
    .der()
    .to_vec()
}

/// Writes a file into a store directory, making sure the directory's
/// modification time changes even on file systems with a coarse clock.
fn put(dir: &Path, name: &str, data: &[u8]) {
    std::thread::sleep(Duration::from_millis(20));
    std::fs::create_dir_all(dir).unwrap();
    std::fs::write(dir.join(name), data).unwrap();
}

/// The PEM form of a DER certificate: base64 in 64-character lines.
fn pem(der: &[u8]) -> String {
    let b64 = fastua::json::encode_base64(der);
    let mut text = String::from("-----BEGIN CERTIFICATE-----\n");
    for line in b64.as_bytes().chunks(64) {
        text.push_str(std::str::from_utf8(line).unwrap());
        text.push('\n');
    }
    text + "-----END CERTIFICATE-----\n"
}

#[test]
fn chains_split_on_der_lengths() {
    let (a, _) = generate_self_signed("urn:a", "a").unwrap();
    let (b, _) = generate_self_signed("urn:b", "b").unwrap();
    let mut both = a.clone();
    both.extend_from_slice(&b);
    assert_eq!(split_chain(&both).unwrap(), [a.as_slice(), b.as_slice()]);
    assert_eq!(split_chain(&a).unwrap(), [a.as_slice()]);
    // Short form (0x30 0x03 ...) and long form (0x30 0x82 hi lo ...) lengths.
    assert_eq!(split_chain(&[0x30, 0x01, 0xAA, 0x30, 0x00]).unwrap(), [&[0x30, 0x01, 0xAA][..], &[0x30, 0x00]]);
    let mut long = vec![0x30, 0x81, 0x80];
    long.extend([0u8; 0x80]);
    assert_eq!(split_chain(&long).unwrap().len(), 1);
    for bad in [&[][..], &[0x30], &[0x31, 0x00], &[0x30, 0x82, 0xFF], &[0x30, 0x05, 1, 2], &[0x30, 0x80]] {
        assert_eq!(split_chain(bad).unwrap_err(), BAD_CERTIFICATE_INVALID, "{bad:02x?}");
    }
    let many: Vec<u8> = std::iter::repeat_n([0x30u8, 0x00], 17).flatten().collect();
    assert_eq!(split_chain(&many).unwrap_err(), BAD_CERTIFICATE_INVALID, "at most 16 certificates");
}

#[test]
fn what_a_certificate_tells() {
    let (der, key) = generate_self_signed("urn:test:inspect", "host").unwrap();
    let info = inspect(&der).unwrap();
    assert_eq!(info.application_uri.as_deref(), Some("urn:test:inspect"));
    assert_eq!(info.key_bits, 2048);
    assert_eq!(info.thumbprint, miniua::crypto::thumbprint(&der));
    assert_eq!(info.der, der);
    let private = miniua::crypto::PrivateKey::from_pkcs8(&key).unwrap();
    assert_eq!(info.rsa_public_key, private.public_key_der(), "the PKCS#1 key, as signatures need it");
    assert!(aws_lc_rs::rsa::PublicEncryptingKey::from_der(&info.spki).is_ok(), "the SPKI, as OAEP needs it");
    assert_eq!(hex(&[0x00, 0xAB, 0x10]), "00ab10");
    assert_eq!(inspect(b"not a certificate").unwrap_err(), BAD_CERTIFICATE_INVALID);
    let mut truncated = der.clone();
    truncated.truncate(der.len() / 2);
    assert_eq!(inspect(&truncated).unwrap_err(), BAD_CERTIFICATE_INVALID);
}

#[test]
fn self_signed_clients_are_trusted_by_an_administrator() {
    let root = tmp("self-signed");
    let pki = Pki::open(&root, "urn:test:server", "localhost", false).unwrap();
    for d in ["trusted/certs", "trusted/crl", "issuers/certs", "issuers/crl", "rejected/certs"] {
        assert!(root.join(d).is_dir(), "{d} is created");
    }
    let client = Leaf::app("urn:test:client", 1).self_signed();
    assert_eq!(pki.validate_application(&client).unwrap_err(), BAD_CERTIFICATE_UNTRUSTED);
    let rejected = root.join("rejected/certs").join(format!("{}.der", hex(&miniua::crypto::thumbprint(&client))));
    assert!(rejected.exists(), "an unknown certificate is copied to rejected/certs");

    // The administrator moves it to trusted/certs: no restart needed.
    std::thread::sleep(Duration::from_millis(20));
    std::fs::rename(&rejected, root.join("trusted/certs/client.der")).unwrap();
    let info = pki.validate_application(&client).unwrap();
    assert_eq!(info.application_uri.as_deref(), Some("urn:test:client"));

    // One changed byte breaks the self-signature.
    let mut bad = client.clone();
    let n = bad.len();
    bad[n - 5] ^= 1;
    assert!(pki.validate_application(&bad).is_err());

    // PEM files are accepted in the stores too.
    let other = Leaf::app("urn:test:pem", 2).self_signed();
    assert_eq!(pki.validate_application(&other).unwrap_err(), BAD_CERTIFICATE_UNTRUSTED);
    let text = pem(&other);
    put(&root.join("trusted/certs"), "pem.crt", text.as_bytes());
    assert!(pki.validate_application(&other).is_ok());

    // `trust_all` skips the trust check (tests and first setups only).
    let open = Pki::open(&tmp("trust-all"), "urn:test:server", "localhost", true).unwrap();
    assert!(open.validate_application(&Leaf::app("urn:x", 3).self_signed()).is_ok());
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn ca_issued_certificates_and_revocation() {
    let root = tmp("ca");
    let pki = Pki::open(&root, "urn:test:server", "localhost", false).unwrap();
    let ca = new_ca("Test CA", true);
    let leaf = Leaf::app("urn:test:client", 0x42).signed_by(&ca);

    assert_eq!(pki.validate_application(&leaf).unwrap_err(), BAD_CERTIFICATE_CHAIN_INCOMPLETE, "issuer unknown");
    put(&root.join("trusted/certs"), "ca.der", &ca.der);
    assert_eq!(pki.validate_application(&leaf).unwrap_err(), BAD_CERTIFICATE_REVOCATION_UNKNOWN, "no CRL yet");
    put(&root.join("trusted/crl"), "ca.crl", &crl(&ca, &[]));
    pki.validate_application(&leaf).unwrap();

    std::fs::remove_file(root.join("trusted/crl/ca.crl")).unwrap();
    put(&root.join("trusted/crl"), "ca2.crl", &crl(&ca, &[0x42]));
    assert_eq!(pki.validate_application(&leaf).unwrap_err(), BAD_CERTIFICATE_REVOKED);

    // A CRL signed by someone else does not count.
    let other = new_ca("Other CA", true);
    std::fs::remove_file(root.join("trusted/crl/ca2.crl")).unwrap();
    put(&root.join("trusted/crl"), "other.crl", &crl(&other, &[]));
    assert_eq!(pki.validate_application(&leaf).unwrap_err(), BAD_CERTIFICATE_REVOCATION_UNKNOWN);
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn issuers_build_chains_without_being_trusted() {
    let root = tmp("issuers");
    let pki = Pki::open(&root, "urn:test:server", "localhost", false).unwrap();
    let ca = new_ca("Root", true);
    let leaf = Leaf::app("urn:test:client", 7).signed_by(&ca);
    // The CA in issuers/: the chain builds, but nothing in it is trusted.
    put(&root.join("issuers/certs"), "ca.der", &ca.der);
    put(&root.join("issuers/crl"), "ca.crl", &crl(&ca, &[]));
    assert_eq!(pki.validate_application(&leaf).unwrap_err(), BAD_CERTIFICATE_UNTRUSTED);
    // Trusting the leaf itself is enough; its issuer's CRL is still required.
    put(&root.join("trusted/certs"), "leaf.der", &leaf);
    pki.validate_application(&leaf).unwrap();

    // A client may send its chain (leaf then CA) instead of the server knowing the CA.
    let root2 = tmp("sent-chain");
    let pki = Pki::open(&root2, "urn:test:server", "localhost", false).unwrap();
    put(&root2.join("trusted/certs"), "leaf.der", &leaf);
    put(&root2.join("trusted/crl"), "ca.crl", &crl(&ca, &[]));
    let mut chain = leaf.clone();
    chain.extend_from_slice(&ca.der);
    pki.validate_application(&chain).unwrap();
    assert_eq!(pki.validate_application(&leaf).unwrap_err(), BAD_CERTIFICATE_CHAIN_INCOMPLETE);
    let _ = std::fs::remove_dir_all(&root);
    let _ = std::fs::remove_dir_all(&root2);
}

#[test]
fn intermediate_authorities() {
    let root = tmp("intermediate");
    let pki = Pki::open(&root, "urn:test:server", "localhost", false).unwrap();
    let top = new_ca("Root", true);
    let mid = intermediate("Intermediate", &top, 9);
    let leaf = Leaf::app("urn:test:client", 3).signed_by(&mid);
    put(&root.join("trusted/certs"), "root.der", &top.der);
    put(&root.join("issuers/certs"), "mid.der", &mid.der);
    put(&root.join("issuers/crl"), "mid.crl", &crl(&mid, &[]));
    assert_eq!(
        pki.validate_application(&leaf).unwrap_err(),
        BAD_CERTIFICATE_ISSUER_REVOCATION_UNKNOWN,
        "every CA of the chain needs its issuer's CRL"
    );
    put(&root.join("trusted/crl"), "root.crl", &crl(&top, &[]));
    pki.validate_application(&leaf).unwrap();
    std::fs::remove_file(root.join("trusted/crl/root.crl")).unwrap();
    put(&root.join("trusted/crl"), "root2.crl", &crl(&top, &[9]));
    assert_eq!(pki.validate_application(&leaf).unwrap_err(), BAD_CERTIFICATE_ISSUER_REVOKED);
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn validity_periods_and_key_usage() {
    let root = tmp("usage");
    let store = TrustStore::new(&root).unwrap();
    let trust = |name: &str, der: &[u8]| put(&root.join("trusted/certs"), name, der);
    let check = |der: &[u8], application: bool| store.validate(&split_chain(der).unwrap(), application);

    let expired = Leaf { expired: true, ..Leaf::app("urn:test:old", 1) }.self_signed();
    trust("old.der", &expired);
    assert_eq!(check(&expired, true).unwrap_err(), BAD_CERTIFICATE_TIME_INVALID);

    // An application certificate must sign and encipher; a user certificate only signs.
    let signer =
        Leaf { usages: vec![KeyUsagePurpose::DigitalSignature], ..Leaf::app("urn:test:signer", 2) }.self_signed();
    trust("signer.der", &signer);
    assert_eq!(check(&signer, true).unwrap_err(), BAD_CERTIFICATE_USE_NOT_ALLOWED);
    assert!(check(&signer, false).is_ok());
    let cipher =
        Leaf { usages: vec![KeyUsagePurpose::KeyEncipherment], ..Leaf::app("urn:test:cipher", 3) }.self_signed();
    trust("cipher.der", &cipher);
    assert_eq!(check(&cipher, true).unwrap_err(), BAD_CERTIFICATE_USE_NOT_ALLOWED);

    // Issuers: valid, and allowed to sign certificates.
    let old_ca = new_ca("Old CA", false);
    let leaf = Leaf::app("urn:test:client", 4).signed_by(&old_ca);
    trust("old-ca.der", &old_ca.der);
    assert_eq!(check(&leaf, true).unwrap_err(), BAD_CERTIFICATE_ISSUER_TIME_INVALID);

    let not_ca_key = rsa_key().0;
    let mut not_ca = Leaf::app("urn:test:not-a-ca", 5).params();
    not_ca.distinguished_name = DistinguishedName::new();
    not_ca.distinguished_name.push(DnType::CommonName, "Not a CA");
    let not_ca_der = not_ca.self_signed(&not_ca_key).unwrap().der().to_vec();
    let fake = Ca { der: not_ca_der, issuer: Issuer::new(not_ca, not_ca_key) };
    let leaf = Leaf::app("urn:test:client", 6).signed_by(&fake);
    trust("fake.der", &fake.der);
    assert_eq!(check(&leaf, true).unwrap_err(), BAD_CERTIFICATE_ISSUER_USE_NOT_ALLOWED);
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn users_have_their_own_store() {
    let root = tmp("users");
    let pki = Pki::open(&root, "urn:test:server", "localhost", true).unwrap();
    assert!(root.join("users/trusted/certs").is_dir());
    let user =
        Leaf { usages: vec![KeyUsagePurpose::DigitalSignature], ..Leaf::app("urn:test:operator", 1) }.self_signed();
    // `trust_all` is for applications only: users are always checked.
    assert_eq!(pki.validate_user(&user).unwrap_err(), BAD_CERTIFICATE_UNTRUSTED);
    assert!(root.join("users/rejected/certs").read_dir().unwrap().next().is_some());
    put(&root.join("users/trusted/certs"), "operator.der", &user);
    assert!(pki.validate_user(&user).is_ok());
    // Trusted as a user is not trusted as an application, and the other way round.
    let pki = Pki::open(&root, "urn:test:server", "localhost", false).unwrap();
    assert_eq!(pki.validate_application(&user).unwrap_err(), BAD_CERTIFICATE_UNTRUSTED);
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn the_server_talks_to_trusted_clients_only() {
    use miniua::server::{Server, ServerConfig};
    let root = tmp("server");
    let config_dir = Path::new(crate_dir!()).join("config");
    let info = miniua::address_space::ServerInfo { application_uri: "urn:test:step24".into(), ..Default::default() };
    let store = miniua::reload::Store::open(&config_dir, info).unwrap();
    let pki = Pki::open(&root, "urn:test:step24", "localhost", false).unwrap();
    let server_cert = pki.cert_der.clone();
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap().to_string();
    let mut config = ServerConfig::all_endpoints(addr.clone(), format!("opc.tcp://{addr}"));
    config.anonymous = Some(miniua::users::Access::ReadWrite);
    let server = Server::new(store, config, pki, miniua::users::Users::default());
    std::thread::spawn(move || server.serve(listener));

    let (cert, key) = fastua::pki::generate_self_signed("urn:fastua:test-client", "localhost").unwrap();
    let connect = || {
        fastua::client::Client::connect_secure(
            &addr,
            &format!("opc.tcp://{addr}"),
            fastua::crypto::Policy::Basic256Sha256,
            fastua::crypto::Mode::SignAndEncrypt,
            &cert,
            &key,
            &server_cert,
        )
    };
    let refused = connect().err().expect("an unknown client is refused");
    assert!(!refused.to_string().is_empty());
    let rejected = root.join("rejected/certs").join(format!("{}.der", hex(&miniua::crypto::thumbprint(&cert))));
    assert!(rejected.exists());
    std::thread::sleep(Duration::from_millis(20));
    std::fs::rename(&rejected, root.join("trusted/certs/client.der")).unwrap();
    let mut c = connect().unwrap();
    c.create_session("trusted").unwrap();
    // Unsecured connections never present a certificate: the endpoint None still works.
    let mut plain = fastua::client::Client::connect(&addr, &format!("opc.tcp://{addr}")).unwrap();
    plain.create_session("plain").unwrap();
    let _ = std::fs::remove_dir_all(&root);
}
