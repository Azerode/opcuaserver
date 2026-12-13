//! Step 23: every RSA security policy: the policy table, HMAC-SHA256 with
//! precomputed key states, P_SHA256 key derivation, AES-128/256-CBC,
//! RSA-OAEP with SHA-1 or SHA-256, PKCS#1 v1.5 or PSS signatures, padding
//! for keys above 2048 bits, and secure channels with each policy.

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

use aws_lc_rs::cipher::{EncryptingKey, EncryptionContext, UnboundCipherKey, AES_128, AES_256};
use aws_lc_rs::encoding::AsDer;
use aws_lc_rs::iv::FixedLength;
use aws_lc_rs::rsa::{KeySize, OaepPrivateDecryptingKey, PrivateDecryptingKey};
use aws_lc_rs::{hmac, signature};
use miniua::crypto::{self, ChannelKeys, HmacSha256, Mode, Policy, PrivateKey, SymKeys};
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

const RSA: [Policy; 3] = [Policy::Basic256Sha256, Policy::Aes128Sha256RsaOaep, Policy::Aes256Sha256RsaPss];

fn hex(s: &str) -> Vec<u8> {
    (0..s.len()).step_by(2).map(|i| u8::from_str_radix(&s[i..i + 2], 16).unwrap()).collect()
}

#[test]
fn the_policy_table() {
    let uris = [
        (Policy::None, "http://opcfoundation.org/UA/SecurityPolicy#None"),
        (Policy::Basic256Sha256, "http://opcfoundation.org/UA/SecurityPolicy#Basic256Sha256"),
        (Policy::Aes128Sha256RsaOaep, "http://opcfoundation.org/UA/SecurityPolicy#Aes128_Sha256_RsaOaep"),
        (Policy::Aes256Sha256RsaPss, "http://opcfoundation.org/UA/SecurityPolicy#Aes256_Sha256_RsaPss"),
    ];
    for (p, uri) in uris {
        assert_eq!(p.uri(), uri);
        assert_eq!(Policy::from_uri(uri), Some(p));
    }
    for deprecated in ["Basic128Rsa15", "Basic256", "Aes128Sha256RsaOaep", ""] {
        let uri = format!("http://opcfoundation.org/UA/SecurityPolicy#{deprecated}");
        assert_eq!(Policy::from_uri(&uri), None, "{uri} is not offered");
    }
    assert_eq!(Policy::SECURE, RSA);

    // The parameters of each policy (Part 7 security policy profiles).
    let sha1_oaep = "http://www.w3.org/2001/04/xmlenc#rsa-oaep";
    let sha256_oaep = "http://opcfoundation.org/UA/security/rsa-oaep-sha2-256";
    let pkcs1 = "http://www.w3.org/2001/04/xmldsig-more#rsa-sha256";
    let pss = "http://opcfoundation.org/UA/security/rsa-pss-sha2-256";
    let table = [
        (Policy::Basic256Sha256, pkcs1, sha1_oaep, 42, 32),
        (Policy::Aes128Sha256RsaOaep, pkcs1, sha1_oaep, 42, 16),
        (Policy::Aes256Sha256RsaPss, pss, sha256_oaep, 66, 32),
    ];
    for (p, sig, enc, overhead, aes) in table {
        assert_eq!(
            (p.asym_signature_uri(), p.asym_encryption_uri(), p.oaep_overhead(), p.sym_encryption_key_len()),
            (sig, enc, overhead, aes),
            "{p:?}"
        );
        assert_eq!((p.nonce_len(), p.sym_signature_len()), (32, 32), "{p:?}");
        assert_eq!((p.min_key_bits(), p.max_key_bits()), (2048, 4096), "{p:?}");
    }
    assert_eq!(Policy::None.nonce_len(), 0);

    // Clients pick the endpoint with the highest level: newer policies rank
    // higher, SignAndEncrypt above Sign, None at 0.
    let levels: Vec<u8> =
        RSA.iter().flat_map(|p| [p.security_level(Mode::Sign), p.security_level(Mode::SignAndEncrypt)]).collect();
    assert!(levels.windows(2).all(|w| w[0] < w[1]), "{levels:?}");
    assert_eq!(Policy::Basic256Sha256.security_level(Mode::None), 0);
    assert_eq!(Policy::None.security_level(Mode::None), 0);
    assert_eq!(
        [Mode::from_u32(1), Mode::from_u32(3), Mode::from_u32(0), Mode::from_u32(4)],
        [Some(Mode::None), Some(Mode::SignAndEncrypt), None, None]
    );
}

