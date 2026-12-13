//! Exercise 0.2: Reader::take, u8, bool (src/codec.rs).

use foundations::codec::{DecodeError, Reader};

#[test]
fn take_returns_the_next_bytes_and_advances() {
    let buf = [1, 2, 3, 4, 5];
    let mut r = Reader::new(&buf);
    assert_eq!(r.take(2), Ok(&buf[0..2]));
    assert_eq!(r.remaining(), 3);
    assert_eq!(r.take(0), Ok(&[][..]));
    assert_eq!(r.take(3), Ok(&buf[2..5]));
    assert_eq!(r.remaining(), 0);
    assert_eq!(r.take(1), Err(DecodeError));
}

#[test]
fn hostile_lengths_are_errors_not_panics() {
    let buf = [0u8; 8];
    let mut r = Reader::new(&buf);
    assert_eq!(r.take(9), Err(DecodeError));
    assert_eq!(r.take(usize::MAX), Err(DecodeError));
    r.take(3).unwrap();
    assert_eq!(r.take(usize::MAX - 1), Err(DecodeError));
    assert_eq!(r.remaining(), 5, "a failed take must not move the position");
}

#[test]
fn the_slice_outlives_the_reader() {
    let buf = *b"hello world";
    let word;
    {
        let mut r = Reader::new(&buf);
        word = r.take(5).unwrap();
        r.take(1).unwrap();
    }
    assert_eq!(word, b"hello");
}

#[test]
fn bytes_and_booleans() {
    let buf = [0x7F, 0, 1, 2, 0xFF];
    let mut r = Reader::new(&buf);
    assert_eq!(r.u8(), Ok(0x7F));
    assert_eq!(r.bool(), Ok(false));
    assert_eq!(r.bool(), Ok(true));
    assert_eq!(r.bool(), Ok(true), "any non-zero byte is true");
    assert_eq!(r.u8(), Ok(0xFF));
    assert_eq!(r.u8(), Err(DecodeError));
    assert_eq!(r.bool(), Err(DecodeError));
}

#[test]
fn integers_built_on_take() {
    let buf = [0x0C, 0, 0, 0, 0xFF, 0xFF, 0xFF, 0xFF, 1];
    let mut r = Reader::new(&buf);
    assert_eq!(r.u32(), Ok(12));
    assert_eq!(r.i32(), Ok(-1));
    assert_eq!(r.i32(), Err(DecodeError));
}
