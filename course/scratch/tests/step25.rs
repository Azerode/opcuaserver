//! Step 25: the ECC security policies: the suite table, ephemeral key
//! agreement (ECDH P-256/P-384, X25519), HKDF key derivation with IKM
//! chaining, AEAD (AES-GCM, ChaCha20-Poly1305) with a masked IV, the
//! deprecated AES-CBC policies, ECDSA and Ed25519 certificates, and secure
//! channels with every suite.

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

use aws_lc_rs::{aead, hkdf, signature};
use fastua::client::Client;
use miniua::crypto::{Mode, Policy};
use miniua::ecc::{self, Cipher, Curve, EccKeys, Ephemeral, LegacyKeys, SigningKey, Suite, IV_LEN, TAG_LEN};
use miniua::pki::{generate_self_signed, generate_self_signed_ecc, inspect, Pki};
use std::net::TcpListener;
use std::path::{Path, PathBuf};

const CURVES: [Curve; 3] = [Curve::NistP256, Curve::NistP384, Curve::Curve25519];

#[test]
fn the_suite_table() {
    assert_eq!(Suite::ALL.len(), 6, "three curves, two AEAD ciphers");
    assert_eq!(Suite::LEGACY.len(), 2, "ECC_nistP256 and ECC_nistP384");
    assert_eq!(Suite::every().count(), 8);
    assert!(Suite::ALL.iter().all(|s| s.is_aead()));
    assert!(Suite::LEGACY.iter().all(|s| !s.is_aead() && s.cipher == Cipher::AesCbc));
    for s in Suite::every() {
        assert_eq!(Suite::from_uri(s.uri()), Some(s));
        assert_eq!(Policy::from_uri(s.uri()), Some(Policy::Ecc(s)));
        assert!(s.uri().starts_with("http://opcfoundation.org/UA/SecurityPolicy#ECC_"), "{}", s.uri());
        let p = Policy::Ecc(s);
        assert!(p.is_ecc());
        assert_eq!(p.ecc(), Some(s));
        assert_eq!(p.uri(), s.uri());
        assert_eq!(p.is_aead(), s.is_aead());
        assert_eq!(p.nonce_len(), s.nonce_len());
        assert_eq!(p.sym_signature_len(), s.sym_signature_len());
        assert_eq!(p.asym_signature_uri(), s.uri(), "ECC signatures are named by the policy URI");
        assert_eq!(p.security_level(Mode::SignAndEncrypt), s.security_level() + 1);
    }
    assert!(!Policy::Basic256Sha256.is_ecc() && !Policy::Basic256Sha256.is_aead());
    assert_eq!(Policy::Basic256Sha256.ecc(), None);
    assert_eq!(
        Suite { curve: Curve::NistP256, cipher: Cipher::AesGcm }.uri(),
        "http://opcfoundation.org/UA/SecurityPolicy#ECC_nistP256_AesGcm"
    );
    assert_eq!(
        Suite { curve: Curve::Curve25519, cipher: Cipher::ChaChaPoly }.uri(),
        "http://opcfoundation.org/UA/SecurityPolicy#ECC_curve25519_ChaChaPoly"
    );
    assert_eq!(Suite::LEGACY[1].uri(), "http://opcfoundation.org/UA/SecurityPolicy#ECC_nistP384");
    assert_eq!(Suite::from_uri("http://opcfoundation.org/UA/SecurityPolicy#ECC_curve25519"), None);

    // Curve: nonce (public key), shared secret, signature.
    let p256 = Suite { curve: Curve::NistP256, cipher: Cipher::AesGcm };
    let p384 = Suite { curve: Curve::NistP384, cipher: Cipher::AesGcm };
    let x25519 = Suite { curve: Curve::Curve25519, cipher: Cipher::AesGcm };
    assert_eq!([p256.nonce_len(), p384.nonce_len(), x25519.nonce_len()], [64, 96, 32]);
    assert_eq!([p256.secret_len(), p384.secret_len(), x25519.secret_len()], [32, 48, 32]);
    assert_eq!([p256.signature_len(), p384.signature_len(), x25519.signature_len()], [64, 96, 64]);
    // Symmetric key: AES-128 on the 256-bit curves, AES-256 on P-384, ChaCha20 always 32.
    assert_eq!([p256.sym_key_len(), p384.sym_key_len(), x25519.sym_key_len()], [16, 32, 16]);
    assert_eq!(Suite { cipher: Cipher::ChaChaPoly, ..p256 }.sym_key_len(), 32);
    assert_eq!(p256.sym_signature_len(), TAG_LEN);
    assert_eq!([Suite::LEGACY[0].sym_signature_len(), Suite::LEGACY[1].sym_signature_len()], [32, 48]);
    assert_eq!([Suite::LEGACY[0].sym_key_len(), Suite::LEGACY[1].sym_key_len()], [16, 32]);
    // Security levels: the 384-bit tier rates like Aes256_Sha256_RsaPss, the deprecated ones lowest.
    assert_eq!([p256.security_level(), p384.security_level(), x25519.security_level()], [10, 30, 10]);
    assert_eq!([Suite::LEGACY[0].security_level(), Suite::LEGACY[1].security_level()], [2, 4]);
    assert_eq!((IV_LEN, TAG_LEN), (12, 16));
}