#[test]
fn hmac_matches_rfc_4231_and_aws_lc() {
    let cases: [(&[u8], &[u8], &str); 4] = [
        (&[0x0b; 20], b"Hi There", "b0344c61d8db38535ca8afceaf0bf12b881dc200c9833da726e9376c2e32cff7"),
        (b"Jefe", b"what do ya want for nothing?", "5bdcc146bf60754e6a042426089575c75a003f089d2739839dec58b964ec3843"),
        (
            &[0xaa; 131],
            b"Test Using Larger Than Block-Size Key - Hash Key First",
            "60e431591ee0b67f0d8a26aacbf5b77f8e0bc6213728c5140546040f0ee37f54",
        ),
        (
            &[0xaa; 131],
            b"This is a test using a larger than block-size key and a larger than block-size data. The key needs to be hashed before being used by the HMAC algorithm.",
            "9b09ffa71b942fcb27635fbcd5b0e944bfdc63644f0713938a7f51535c3a35e2",
        ),
    ];
    for (key, data, want) in cases {
        assert_eq!(HmacSha256::new(key).mac(&[data]).to_vec(), hex(want));
    }
    // Every length around the block boundaries, in one part and in two.
    let key = [0x42u8; 32];
    let ours = HmacSha256::new(&key);
    let theirs = hmac::Key::new(hmac::HMAC_SHA256, &key);
    let data: Vec<u8> = (0..300u32).map(|i| (i * 7 + 3) as u8).collect();
    for len in 0..data.len() {
        let want = hmac::sign(&theirs, &data[..len]);
        assert_eq!(&ours.mac(&[&data[..len]])[..], want.as_ref(), "len {len}");
        for split in [0, 1, 8, 55, 56, 63, 64, 65, 128].into_iter().filter(|&s| s <= len) {
            let parts = [&data[..split], &data[split..len]];
            assert_eq!(&ours.mac(&parts)[..], want.as_ref(), "len {len} split {split}");
        }
    }
    let three = [&data[..3], &data[3..3], &data[3..200]];
    assert_eq!(&ours.mac(&three)[..], hmac::sign(&theirs, &data[..200]).as_ref(), "empty parts are fine");
}

#[test]
fn p_sha256_vector() {
    // The TLS 1.2 PRF with SHA-256 (RFC 5246): P_SHA256(secret, label + seed).
    let secret = hex("9bbe436ba940f017b17652849a71db35");
    let mut seed = b"test label".to_vec();
    seed.extend(hex("a0ba9f936cda311827a6f796ffd5198c"));
    let out = crypto::p_sha256(&secret, &seed, 100);
    assert_eq!(out[..16], hex("e3f229ba727be17b8d122620557cd453"));
    assert_eq!(out.len(), 100);
    assert_eq!(crypto::p_sha256(&secret, &seed, 16), out[..16], "a prefix of the same stream");
}

/// AES-CBC with aws-lc directly: the reference for the derived keys.
fn aes_cbc(key: &[u8], iv: &[u8], data: &mut [u8]) {
    let alg = if key.len() == 16 { &AES_128 } else { &AES_256 };
    let k = EncryptingKey::cbc(UnboundCipherKey::new(alg, key).unwrap()).unwrap();
    let iv: [u8; 16] = iv.try_into().unwrap();
    k.less_safe_encrypt(data, EncryptionContext::Iv128(FixedLength::from(iv))).unwrap();
}

