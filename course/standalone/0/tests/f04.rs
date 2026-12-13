//! Exercise 0.4: parse_guid and format_guid (src/guid.rs).

use foundations::guid::{format_guid, parse_guid};

const TEXT: &str = "09087e75-8e5e-499b-954f-f2a9603db28a";
const WIRE: [u8; 16] = [0x75, 0x7e, 0x08, 0x09, 0x5e, 0x8e, 0x9b, 0x49, 0x95, 0x4f, 0xf2, 0xa9, 0x60, 0x3d, 0xb2, 0x8a];

#[test]
fn text_to_wire_order() {
    assert_eq!(parse_guid(TEXT), Some(WIRE));
    assert_eq!(parse_guid(&TEXT.to_uppercase()), Some(WIRE), "upper case hex is accepted");
    assert_eq!(parse_guid("00000000-0000-0000-0000-000000000000"), Some([0; 16]));
}

#[test]
fn wire_to_text() {
    assert_eq!(format_guid(&WIRE), TEXT);
    assert_eq!(format_guid(&[0; 16]), "00000000-0000-0000-0000-000000000000");
    let mut g = [0u8; 16];
    g[0] = 1;
    g[15] = 0x0f;
    assert_eq!(format_guid(&g), "00000001-0000-0000-0000-00000000000f");
}

#[test]
fn round_trip() {
    for seed in 0u8..=50 {
        let g: [u8; 16] = std::array::from_fn(|i| seed.wrapping_mul(37).wrapping_add(i as u8 * 11));
        assert_eq!(parse_guid(&format_guid(&g)), Some(g));
    }
}

#[test]
fn malformed_text_is_refused() {
    assert_eq!(parse_guid(""), None);
    assert_eq!(parse_guid("09087e758e5e499b954ff2a9603db28a"), None, "no dashes");
    assert_eq!(parse_guid("{09087e75-8e5e-499b-954f-f2a9603db28a}"), None, "braces");
    assert_eq!(parse_guid("09087e75-8e5e-499b-954f-f2a9603db28g"), None, "not hex");
    assert_eq!(parse_guid("09087e75-8e5e-499b-954f-f2a9603db28"), None, "too short");
    assert_eq!(parse_guid("09087e75--8e5e-499b-954f-f2a9603db28a"), None, "too long");
    assert_eq!(parse_guid("09087e75-8e5e-499b-954f-f2a9603d-b28a"), None, "five dashes, 31 digits");
    assert_eq!(parse_guid("é9087e75-8e5e-499b-954f-f2a9603db28"), None, "non-ASCII");
}
