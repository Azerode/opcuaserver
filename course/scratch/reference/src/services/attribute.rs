//! Attribute services (Part 4 §5.10): Read (step 8) and Write (step 9).

use super::{begin, Reply, RequestHeader};
use crate::address_space::{AddressSpace, NodeClass};
use crate::codec::{DecodeError, Reader, Writer};
use crate::connection::Connection;
use crate::server::Access;
use crate::types::{ids, now, status, DataValue, NodeId, Variant};

/// Most operations in one Read or Write.
const MAX_OPERATIONS: usize = 1000;

/// Attribute ids (Part 4 §7.4.1, Part 6 AttributeIds.csv).
pub mod attr {
    pub const NODE_ID: u32 = 1;
    pub const NODE_CLASS: u32 = 2;
    pub const BROWSE_NAME: u32 = 3;
    pub const DISPLAY_NAME: u32 = 4;
    pub const DESCRIPTION: u32 = 5;
    pub const WRITE_MASK: u32 = 6;
    pub const USER_WRITE_MASK: u32 = 7;
    pub const EVENT_NOTIFIER: u32 = 12;
    pub const VALUE: u32 = 13;
    pub const DATA_TYPE: u32 = 14;
    pub const VALUE_RANK: u32 = 15;
    pub const ARRAY_DIMENSIONS: u32 = 16;
    pub const ACCESS_LEVEL: u32 = 17;
    pub const USER_ACCESS_LEVEL: u32 = 18;
    pub const MINIMUM_SAMPLING_INTERVAL: u32 = 19;
    pub const HISTORIZING: u32 = 20;
}

/// AccessLevel bits: CurrentRead, CurrentWrite.
const READ: u8 = 1;
const WRITE: u8 = 2;

/// One ReadValueId.
struct ReadValueId {
    node: NodeId,
    attribute: u32,
    index_range: Option<String>,
}

fn read_value_id(r: &mut Reader) -> Result<ReadValueId, DecodeError> {
    let node = r.node_id()?;
    let attribute = r.u32()?;
    let index_range = r.str()?.filter(|s| !s.is_empty()).map(str::to_string);
    let _data_encoding = r.qualified_name()?;
    Ok(ReadValueId { node, attribute, index_range })
}

/// The value of one attribute, or the status code that replaces it.
/// `access` is the user's (UserAccessLevel).
fn read_attribute(space: &AddressSpace, id: &ReadValueId, access: Access) -> Result<DataValue, u32> {
    use attr::*;
    let node = space.get(&id.node).ok_or(status::BAD_NODE_ID_UNKNOWN)?;
    if id.index_range.is_some() {
        return Err(status::BAD_INDEX_RANGE_INVALID);
    }
    let var = node.variable.as_ref();
    let value = match (id.attribute, var) {
        (NODE_ID, _) => Variant::NodeId(Box::new(node.id.clone())),
        (NODE_CLASS, _) => Variant::Int32(node.class as i32),
        (BROWSE_NAME, _) => Variant::QualifiedName(Box::new(node.browse_name.clone())),
        (DISPLAY_NAME, _) => Variant::LocalizedText(Box::new(node.display_name.clone())),
        (DESCRIPTION, _) => Variant::LocalizedText(Box::default()),
        (WRITE_MASK | USER_WRITE_MASK, _) => Variant::UInt32(0),
        (EVENT_NOTIFIER, None) if node.class == NodeClass::Object => Variant::Byte(0),
        (VALUE, Some(_)) => return space.value(&id.node).ok_or(status::BAD_NOT_READABLE),
        (DATA_TYPE, Some(v)) => Variant::NodeId(Box::new(v.data_type.clone())),
        (VALUE_RANK, Some(v)) => Variant::Int32(v.value_rank),
        (ARRAY_DIMENSIONS, Some(v)) if v.value_rank == 1 => Variant::Array(7, vec![Variant::UInt32(0)]),
        (ARRAY_DIMENSIONS, Some(_)) => Variant::Empty,
        (ACCESS_LEVEL, Some(v)) => Variant::Byte(if v.writable { READ | WRITE } else { READ }),
        (USER_ACCESS_LEVEL, Some(v)) => {
            Variant::Byte(if v.writable && access == Access::ReadWrite { READ | WRITE } else { READ })
        }
        (MINIMUM_SAMPLING_INTERVAL, Some(_)) => Variant::Double(0.0),
        (HISTORIZING, Some(_)) => Variant::Boolean(false),
        _ => return Err(status::BAD_ATTRIBUTE_ID_INVALID),
    };
    Ok(DataValue::value(value))
}

