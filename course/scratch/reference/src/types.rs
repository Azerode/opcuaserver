//! The built-in types of OPC UA (Part 6 §5.1) that the server needs, the
//! numeric ids of namespace 0 it uses, and the status codes it returns.

use std::time::{SystemTime, UNIX_EPOCH};

/// Identifier of a node: a namespace index and a value of one of four kinds.
#[derive(Clone, PartialEq, Eq, Hash, Debug)]
pub enum NodeId {
    Numeric(u16, u32),
    String(u16, String),
    Guid(u16, [u8; 16]),
    Opaque(u16, Vec<u8>),
}

impl NodeId {
    /// The null NodeId (`i=0`).
    pub const NULL: NodeId = NodeId::Numeric(0, 0);

    /// A numeric id of namespace 0 (the standard nodes and types).
    pub const fn ns0(id: u32) -> NodeId {
        NodeId::Numeric(0, id)
    }

    /// A string id: `NodeId::string(1, "Demo")` is `ns=1;s=Demo`.
    pub fn string(ns: u16, s: &str) -> NodeId {
        NodeId::String(ns, s.to_string())
    }

    /// The numeric value of a namespace 0 id.
    pub fn as_ns0(&self) -> Option<u32> {
        match self {
            NodeId::Numeric(0, v) => Some(*v),
            _ => None,
        }
    }
}

/// A name qualified by a namespace index (browse names).
#[derive(Clone, PartialEq, Eq, Debug, Default)]
pub struct QualifiedName {
    pub ns: u16,
    pub name: String,
}

/// A text with an optional locale ("en", "fr-FR"). Empty means absent.
#[derive(Clone, PartialEq, Eq, Debug, Default)]
pub struct LocalizedText {
    pub locale: String,
    pub text: String,
}

impl LocalizedText {
    /// A text with no locale.
    pub fn new(text: &str) -> Self {
        LocalizedText { locale: String::new(), text: text.to_string() }
    }
}

/// A structure encoded by its type: the id of its binary encoding and the
/// encoded body.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct ExtensionObject {
    pub type_id: NodeId,
    pub body: Vec<u8>,
}

/// A value of one of the built-in types, or a one-dimensional array of
/// them. The array keeps the built-in type id of its elements, so that an
/// empty array still has a type.
#[derive(Clone, PartialEq, Debug, Default)]
pub enum Variant {
    #[default]
    Empty,
    Boolean(bool),
    SByte(i8),
    Byte(u8),
    Int16(i16),
    UInt16(u16),
    Int32(i32),
    UInt32(u32),
    Int64(i64),
    UInt64(u64),
    Float(f32),
    Double(f64),
    String(String),
    DateTime(i64),
    Guid([u8; 16]),
    ByteString(Vec<u8>),
    NodeId(Box<NodeId>),
    StatusCode(u32),
    QualifiedName(Box<QualifiedName>),
    LocalizedText(Box<LocalizedText>),
    ExtensionObject(Box<ExtensionObject>),
    Array(u8, Vec<Variant>),
}

impl Variant {
    /// Built-in type id (Part 6 §5.1.2): 1 Boolean ... 22 ExtensionObject;
    /// for an array, the type of its elements.
    pub fn type_id(&self) -> u8 {
        match self {
            Variant::Empty => 0,
            Variant::Boolean(_) => 1,
            Variant::SByte(_) => 2,
            Variant::Byte(_) => 3,
            Variant::Int16(_) => 4,
            Variant::UInt16(_) => 5,
            Variant::Int32(_) => 6,
            Variant::UInt32(_) => 7,
            Variant::Int64(_) => 8,
            Variant::UInt64(_) => 9,
            Variant::Float(_) => 10,
            Variant::Double(_) => 11,
            Variant::String(_) => 12,
            Variant::DateTime(_) => 13,
            Variant::Guid(_) => 14,
            Variant::ByteString(_) => 15,
            Variant::NodeId(_) => 17,
            Variant::StatusCode(_) => 19,
            Variant::QualifiedName(_) => 20,
            Variant::LocalizedText(_) => 21,
            Variant::ExtensionObject(_) => 22,
            Variant::Array(ty, _) => *ty,
        }
    }

    /// True for an array.
    pub fn is_array(&self) -> bool {
        matches!(self, Variant::Array(..))
    }
}

/// A value with its status and timestamps, each optional (Part 4 §7.11).
/// A missing status means Good.
#[derive(Clone, PartialEq, Debug, Default)]
pub struct DataValue {
    pub value: Option<Variant>,
    pub status: Option<u32>,
    pub source_timestamp: Option<i64>,
    pub server_timestamp: Option<i64>,
}

impl DataValue {
    /// A value alone.
    pub fn value(v: Variant) -> Self {
        DataValue { value: Some(v), ..Default::default() }
    }

    /// A bad status alone (an attribute that cannot be read).
    pub fn status(code: u32) -> Self {
        DataValue { status: Some(code), ..Default::default() }
    }
}

