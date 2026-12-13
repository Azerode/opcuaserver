//! R.1, R.2, R.5: the NodeId, an enum with data.

use std::fmt;

/// The identifier of a node: a namespace index and one of four kinds of
/// identifier.
#[derive(Clone, PartialEq, Eq, Hash, Debug)]
pub enum NodeId {
    Numeric(u16, u32),
    String(u16, Box<str>),
    Guid(u16, [u8; 16]),
    Opaque(u16, Box<[u8]>),
}

impl NodeId {
    // R.1
    pub fn namespace(&self) -> u16 {
        match self {
            NodeId::Numeric(ns, _) | NodeId::String(ns, _) | NodeId::Guid(ns, _) | NodeId::Opaque(ns, _) => *ns,
        }
    }

    // R.1
    pub fn is_null(&self) -> bool {
        match self {
            NodeId::Numeric(0, 0) => true,
            NodeId::String(0, s) => s.is_empty(),
            NodeId::Guid(0, g) => g == &[0u8; 16],
            NodeId::Opaque(0, b) => b.is_empty(),
            _ => false,
        }
    }

    // R.1
    pub fn as_ns0(&self) -> Option<u32> {
        match self {
            NodeId::Numeric(0, v) => Some(*v),
            _ => None,
        }
    }

    // R.2
    pub fn with_namespace(self, ns: u16) -> NodeId {
        match self {
            NodeId::Numeric(_, v) => NodeId::Numeric(ns, v),
            NodeId::String(_, v) => NodeId::String(ns, v),
            NodeId::Guid(_, v) => NodeId::Guid(ns, v),
            NodeId::Opaque(_, v) => NodeId::Opaque(ns, v),
        }
    }
}

// R.5
impl fmt::Display for NodeId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let ns = self.namespace();
        if ns != 0 {
            write!(f, "ns={ns};")?;
        }
        match self {
            NodeId::Numeric(_, v) => write!(f, "i={v}"),
            NodeId::String(_, s) => write!(f, "s={s}"),
            NodeId::Guid(_, g) => write!(f, "g={}", guid_text(g)),
            NodeId::Opaque(_, b) => write!(f, "b={}", b.len()),
        }
    }
}

/// Given: the text form of a GUID (module 0, section 2.6, explains it).
pub fn guid_text(g: &[u8; 16]) -> String {
    format!(
        "{:02x}{:02x}{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}{:02x}{:02x}{:02x}{:02x}",
        g[3], g[2], g[1], g[0], g[5], g[4], g[7], g[6], g[8], g[9], g[10], g[11], g[12], g[13], g[14], g[15]
    )
}