/// Keeps the timestamps the client asked for: 0 Source, 1 Server, 2 Both,
/// 3 Neither. The server timestamp is the time of the read.
pub fn apply_timestamps(dv: &mut DataValue, to_return: u32, t: i64) {
    dv.server_timestamp = matches!(to_return, 1 | 2).then_some(t);
    if !matches!(to_return, 0 | 2) {
        dv.source_timestamp = None;
    }
}

/// Read: the attributes of nodes.
pub fn read(
    conn: &mut Connection,
    s: usize,
    r: &mut Reader,
    hdr: &RequestHeader,
    w: &mut Writer,
) -> Result<Reply, u32> {
    let _max_age = r.f64()?;
    let to_return = r.u32()?;
    let items = r.array(14, read_value_id)?;
    if to_return > 3 {
        return Err(status::BAD_TIMESTAMPS_TO_RETURN_INVALID);
    }
    if items.is_empty() {
        return Err(status::BAD_NOTHING_TO_DO);
    }
    if items.len() > MAX_OPERATIONS {
        return Err(status::BAD_TOO_MANY_OPERATIONS);
    }
    let access = conn.sessions[s].access;
    let t = now();
    begin(w, ids::READ_RESPONSE, hdr);
    let space = conn.server.space.read().unwrap();
    w.i32(items.len() as i32);
    for item in &items {
        let dv = match read_attribute(&space, item, access) {
            Ok(mut dv) if item.attribute == attr::VALUE => {
                apply_timestamps(&mut dv, to_return, t);
                dv
            }
            Ok(dv) => dv,
            Err(code) => DataValue::status(code),
        };
        w.data_value(&dv);
    }
    w.i32(0); // diagnostic infos
    Ok(Reply::Now)
}

/// True if `value` fits a variable of `data_type` and `value_rank`. The
/// built-in data types have the same number as their built-in type
/// (Double is i=11 and type 11).
fn type_matches(value: &Variant, data_type: &NodeId, value_rank: i32) -> bool {
    let rank_ok = match value_rank {
        -1 => !value.is_array(),
        1 => value.is_array(),
        _ => true,
    };
    rank_ok && data_type.as_ns0() == Some(value.type_id() as u32)
}

/// Writes the Value attribute of one variable.
fn write_value(
    space: &mut AddressSpace,
    node: &NodeId,
    attribute: u32,
    range: bool,
    dv: DataValue,
    access: Access,
) -> u32 {
    let Some(n) = space.get_mut(node) else { return status::BAD_NODE_ID_UNKNOWN };
    let Some(var) = n.variable.as_mut() else { return status::BAD_NOT_WRITABLE };
    if attribute != attr::VALUE || !var.writable {
        return status::BAD_NOT_WRITABLE;
    }
    if access != Access::ReadWrite {
        return status::BAD_USER_ACCESS_DENIED;
    }
    if range {
        return status::BAD_WRITE_NOT_SUPPORTED;
    }
    let Some(value) = dv.value else { return status::BAD_TYPE_MISMATCH };
    if !type_matches(&value, &var.data_type, var.value_rank) {
        return status::BAD_TYPE_MISMATCH;
    }
    let t = now();
    var.value = DataValue {
        value: Some(value),
        status: dv.status,
        source_timestamp: Some(dv.source_timestamp.unwrap_or(t)),
        server_timestamp: Some(t),
    };
    status::GOOD
}

/// Write: the Value attribute of variables.
pub fn write(
    conn: &mut Connection,
    s: usize,
    r: &mut Reader,
    hdr: &RequestHeader,
    w: &mut Writer,
) -> Result<Reply, u32> {
    let items = r.array(11, |r| {
        let node = r.node_id()?;
        let attribute = r.u32()?;
        let range = r.str()?.is_some_and(|s| !s.is_empty());
        Ok((node, attribute, range, r.data_value()?))
    })?;
    if items.is_empty() {
        return Err(status::BAD_NOTHING_TO_DO);
    }
    if items.len() > MAX_OPERATIONS {
        return Err(status::BAD_TOO_MANY_OPERATIONS);
    }
    let access = conn.sessions[s].access;
    begin(w, ids::WRITE_RESPONSE, hdr);
    let mut space = conn.server.space.write().unwrap();
    w.i32(items.len() as i32);
    for (node, attribute, range, dv) in items {
        w.u32(write_value(&mut space, &node, attribute, range, dv, access));
    }
    w.i32(0); // diagnostic infos
    Ok(Reply::Now)
}