#[test]
fn key_derivation_layout() {
    let (secret, seed) = ([3u8; 32], [9u8; 32]);
    for p in RSA {
        let keys = SymKeys::derive(p, &secret, &seed).unwrap();
        let ek = p.sym_encryption_key_len();
        // Part 6 §6.7.5: signing key, then encrypting key, then IV.
        let m = crypto::p_sha256(&secret, &seed, 32 + ek + 16);
        assert_eq!(keys.sign(b"abc"), HmacSha256::new(&m[..32]).mac(&[b"abc"]), "{p:?} signing key");
        let mut ours = [5u8; 48];
        keys.encrypt(&mut ours).unwrap();
        let mut want = [5u8; 48];
        aes_cbc(&m[32..32 + ek], &m[32 + ek..], &mut want);
        assert_eq!(ours, want, "{p:?}: AES-{} with the derived key and IV", ek * 8);
        keys.decrypt(&mut ours).unwrap();
        assert_eq!(ours, [5u8; 48]);
        assert!(keys.decrypt(&mut [0u8; 17]).is_err(), "whole blocks only");
        assert!(keys.verify_parts(&[b"a", b"bc"], &keys.sign(b"abc")));
        assert!(!keys.verify(b"abc", &keys.sign(b"abc")[..31]), "a truncated signature is wrong");
    }
}

#[test]
fn channel_keys_are_mirror_images() {
    let (client, server) = ([1u8; 32], [2u8; 32]);
    for p in RSA {
        let ours = ChannelKeys::derive(p, &client, &server).unwrap();
        // The client derives the same two sets the other way round.
        let client_sends = SymKeys::derive(p, &server, &client).unwrap();
        let client_receives = SymKeys::derive(p, &client, &server).unwrap();
        let mut msg = [7u8; 64];
        client_sends.encrypt(&mut msg).unwrap();
        ours.remote.decrypt(&mut msg).unwrap();
        assert_eq!(msg, [7u8; 64]);
        assert!(ours.remote.verify(b"request", &client_sends.sign(b"request")));
        assert!(client_receives.verify(b"response", &ours.local.sign(b"response")));
        assert!(!ours.local.verify(b"request", &client_sends.sign(b"request")), "two different key sets");
    }
}

fn rsa_key(bits: KeySize) -> Vec<u8> {
    aws_lc_rs::rsa::KeyPair::generate(bits).unwrap().as_der().unwrap().as_ref().to_vec()
}

#[test]
fn asymmetric_algorithms_of_each_policy() {
    let pkcs8 = rsa_key(KeySize::Rsa2048);
    let key = PrivateKey::from_pkcs8(&pkcs8).unwrap();
    assert_eq!(key.size_bytes(), 256);
    let spki = key.decrypt.public_key().as_der().unwrap();
    let aws_decrypt = OaepPrivateDecryptingKey::new(PrivateDecryptingKey::from_pkcs8(&pkcs8).unwrap()).unwrap();
    for p in RSA {
        // OAEP in blocks of (key size − overhead) bytes.
        let plain: Vec<u8> = (0..700).map(|i| i as u8).collect();
        let mut cipher = Vec::new();
        p.asym_encrypt(spki.as_ref(), &plain, &mut cipher).unwrap();
        assert_eq!(cipher.len(), plain.len().div_ceil(256 - p.oaep_overhead()) * 256, "{p:?}");
        let mut back = Vec::new();
        p.asym_decrypt(&key.decrypt, &cipher, &mut back).unwrap();
        assert_eq!(back, plain);
        assert!(p.asym_decrypt(&key.decrypt, &cipher[..255], &mut Vec::new()).is_err(), "whole blocks only");
        let oaep = match p {
            Policy::Aes256Sha256RsaPss => &aws_lc_rs::rsa::OAEP_SHA256_MGF1SHA256,
            _ => &aws_lc_rs::rsa::OAEP_SHA1_MGF1SHA1,
        };
        let mut buf = [0u8; 256];
        let first = aws_decrypt.decrypt(oaep, &cipher[..256], &mut buf, None).unwrap();
        assert_eq!(first, &plain[..256 - p.oaep_overhead()], "{p:?}: the OAEP hash of the policy");

        // Signatures: PKCS#1 v1.5, or PSS for Aes256_Sha256_RsaPss.
        let sig = p.asym_sign(&key.sign, b"hello").unwrap();
        assert_eq!(sig.len(), 256);
        p.asym_verify(key.public_key_der(), b"hello", &sig).unwrap();
        assert!(p.asym_verify(key.public_key_der(), b"hellO", &sig).is_err());
        let params: &signature::RsaParameters = match p {
            Policy::Aes256Sha256RsaPss => &signature::RSA_PSS_2048_8192_SHA256,
            _ => &signature::RSA_PKCS1_2048_8192_SHA256,
        };
        signature::UnparsedPublicKey::new(params, key.public_key_der()).verify(b"hello", &sig).unwrap();
    }
    assert!(PrivateKey::from_pkcs8(b"not a key").is_err());
}

