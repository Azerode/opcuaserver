//! Exercise 0.3: Writer::u8, bool, bytes, string (src/codec.rs).

use foundations::codec::Writer;

#[test]
fn bytes_and_booleans() {
    let mut w = Writer::new();
    w.u8(0xAB);
    w.bool(true);
    w.bool(false);
    assert_eq!(w.as_bytes(), &[0xAB, 1, 0]);
}

#[test]
fn null_empty_and_full_byte_strings() {
    let mut w = Writer::new();
    w.bytes(None);
    assert_eq!(w.as_bytes(), &[0xFF, 0xFF, 0xFF, 0xFF], "null is the length -1");
    let mut w = Writer::new();
    w.bytes(Some(&[]));
    assert_eq!(w.as_bytes(), &[0, 0, 0, 0], "empty is the length 0, not null");
    let mut w = Writer::new();
    w.bytes(Some(&[9, 8, 7]));
    assert_eq!(w.as_bytes(), &[3, 0, 0, 0, 9, 8, 7]);
}

#[test]
fn strings_are_utf8_with_a_byte_length() {
    let mut w = Writer::new();
    w.string("héllo world");
    let mut expected = vec![0x0C, 0, 0, 0];
    expected.extend_from_slice("héllo world".as_bytes());
    assert_eq!(w.as_bytes(), &expected[..], "the length counts bytes, not characters");
    let mut w = Writer::new();
    w.string("");
    assert_eq!(w.as_bytes(), &[0, 0, 0, 0]);
}
