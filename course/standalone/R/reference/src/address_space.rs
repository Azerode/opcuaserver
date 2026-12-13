//! R.7: nodes and references, and finding a property.

/// The NodeId of the HasProperty reference type (namespace 0).
pub const HAS_PROPERTY: u32 = 46;
/// The NodeId of the HasComponent reference type (namespace 0).
pub const HAS_COMPONENT: u32 = 47;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct QualifiedName {
    pub ns: u16,
    pub name: Box<str>,
}

/// A reference from a node to another: its type, the index of the target
/// node in the address space, and its direction.
#[derive(Debug, Clone)]
pub struct Ref {
    pub type_id: u32,
    pub target: usize,
    pub forward: bool,
}

#[derive(Debug, Clone)]
pub struct Node {
    pub browse_name: QualifiedName,
    pub refs: Vec<Ref>,
}

#[derive(Debug, Default)]
pub struct AddressSpace {
    pub nodes: Vec<Node>,
}

impl AddressSpace {
    /// The node at index `i`.
    pub fn node(&self, i: usize) -> &Node {
        &self.nodes[i]
    }
}

impl Node {
    // R.7
    pub fn property<'a>(&self, space: &'a AddressSpace, name: &str) -> Option<&'a Node> {
        self.refs
            .iter()
            .filter(|r| r.forward && r.type_id == HAS_PROPERTY)
            .map(|r| space.node(r.target))
            .find(|n| n.browse_name.ns == 0 && &*n.browse_name.name == name)
    }
}
