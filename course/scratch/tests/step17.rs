//! Step 17: the indexed address space: namespace 0 built and merged with
//! the NodeSet, references by index, direct lookup of numeric NodeIds.

use miniua::address_space::*;
use miniua::codec::Reader;
use miniua::types::*;
use std::collections::{HashSet, VecDeque};
use std::sync::{Arc, OnceLock};

fn space() -> &'static AddressSpace {
    static SPACE: OnceLock<AddressSpace> = OnceLock::new();
    SPACE.get_or_init(|| {
        let mut registry = NamespaceRegistry::new("urn:test:step17");
        build(&[], &mut registry, None, Arc::new(ServerInfo::default()), 7).unwrap()
    })
}

fn node(id: u32) -> &'static Node {
    space().get(&NodeId::ns0(id)).unwrap_or_else(|| panic!("no node i={id}"))
}

fn value(id: u32) -> &'static ValueSource {
    match &node(id).kind {
        NodeKind::Variable { value, .. } => value,
        _ => panic!("i={id} is not a variable"),
    }
}

#[test]
fn namespace_zero_is_complete() {
    let s = space();
    assert!(s.len() > 5000, "{} nodes", s.len());
    assert!(!s.is_empty());
    assert_eq!(s.generation, 7);
    assert_eq!(s.namespaces.len(), 2);
    assert_eq!(&*s.namespaces[0], NS0_URI);
    assert_eq!(&*s.namespaces[1], "urn:test:step17");
    assert_eq!(NS0_URI, "http://opcfoundation.org/UA/");
    for (id, class) in [
        (ids::ROOT_FOLDER, NodeClass::Object),
        (ids::OBJECTS_FOLDER, NodeClass::Object),
        (ids::TYPES_FOLDER, NodeClass::Object),
        (ids::SERVER, NodeClass::Object),
        (ids::SERVER_SERVER_STATUS, NodeClass::Variable),
        (ids::FOLDER_TYPE, NodeClass::ObjectType),
        (ids::BASE_DATA_VARIABLE_TYPE, NodeClass::VariableType),
        (11, NodeClass::DataType),
        (ids::HAS_COMPONENT, NodeClass::ReferenceType),
    ] {
        assert_eq!(node(id).class(), class, "i={id}");
    }
}

#[test]
fn find_by_index() {
    let s = space();
    // Every node is found at its own index.
    for (i, n) in s.nodes.iter().enumerate() {
        assert_eq!(s.find(&n.id), Some(i as u32), "{}", n.id);
        assert!(std::ptr::eq(s.node(i as u32), n));
    }
    assert_eq!(s.find(&NodeId::ns0(999_999)), None);
    assert_eq!(s.find(&NodeId::ns0(1_000_000_000)), None);
    assert_eq!(s.find(&NodeId::ns0(3)), Some(s.find(&NodeId::ns0(3)).unwrap()));
    assert_eq!(s.find(&NodeId::Numeric(1, 85)), None);
    assert_eq!(s.find(&NodeId::Numeric(9, 85)), None);
    assert_eq!(s.find(&NodeId::String(0, "Server".into())), None);
    assert!(s.get(&NodeId::ns0(ids::SERVER)).is_some());
}

#[test]
fn references_are_indexes_and_come_in_pairs() {
    let s = space();
    for (i, n) in s.nodes.iter().enumerate() {
        let mut seen = HashSet::new();
        for r in &n.refs {
            assert!((r.target as usize) < s.len(), "{}: target {} out of range", n.id, r.target);
            assert!(seen.insert((r.type_id, r.forward, r.target)), "{}: duplicate reference {r:?}", n.id);
            let back = Ref { type_id: r.type_id, forward: !r.forward, target: i as u32 };
            assert!(s.node(r.target).refs.contains(&back), "{} -> {}: no inverse", n.id, s.node(r.target).id);
        }
        let td = n.refs.iter().filter(|r| r.forward && r.type_id == ids::HAS_TYPE_DEFINITION).count();
        assert!(td <= 1, "{}: {td} type definitions", n.id);
        let supertypes = n.refs.iter().filter(|r| !r.forward && r.type_id == ids::HAS_SUBTYPE).count();
        assert!(supertypes <= 1, "{}: {supertypes} supertypes", n.id);
    }
}

