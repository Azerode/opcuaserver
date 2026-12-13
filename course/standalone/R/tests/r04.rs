//! Exercise R.4: aggregate::Config::decode and encode (src/aggregate.rs).

use intro::aggregate::Config;
use intro::codec::{DecodeError, Reader, Writer};

#[test]
fn decodes_the_five_fields_in_wire_order() {
    let bytes = [1, 0, 80, 20, 1, 0xAA];
    let mut r = Reader::new(&bytes);
    let c = Config::decode(&mut r).unwrap();
    assert_eq!(
        c,
        Config {
            use_server_defaults: true,
            treat_uncertain_as_bad: false,
            percent_bad: 80,
            percent_good: 20,
            sloped_extrapolation: true,
        }
    );
    assert_eq!(r.remaining(), 1, "decode must read exactly five bytes");
}

#[test]
fn encode_then_decode() {
    let c = Config {
        use_server_defaults: false,
        treat_uncertain_as_bad: true,
        percent_bad: 100,
        percent_good: 0,
        sloped_extrapolation: false,
    };
    let mut w = Writer::new();
    c.encode(&mut w);
    assert_eq!(w.as_bytes(), &[0, 1, 100, 0, 0]);
    assert_eq!(Config::decode(&mut Reader::new(w.as_bytes())), Ok(c));
}

#[test]
fn a_truncated_message_is_an_error_not_a_panic() {
    for len in 0..5 {
        let bytes = vec![1u8; len];
        assert_eq!(Config::decode(&mut Reader::new(&bytes)), Err(DecodeError), "{len} bytes");
    }
}