/// Now as an OPC UA DateTime: 100 ns intervals since 1601-01-01 UTC.
pub fn now() -> i64 {
    const UNIX_EPOCH_AS_DATETIME: i64 = 116_444_736_000_000_000;
    let d = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default();
    UNIX_EPOCH_AS_DATETIME + (d.as_nanos() / 100) as i64
}

/// Numeric ids of namespace 0 (Part 6, NodeIds.csv).
pub mod ids {
    // Data types.
    pub const BOOLEAN: u32 = 1;
    pub const INT32: u32 = 6;
    pub const UINT32: u32 = 7;
    pub const DOUBLE: u32 = 11;
    pub const STRING: u32 = 12;
    pub const DATE_TIME: u32 = 13;
    pub const BASE_DATA_TYPE: u32 = 24;
    pub const SERVER_STATE: u32 = 852;

    // Reference types.
    pub const REFERENCES: u32 = 31;
    pub const NON_HIERARCHICAL_REFERENCES: u32 = 32;
    pub const HIERARCHICAL_REFERENCES: u32 = 33;
    pub const HAS_CHILD: u32 = 34;
    pub const ORGANIZES: u32 = 35;
    pub const HAS_TYPE_DEFINITION: u32 = 40;
    pub const AGGREGATES: u32 = 44;
    pub const HAS_SUBTYPE: u32 = 45;
    pub const HAS_PROPERTY: u32 = 46;
    pub const HAS_COMPONENT: u32 = 47;

    // Object and variable types.
    pub const BASE_OBJECT_TYPE: u32 = 58;
    pub const FOLDER_TYPE: u32 = 61;
    pub const BASE_DATA_VARIABLE_TYPE: u32 = 63;
    pub const PROPERTY_TYPE: u32 = 68;
    pub const SERVER_TYPE: u32 = 2004;
    pub const SERVER_STATUS_TYPE: u32 = 2138;

    // Instances.
    pub const ROOT_FOLDER: u32 = 84;
    pub const OBJECTS_FOLDER: u32 = 85;
    pub const TYPES_FOLDER: u32 = 86;
    pub const VIEWS_FOLDER: u32 = 87;
    pub const SERVER: u32 = 2253;
    pub const SERVER_SERVER_ARRAY: u32 = 2254;
    pub const SERVER_NAMESPACE_ARRAY: u32 = 2255;
    pub const SERVER_SERVER_STATUS: u32 = 2256;
    pub const SERVER_SERVER_STATUS_START_TIME: u32 = 2257;
    pub const SERVER_SERVER_STATUS_CURRENT_TIME: u32 = 2258;
    pub const SERVER_SERVER_STATUS_STATE: u32 = 2259;

    // Encodings of structures carried in ExtensionObjects.
    pub const ANONYMOUS_IDENTITY_TOKEN_ENCODING: u32 = 321;
    pub const USERNAME_IDENTITY_TOKEN_ENCODING: u32 = 324;
    pub const DATA_CHANGE_NOTIFICATION_ENCODING: u32 = 811;

    // Services: the encoding id of each request and response.
    pub const SERVICE_FAULT: u32 = 397;
    pub const FIND_SERVERS_REQUEST: u32 = 422;
    pub const FIND_SERVERS_RESPONSE: u32 = 425;
    pub const GET_ENDPOINTS_REQUEST: u32 = 428;
    pub const GET_ENDPOINTS_RESPONSE: u32 = 431;
    pub const OPEN_SECURE_CHANNEL_REQUEST: u32 = 446;
    pub const OPEN_SECURE_CHANNEL_RESPONSE: u32 = 449;
    pub const CLOSE_SECURE_CHANNEL_REQUEST: u32 = 452;
    pub const CREATE_SESSION_REQUEST: u32 = 461;
    pub const CREATE_SESSION_RESPONSE: u32 = 464;
    pub const ACTIVATE_SESSION_REQUEST: u32 = 467;
    pub const ACTIVATE_SESSION_RESPONSE: u32 = 470;
    pub const CLOSE_SESSION_REQUEST: u32 = 473;
    pub const CLOSE_SESSION_RESPONSE: u32 = 476;
    pub const BROWSE_REQUEST: u32 = 527;
    pub const BROWSE_RESPONSE: u32 = 530;
    pub const BROWSE_NEXT_REQUEST: u32 = 533;
    pub const BROWSE_NEXT_RESPONSE: u32 = 536;
    pub const READ_REQUEST: u32 = 631;
    pub const READ_RESPONSE: u32 = 634;
    pub const WRITE_REQUEST: u32 = 673;
    pub const WRITE_RESPONSE: u32 = 676;
    pub const CREATE_MONITORED_ITEMS_REQUEST: u32 = 751;
    pub const CREATE_MONITORED_ITEMS_RESPONSE: u32 = 754;
    pub const DELETE_MONITORED_ITEMS_REQUEST: u32 = 781;
    pub const DELETE_MONITORED_ITEMS_RESPONSE: u32 = 784;
    pub const CREATE_SUBSCRIPTION_REQUEST: u32 = 787;
    pub const CREATE_SUBSCRIPTION_RESPONSE: u32 = 790;
    pub const PUBLISH_REQUEST: u32 = 826;
    pub const PUBLISH_RESPONSE: u32 = 829;
    pub const DELETE_SUBSCRIPTIONS_REQUEST: u32 = 847;
    pub const DELETE_SUBSCRIPTIONS_RESPONSE: u32 = 850;
}

