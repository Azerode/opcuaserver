//! Step 1: the primitive types of the UA Binary encoding.
//!
//! The expected bytes come from the specification (Part 6 §5.2.2) and from
//! the encoder of fastua, which the tests use as a reference.

use miniua::codec::{Reader, Writer};

/// Bytes written by our encoder.
fn ours(f: impl FnOnce(&mut Writer)) -> Vec<u8> {
    let mut buf = Vec::new();
    f(&mut Writer::new(&mut buf));
    buf
}

/// Bytes written by the encoder of fastua.
fn reference(f: impl FnOnce(&mut fastua::codec::Writer)) -> Vec<u8> {
    let mut buf = Vec::new();
    f(&mut fastua::codec::Writer::new(&mut buf));
    buf
}

#[test]
fn numbers_are_little_endian() {
    assert_eq!(ours(|w| w.u32(0x1234_5678)), [0x78, 0x56, 0x34, 0x12]);
    assert_eq!(ours(|w| w.i16(-2)), [0xFE, 0xFF]);
    assert_eq!(ours(|w| w.u8(0xAB)), [0xAB]);
    assert_eq!(ours(|w| w.i8(-1)), [0xFF]);
    assert_eq!(ours(|w| w.f32(1.0)), [0x00, 0x00, 0x80, 0x3F]);
    assert_eq!(ours(|w| w.f64(-2.5)), [0, 0, 0, 0, 0, 0, 0x04, 0xC0]);
    assert_eq!(ours(|w| w.i64(-1)), [0xFF; 8]);
    assert_eq!(ours(|w| w.u64(1)), [1, 0, 0, 0, 0, 0, 0, 0]);
    assert_eq!(ours(|w| w.u16(0x0102)), [0x02, 0x01]);
    assert_eq!(ours(|w| w.i32(-2)), [0xFE, 0xFF, 0xFF, 0xFF]);
    assert_eq!(ours(|w| w.bool(true)), [1]);
    assert_eq!(ours(|w| w.bool(false)), [0]);
}

#[test]
fn same_bytes_as_fastua() {
    let a = ours(|w| {
        w.u8(7);
        w.i16(-300);
        w.u16(65000);
        w.i32(i32::MIN);
        w.u32(u32::MAX);
        w.i64(-123_456_789_012);
        w.u64(u64::MAX - 1);
        w.f32(3.25);
        w.f64(f64::MIN_POSITIVE);
    });
    let b = reference(|w| {
        w.u8(7);
        w.i16(-300);
        w.u16(65000);
        w.i32(i32::MIN);
        w.u32(u32::MAX);
        w.i64(-123_456_789_012);
        w.u64(u64::MAX - 1);
        w.f32(3.25);
        w.f64(f64::MIN_POSITIVE);
    });
    assert_eq!(a, b);
}

#[test]
fn strings_and_byte_strings() {
    assert_eq!(ours(|w| w.string("abc")), [3, 0, 0, 0, b'a', b'b', b'c']);
    assert_eq!(ours(|w| w.str(None)), [0xFF; 4], "a null string has length -1");
    assert_eq!(ours(|w| w.str(Some(""))), [0; 4], "an empty string has length 0");
    assert_eq!(ours(|w| w.string("é")), [2, 0, 0, 0, 0xC3, 0xA9], "the length counts UTF-8 bytes");
    assert_eq!(ours(|w| w.bytes(Some(&[1, 2]))), [2, 0, 0, 0, 1, 2]);
    assert_eq!(ours(|w| w.bytes(None)), [0xFF; 4]);
    let text = "Hot水 ünïcödé";
    assert_eq!(ours(|w| w.string(text)), reference(|w| w.string(text)));
}

