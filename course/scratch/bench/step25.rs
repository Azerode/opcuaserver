//! Benchmark of step 25: the cryptography of the ECC policies, for your
//! crate (`miniua`) and for fastua: the AEAD that protects each message
//! (AES-GCM, ChaCha20-Poly1305) next to step 23's HMAC + AES-CBC, HKDF key
//! derivation, the ephemeral key agreement and the ECDSA / Ed25519
//! signatures of OpenSecureChannel. `cargo course scratch bench 25`.

mod common;

use common::{best_of, black_box, ns_per_op, report, Row};

macro_rules! measure {
    ($ua:ident, $keys:expr) => {{
        use $ua::ecc::*;
        let keys: &[(Curve, Vec<u8>); 3] = $keys;
        let gcm = Suite { curve: Curve::NistP256, cipher: Cipher::AesGcm };
        let chacha = Suite { curve: Curve::NistP256, cipher: Cipher::ChaChaPoly };
        let channel = |suite: Suite| {
            let server = Ephemeral::generate(suite).unwrap();
            let client = Ephemeral::generate(suite).unwrap();
            let (sn, cn) = (server.public.clone(), client.public.clone());
            let secret = server.agree(suite, &cn).unwrap();
            EccKeys::derive(suite, &mut vec![0; suite.secret_len()], &secret, &cn, &sn).unwrap()
        };
        let (k_gcm, k_chacha) = (channel(gcm), channel(chacha));
        let mut read = [0x5Au8; 150]; // a Read request: header, body
        let mut big = [0x5Au8; 1024];
        let mut seq = 0u32;
        let mut seal = |k: &EccKeys, data: &mut [u8], n: u64| {
            ns_per_op(n, || {
                seq = seq.wrapping_add(1);
                black_box(k.local.seal(1, seq, &[0; 16], black_box(&mut *data)).unwrap());
            })
        };
        let gcm_150 = seal(&k_gcm, &mut read, 2_000_000);
        let gcm_1k = seal(&k_gcm, &mut big, 500_000);
        let chacha_150 = seal(&k_chacha, &mut read, 2_000_000);
        let sign_only = seal(&k_gcm, &mut [], 2_000_000);
        let derive = ns_per_op(100_000, || {
            black_box(derive(gcm, black_box(&[7u8; 32]), b"opcua-server", &[1; 64], &[2; 64], 28));
        });
        let agree = |suite: Suite, n| {
            let peer = Ephemeral::generate(suite).unwrap().public;
            ns_per_op(n, || {
                let e = Ephemeral::generate(suite).unwrap();
                black_box(e.agree(suite, &peer).unwrap());
            })
        };
        let x25519 = agree(Suite { curve: Curve::Curve25519, cipher: Cipher::AesGcm }, 5_000);
        let p256 = agree(gcm, 5_000);
        let p384 = agree(Suite { curve: Curve::NistP384, cipher: Cipher::AesGcm }, 1_000);
        let sign = |curve: Curve, n| {
            let der = &keys.iter().find(|k| k.0 == curve).unwrap().1;
            let key = SigningKey::from_pkcs8(curve, der).unwrap();
            ns_per_op(n, || {
                black_box(key.sign(black_box(b"OpenSecureChannel")).unwrap());
            })
        };
        let ed25519 = sign(Curve::Curve25519, 10_000);
        let ecdsa256 = sign(Curve::NistP256, 10_000);
        let ecdsa384 = sign(Curve::NistP384, 2_000);
        let us = |ns: f64| ns / 1000.0;
        [
            gcm_150,
            chacha_150,
            sign_only,
            gcm_1k,
            derive,
            us(x25519),
            us(p256),
            us(p384),
            us(ed25519),
            us(ecdsa256),
            us(ecdsa384),
        ]
    }};
}

fn main() {
    use rcgen::*;
    let pkcs8 = |alg| KeyPair::generate_for(alg).unwrap().serialize_der();
    let fast_keys = [
        (fastua::ecc::Curve::NistP256, pkcs8(&PKCS_ECDSA_P256_SHA256)),
        (fastua::ecc::Curve::NistP384, pkcs8(&PKCS_ECDSA_P384_SHA384)),
        (fastua::ecc::Curve::Curve25519, pkcs8(&PKCS_ED25519)),
    ];
    let your_keys = [
        (miniua::ecc::Curve::NistP256, fast_keys[0].1.clone()),
        (miniua::ecc::Curve::NistP384, fast_keys[1].1.clone()),
        (miniua::ecc::Curve::Curve25519, fast_keys[2].1.clone()),
    ];
    let fastua = measure!(fastua, &fast_keys);
    let yours = measure!(miniua, &your_keys);
    let (yours, fastua) = (best_of(yours, measure!(miniua, &your_keys)), best_of(fastua, measure!(fastua, &fast_keys)));
    let what = [
        ("AES-128-GCM seal, 150 bytes", "ns"),
        ("ChaCha20-Poly1305 seal, 150 bytes", "ns"),
        ("AES-128-GCM tag only (Sign mode)", "ns"),
        ("AES-128-GCM seal, 1 KB", "ns"),
        ("HKDF-SHA256, 28 bytes (one direction)", "ns"),
        ("X25519 key pair + agreement", "us"),
        ("ECDH P-256 key pair + agreement", "us"),
        ("ECDH P-384 key pair + agreement", "us"),
        ("Ed25519 sign", "us"),
        ("ECDSA P-256 sign", "us"),
        ("ECDSA P-384 sign", "us"),
    ];
    let rows: Vec<Row> = what
        .iter()
        .zip(yours.iter().zip(fastua))
        .map(|(&(what, unit), (&yours, fastua))| Row { what, unit, yours, fastua })
        .collect();
    report("Step 25: the ECC policies", &rows);
    println!(
        "\nCompare the first lines with step 23 (HMAC ~160 ns + AES-CBC for a signed and encrypted Read): one AEAD"
    );
    println!("pass replaces both. The lines in us run aws-lc's own code in both columns: differences there are noise.");
}