#[test]
fn padding_with_and_without_the_extra_byte() {
    // 100 + 1 + 32 = 133: 11 bytes of padding make 144.
    assert_eq!(crypto::padding(100, 32, 16, false), (11, 12));
    assert_eq!(crypto::padding(111, 32, 16, false), (0, 1));
    // Keys above 2048 bits: an OAEP block holds more than 256 bytes, so the
    // padding size needs a second byte (ExtraPaddingSize).
    let block = 512 - 42;
    let mut largest = 0;
    for len in 0..2000 {
        let (pad, total) = crypto::padding(len, 512, block, true);
        assert_eq!(total, pad + 2);
        assert_eq!((len + total + 512) % block, 0, "{len}");
        largest = largest.max(pad);
    }
    assert!(largest > 255, "the padding no longer fits one byte: that is what the extra byte is for");
    for len in 0..2000 {
        let (pad, total) = crypto::padding(len, 256, 214, false);
        assert!(pad < 214 && (len + total + 256) % 214 == 0, "{len}");
    }
}

// ---- Secure channels with each policy ----

const CLIENT_URI: &str = "urn:fastua:test-client";

/// A self-signed RSA certificate with `bits`, as fastua's `generate_self_signed`.
fn certificate(uri: &str, bits: KeySize) -> (Vec<u8>, Vec<u8>) {
    use rcgen::*;
    let pkcs8 = rsa_key(bits);
    let key = KeyPair::from_pkcs8_der_and_sign_algo(&pkcs8.as_slice().into(), &PKCS_RSA_SHA256).unwrap();
    let mut params = CertificateParams::default();
    params.distinguished_name.push(DnType::CommonName, "step23");
    params.subject_alt_names =
        vec![SanType::URI(uri.try_into().unwrap()), SanType::DnsName("localhost".try_into().unwrap())];
    params.key_usages = vec![
        KeyUsagePurpose::DigitalSignature,
        KeyUsagePurpose::ContentCommitment,
        KeyUsagePurpose::KeyEncipherment,
        KeyUsagePurpose::DataEncipherment,
    ];
    params.extended_key_usages = vec![ExtendedKeyUsagePurpose::ServerAuth, ExtendedKeyUsagePurpose::ClientAuth];
    (params.self_signed(&key).unwrap().der().to_vec(), pkcs8)
}

fn client_2048() -> &'static (Vec<u8>, Vec<u8>) {
    static C: OnceLock<(Vec<u8>, Vec<u8>)> = OnceLock::new();
    C.get_or_init(|| certificate(CLIENT_URI, KeySize::Rsa2048))
}

