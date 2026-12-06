//! Step 16: the node model, and the whole of namespace 0 decoded from the
//! compiled NodeSet embedded in the binary.

use miniua::address_space::{Node, NodeClass, NodeKind, Ref, ValueSource, ACCESS_READ, ACCESS_WRITE};
use miniua::ns0::{nodes, ref_type_parent, Ns0Node, REF_TYPE_PARENT};
use miniua::types::*;
use std::collections::{HashMap, HashSet};
use std::sync::OnceLock;

fn all() -> &'static [Ns0Node] {
    static NODES: OnceLock<Vec<Ns0Node>> = OnceLock::new();
    NODES.get_or_init(nodes)
}

fn get(id: u32) -> &'static Ns0Node {
    all().iter().find(|n| n.id == id).unwrap_or_else(|| panic!("no node i={id}"))
}

#[test]
fn node_classes_are_the_part_3_mask_values() {
    let classes = [
        (NodeClass::Object, 1),
        (NodeClass::Variable, 2),
        (NodeClass::Method, 4),
        (NodeClass::ObjectType, 8),
        (NodeClass::VariableType, 16),
        (NodeClass::ReferenceType, 32),
        (NodeClass::DataType, 64),
        (NodeClass::View, 128),
    ];
    for (c, v) in classes {
        assert_eq!(c as u8, v);
    }
    assert_eq!((ACCESS_READ, ACCESS_WRITE), (1, 2));
    assert_eq!(std::mem::size_of::<NodeClass>(), 1);
}

#[test]
fn the_whole_nodeset_is_there() {
    let nodes = all();
    assert!(nodes.len() > 5000, "{} nodes", nodes.len());
    let ids: HashSet<u32> = nodes.iter().map(|n| n.id).collect();
    assert_eq!(ids.len(), nodes.len(), "duplicate ids");
    // Every reference points to a node of the set, with a known type.
    for n in nodes {
        for &(t, _, target) in &n.refs {
            assert!(ids.contains(&target), "i={} -> i={target}", n.id);
            assert!(ids.contains(&t), "i={}: unknown reference type i={t}", n.id);
        }
    }
}

#[test]
fn references_appear_on_both_ends() {
    let by_id: HashMap<u32, &Ns0Node> = all().iter().map(|n| (n.id, n)).collect();
    for n in all() {
        for &(t, fwd, d) in &n.refs {
            assert!(by_id[&d].refs.contains(&(t, !fwd, n.id)), "i={} -({t})-> i={d} has no inverse", n.id);
        }
    }
}

#[test]
fn well_known_nodes() {
    let server = get(2253);
    assert_eq!(&*server.browse_name.name, "Server");
    assert_eq!(server.browse_name.ns, 0);
    assert_eq!(server.display_name.text.as_deref(), Some("Server"));
    assert!(matches!(server.kind, NodeKind::Object { event_notifier: 1 }), "Server is an event notifier");
    assert!(server.refs.contains(&(ids::ORGANIZES, false, ids::OBJECTS_FOLDER)));
    assert!(server.refs.contains(&(ids::HAS_TYPE_DEFINITION, true, ids::SERVER_TYPE)));
    assert!(server.refs.contains(&(ids::HAS_PROPERTY, true, ids::SERVER_NAMESPACE_ARRAY)));

    match &get(ids::SERVER_SERVER_STATUS).kind {
        NodeKind::Variable { data_type, value_rank, access, value: ValueSource::Static(_) } => {
            assert_eq!((data_type, *value_rank, *access), (&NodeId::ns0(862), -1, ACCESS_READ));
        }
        _ => panic!("ServerStatus is a variable"),
    }
    match &get(ids::SERVER_NAMESPACE_ARRAY).kind {
        NodeKind::Variable { data_type, value_rank, .. } => assert_eq!((data_type, *value_rank), (&NodeId::ns0(12), 1)),
        _ => panic!("NamespaceArray is a variable"),
    }
    assert!(matches!(get(ids::FOLDER_TYPE).kind, NodeKind::ObjectType { is_abstract: false }));
    assert!(matches!(get(ids::BASE_DATA_TYPE).kind, NodeKind::DataType { is_abstract: true, .. }));
    match &get(ids::HAS_COMPONENT).kind {
        NodeKind::ReferenceType { is_abstract, symmetric, inverse_name } => {
            assert_eq!((*is_abstract, *symmetric), (false, false));
            assert_eq!(inverse_name.as_ref().and_then(|t| t.text.as_deref()), Some("ComponentOf"));
        }
        _ => panic!("HasComponent is a reference type"),
    }
    assert!(matches!(get(ids::REFERENCES).kind, NodeKind::ReferenceType { is_abstract: true, symmetric: true, .. }));
}