#[test]
fn both_sides_agree_on_a_secret() {
    for suite in Suite::every() {
        let server = Ephemeral::generate(suite).unwrap();
        let client = Ephemeral::generate(suite).unwrap();
        assert_eq!(server.public.len(), suite.nonce_len(), "{suite:?}: the nonce is the public key");
        assert_ne!(server.public, client.public);
        let (sn, cn) = (server.public.clone(), client.public.clone());
        let a = server.agree(suite, &cn).unwrap();
        let b = client.agree(suite, &sn).unwrap();
        assert_eq!(a, b, "{suite:?}");
        assert_eq!(a.len(), suite.secret_len());
        // A wrong length, or a point that is not on the curve, is refused.
        assert!(Ephemeral::generate(suite).unwrap().agree(suite, &cn[1..]).is_err());
        if suite.curve != Curve::Curve25519 {
            let not_a_point = vec![1u8; suite.nonce_len()];
            assert!(Ephemeral::generate(suite).unwrap().agree(suite, &not_a_point).is_err(), "{suite:?}");
        }
    }
    // The NIST nonce is the uncompressed point without its 0x04 prefix:
    // aws-lc's own public key is the same bytes after that prefix.
    let e = Ephemeral::generate(Suite::ALL[0]).unwrap();
    let peer = aws_lc_rs::agreement::PrivateKey::generate(&aws_lc_rs::agreement::ECDH_P256).unwrap();
    let peer_public = peer.compute_public_key().unwrap();
    assert_eq!(peer_public.as_ref()[0], 0x04);
    assert!(e.agree(Suite::ALL[0], &peer_public.as_ref()[1..]).is_ok());
}

struct Len(usize);
impl hkdf::KeyType for Len {
    fn len(&self) -> usize {
        self.0
    }
}

#[test]
fn hkdf_with_the_same_salt_and_info() {
    // Part 6: salt = info = L (UInt16 little endian) | label | sender nonce | receiver nonce.
    for (suite, alg) in [(Suite::ALL[0], hkdf::HKDF_SHA256), (Suite::ALL[2], hkdf::HKDF_SHA384)] {
        let ikm = [0x0bu8; 32];
        let ours = ecc::derive(suite, &ikm, b"opcua-server", b"SN", b"CN", 44);
        let mut salt = vec![44, 0];
        salt.extend_from_slice(b"opcua-serverSNCN");
        let mut want = [0u8; 44];
        hkdf::Salt::new(alg, &salt).extract(&ikm).expand(&[&salt], Len(44)).unwrap().fill(&mut want).unwrap();
        assert_eq!(ours, want, "{suite:?}");
        // L is part of the input: a shorter output is not a prefix of a longer one.
        assert_ne!(ecc::derive(suite, &ikm, b"opcua-server", b"SN", b"CN", 28)[..], ours[..28]);
    }
}

/// The client's sending key, built with aws-lc from the derived material:
/// label `opcua-client`, client nonce first.
fn client_sender(suite: Suite, ikm: &[u8], cn: &[u8], sn: &[u8]) -> (aead::LessSafeKey, [u8; IV_LEN]) {
    let k = suite.sym_key_len();
    let material = ecc::derive(suite, ikm, b"opcua-client", cn, sn, k + IV_LEN);
    let alg = match (suite.cipher, k) {
        (Cipher::ChaChaPoly, _) => &aead::CHACHA20_POLY1305,
        (_, 16) => &aead::AES_128_GCM,
        _ => &aead::AES_256_GCM,
    };
    let key = aead::LessSafeKey::new(aead::UnboundKey::new(alg, &material[..k]).unwrap());
    (key, material[k..].try_into().unwrap())
}

