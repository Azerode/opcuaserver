//! The address space (Part 3), step 7: nodes, their references, and the
//! nodes of the demo server.

use crate::server::Config;
use crate::types::{ids, now, DataValue, ExtensionObject, LocalizedText, NodeId, QualifiedName, Variant};
use std::collections::HashMap;

/// Namespace of the demo nodes (index 1 of the NamespaceArray).
pub const DEMO_NAMESPACE: &str = "urn:miniua:demo";

/// NodeClass (Part 3 §8.29): one bit each, so that Browse can filter with
/// a mask.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NodeClass {
    Object = 1,
    Variable = 2,
    ObjectType = 8,
    VariableType = 16,
    ReferenceType = 32,
    DataType = 64,
}

/// A reference from the node that holds it. Every reference is stored at
/// both ends: forward at the source, inverse at the target.
#[derive(Clone, Debug)]
pub struct Reference {
    /// The reference type (a node of namespace 0).
    pub type_id: u32,
    pub target: NodeId,
    pub forward: bool,
}

/// What only a variable has.
#[derive(Clone, Debug)]
pub struct Variable {
    pub value: DataValue,
    pub data_type: NodeId,
    /// -1 scalar, 1 one-dimensional array.
    pub value_rank: i32,
    pub writable: bool,
}

/// A node.
#[derive(Clone, Debug)]
pub struct Node {
    pub id: NodeId,
    pub class: NodeClass,
    pub browse_name: QualifiedName,
    pub display_name: LocalizedText,
    pub references: Vec<Reference>,
    pub variable: Option<Variable>,
}

impl Node {
    /// The target of the node's HasTypeDefinition reference.
    pub fn type_definition(&self) -> Option<&NodeId> {
        self.references.iter().find(|r| r.forward && r.type_id == ids::HAS_TYPE_DEFINITION).map(|r| &r.target)
    }
}

/// All the nodes of the server.
#[derive(Default)]
pub struct AddressSpace {
    nodes: HashMap<NodeId, Node>,
    start_time: i64,
}

impl AddressSpace {
    /// The node `id`, if it exists.
    pub fn get(&self, id: &NodeId) -> Option<&Node> {
        self.nodes.get(id)
    }

    /// The node `id`, to change it.
    pub fn get_mut(&mut self, id: &NodeId) -> Option<&mut Node> {
        self.nodes.get_mut(id)
    }

    /// Adds a node with no references.
    pub fn add(&mut self, id: NodeId, class: NodeClass, name: &str, variable: Option<Variable>) {
        let ns = match &id {
            NodeId::Numeric(ns, _) | NodeId::String(ns, _) | NodeId::Guid(ns, _) | NodeId::Opaque(ns, _) => *ns,
        };
        let node = Node {
            id: id.clone(),
            class,
            browse_name: QualifiedName { ns, name: name.to_string() },
            display_name: LocalizedText::new(name),
            references: Vec::new(),
            variable,
        };
        self.nodes.insert(id, node);
    }

    /// Adds a reference at both ends: forward from `source`, inverse from
    /// `target`. Both nodes must exist.
    pub fn add_reference(&mut self, source: &NodeId, type_id: u32, target: &NodeId) {
        let s = self.nodes.get_mut(source).expect("source node");
        s.references.push(Reference { type_id, target: target.clone(), forward: true });
        let t = self.nodes.get_mut(target).expect("target node");
        t.references.push(Reference { type_id, target: source.clone(), forward: false });
    }

    /// True if the type `ty` is `base` or one of its subtypes: follows the
    /// inverse HasSubtype references up the type tree.
    pub fn is_subtype(&self, ty: &NodeId, base: &NodeId) -> bool {
        let mut current = ty.clone();
        loop {
            if &current == base {
                return true;
            }
            let parent = self.get(&current).and_then(|n| {
                n.references.iter().find(|r| !r.forward && r.type_id == ids::HAS_SUBTYPE).map(|r| r.target.clone())
            });
            match parent {
                Some(p) => current = p,
                None => return false,
            }
        }
    }

    /// The current value of a variable: what is stored, except for the
    /// clock of ServerStatus, computed when it is read.
    pub fn value(&self, id: &NodeId) -> Option<DataValue> {
        let v = self.get(id)?.variable.as_ref()?;
        let t = now();
        match id.as_ns0() {
            Some(ids::SERVER_SERVER_STATUS_CURRENT_TIME) => {
                Some(DataValue { value: Some(Variant::DateTime(t)), source_timestamp: Some(t), ..Default::default() })
            }
            Some(ids::SERVER_SERVER_STATUS) => {
                let value = Variant::ExtensionObject(Box::new(self.server_status(t)));
                Some(DataValue { value: Some(value), source_timestamp: Some(t), ..Default::default() })
            }
            _ => Some(v.value.clone()),
        }
    }

