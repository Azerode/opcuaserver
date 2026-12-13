//! Exercise R.3: Mode::from_u32, Policy::from_uri, Policy::uri
//! (src/security.rs).

use intro::security::*;

#[test]
fn modes_from_numbers() {
    assert_eq!(Mode::from_u32(1), Some(Mode::None));
    assert_eq!(Mode::from_u32(2), Some(Mode::Sign));
    assert_eq!(Mode::from_u32(3), Some(Mode::SignAndEncrypt));
    assert_eq!(Mode::from_u32(0), None);
    assert_eq!(Mode::from_u32(4), None);
    assert_eq!(Mode::from_u32(u32::MAX), None);
}

#[test]
fn policies_from_uris() {
    assert_eq!(Policy::from_uri(URI_NONE), Some(Policy::None));
    assert_eq!(Policy::from_uri(URI_BASIC256SHA256), Some(Policy::Basic256Sha256));
    assert_eq!(Policy::from_uri(URI_AES128_SHA256_RSAOAEP), Some(Policy::Aes128Sha256RsaOaep));
    assert_eq!(Policy::from_uri(URI_AES256_SHA256_RSAPSS), Some(Policy::Aes256Sha256RsaPss));
    assert_eq!(Policy::from_uri(URI_ECC_NISTP256), Some(Policy::Ecc(Curve::NistP256)));
    assert_eq!(Policy::from_uri(URI_ECC_NISTP384), Some(Policy::Ecc(Curve::NistP384)));
    assert_eq!(Policy::from_uri("http://opcfoundation.org/UA/SecurityPolicy#Basic128Rsa15"), None);
    assert_eq!(Policy::from_uri(""), None);
}

#[test]
fn uri_round_trip() {
    let all = [
        Policy::None,
        Policy::Basic256Sha256,
        Policy::Aes128Sha256RsaOaep,
        Policy::Aes256Sha256RsaPss,
        Policy::Ecc(Curve::NistP256),
        Policy::Ecc(Curve::NistP384),
    ];
    for p in all {
        assert_eq!(Policy::from_uri(p.uri()), Some(p), "{p:?}");
    }
    assert_eq!(Policy::Basic256Sha256.uri(), URI_BASIC256SHA256);
    assert_eq!(Policy::Ecc(Curve::NistP384).uri(), URI_ECC_NISTP384);
}