#[test]
fn the_server_object() {
    let s = space();
    let server = node(ids::SERVER);
    let objects = s.find(&NodeId::ns0(ids::OBJECTS_FOLDER)).unwrap();
    assert!(server.refs.contains(&Ref { type_id: ids::ORGANIZES, forward: false, target: objects }));
    let st = server.type_definition().map(|i| s.node(i).id.clone());
    assert_eq!(st, Some(NodeId::ns0(ids::SERVER_TYPE)));
    let ns = server.property(s, "NamespaceArray").expect("Server has a NamespaceArray property");
    assert_eq!(ns.id, NodeId::ns0(ids::SERVER_NAMESPACE_ARRAY));
    match value(ids::SERVER_NAMESPACE_ARRAY) {
        ValueSource::Static(Variant::Array(a)) => {
            assert_eq!(a.items, vec![Variant::string(NS0_URI), Variant::string("urn:test:step17")]);
        }
        _ => panic!("NamespaceArray holds the namespace URIs"),
    }
    assert!(matches!(value(ids::SERVER_SERVER_STATUS), ValueSource::ServerStatus));
    assert!(matches!(value(ids::SERVER_SERVER_STATUS_CURRENT_TIME), ValueSource::CurrentTime));
    assert!(matches!(value(ids::SERVER_SERVER_STATUS_STATE), ValueSource::Static(Variant::Int32(0))));
    let start = s.info.start_time;
    assert!(
        matches!(value(ids::SERVER_SERVER_STATUS_START_TIME), ValueSource::Static(Variant::DateTime(t)) if *t == start)
    );
    // Standard variables are read-only.
    match &node(ids::SERVER_SERVER_STATUS).kind {
        NodeKind::Variable { access, data_type, .. } => {
            assert_eq!(*access, ACCESS_READ);
            assert_eq!(data_type, &NodeId::ns0(ids::SERVER_STATUS_DATA_TYPE));
        }
        _ => unreachable!(),
    }
}

/// Everything is reachable from Root through forward hierarchical
/// references, as a client browsing the tree finds it.
#[test]
fn browsing_from_root_reaches_the_server_and_the_types() {
    let s = space();
    let root = s.find(&NodeId::ns0(ids::ROOT_FOLDER)).unwrap();
    let mut seen = vec![false; s.len()];
    let mut queue = VecDeque::from([root]);
    seen[root as usize] = true;
    while let Some(i) = queue.pop_front() {
        for r in &s.node(i).refs {
            if r.forward && ref_type_matches(r.type_id, ids::HIERARCHICAL_REFERENCES, true) && !seen[r.target as usize]
            {
                seen[r.target as usize] = true;
                queue.push_back(r.target);
            }
        }
    }
    for id in [ids::SERVER, ids::SERVER_SERVER_STATUS_CURRENT_TIME, ids::FOLDER_TYPE, ids::HAS_COMPONENT, 11] {
        let i = s.find(&NodeId::ns0(id)).unwrap();
        assert!(seen[i as usize], "i={id} is not reachable from Root");
    }
    let reachable = seen.iter().filter(|&&x| x).count();
    assert!(reachable > s.len() / 2, "only {reachable} of {} nodes reachable", s.len());
}

#[test]
fn reference_type_matching() {
    use ids::*;
    assert!(ref_type_matches(HAS_COMPONENT, HAS_COMPONENT, false));
    assert!(!ref_type_matches(HAS_COMPONENT, HIERARCHICAL_REFERENCES, false));
    assert!(ref_type_matches(HAS_COMPONENT, HIERARCHICAL_REFERENCES, true));
    assert!(ref_type_matches(HAS_PROPERTY, AGGREGATES, true));
    assert!(!ref_type_matches(HAS_TYPE_DEFINITION, HIERARCHICAL_REFERENCES, true));
    assert!(ref_type_matches(HAS_TYPE_DEFINITION, REFERENCES, true));
    assert!(ref_type_matches(HAS_TYPE_DEFINITION, 0, false), "a null reference type matches everything");
    assert!(is_known_ref_type(REFERENCES) && is_known_ref_type(ORGANIZES));
    assert!(!is_known_ref_type(ids::SERVER));
    assert_eq!(ref_type_parent(HAS_SUBTYPE), Some(HAS_CHILD));
}