fn temp(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("miniua-step23-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

/// Starts a server with the course configuration, the given endpoints and
/// the certificate store at `pki_root`; returns its address and certificate.
fn start(pki_root: &Path, endpoints: Vec<(Policy, Mode)>) -> (String, Vec<u8>) {
    use miniua::server::{Server, ServerConfig};
    let config_dir = Path::new(crate_dir!()).join("config");
    let info = miniua::address_space::ServerInfo { application_uri: "urn:test:step23".into(), ..Default::default() };
    let store = miniua::reload::Store::open(&config_dir, info).unwrap();
    let pki = miniua::pki::Pki::open(pki_root, "urn:test:step23", "localhost", true).unwrap();
    let cert = pki.cert_der.clone();
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap().to_string();
    let mut config = ServerConfig::all_endpoints(addr.clone(), format!("opc.tcp://{addr}"));
    config.endpoints = endpoints;
    config.anonymous = Some(miniua::users::Access::ReadWrite);
    let server = Server::new(store, config, pki, miniua::users::Users::default());
    std::thread::spawn(move || server.serve(listener));
    (addr, cert)
}

fn every_rsa_endpoint() -> Vec<(Policy, Mode)> {
    RSA.iter().flat_map(|&p| [(p, Mode::Sign), (p, Mode::SignAndEncrypt)]).collect()
}

/// The client's policy and mode (fastua's types).
fn client_side(p: Policy, m: Mode) -> (fastua::crypto::Policy, fastua::crypto::Mode) {
    (fastua::crypto::Policy::from_uri(p.uri()).unwrap(), fastua::crypto::Mode::from_u32(m as u32).unwrap())
}

fn connect(
    addr: &str,
    server_cert: &[u8],
    (p, m): (Policy, Mode),
    client: &(Vec<u8>, Vec<u8>),
) -> std::io::Result<fastua::client::Client> {
    let (p, m) = client_side(p, m);
    fastua::client::Client::connect_secure(addr, &format!("opc.tcp://{addr}"), p, m, &client.0, &client.1, server_cert)
}

fn read_speed(c: &mut fastua::client::Client) -> fastua::types::Variant {
    c.read(&[(fastua::types::NodeId::Numeric(2, 1), 13)]).unwrap().remove(0).value.unwrap_or_default()
}

#[test]
fn secure_channels_with_every_rsa_policy() {
    let root = temp("every");
    let (addr, cert) = start(&root, every_rsa_endpoint());
    for endpoint in every_rsa_endpoint() {
        let mut c = connect(&addr, &cert, endpoint, client_2048()).unwrap();
        c.create_session("step23").unwrap();
        assert_eq!(read_speed(&mut c), fastua::types::Variant::Double(0.0), "{endpoint:?}");
        c.open(1).unwrap(); // renew: new nonces, new keys
        assert_eq!(read_speed(&mut c), fastua::types::Variant::Double(0.0), "{endpoint:?} after renewal");
        c.close().unwrap();
    }
}

#[test]
fn only_offered_endpoints_open() {
    let root = temp("offered");
    let (addr, cert) = start(&root, vec![(Policy::Aes128Sha256RsaOaep, Mode::SignAndEncrypt)]);
    let ok = connect(&addr, &cert, (Policy::Aes128Sha256RsaOaep, Mode::SignAndEncrypt), client_2048());
    assert!(ok.is_ok());
    for refused in [
        (Policy::Aes128Sha256RsaOaep, Mode::Sign),
        (Policy::Basic256Sha256, Mode::SignAndEncrypt),
        (Policy::Aes256Sha256RsaPss, Mode::SignAndEncrypt),
    ] {
        assert!(connect(&addr, &cert, refused, client_2048()).is_err(), "{refused:?} is not offered");
    }
}

#[test]
fn keys_of_4096_bits_on_both_sides() {
    // The server's own certificate, written before the store opens it.
    let root = temp("4096");
    std::fs::create_dir_all(root.join("own/certs")).unwrap();
    std::fs::create_dir_all(root.join("own/private")).unwrap();
    let (server_cert, server_key) = certificate("urn:test:step23", KeySize::Rsa4096);
    std::fs::write(root.join("own/certs/fastua.der"), &server_cert).unwrap();
    std::fs::write(root.join("own/private/fastua.pk8"), &server_key).unwrap();
    let (addr, cert) = start(&root, every_rsa_endpoint());
    assert_eq!(cert, server_cert, "the store keeps the certificate it finds");

    // Requests to the server are padded for a 512-byte key (two padding size
    // bytes), responses to a 2048-bit client with one, then the other way round.
    let client_4096 = certificate(CLIENT_URI, KeySize::Rsa4096);
    for client in [client_2048(), &client_4096] {
        for p in RSA {
            let mut c = connect(&addr, &cert, (p, Mode::SignAndEncrypt), client).unwrap();
            c.create_session("big keys").unwrap();
            assert_eq!(read_speed(&mut c), fastua::types::Variant::Double(0.0), "{p:?}");
        }
    }
}
