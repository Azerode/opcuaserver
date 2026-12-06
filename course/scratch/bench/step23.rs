//! Benchmark of step 23: the cryptography of the RSA policies, for your
//! crate (`miniua`) and for fastua: the HMAC of a Read-sized message with
//! precomputed key states (against aws-lc's HMAC, which hashes the key pads
//! on every call), AES-CBC per policy, key derivation, RSA signatures and
//! decryption. `cargo course scratch bench 23`.

mod common;

use aws_lc_rs::encoding::AsDer;
use common::{best_of, black_box, ns_per_op, report, Row};

macro_rules! measure {
    ($ua:ident, $pkcs8:expr, $pkcs8_4096:expr) => {{
        use $ua::crypto::*;
        let msg = [0x5Au8; 150]; // a signed Read request: header, body, padding
        let key = [0x42u8; 32];
        let ours = HmacSha256::new(&key);
        let hmac = ns_per_op(2_000_000, || {
            black_box(ours.mac(&[black_box(&msg[..8]), black_box(&msg[8..])]));
        });
        let theirs = aws_lc_rs::hmac::Key::new(aws_lc_rs::hmac::HMAC_SHA256, &key);
        let aws_hmac = ns_per_op(2_000_000, || {
            black_box(aws_lc_rs::hmac::sign(&theirs, black_box(&msg)));
        });
        let k128 = SymKeys::derive(Policy::Aes128Sha256RsaOaep, &[1; 32], &[2; 32]).unwrap();
        let k256 = SymKeys::derive(Policy::Basic256Sha256, &[1; 32], &[2; 32]).unwrap();
        let mut block = [0u8; 1024];
        let aes128 = ns_per_op(500_000, || k128.encrypt(black_box(&mut block)).unwrap());
        let aes256 = ns_per_op(500_000, || k256.encrypt(black_box(&mut block)).unwrap());
        let derive = ns_per_op(50_000, || {
            black_box(ChannelKeys::derive(Policy::Basic256Sha256, &[1; 32], &[2; 32]).unwrap());
        });
        let key = PrivateKey::from_pkcs8($pkcs8).unwrap();
        let pkcs1 = ns_per_op(300, || {
            black_box(Policy::Basic256Sha256.asym_sign(&key.sign, b"OpenSecureChannel").unwrap());
        });
        let pss = ns_per_op(300, || {
            black_box(Policy::Aes256Sha256RsaPss.asym_sign(&key.sign, b"OpenSecureChannel").unwrap());
        });
        let sig = Policy::Basic256Sha256.asym_sign(&key.sign, b"x").unwrap();
        let verify = ns_per_op(10_000, || {
            Policy::Basic256Sha256.asym_verify(key.public_key_der(), b"x", &sig).unwrap();
        });
        let spki = key.decrypt.public_key().as_der().unwrap();
        let mut cipher = Vec::new();
        Policy::Basic256Sha256.asym_encrypt(spki.as_ref(), &[7; 200], &mut cipher).unwrap();
        let mut out = Vec::new();
        let decrypt = ns_per_op(300, || {
            out.clear();
            Policy::Basic256Sha256.asym_decrypt(&key.decrypt, &cipher, &mut out).unwrap();
        });
        let big = PrivateKey::from_pkcs8($pkcs8_4096).unwrap();
        let sign_4096 = ns_per_op(50, || {
            black_box(Policy::Basic256Sha256.asym_sign(&big.sign, b"OpenSecureChannel").unwrap());
        });
        let us = |ns: f64| ns / 1000.0;
        [hmac, aws_hmac, aes128, aes256, us(derive), us(pkcs1), us(pss), us(verify), us(decrypt), us(sign_4096)]
    }};
}

fn main() {
    let gen = |bits| aws_lc_rs::rsa::KeyPair::generate(bits).unwrap().as_der().unwrap().as_ref().to_vec();
    let (k2048, k4096) = (gen(aws_lc_rs::rsa::KeySize::Rsa2048), gen(aws_lc_rs::rsa::KeySize::Rsa4096));
    let fastua = measure!(fastua, &k2048, &k4096);
    let yours = measure!(miniua, &k2048, &k4096);
    let (yours, fastua) =
        (best_of(yours, measure!(miniua, &k2048, &k4096)), best_of(fastua, measure!(fastua, &k2048, &k4096)));
    let what = [
        ("HMAC-SHA256 of 150 bytes, precomputed", "ns"),
        ("the same with aws-lc's hmac::sign", "ns"),
        ("AES-128-CBC, 1 KB", "ns"),
        ("AES-256-CBC, 1 KB", "ns"),
        ("ChannelKeys::derive (both directions)", "us"),
        ("RSA-2048 sign, PKCS#1 v1.5", "us"),
        ("RSA-2048 sign, PSS", "us"),
        ("RSA-2048 verify", "us"),
        ("RSA-2048 OAEP decrypt, 1 block", "us"),
        ("RSA-4096 sign, PKCS#1 v1.5", "us"),
    ];
    let rows: Vec<Row> = what
        .iter()
        .zip(yours.iter().zip(fastua))
        .map(|(&(what, unit), (&yours, fastua))| Row { what, unit, yours, fastua })
        .collect();
    report("Step 23: the RSA policies", &rows);
    println!("\nThe second line and the RSA lines run aws-lc's own code in both columns: the second is the yardstick");
    println!(
        "for the first, and a difference on an RSA line is the machine (clock speed, other processes), not your code."
    );
}
