//! Exercise R.1: NodeId::namespace, is_null, as_ns0 (src/node_id.rs).

use intro::node_id::NodeId;

#[test]
fn namespace_of_every_kind() {
    assert_eq!(NodeId::Numeric(3, 7).namespace(), 3);
    assert_eq!(NodeId::String(2, "Pump".into()).namespace(), 2);
    assert_eq!(NodeId::Guid(5, [1; 16]).namespace(), 5);
    assert_eq!(NodeId::Opaque(65535, Box::new([1, 2])).namespace(), 65535);
}

#[test]
fn null_node_ids_are_in_namespace_zero_only() {
    assert!(NodeId::Numeric(0, 0).is_null());
    assert!(NodeId::String(0, "".into()).is_null());
    assert!(NodeId::Guid(0, [0; 16]).is_null());
    assert!(NodeId::Opaque(0, Box::new([])).is_null());
    assert!(!NodeId::Numeric(2, 0).is_null());
    assert!(!NodeId::String(1, "".into()).is_null());
    assert!(!NodeId::Guid(3, [0; 16]).is_null());
    assert!(!NodeId::Opaque(4, Box::new([])).is_null());
    assert!(!NodeId::Numeric(0, 85).is_null());
    assert!(!NodeId::String(0, "x".into()).is_null());
    let mut g = [0; 16];
    g[15] = 1;
    assert!(!NodeId::Guid(0, g).is_null());
    assert!(!NodeId::Opaque(0, Box::new([0])).is_null());
}

#[test]
fn as_ns0_only_for_numeric_ids_of_namespace_zero() {
    assert_eq!(NodeId::Numeric(0, 631).as_ns0(), Some(631));
    assert_eq!(NodeId::Numeric(0, 0).as_ns0(), Some(0));
    assert_eq!(NodeId::Numeric(1, 631).as_ns0(), None);
    assert_eq!(NodeId::String(0, "631".into()).as_ns0(), None);
    assert_eq!(NodeId::Guid(0, [0; 16]).as_ns0(), None);
}