#[test]
fn the_type_hierarchy() {
    let s = space();
    let parent = |id: u32| {
        node(id).refs.iter().find(|r| !r.forward && r.type_id == ids::HAS_SUBTYPE).map(|r| s.node(r.target).id.clone())
    };
    assert_eq!(parent(11), Some(NodeId::ns0(ids::NUMBER)));
    assert_eq!(parent(ids::ANALOG_ITEM_TYPE), Some(NodeId::ns0(ids::DATA_ITEM_TYPE)));
    assert_eq!(parent(ids::FOLDER_TYPE), Some(NodeId::ns0(ids::BASE_OBJECT_TYPE)));
    assert_eq!(parent(ids::BASE_OBJECT_TYPE), None);
    // Descriptions and definitions come from the nodeset.
    assert!(matches!(&node(ids::BUILD_INFO).kind, NodeKind::DataType { definition: Some(_), .. }));
}

#[test]
fn namespace_registry_indexes_never_change() {
    let mut r = NamespaceRegistry::new("urn:app");
    assert_eq!(r.index_of(NS0_URI), Ok(0));
    assert_eq!(r.index_of("urn:app"), Ok(1));
    assert_eq!(r.index_of("urn:a"), Ok(2));
    assert_eq!(r.index_of("urn:b"), Ok(3));
    assert_eq!(r.index_of("urn:a"), Ok(2));
    let uris: Vec<&str> = r.uris().iter().map(|u| &**u).collect();
    assert_eq!(uris, [NS0_URI, "urn:app", "urn:a", "urn:b"]);
    // Two builds with the same registry: same NamespaceArray.
    let info = Arc::new(ServerInfo::default());
    let a = build(&[], &mut r, None, info.clone(), 1).unwrap();
    let b = build(&[], &mut r, Some(&a), info, 2).unwrap();
    assert_eq!(a.namespaces, b.namespaces);
    assert_eq!(b.generation, 2);
}

#[test]
fn server_status_structure() {
    let info = ServerInfo::default();
    let before = now_ticks();
    let Variant::ExtensionObject(x) = encode_server_status(&info) else { panic!("an ExtensionObject") };
    assert_eq!((x.type_id.clone(), x.encoding), (NodeId::ns0(ids::SERVER_STATUS_DATA_TYPE_ENCODING), 1));
    let mut r = Reader::new(&x.body);
    assert_eq!(r.i64().unwrap(), info.start_time);
    let current = r.i64().unwrap();
    assert!(current >= before - 10_000, "CurrentTime is now");
    assert_eq!(r.i32().unwrap(), 0, "Running");
    assert_eq!(r.str().unwrap(), Some(&*info.product_uri));
    assert_eq!(r.str().unwrap(), Some(&*info.manufacturer_name));
    assert_eq!(r.str().unwrap(), Some(&*info.product_name));
    assert_eq!(r.str().unwrap(), Some(&*info.software_version));
    assert_eq!(r.str().unwrap(), Some(&*info.build_number));
    assert_eq!(r.i64().unwrap(), info.build_date);
    assert_eq!(r.u32().unwrap(), 0);
    r.localized_text().unwrap();
    assert_eq!(r.remaining(), 0);
}

#[test]
fn range_values() {
    let Variant::ExtensionObject(x) = range_value(-1.5, 100.0) else { panic!() };
    assert_eq!(x.type_id, NodeId::ns0(ids::RANGE_ENCODING));
    assert_eq!(&x.body[..8], &(-1.5f64).to_le_bytes());
    assert_eq!(&x.body[8..], &100.0f64.to_le_bytes());
}
