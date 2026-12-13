//! Exercise R.7: Node::property (src/address_space.rs).

use intro::address_space::*;

fn node(ns: u16, name: &str, refs: Vec<Ref>) -> Node {
    Node { browse_name: QualifiedName { ns, name: name.into() }, refs }
}

fn r(type_id: u32, target: usize, forward: bool) -> Ref {
    Ref { type_id, target, forward }
}

/// 0: a variable with a component, an inverse reference and two
/// properties; 1: its EURange (ns 0); 2: an EURange of namespace 2;
/// 3: a component also named EURange; 4: the owner of node 0.
fn space() -> AddressSpace {
    AddressSpace {
        nodes: vec![
            node(
                2,
                "Level",
                vec![
                    r(HAS_COMPONENT, 3, true),
                    r(HAS_PROPERTY, 4, false),
                    r(HAS_PROPERTY, 2, true),
                    r(HAS_PROPERTY, 1, true),
                ],
            ),
            node(0, "EURange", vec![r(HAS_PROPERTY, 0, false)]),
            node(2, "EURange", vec![]),
            node(0, "EURange", vec![]),
            node(0, "EngineeringUnits", vec![r(HAS_PROPERTY, 0, true)]),
        ],
    }
}

#[test]
fn finds_the_forward_has_property_of_namespace_zero() {
    let s = space();
    let p = s.node(0).property(&s, "EURange").expect("EURange not found");
    assert!(std::ptr::eq(p, s.node(1)), "found the wrong node: {p:?}");
}

#[test]
fn ignores_inverse_references_and_missing_names() {
    let s = space();
    assert!(s.node(0).property(&s, "EngineeringUnits").is_none(), "followed an inverse reference");
    assert!(s.node(0).property(&s, "Missing").is_none());
    assert!(s.node(1).property(&s, "Level").is_none(), "followed an inverse reference");
}

#[test]
fn the_result_borrows_from_the_space_not_from_the_node() {
    let s = space();
    let found = {
        let start = s.node(0).clone();
        start.property(&s, "EURange")
        // `start` is dropped here; the property lives on.
    };
    assert_eq!(&*found.unwrap().browse_name.name, "EURange");
}
