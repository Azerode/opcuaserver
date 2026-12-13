//! Exercise R.5: Display for NodeId (src/node_id.rs).

use intro::node_id::NodeId;

#[test]
fn text_forms() {
    assert_eq!(NodeId::Numeric(0, 85).to_string(), "i=85");
    assert_eq!(NodeId::Numeric(2, 1001).to_string(), "ns=2;i=1001");
    assert_eq!(format!("{}", NodeId::String(1, "a".into())), "ns=1;s=a");
    assert_eq!(NodeId::String(0, "Demo.Pump".into()).to_string(), "s=Demo.Pump");
    let g = [0x75, 0x7e, 0x08, 0x09, 0x5e, 0x8e, 0x9b, 0x49, 0x95, 0x4f, 0xf2, 0xa9, 0x60, 0x3d, 0xb2, 0x8a];
    assert_eq!(NodeId::Guid(3, g).to_string(), "ns=3;g=09087e75-8e5e-499b-954f-f2a9603db28a");
    assert_eq!(NodeId::Opaque(0, Box::new([1, 2, 3])).to_string(), "b=3");
    assert_eq!(NodeId::Opaque(4, Box::new([])).to_string(), "ns=4;b=0");
}

#[test]
fn width_and_padding_are_not_needed() {
    // `{}` inside another format string works once Display exists.
    assert_eq!(format!("[{}]", NodeId::Numeric(0, 1)), "[i=1]");
}