/// Status codes (Part 4 §7.39, Part 6 StatusCode.csv): the top two bits are
/// the severity (00 Good, 01 Uncertain, 10 Bad), the next 14 the code.
pub mod status {
    pub const GOOD: u32 = 0;
    pub const BAD_INTERNAL_ERROR: u32 = 0x8002_0000;
    pub const BAD_DECODING_ERROR: u32 = 0x8007_0000;
    pub const BAD_SERVICE_UNSUPPORTED: u32 = 0x800B_0000;
    pub const BAD_NOTHING_TO_DO: u32 = 0x800F_0000;
    pub const BAD_TOO_MANY_OPERATIONS: u32 = 0x8010_0000;
    pub const BAD_SECURITY_CHECKS_FAILED: u32 = 0x8013_0000;
    pub const BAD_CERTIFICATE_INVALID: u32 = 0x8012_0000;
    pub const BAD_USER_ACCESS_DENIED: u32 = 0x801F_0000;
    pub const BAD_IDENTITY_TOKEN_INVALID: u32 = 0x8020_0000;
    pub const BAD_IDENTITY_TOKEN_REJECTED: u32 = 0x8021_0000;
    pub const BAD_SECURE_CHANNEL_ID_INVALID: u32 = 0x8022_0000;
    pub const BAD_SESSION_ID_INVALID: u32 = 0x8025_0000;
    pub const BAD_SESSION_CLOSED: u32 = 0x8026_0000;
    pub const BAD_SESSION_NOT_ACTIVATED: u32 = 0x8027_0000;
    pub const BAD_SUBSCRIPTION_ID_INVALID: u32 = 0x8028_0000;
    pub const BAD_TIMESTAMPS_TO_RETURN_INVALID: u32 = 0x802B_0000;
    pub const BAD_NODE_ID_UNKNOWN: u32 = 0x8034_0000;
    pub const BAD_ATTRIBUTE_ID_INVALID: u32 = 0x8035_0000;
    pub const BAD_NOT_READABLE: u32 = 0x803A_0000;
    pub const BAD_NOT_WRITABLE: u32 = 0x803B_0000;
    pub const BAD_MONITORED_ITEM_ID_INVALID: u32 = 0x8042_0000;
    pub const BAD_INDEX_RANGE_INVALID: u32 = 0x8036_0000;
    pub const BAD_MONITORED_ITEM_FILTER_UNSUPPORTED: u32 = 0x8044_0000;
    pub const BAD_CONTINUATION_POINT_INVALID: u32 = 0x804A_0000;
    pub const BAD_NO_CONTINUATION_POINTS: u32 = 0x804B_0000;
    pub const BAD_VIEW_ID_UNKNOWN: u32 = 0x806B_0000;
    pub const BAD_WRITE_NOT_SUPPORTED: u32 = 0x8073_0000;
    pub const BAD_BROWSE_DIRECTION_INVALID: u32 = 0x804D_0000;
    pub const BAD_REFERENCE_TYPE_ID_INVALID: u32 = 0x804C_0000;
    pub const BAD_TOO_MANY_SESSIONS: u32 = 0x8056_0000;
    pub const BAD_SECURITY_MODE_REJECTED: u32 = 0x8054_0000;
    pub const BAD_SECURITY_POLICY_REJECTED: u32 = 0x8055_0000;
    pub const BAD_SECURE_CHANNEL_TOKEN_UNKNOWN: u32 = 0x8087_0000;
    pub const BAD_TYPE_MISMATCH: u32 = 0x8074_0000;
    pub const BAD_NO_SUBSCRIPTION: u32 = 0x8079_0000;
    pub const BAD_TCP_MESSAGE_TYPE_INVALID: u32 = 0x807E_0000;
    pub const BAD_TCP_MESSAGE_TOO_LARGE: u32 = 0x8080_0000;
    pub const BAD_TCP_INTERNAL_ERROR: u32 = 0x8082_0000;
    pub const BAD_TCP_ENDPOINT_URL_INVALID: u32 = 0x8083_0000;
    pub const BAD_SEQUENCE_NUMBER_INVALID: u32 = 0x8088_0000;
    pub const BAD_TOO_MANY_PUBLISH_REQUESTS: u32 = 0x8078_0000;
    pub const BAD_SEQUENCE_NUMBER_UNKNOWN: u32 = 0x807A_0000;
    pub const BAD_APPLICATION_SIGNATURE_INVALID: u32 = 0x8058_0000;
    pub const BAD_MONITORING_MODE_INVALID: u32 = 0x8041_0000;
}