#[test]
fn guid_raw_and_patch() {
    let g: [u8; 16] = std::array::from_fn(|i| i as u8);
    assert_eq!(ours(|w| w.guid(&g)), g);
    let buf = ours(|w| {
        w.raw(b"MSGF");
        w.u32(0);
        w.raw(&[9, 9]);
        let len = w.len() as u32;
        w.patch_u32(4, len);
    });
    assert_eq!(buf, [b'M', b'S', b'G', b'F', 10, 0, 0, 0, 9, 9]);
}

#[test]
fn reads_what_fastua_writes() {
    let buf = reference(|w| {
        w.u8(1);
        w.bool(true);
        w.i16(-7);
        w.u32(70_000);
        w.i64(-5);
        w.f64(0.1);
        w.string("hello");
        w.str(None);
        w.bytes(Some(&[0xDE, 0xAD]));
    });
    let mut r = Reader::new(&buf);
    assert_eq!(r.u8(), Ok(1));
    assert_eq!(r.bool(), Ok(true));
    assert_eq!(r.i16(), Ok(-7));
    assert_eq!(r.u32(), Ok(70_000));
    assert_eq!(r.i64(), Ok(-5));
    assert_eq!(r.f64(), Ok(0.1));
    assert_eq!(r.str(), Ok(Some("hello")));
    assert_eq!(r.str(), Ok(None));
    assert_eq!(r.bytes(), Ok(Some(&[0xDE, 0xAD][..])));
    assert_eq!(r.remaining(), 0);
    assert_eq!(r.position(), buf.len());
}

#[test]
fn any_non_zero_byte_is_true() {
    assert_eq!(Reader::new(&[2]).bool(), Ok(true));
    assert_eq!(Reader::new(&[0]).bool(), Ok(false));
}

#[test]
fn truncated_input_is_an_error_not_a_panic() {
    assert!(Reader::new(&[1, 2, 3]).u32().is_err());
    assert!(Reader::new(&[]).u8().is_err());
    assert!(Reader::new(&[1, 0, 0, 0]).i64().is_err());
    // A string announcing 5 bytes, with 2.
    assert!(Reader::new(&[5, 0, 0, 0, b'a', b'b']).str().is_err());
    // A failed read leaves the reader where it was.
    let mut r = Reader::new(&[1, 2, 3]);
    assert!(r.u32().is_err());
    assert_eq!(r.u16(), Ok(0x0201));
}

#[test]
fn lengths_are_checked_before_allocating() {
    // 2^31 - 1 bytes announced: must fail at once, without allocating 2 GB.
    assert!(Reader::new(&[0xFF, 0xFF, 0xFF, 0x7F, 1, 2]).bytes().is_err());
    // An array of 1000 elements of at least 4 bytes cannot fit in 8 bytes.
    let mut buf = 1000i32.to_le_bytes().to_vec();
    buf.extend_from_slice(&[0; 8]);
    assert!(Reader::new(&buf).array(4, |r| r.u32()).is_err());
    // Other negative lengths are null too.
    assert_eq!(Reader::new(&[0xFE, 0xFF, 0xFF, 0xFF]).bytes(), Ok(None));
}

#[test]
fn invalid_utf8_is_an_error() {
    assert!(Reader::new(&[2, 0, 0, 0, 0xC3, 0x28]).str().is_err());
}

#[test]
fn arrays() {
    let a = ours(|w| w.array(&[1u32, 2, 3], |w, x| w.u32(*x)));
    let b = reference(|w| {
        w.i32(3);
        w.u32(1);
        w.u32(2);
        w.u32(3);
    });
    assert_eq!(a, b);
    assert_eq!(Reader::new(&a).array(4, |r| r.u32()), Ok(vec![1, 2, 3]));
    assert_eq!(Reader::new(&[0xFF; 4]).array(4, |r| r.u32()), Ok(vec![]), "a null array reads as empty");
    let names = ours(|w| w.array(&["a", "bc"], |w, s| w.string(s)));
    assert_eq!(Reader::new(&names).array(4, |r| r.string()), Ok(vec!["a".to_string(), "bc".to_string()]));
}
