//! Exercise R.6: Reader::array (src/codec.rs).

use intro::codec::{DecodeError, Reader};

fn le(n: i32) -> [u8; 4] {
    n.to_le_bytes()
}

#[test]
fn decodes_each_element_with_the_closure() {
    let mut bytes = le(3).to_vec();
    for v in [10u32, 20, 30] {
        bytes.extend_from_slice(&v.to_le_bytes());
    }
    bytes.push(0xFF);
    let mut r = Reader::new(&bytes);
    assert_eq!(r.array(4, |r| r.u32()), Ok(vec![10, 20, 30]));
    assert_eq!(r.remaining(), 1);
}

#[test]
fn null_and_empty_arrays_give_an_empty_vec() {
    let null = le(-1);
    assert_eq!(Reader::new(&null).array(4, |r| r.u32()), Ok(vec![]));
    let empty = le(0);
    assert_eq!(Reader::new(&empty).array(4, |r| r.u32()), Ok(vec![]));
}

#[test]
fn errors_come_back_to_the_caller() {
    // Two elements announced, one and a half present.
    let mut bytes = le(2).to_vec();
    bytes.extend_from_slice(&[1, 0, 0, 0, 2, 0]);
    assert_eq!(Reader::new(&bytes).array(1, |r| r.u32()), Err(DecodeError));
    // A hostile length: refused before allocating anything.
    let huge = le(i32::MAX);
    assert_eq!(Reader::new(&huge).array(1, |r| r.u8()), Err(DecodeError));
}

#[test]
fn the_closure_can_change_what_it_captures() {
    let mut bytes = le(4).to_vec();
    bytes.extend_from_slice(&[1, 0, 1, 1]);
    let mut seen = 0;
    let v = Reader::new(&bytes)
        .array(1, |r| {
            seen += 1;
            r.bool()
        })
        .unwrap();
    assert_eq!(v, vec![true, false, true, true]);
    assert_eq!(seen, 4);
}