/// The message IV: TokenId then the previous sequence number, little endian,
/// XORed into the first 8 bytes of the base IV.
fn masked(iv: [u8; IV_LEN], token: u32, prev_seq: u32) -> aead::Nonce {
    let mut iv = iv;
    for (i, b) in token.to_le_bytes().into_iter().chain(prev_seq.to_le_bytes()).enumerate() {
        iv[i] ^= b;
    }
    aead::Nonce::assume_unique_for_key(iv)
}

#[test]
fn aead_keys_iv_masking_and_ikm_chaining() {
    for suite in Suite::ALL {
        let server = Ephemeral::generate(suite).unwrap();
        let client = Ephemeral::generate(suite).unwrap();
        let (sn, cn) = (server.public.clone(), client.public.clone());
        let secret = server.agree(suite, &cn).unwrap();
        let mut ikm = vec![0u8; suite.secret_len()];
        let keys = EccKeys::derive(suite, &mut ikm, &secret, &cn, &sn).unwrap();
        assert_eq!(ikm, secret, "{suite:?}: first exchange, IKM = 0 XOR secret");

        // SignAndEncrypt: the body is encrypted, the clear header is the AAD.
        let (key, iv) = client_sender(suite, &ikm, &cn, &sn);
        let mut msg = *b"a Read request body";
        let tag = key.seal_in_place_separate_tag(masked(iv, 7, 41), aead::Aad::from(b"header"), &mut msg).unwrap();
        keys.remote.open(7, 41, b"header", &mut msg, tag.as_ref()).unwrap();
        assert_eq!(&msg, b"a Read request body", "{suite:?}");
        // Another sequence number, AAD or direction: refused.
        let mut again = *b"a Read request body";
        let tag = key.seal_in_place_separate_tag(masked(iv, 7, 41), aead::Aad::from(b"header"), &mut again).unwrap();
        assert!(keys.remote.open(7, 42, b"header", &mut again.clone(), tag.as_ref()).is_err());
        assert!(keys.remote.open(8, 41, b"header", &mut again.clone(), tag.as_ref()).is_err());
        assert!(keys.remote.open(7, 41, b"HEADER", &mut again.clone(), tag.as_ref()).is_err());
        assert!(keys.local.open(7, 41, b"header", &mut again.clone(), tag.as_ref()).is_err());
        // Sign: nothing encrypted, the tag covers the whole message as AAD.
        let tag = key.seal_in_place_separate_tag(masked(iv, 1, 0), aead::Aad::from(b"whole"), &mut []).unwrap();
        keys.remote.open(1, 0, b"whole", &mut [], tag.as_ref()).unwrap();

        // What the server sends: the client opens it with the server's
        // material (label opcua-server, server nonce first).
        let mut reply = *b"a Read response";
        let tag = keys.local.seal(3, 9, b"hdr", &mut reply).unwrap();
        assert_eq!(tag.len(), TAG_LEN);
        let k = suite.sym_key_len();
        let m = ecc::derive(suite, &ikm, b"opcua-server", &sn, &cn, k + IV_LEN);
        let alg = match (suite.cipher, k) {
            (Cipher::ChaChaPoly, _) => &aead::CHACHA20_POLY1305,
            (_, 16) => &aead::AES_128_GCM,
            _ => &aead::AES_256_GCM,
        };
        let opener = aead::LessSafeKey::new(aead::UnboundKey::new(alg, &m[..k]).unwrap());
        opener
            .open_in_place_separate_tag(
                masked(m[k..].try_into().unwrap(), 3, 9),
                aead::Aad::from(b"hdr"),
                tag.as_ref(),
                &mut reply,
            )
            .unwrap();
        assert_eq!(&reply, b"a Read response");

        // Renewal: IKM = previous IKM XOR the new secret.
        let first = ikm.clone();
        let server2 = Ephemeral::generate(suite).unwrap();
        let client2 = Ephemeral::generate(suite).unwrap();
        let sn2 = server2.public.clone();
        let secret2 = server2.agree(suite, &client2.public).unwrap();
        EccKeys::derive(suite, &mut ikm, &secret2, &client2.public, &sn2).unwrap();
        let want: Vec<u8> = first.iter().zip(&secret2).map(|(a, b)| a ^ b).collect();
        assert_eq!(ikm, want, "{suite:?}");
        let mut wrong = vec![0u8; suite.secret_len() + 1];
        assert!(EccKeys::derive(suite, &mut wrong, &secret, &cn, &sn).is_err(), "IKM and secret lengths differ");
    }
}