#[test]
fn every_node_class_and_the_access_of_standard_variables() {
    let mut count: HashMap<&str, usize> = HashMap::new();
    for n in all() {
        let class = match &n.kind {
            NodeKind::Object { .. } => "object",
            NodeKind::Variable { access, .. } => {
                assert_eq!(*access, ACCESS_READ, "standard variables are read-only: i={}", n.id);
                "variable"
            }
            NodeKind::Method { executable } => {
                assert!(!executable, "standard methods are not executable until implemented: i={}", n.id);
                "method"
            }
            NodeKind::ObjectType { .. } => "object type",
            NodeKind::VariableType { .. } => "variable type",
            NodeKind::ReferenceType { .. } => "reference type",
            NodeKind::DataType { .. } => "data type",
        };
        *count.entry(class).or_default() += 1;
    }
    for class in ["object", "variable", "method", "object type", "variable type", "reference type", "data type"] {
        assert!(count.get(class).copied().unwrap_or(0) > 10, "{class}: {count:?}");
    }
}

#[test]
fn static_values_and_descriptions() {
    // Some standard variables carry a value in the nodeset.
    let with_value = all()
        .iter()
        .filter(|n| matches!(&n.kind, NodeKind::Variable { value: ValueSource::Static(v), .. } if *v != Variant::Empty))
        .count();
    assert!(with_value > 100, "{with_value} variables with a value");
    assert!(all().iter().any(|n| n.description.is_some()), "descriptions are decoded when present");
    // The DataTypeDefinition of structures and enumerations: BuildInfo is a
    // StructureDefinition (encoding 122), ServerState an EnumDefinition (123).
    let def = |id: u32| match &get(id).kind {
        NodeKind::DataType { definition: Some(d), .. } => match &**d {
            Variant::ExtensionObject(x) => x.type_id.clone(),
            v => panic!("{v:?}"),
        },
        _ => panic!("no definition for i={id}"),
    };
    assert_eq!(def(338), NodeId::ns0(122));
    assert_eq!(def(852), NodeId::ns0(123));
}

#[test]
fn reference_type_hierarchy() {
    assert!(REF_TYPE_PARENT.windows(2).all(|w| w[0].0 < w[1].0), "sorted by child for binary search");
    assert_eq!(ref_type_parent(ids::HAS_COMPONENT), Some(ids::AGGREGATES));
    assert_eq!(ref_type_parent(ids::AGGREGATES), Some(ids::HAS_CHILD));
    assert_eq!(ref_type_parent(ids::HAS_CHILD), Some(ids::HIERARCHICAL_REFERENCES));
    assert_eq!(ref_type_parent(ids::HIERARCHICAL_REFERENCES), Some(ids::REFERENCES));
    assert_eq!(ref_type_parent(ids::REFERENCES), None);
    assert_eq!(ref_type_parent(ids::HAS_TYPE_DEFINITION), Some(ids::NON_HIERARCHICAL_REFERENCES));
    assert_eq!(ref_type_parent(12345), None);
    // The table agrees with the HasSubtype references of the nodeset.
    for &(child, parent) in REF_TYPE_PARENT {
        assert!(get(child).refs.contains(&(ids::HAS_SUBTYPE, false, parent)), "{child} subtype of {parent}");
    }
}

#[test]
fn a_node_and_its_class() {
    let node = |kind| Node {
        id: NodeId::Numeric(1, 1),
        browse_name: QualifiedName { ns: 1, name: "N".into() },
        display_name: LocalizedText::new("N"),
        description: None,
        refs: vec![Ref { type_id: ids::HAS_TYPE_DEFINITION, forward: true, target: 7 }],
        kind,
    };
    assert_eq!(node(NodeKind::Object { event_notifier: 0 }).class(), NodeClass::Object);
    let var = node(NodeKind::Variable {
        data_type: NodeId::ns0(11),
        value_rank: -1,
        access: ACCESS_READ | ACCESS_WRITE,
        value: ValueSource::Static(Variant::Double(1.0)),
    });
    assert_eq!(var.class(), NodeClass::Variable);
    assert_eq!(var.type_definition(), Some(7));
    assert_eq!(node(NodeKind::Method { executable: true }).class(), NodeClass::Method);
    assert_eq!(node(NodeKind::DataType { is_abstract: false, definition: None }).class(), NodeClass::DataType);
    let cell = std::sync::Arc::new(miniua::value::ValueCell::new(builtin::DOUBLE, 0));
    let live = node(NodeKind::Variable {
        data_type: NodeId::ns0(11),
        value_rank: -1,
        access: 3,
        value: ValueSource::Cell(cell),
    });
    assert_eq!(live.class(), NodeClass::Variable);
    // References are 12 bytes: a type, a direction and a node index.
    assert!(std::mem::size_of::<Ref>() <= 12);
}
