//! Benchmark of step 24: the PKI, for your crate (`miniua`) and for
//! fastua: splitting a chain, inspecting a certificate, and validating a
//! self-signed client, a CA-issued client with its revocation list, and the
//! same with a crowded trust list. `cargo course scratch bench 24`.

mod common;

use aws_lc_rs::encoding::AsDer;
use common::{best_of, black_box, ns_per_op, report, Row};
use rcgen::*;
use std::path::{Path, PathBuf};

fn rsa_key() -> KeyPair {
    let kp = aws_lc_rs::rsa::KeyPair::generate(aws_lc_rs::rsa::KeySize::Rsa2048).unwrap();
    let der = kp.as_der().unwrap().as_ref().to_vec();
    KeyPair::from_pkcs8_der_and_sign_algo(&der.as_slice().into(), &PKCS_RSA_SHA256).unwrap()
}

fn leaf(uri: &str, serial: u8) -> CertificateParams {
    let mut p = CertificateParams::new(vec!["localhost".to_string()]).unwrap();
    p.distinguished_name.push(DnType::CommonName, uri);
    p.subject_alt_names.push(SanType::URI(uri.try_into().unwrap()));
    p.key_usages = vec![KeyUsagePurpose::DigitalSignature, KeyUsagePurpose::KeyEncipherment];
    p.serial_number = Some(SerialNumber::from_slice(&[serial]));
    p
}

/// Certificates used by every measure: a self-signed client, a CA with a
/// client it issued and its revocation list, and 20 unrelated certificates.
struct Fixture {
    self_signed: Vec<u8>,
    ca: Vec<u8>,
    issued: Vec<u8>,
    crl: Vec<u8>,
    crowd: Vec<Vec<u8>>,
}

fn fixture() -> Fixture {
    let self_signed = leaf("urn:bench:self", 1).self_signed(&rsa_key()).unwrap().der().to_vec();
    let ca_key = KeyPair::generate().unwrap();
    let mut params = CertificateParams::new(Vec::<String>::new()).unwrap();
    params.distinguished_name.push(DnType::CommonName, "Bench CA");
    params.is_ca = IsCa::Ca(BasicConstraints::Unconstrained);
    params.key_usages = vec![KeyUsagePurpose::KeyCertSign, KeyUsagePurpose::CrlSign];
    let ca = params.self_signed(&ca_key).unwrap().der().to_vec();
    let issuer = Issuer::new(params, ca_key);
    let issued = leaf("urn:bench:issued", 2).signed_by(&rsa_key(), &issuer).unwrap().der().to_vec();
    let now = time::OffsetDateTime::now_utc();
    let crl = CertificateRevocationListParams {
        this_update: now - time::Duration::hours(1),
        next_update: now + time::Duration::days(30),
        crl_number: SerialNumber::from_slice(&[1]),
        issuing_distribution_point: None,
        revoked_certs: vec![],
        key_identifier_method: KeyIdMethod::Sha256,
    }
    .signed_by(&issuer)
    .unwrap()
    .der()
    .to_vec();
    let crowd = (0..20u8)
        .map(|i| {
            let p = leaf(&format!("urn:bench:other{i}"), 10 + i);
            p.self_signed(&KeyPair::generate().unwrap()).unwrap().der().to_vec()
        })
        .collect();
    Fixture { self_signed, ca, issued, crl, crowd }
}

fn store(name: &str, files: &[(&str, &[u8])]) -> PathBuf {
    let root = std::env::temp_dir().join(format!("miniua-bench24-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    for (path, data) in files {
        let p = root.join(path);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, data).unwrap();
    }
    root
}

macro_rules! measure {
    ($ua:ident, $f:expr) => {{
        use $ua::pki::*;
        let f: &Fixture = $f;
        let mut both = f.issued.clone();
        both.extend_from_slice(&f.ca);
        let split = ns_per_op(2_000_000, || {
            black_box(split_chain(black_box(&both)).unwrap());
        });
        let inspected = ns_per_op(20_000, || {
            black_box(inspect(black_box(&f.self_signed)).unwrap());
        });
        let tag = stringify!($ua);
        let own = store(&format!("{tag}-own"), &[("trusted/certs/client.der", &f.self_signed)]);
        let ts = TrustStore::new(&own).unwrap();
        let self_signed = ns_per_op(5_000, || ts.validate(&[black_box(&f.self_signed)], true).unwrap());
        let ca = store(&format!("{tag}-ca"), &[("trusted/certs/ca.der", &f.ca), ("trusted/crl/ca.crl", &f.crl)]);
        let ts = TrustStore::new(&ca).unwrap();
        let issued = ns_per_op(5_000, || ts.validate(&[black_box(&f.issued)], true).unwrap());
        let mut files: Vec<(String, &[u8])> =
            vec![("trusted/certs/ca.der".into(), &f.ca), ("trusted/crl/ca.crl".into(), &f.crl)];
        for (i, c) in f.crowd.iter().enumerate() {
            files.push((format!("trusted/certs/other{i:02}.der"), c));
        }
        let files: Vec<(&str, &[u8])> = files.iter().map(|(p, d)| (p.as_str(), *d)).collect();
        let crowded = store(&format!("{tag}-crowd"), &files);
        let ts = TrustStore::new(&crowded).unwrap();
        let crowd = ns_per_op(2_000, || ts.validate(&[black_box(&f.issued)], true).unwrap());
        let dirs: Vec<PathBuf> =
            ["trusted/certs", "issuers/certs", "trusted/crl", "issuers/crl"].iter().map(|d| crowded.join(d)).collect();
        let stats = ns_per_op(20_000, || {
            for d in &dirs {
                black_box(std::fs::metadata(Path::new(d)).and_then(|m| m.modified()).ok());
            }
        });
        for root in [own, ca, crowded] {
            let _ = std::fs::remove_dir_all(root);
        }
        let us = |ns: f64| ns / 1000.0;
        [split, us(inspected), us(self_signed), us(issued), us(crowd), us(stats)]
    }};
}

fn main() {
    let f = fixture();
    let fastua = measure!(fastua, &f);
    let yours = measure!(miniua, &f);
    let (yours, fastua) = (best_of(yours, measure!(miniua, &f)), best_of(fastua, measure!(fastua, &f)));
    let what = [
        ("split_chain, leaf + CA", "ns"),
        ("inspect, RSA-2048 certificate", "us"),
        ("validate a trusted self-signed client", "us"),
        ("validate a CA-issued client + CRL", "us"),
        ("the same, 20 more trusted certificates", "us"),
        ("the 4 directory stats of each validate", "us"),
    ];
    let rows: Vec<Row> = what
        .iter()
        .zip(yours.iter().zip(fastua))
        .map(|(&(what, unit), (&yours, fastua))| Row { what, unit, yours, fastua })
        .collect();
    report("Step 24: the PKI", &rows);
    println!("\nValidation runs once per OpenSecureChannel and once per X.509 user, never per request: microseconds");
    println!("are fine here. The last line is the file system's cost, the same code in both columns.");
}