#[test]
fn the_deprecated_policies() {
    for suite in Suite::LEGACY {
        let server = Ephemeral::generate(suite).unwrap();
        let client = Ephemeral::generate(suite).unwrap();
        let (sn, cn) = (server.public.clone(), client.public.clone());
        let secret = server.agree(suite, &cn).unwrap();
        assert!(EccKeys::derive(suite, &mut vec![0; secret.len()], &secret, &cn, &sn).is_err(), "no AEAD");
        for encrypt in [false, true] {
            let ours = LegacyKeys::derive(suite, &secret, &cn, &sn, encrypt).unwrap();
            // The client derives the same material: its sending keys are our `remote`.
            let theirs = LegacyKeys::derive(suite, &secret, &cn, &sn, encrypt).unwrap();
            assert_eq!(ours.remote.sig_len(), suite.sym_signature_len());
            let sig = theirs.remote.sign_parts(&[b"head", b"er", b"body"]);
            assert_eq!(sig.as_ref().len(), suite.sym_signature_len());
            assert!(ours.remote.verify_parts(&[b"headerbody"], sig.as_ref()), "parts are concatenated");
            assert!(!ours.local.verify_parts(&[b"headerbody"], sig.as_ref()), "the two directions differ");
            // HMAC-SHA256 on P-256, HMAC-SHA384 on P-384, keyed with the first bytes of the material.
            let s = suite.sym_signature_len();
            let len = if encrypt { s + suite.sym_key_len() + 16 } else { s };
            let m = ecc::derive(suite, &secret, b"opcua-client", &cn, &sn, len);
            let alg = if s == 48 { aws_lc_rs::hmac::HMAC_SHA384 } else { aws_lc_rs::hmac::HMAC_SHA256 };
            let want = aws_lc_rs::hmac::sign(&aws_lc_rs::hmac::Key::new(alg, &m[..s]), b"headerbody");
            assert_eq!(sig.as_ref(), want.as_ref(), "{suite:?} encrypt={encrypt}");
            let mut data = [7u8; 32];
            assert_eq!(theirs.remote.encrypt(&mut data).is_ok(), encrypt, "Sign derives no encryption key");
            if encrypt {
                assert_ne!(data, [7u8; 32]);
                ours.remote.decrypt(&mut data).unwrap();
                assert_eq!(data, [7u8; 32]);
                assert!(ours.remote.decrypt(&mut [0u8; 17]).is_err(), "whole blocks only");
            }
        }
    }
}

#[test]
fn ecc_certificates_and_signatures() {
    for curve in CURVES {
        let (cert, key) = generate_self_signed_ecc(curve, "urn:test:ecc", "localhost").unwrap();
        let info = inspect(&cert).unwrap();
        assert_eq!(info.curve, Some(curve));
        assert_eq!(info.key_bits, 0, "no RSA modulus");
        assert_eq!(info.application_uri.as_deref(), Some("urn:test:ecc"));
        let suite = Suite { curve, cipher: Cipher::AesGcm };
        let signer = SigningKey::from_pkcs8(curve, &key).unwrap();
        let sig = signer.sign(b"OpenSecureChannel").unwrap();
        assert_eq!(sig.len(), suite.signature_len(), "{curve:?}: fixed-length r|s, or Ed25519");
        suite.verify(&info.rsa_public_key, b"OpenSecureChannel", &sig).unwrap();
        assert!(suite.verify(&info.rsa_public_key, b"OpenSecureChannel!", &sig).is_err());
        // The same check with aws-lc directly.
        let alg: &dyn signature::VerificationAlgorithm = match curve {
            Curve::NistP256 => &signature::ECDSA_P256_SHA256_FIXED,
            Curve::NistP384 => &signature::ECDSA_P384_SHA384_FIXED,
            Curve::Curve25519 => &signature::ED25519,
        };
        signature::UnparsedPublicKey::new(alg, &info.rsa_public_key).verify(b"OpenSecureChannel", &sig).unwrap();
        assert!(SigningKey::from_pkcs8(if curve == Curve::NistP256 { Curve::NistP384 } else { Curve::NistP256 }, &key)
            .is_err());
        // Channel-bound signatures hash certificates with the curve's hash.
        assert_eq!(suite.certificate_hash(&cert).len(), if curve == Curve::NistP384 { 48 } else { 32 });
    }
    let (rsa, _) = generate_self_signed("urn:test:rsa", "localhost").unwrap();
    assert_eq!(inspect(&rsa).unwrap().curve, None);
}

