//! Exercise 0.5: encode_base64 and decode_base64 (src/base64.rs).

use foundations::base64::{decode_base64, encode_base64};

#[test]
fn encodes_with_padding() {
    assert_eq!(encode_base64(&[]), "");
    assert_eq!(encode_base64(&[0, 1, 2, 3, 4]), "AAECAwQ=");
    assert_eq!(encode_base64(b"f"), "Zg==");
    assert_eq!(encode_base64(b"fo"), "Zm8=");
    assert_eq!(encode_base64(b"foo"), "Zm9v");
    assert_eq!(encode_base64(b"foobar"), "Zm9vYmFy");
    assert_eq!(encode_base64(&[0xFB, 0xFF, 0xBF]), "+/+/");
}

#[test]
fn decodes_padded_and_unpadded() {
    assert_eq!(decode_base64(""), Some(vec![]));
    assert_eq!(decode_base64("AAECAwQ="), Some(vec![0, 1, 2, 3, 4]));
    assert_eq!(decode_base64("AAECAwQ"), Some(vec![0, 1, 2, 3, 4]));
    assert_eq!(decode_base64("Zg=="), Some(b"f".to_vec()));
    assert_eq!(decode_base64("Zm8="), Some(b"fo".to_vec()));
    assert_eq!(decode_base64("Zm9vYmFy"), Some(b"foobar".to_vec()));
    assert_eq!(decode_base64("+/+/"), Some(vec![0xFB, 0xFF, 0xBF]));
}

#[test]
fn refuses_what_is_not_base64() {
    assert_eq!(decode_base64("Zm9v!"), None, "character outside the alphabet");
    assert_eq!(decode_base64("Zm9v-_"), None, "the URL-safe alphabet is not accepted");
    assert_eq!(decode_base64("Z"), None, "a last group of one character");
    assert_eq!(decode_base64("Zm9vY"), None, "a last group of one character");
}

#[test]
fn round_trip_every_length() {
    let data: Vec<u8> = (0..=255).collect();
    for n in 0..data.len() {
        assert_eq!(decode_base64(&encode_base64(&data[..n])), Some(data[..n].to_vec()), "{n} bytes");
    }
}