    /// A ServerStatusDataType (Part 5 §12.10), encoded.
    fn server_status(&self, now: i64) -> ExtensionObject {
        let mut body = Vec::new();
        let mut w = crate::codec::Writer::new(&mut body);
        w.i64(self.start_time);
        w.i64(now);
        w.i32(0); // ServerState Running

        // BuildInfo.
        w.string("urn:miniua");
        w.string("fastua course");
        w.string("miniua");
        w.string(env!("CARGO_PKG_VERSION"));
        w.string("0");
        w.i64(self.start_time);
        w.u32(0); // seconds till shutdown
        w.localized_text(&LocalizedText::default());
        ExtensionObject { type_id: NodeId::ns0(864), body }
    }

    /// The standard nodes a client looks for, then the demo nodes.
    pub fn demo(config: &Config, start_time: i64) -> AddressSpace {
        let mut s = AddressSpace { nodes: HashMap::new(), start_time };
        s.build_types();
        s.build_server(config, start_time);
        s.build_demo();
        s
    }

    /// An object under `parent`.
    fn object(&mut self, id: NodeId, name: &str, parent: &NodeId, ref_type: u32, type_def: u32) {
        self.add(id.clone(), NodeClass::Object, name, None);
        self.add_reference(parent, ref_type, &id);
        self.add_reference(&id, ids::HAS_TYPE_DEFINITION, &NodeId::ns0(type_def));
    }

    /// A variable under `parent`.
    #[allow(clippy::too_many_arguments)]
    fn variable(
        &mut self,
        id: NodeId,
        name: &str,
        parent: &NodeId,
        ref_type: u32,
        value: Variant,
        data_type: u32,
        writable: bool,
    ) {
        let value_rank = if value.is_array() { 1 } else { -1 };
        let type_def = if ref_type == ids::HAS_PROPERTY { ids::PROPERTY_TYPE } else { ids::BASE_DATA_VARIABLE_TYPE };
        let value = DataValue { value: Some(value), source_timestamp: Some(self.start_time), ..Default::default() };
        let var = Variable { value, data_type: NodeId::ns0(data_type), value_rank, writable };
        self.add(id.clone(), NodeClass::Variable, name, Some(var));
        self.add_reference(parent, ref_type, &id);
        self.add_reference(&id, ids::HAS_TYPE_DEFINITION, &NodeId::ns0(type_def));
    }

    /// A type node under its supertype (`HasSubtype`).
    fn subtype(&mut self, id: u32, class: NodeClass, name: &str, parent: u32) {
        self.add(NodeId::ns0(id), class, name, None);
        self.add_reference(&NodeId::ns0(parent), ids::HAS_SUBTYPE, &NodeId::ns0(id));
    }

    /// Root, its three folders, and the types we use (Part 5).
    fn build_types(&mut self) {
        let root = NodeId::ns0(ids::ROOT_FOLDER);
        self.add(root.clone(), NodeClass::Object, "Root", None);
        self.add(NodeId::ns0(ids::FOLDER_TYPE), NodeClass::ObjectType, "FolderType", None);
        self.add_reference(&root, ids::HAS_TYPE_DEFINITION, &NodeId::ns0(ids::FOLDER_TYPE));
        // Reference types: the hierarchy Browse follows with includeSubtypes.
        self.add(NodeId::ns0(ids::REFERENCES), NodeClass::ReferenceType, "References", None);
        let reference_types = [
            (ids::HIERARCHICAL_REFERENCES, "HierarchicalReferences", ids::REFERENCES),
            (ids::NON_HIERARCHICAL_REFERENCES, "NonHierarchicalReferences", ids::REFERENCES),
            (ids::HAS_CHILD, "HasChild", ids::HIERARCHICAL_REFERENCES),
            (ids::ORGANIZES, "Organizes", ids::HIERARCHICAL_REFERENCES),
            (ids::AGGREGATES, "Aggregates", ids::HAS_CHILD),
            (ids::HAS_SUBTYPE, "HasSubtype", ids::HAS_CHILD),
            (ids::HAS_COMPONENT, "HasComponent", ids::AGGREGATES),
            (ids::HAS_PROPERTY, "HasProperty", ids::AGGREGATES),
            (ids::HAS_TYPE_DEFINITION, "HasTypeDefinition", ids::NON_HIERARCHICAL_REFERENCES),
        ];
        for (id, name, parent) in reference_types {
            self.subtype(id, NodeClass::ReferenceType, name, parent);
        }
        self.add(NodeId::ns0(ids::BASE_OBJECT_TYPE), NodeClass::ObjectType, "BaseObjectType", None);
        self.add_reference(&NodeId::ns0(ids::BASE_OBJECT_TYPE), ids::HAS_SUBTYPE, &NodeId::ns0(ids::FOLDER_TYPE));
        self.subtype(ids::SERVER_TYPE, NodeClass::ObjectType, "ServerType", ids::BASE_OBJECT_TYPE);
        self.add(NodeId::ns0(62), NodeClass::VariableType, "BaseVariableType", None);
        self.subtype(ids::BASE_DATA_VARIABLE_TYPE, NodeClass::VariableType, "BaseDataVariableType", 62);
        self.subtype(ids::PROPERTY_TYPE, NodeClass::VariableType, "PropertyType", 62);
        self.subtype(
            ids::SERVER_STATUS_TYPE,
            NodeClass::VariableType,
            "ServerStatusType",
            ids::BASE_DATA_VARIABLE_TYPE,
        );
        self.add(NodeId::ns0(ids::BASE_DATA_TYPE), NodeClass::DataType, "BaseDataType", None);
        for (id, name) in
            [(1, "Boolean"), (6, "Int32"), (7, "UInt32"), (11, "Double"), (12, "String"), (13, "DateTime")]
        {
            self.subtype(id, NodeClass::DataType, name, ids::BASE_DATA_TYPE);
        }
        self.subtype(ids::SERVER_STATE, NodeClass::DataType, "ServerState", ids::BASE_DATA_TYPE);
        self.subtype(862, NodeClass::DataType, "ServerStatusDataType", ids::BASE_DATA_TYPE);

        // Root's folders; Types holds the type trees.
        let folder = |s: &mut Self, id: u32, name: &str, parent: u32| {
            s.object(NodeId::ns0(id), name, &NodeId::ns0(parent), ids::ORGANIZES, ids::FOLDER_TYPE)
        };
        folder(self, ids::OBJECTS_FOLDER, "Objects", ids::ROOT_FOLDER);
        folder(self, ids::TYPES_FOLDER, "Types", ids::ROOT_FOLDER);
        folder(self, ids::VIEWS_FOLDER, "Views", ids::ROOT_FOLDER);
        folder(self, 88, "ObjectTypes", ids::TYPES_FOLDER);
        folder(self, 89, "VariableTypes", ids::TYPES_FOLDER);
        folder(self, 90, "DataTypes", ids::TYPES_FOLDER);
        folder(self, 91, "ReferenceTypes", ids::TYPES_FOLDER);
        for (folder, top) in [(88, ids::BASE_OBJECT_TYPE), (89, 62), (90, ids::BASE_DATA_TYPE), (91, ids::REFERENCES)] {
            self.add_reference(&NodeId::ns0(folder), ids::ORGANIZES, &NodeId::ns0(top));
        }
    }

