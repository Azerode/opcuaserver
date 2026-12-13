//! Exercise R.2: NodeId::with_namespace (src/node_id.rs).

use intro::node_id::NodeId;

#[test]
fn every_kind_moves_to_the_new_namespace() {
    assert_eq!(NodeId::Numeric(0, 7).with_namespace(4), NodeId::Numeric(4, 7));
    assert_eq!(NodeId::String(0, "Pump".into()).with_namespace(2), NodeId::String(2, "Pump".into()));
    assert_eq!(NodeId::Guid(1, [9; 16]).with_namespace(0), NodeId::Guid(0, [9; 16]));
    assert_eq!(NodeId::Opaque(3, Box::new([1, 2, 3])).with_namespace(5), NodeId::Opaque(5, Box::new([1, 2, 3])));
}

#[test]
fn the_string_is_moved_not_copied() {
    let id = NodeId::String(0, "Line1.Pump.Speed".into());
    let before = match &id {
        NodeId::String(_, s) => s.as_ptr(),
        _ => unreachable!(),
    };
    let moved = id.with_namespace(2);
    let NodeId::String(ns, s) = &moved else { panic!("not a string NodeId: {moved:?}") };
    assert_eq!(*ns, 2);
    assert_eq!(&**s, "Line1.Pump.Speed");
    assert_eq!(s.as_ptr(), before, "the identifier was copied into a new allocation: move it instead of cloning it");
}