fn temp(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("miniua-step25-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn curve_file(curve: Curve) -> &'static str {
    match curve {
        Curve::NistP256 => "nistP256",
        Curve::NistP384 => "nistP384",
        Curve::Curve25519 => "curve25519",
    }
}

#[test]
fn one_certificate_per_curve() {
    let root = temp("own");
    let pki = Pki::open(&root, "urn:test:step25", "localhost", false).unwrap();
    assert_eq!(pki.ecc.len(), 3);
    for curve in CURVES {
        let path = root.join(format!("own/certs/fastua_{}.der", curve_file(curve)));
        assert!(path.exists(), "{}", path.display());
        assert!(root.join(format!("own/private/fastua_{}.pk8", curve_file(curve))).exists());
        let own = pki.ecc_own(curve).unwrap();
        assert_eq!(own.cert_der, std::fs::read(&path).unwrap());
        assert_eq!(own.thumbprint, miniua::crypto::thumbprint(&own.cert_der));
        assert_eq!(inspect(&own.cert_der).unwrap().curve, Some(curve));
        for suite in Suite::every().filter(|s| s.curve == curve) {
            assert_eq!(pki.certificate_for(Policy::Ecc(suite)), own.cert_der.as_slice());
        }
    }
    assert_eq!(pki.certificate_for(Policy::Basic256Sha256), pki.cert_der.as_slice());
    assert_eq!(pki.certificate_for(Policy::None), pki.cert_der.as_slice());

    // A restart loads the same certificates.
    let again = Pki::open(&root, "urn:test:step25", "localhost", false).unwrap();
    assert_eq!(again.ecc_own(Curve::NistP384).unwrap().cert_der, pki.ecc_own(Curve::NistP384).unwrap().cert_der);
    // A key that is not the certificate's is refused at start.
    let (_, other_key) = generate_self_signed_ecc(Curve::NistP256, "urn:x", "x").unwrap();
    std::fs::write(root.join("own/private/fastua_nistP256.pk8"), other_key).unwrap();
    let err = Pki::open(&root, "urn:test:step25", "localhost", false).err().expect("mismatched key");
    assert!(err.contains("does not match"), "{err}");
    let _ = std::fs::remove_dir_all(&root);
}

/// Starts a server offering every ECC policy (the deprecated ones too) and
/// Basic256Sha256, with chunks of 8 KB; returns its address and PKI root.
fn start(name: &str) -> (String, PathBuf) {
    use miniua::server::{Limits, Server, ServerConfig};
    let root = temp(name);
    let config_dir = Path::new(crate_dir!()).join("config");
    let info = miniua::address_space::ServerInfo { application_uri: "urn:test:step25".into(), ..Default::default() };
    let store = miniua::reload::Store::open(&config_dir, info).unwrap();
    let pki = Pki::open(&root.join("pki"), "urn:test:step25", "localhost", true).unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap().to_string();
    let mut config = ServerConfig::all_endpoints(addr.clone(), format!("opc.tcp://{addr}"));
    let ecc = config.endpoints.iter().filter(|(p, _)| p.is_ecc()).count();
    assert_eq!(ecc, 12, "all_endpoints offers the six AEAD suites in both modes");
    for s in Suite::LEGACY {
        config.endpoints.push((Policy::Ecc(s), Mode::Sign));
        config.endpoints.push((Policy::Ecc(s), Mode::SignAndEncrypt));
    }
    config.limits = Limits { buffer_size: 8192, ..Limits::default() };
    let server = Server::new(store, config, pki, miniua::users::Users::default());
    std::thread::spawn(move || server.serve(listener));
    (addr, root.join("pki"))
}

fn client_side(suite: Suite, mode: Mode) -> (fastua::crypto::Policy, fastua::crypto::Mode) {
    (fastua::crypto::Policy::from_uri(suite.uri()).unwrap(), fastua::crypto::Mode::from_u32(mode as u32).unwrap())
}

/// GetEndpoints needs no session: the body of the response.
fn get_endpoints(c: &mut Client) -> Vec<u8> {
    let (ty, body) = c
        .call(fastua::types::ids::GET_ENDPOINTS_REQUEST, |w| {
            w.str(None);
            w.null_array();
            w.null_array();
        })
        .unwrap();
    assert_eq!(ty, fastua::types::ids::GET_ENDPOINTS_RESPONSE);
    body.to_vec()
}

fn contains(haystack: &[u8], needle: &[u8]) -> bool {
    haystack.windows(needle.len()).any(|w| w == needle)
}

#[test]
fn secure_channels_with_every_ecc_policy() {
    let (addr, pki) = start("every");
    let url = format!("opc.tcp://{addr}");
    for curve in CURVES {
        let (cert, key) = fastua::pki::generate_self_signed_ecc(
            match curve {
                Curve::NistP256 => fastua::ecc::Curve::NistP256,
                Curve::NistP384 => fastua::ecc::Curve::NistP384,
                Curve::Curve25519 => fastua::ecc::Curve::Curve25519,
            },
            "urn:test:client",
            "localhost",
        )
        .unwrap();
        let server_cert = std::fs::read(pki.join(format!("own/certs/fastua_{}.der", curve_file(curve)))).unwrap();
        for suite in Suite::every().filter(|s| s.curve == curve) {
            for mode in [Mode::Sign, Mode::SignAndEncrypt] {
                let (p, m) = client_side(suite, mode);
                let mut c = Client::connect_secure(&addr, &url, p, m, &cert, &key, &server_cert)
                    .unwrap_or_else(|e| panic!("{suite:?} {mode:?}: {e}"));
                // The endpoint list is several chunks of 8 KB, each sealed on its own.
                let endpoints = get_endpoints(&mut c);
                assert!(endpoints.len() > 2 * 8192, "{} bytes", endpoints.len());
                assert!(contains(&endpoints, &server_cert), "each ECC endpoint carries its curve's certificate");
                assert!(contains(&endpoints, suite.uri().as_bytes()));
                // Renewal: new ephemeral keys, IKM chained (AEAD) or not (deprecated).
                c.open(1).unwrap_or_else(|e| panic!("renew {suite:?} {mode:?}: {e}"));
                // Same list; only the response header's timestamp differs.
                assert_eq!(get_endpoints(&mut c).len(), endpoints.len(), "{suite:?} {mode:?} after renewal");
                c.open(1).unwrap();
                assert_eq!(get_endpoints(&mut c).len(), endpoints.len());
                c.close().unwrap();
            }
        }
    }
}

#[test]
fn the_client_key_must_match_the_policy_curve() {
    let (addr, pki) = start("curves");
    let url = format!("opc.tcp://{addr}");
    let p384_cert = std::fs::read(pki.join("own/certs/fastua_nistP384.der")).unwrap();
    let suite = Suite { curve: Curve::NistP384, cipher: Cipher::AesGcm };
    let (p, m) = client_side(suite, Mode::SignAndEncrypt);
    let (p256, _) =
        fastua::pki::generate_self_signed_ecc(fastua::ecc::Curve::NistP256, "urn:test:client", "localhost").unwrap();
    let (p384, p384_key) =
        fastua::pki::generate_self_signed_ecc(fastua::ecc::Curve::NistP384, "urn:test:client", "localhost").unwrap();
    assert!(Client::connect_secure(&addr, &url, p, m, &p384, &p384_key, &p384_cert).is_ok(), "the right curve opens");
    // A P-256 certificate on a P-384 policy (the client signs with a P-384 key, the server
    // looks at the certificate's curve first).
    assert!(Client::connect_secure(&addr, &url, p, m, &p256, &p384_key, &p384_cert).is_err());
    // The receiver thumbprint names the curve's certificate: the RSA one does not open an ECC channel.
    let rsa_cert = std::fs::read(pki.join("own/certs/fastua.der")).unwrap();
    assert!(Client::connect_secure(&addr, &url, p, m, &p384, &p384_key, &rsa_cert).is_err());
    // The same server still opens RSA channels.
    let (rsa, rsa_key) = fastua::pki::generate_self_signed("urn:test:client", "localhost").unwrap();
    let (p, m) = (fastua::crypto::Policy::Basic256Sha256, fastua::crypto::Mode::SignAndEncrypt);
    let mut c = Client::connect_secure(&addr, &url, p, m, &rsa, &rsa_key, &rsa_cert).unwrap();
    assert!(!get_endpoints(&mut c).is_empty());
}