    /// The Server object: namespaces, server URIs and ServerStatus.
    fn build_server(&mut self, config: &Config, start_time: i64) {
        let server = NodeId::ns0(ids::SERVER);
        self.object(server.clone(), "Server", &NodeId::ns0(ids::OBJECTS_FOLDER), ids::ORGANIZES, ids::SERVER_TYPE);
        let strings =
            |items: &[&str]| Variant::Array(12, items.iter().map(|s| Variant::String(s.to_string())).collect());
        let namespaces = strings(&["http://opcfoundation.org/UA/", DEMO_NAMESPACE]);
        self.variable(
            NodeId::ns0(ids::SERVER_NAMESPACE_ARRAY),
            "NamespaceArray",
            &server,
            ids::HAS_PROPERTY,
            namespaces,
            ids::STRING,
            false,
        );
        let uris = strings(&[&config.application_uri]);
        self.variable(
            NodeId::ns0(ids::SERVER_SERVER_ARRAY),
            "ServerArray",
            &server,
            ids::HAS_PROPERTY,
            uris,
            ids::STRING,
            false,
        );
        let status = NodeId::ns0(ids::SERVER_SERVER_STATUS);
        self.variable(status.clone(), "ServerStatus", &server, ids::HAS_COMPONENT, Variant::Empty, 862, false);
        let children = [
            (ids::SERVER_SERVER_STATUS_START_TIME, "StartTime", Variant::DateTime(start_time), ids::DATE_TIME),
            (ids::SERVER_SERVER_STATUS_CURRENT_TIME, "CurrentTime", Variant::DateTime(start_time), ids::DATE_TIME),
            (ids::SERVER_SERVER_STATUS_STATE, "State", Variant::Int32(0), ids::SERVER_STATE),
        ];
        for (id, name, value, data_type) in children {
            self.variable(NodeId::ns0(id), name, &status, ids::HAS_COMPONENT, value, data_type, false);
        }
    }

    /// The Demo folder (namespace 1) and its variables.
    fn build_demo(&mut self) {
        let demo = NodeId::string(1, "Demo");
        self.object(demo.clone(), "Demo", &NodeId::ns0(ids::OBJECTS_FOLDER), ids::ORGANIZES, ids::FOLDER_TYPE);
        let temperatures =
            Variant::Array(11, vec![Variant::Double(20.5), Variant::Double(21.0), Variant::Double(19.8)]);
        let vars = [
            ("Setpoint", Variant::Double(20.0), ids::DOUBLE, true),
            ("Count", Variant::Int32(0), ids::INT32, true),
            ("Message", Variant::String("hello".into()), ids::STRING, true),
            ("Temperatures", temperatures, ids::DOUBLE, true),
            ("SerialNumber", Variant::String("MINI-0001".into()), ids::STRING, false),
        ];
        for (name, value, data_type, writable) in vars {
            let id = NodeId::string(1, &format!("Demo.{name}"));
            self.variable(id, name, &demo, ids::HAS_COMPONENT, value, data_type, writable);
        }
    }
}
