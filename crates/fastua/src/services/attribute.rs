//! Attribute service set (Part 4 §5.10): Read and Write, index ranges,
//! and the value of every non-Value attribute.

use super::{begin, check_count, decode_err, session_ref, Ctx, RequestHeader, SResult};
use crate::address_space::{
    encode_server_status, AddressSpace, Node, NodeKind, ValueSource, ACCESS_READ, ACCESS_WRITE,
};
use crate::codec::{Reader, Writer};
use crate::types::{builtin, ids, now_ticks, status, DataValue, NodeId, Variant, VariantArray};
use crate::value::ValueCell;
use std::sync::atomic::Ordering;

/// AttributeIds (Part 6 §A.1).
pub mod attr {
    pub const NODE_ID: u32 = 1;
    pub const NODE_CLASS: u32 = 2;
    pub const BROWSE_NAME: u32 = 3;
    pub const DISPLAY_NAME: u32 = 4;
    pub const DESCRIPTION: u32 = 5;
    pub const WRITE_MASK: u32 = 6;
    pub const USER_WRITE_MASK: u32 = 7;
    pub const IS_ABSTRACT: u32 = 8;
    pub const SYMMETRIC: u32 = 9;
    pub const INVERSE_NAME: u32 = 10;
    pub const CONTAINS_NO_LOOPS: u32 = 11;
    pub const EVENT_NOTIFIER: u32 = 12;
    pub const VALUE: u32 = 13;
    pub const DATA_TYPE: u32 = 14;
    pub const VALUE_RANK: u32 = 15;
    pub const ARRAY_DIMENSIONS: u32 = 16;
    pub const ACCESS_LEVEL: u32 = 17;
    pub const USER_ACCESS_LEVEL: u32 = 18;
    pub const MINIMUM_SAMPLING_INTERVAL: u32 = 19;
    pub const HISTORIZING: u32 = 20;
    pub const EXECUTABLE: u32 = 21;
    pub const USER_EXECUTABLE: u32 = 22;
    pub const DATA_TYPE_DEFINITION: u32 = 23;
    pub const ACCESS_LEVEL_EX: u32 = 27;
}

#[derive(Clone, Copy)]
struct Timestamps {
    source: bool,
    server: bool,
}

#[inline]
fn write_bad(w: &mut Writer, code: u32) {
    w.u8(0x02);
    w.u32(code);
}

/// DataValue for a non-Value attribute: only the server timestamp may apply.
#[inline]
fn write_attr(w: &mut Writer, v: &Variant, ts: Timestamps) {
    w.u8(0x01 | if ts.server { 0x08 } else { 0 });
    w.variant(v);
    if ts.server {
        w.i64(now_ticks());
    }
}

#[inline]
fn write_cell(w: &mut Writer, cell: &ValueCell, ts: Timestamps) {
    let mut buf = [0u8; crate::value::ENCODED_MAX];
    if let Some(n) = cell.encode(ts.source, ts.server, &mut buf) {
        return w.raw_prefix(&buf, n);
    }
    let s = cell.read();
    let mut mask = 0x01u8;
    if s.status != status::GOOD {
        mask |= 0x02;
    }
    if ts.source {
        mask |= 0x04;
    }
    if ts.server {
        mask |= 0x08;
    }
    w.u8(mask);
    w.variant(&s.value);
    if s.status != status::GOOD {
        w.u32(s.status);
    }
    if ts.source {
        w.i64(s.source_ts);
    }
    if ts.server {
        w.i64(s.server_ts);
    }
}

#[inline]
/// Cell values carry their own timestamps; only generated values read the
/// precise clock.
fn write_value(w: &mut Writer, space: &AddressSpace, src: &ValueSource, ts: Timestamps) {
    match src {
        ValueSource::Cell(c) => write_cell(w, c, ts),
        ValueSource::Static(v) => write_dynamic(w, v, ts, now_ticks()),
        ValueSource::CurrentTime => {
            let now = now_ticks();
            write_dynamic(w, &Variant::DateTime(now), ts, now)
        }
        ValueSource::ServerStatus => write_dynamic(w, &encode_server_status(&space.info), ts, now_ticks()),
        ValueSource::Diagnostics(i) => write_dynamic(w, &space.info.diagnostics.value(*i), ts, now_ticks()),
    }
}

#[inline]
fn write_dynamic(w: &mut Writer, v: &Variant, ts: Timestamps, now: i64) {
    let mask = 0x01 | if ts.source { 0x04 } else { 0 } | if ts.server { 0x08 } else { 0 };
    w.u8(mask);
    w.variant(v);
    if ts.source {
        w.i64(now);
    }
    if ts.server {
        w.i64(now);
    }
}

fn write_attribute(w: &mut Writer, space: &AddressSpace, node: &Node, attribute: u32, ts: Timestamps, can_write: bool) {
    if let (attr::VALUE, NodeKind::Variable { value, access, .. }) = (attribute, &node.kind) {
        if access & ACCESS_READ == 0 {
            return write_bad(w, status::BAD_NOT_READABLE);
        }
        return write_value(w, space, value, ts);
    }
    match attribute_value(node, attribute, can_write) {
        Some(v) => write_attr(w, &v, ts),
        None => write_bad(w, status::BAD_ATTRIBUTE_ID_INVALID),
    }
}

/// NumericRange (Part 4 §7.27) of one dimension: `i` or `i:j` with i < j.
/// `Err(true)`: syntax error; `Err(false)`: more dimensions than values have.
pub fn parse_range(s: &str) -> Result<(usize, usize), bool> {
    if s.contains(',') {
        let valid = s.split(',').all(|d| parse_range(d).is_ok());
        return Err(!valid);
    }
    let num = |x: &str| -> Result<usize, bool> {
        if x.is_empty() || !x.bytes().all(|b| b.is_ascii_digit()) {
            return Err(true);
        }
        x.parse().map_err(|_| true)
    };
    match s.split_once(':') {
        None => num(s).map(|i| (i, i)),
        Some((a, b)) => {
            let (a, b) = (num(a)?, num(b)?);
            if a >= b {
                return Err(true);
            }
            Ok((a, b))
        }
    }
}

/// The elements `lo..=hi` of an array, String or ByteString value.
pub fn apply_range(v: &Variant, (lo, hi): (usize, usize)) -> Result<Variant, u32> {
    let no_data = status::BAD_INDEX_RANGE_NO_DATA;
    let span = |len: usize| if lo >= len { Err(no_data) } else { Ok(lo..hi.min(len - 1) + 1) };
    Ok(match v {
        Variant::Array(a) => Variant::Array(Box::new(VariantArray {
            type_id: a.type_id,
            items: a.items[span(a.items.len())?].to_vec(),
            dims: None,
        })),
        Variant::String(Some(s)) => {
            let chars: Vec<char> = s.chars().collect();
            Variant::String(Some(chars[span(chars.len())?].iter().collect::<String>().into()))
        }
        Variant::ByteString(Some(b)) => Variant::ByteString(Some(b[span(b.len())?].into())),
        _ => return Err(no_data),
    })
}

/// Write with an index range: replaces the elements `lo..=hi` of a String
/// or ByteString cell (configured variables are scalars, so these are the
/// only values with elements). Rare: kept off the hot path.
#[cold]
fn write_range(cell: &ValueCell, range: &str, dv: &DataValue, now: i64) -> Result<(), u32> {
    let (lo, hi) = match parse_range(range) {
        Ok(r) => r,
        Err(true) => return Err(status::BAD_INDEX_RANGE_INVALID),
        Err(false) => return Err(status::BAD_INDEX_RANGE_NO_DATA),
    };
    let cur = cell.read().value;
    let new = dv.value.as_ref().ok_or(status::BAD_TYPE_MISMATCH)?;
    let value = splice_range(&cur, (lo, hi), new)?;
    cell.write(&value, dv.status.unwrap_or(status::GOOD), dv.source_timestamp.unwrap_or(now), now);
    Ok(())
}

/// `cur` with its elements `lo..=hi` replaced by those of `new`, which must
/// have exactly that many (Part 4 §5.10.4).
pub fn splice_range(cur: &Variant, (lo, hi): (usize, usize), new: &Variant) -> Result<Variant, u32> {
    fn splice<T: Clone>(cur: &[T], lo: usize, hi: usize, new: &[T]) -> Result<Vec<T>, u32> {
        if hi >= cur.len() {
            return Err(status::BAD_INDEX_RANGE_NO_DATA);
        }
        if new.len() != hi - lo + 1 {
            return Err(status::BAD_INDEX_RANGE_INVALID);
        }
        let mut out = cur.to_vec();
        out[lo..=hi].clone_from_slice(new);
        Ok(out)
    }
    match (cur, new) {
        (Variant::String(Some(c)), Variant::String(Some(n))) => {
            let c: Vec<char> = c.chars().collect();
            let n: Vec<char> = n.chars().collect();
            Ok(Variant::String(Some(splice(&c, lo, hi, &n)?.into_iter().collect::<String>().into())))
        }
        (Variant::ByteString(Some(c)), Variant::ByteString(Some(n))) => {
            Ok(Variant::ByteString(Some(splice(c, lo, hi, n)?.into())))
        }
        (Variant::String(_) | Variant::ByteString(_), _) => Err(status::BAD_TYPE_MISMATCH),
        _ => Err(status::BAD_INDEX_RANGE_NO_DATA),
    }
}

/// Read with an index range (rare: kept off the hot path).
#[cold]
fn read_range(
    w: &mut Writer,
    space: &AddressSpace,
    node: &Node,
    attribute: u32,
    range: &str,
    ts: Timestamps,
    can_write: bool,
) {
    let range = match parse_range(range) {
        Ok(r) => r,
        Err(true) => return write_bad(w, status::BAD_INDEX_RANGE_INVALID),
        Err(false) => return write_bad(w, status::BAD_INDEX_RANGE_NO_DATA),
    };
    let dv = match (attribute, &node.kind) {
        (attr::VALUE, NodeKind::Variable { value, access, .. }) => {
            if access & ACCESS_READ == 0 {
                return write_bad(w, status::BAD_NOT_READABLE);
            }
            match value {
                ValueSource::Cell(c) => c.to_data_value(),
                ValueSource::Static(v) => DataValue::value(v.clone()),
                ValueSource::CurrentTime => DataValue::value(Variant::DateTime(now_ticks())),
                ValueSource::ServerStatus => DataValue::value(encode_server_status(&space.info)),
                ValueSource::Diagnostics(i) => DataValue::value(space.info.diagnostics.value(*i)),
            }
        }
        _ => match attribute_value(node, attribute, can_write) {
            Some(v) => DataValue::value(v),
            None => return write_bad(w, status::BAD_ATTRIBUTE_ID_INVALID),
        },
    };
    let value = match dv.value.as_ref().map(|v| apply_range(v, range)) {
        Some(Ok(v)) => v,
        Some(Err(code)) => return write_bad(w, code),
        None => return write_bad(w, status::BAD_INDEX_RANGE_NO_DATA),
    };
    let now = now_ticks();
    w.data_value(&DataValue {
        value: Some(value),
        status: dv.status.filter(|&s| s != status::GOOD),
        source_timestamp: if ts.source { dv.source_timestamp } else { None },
        server_timestamp: if ts.server { Some(dv.server_timestamp.unwrap_or(now)) } else { None },
        ..Default::default()
    });
}

/// Value of an attribute other than Value; `None` if the node class does
/// not have it.
pub fn attribute_value(node: &Node, attribute: u32, can_write: bool) -> Option<Variant> {
    use attr::*;
    Some(match (attribute, &node.kind) {
        (NODE_ID, _) => Variant::NodeId(Box::new(node.id.clone())),
        (NODE_CLASS, _) => Variant::Int32(node.class() as i32),
        (BROWSE_NAME, _) => Variant::QualifiedName(Box::new(node.browse_name.clone())),
        (DISPLAY_NAME, _) => Variant::LocalizedText(Box::new(node.display_name.clone())),
        (DESCRIPTION, _) => Variant::LocalizedText(Box::new(node.description.clone()?)),
        (WRITE_MASK | USER_WRITE_MASK, _) => Variant::UInt32(0),
        (IS_ABSTRACT, NodeKind::ObjectType { is_abstract })
        | (IS_ABSTRACT, NodeKind::VariableType { is_abstract, .. })
        | (IS_ABSTRACT, NodeKind::DataType { is_abstract, .. })
        | (IS_ABSTRACT, NodeKind::ReferenceType { is_abstract, .. }) => Variant::Boolean(*is_abstract),
        (SYMMETRIC, NodeKind::ReferenceType { symmetric, .. }) => Variant::Boolean(*symmetric),
        (INVERSE_NAME, NodeKind::ReferenceType { inverse_name: Some(n), .. }) => {
            Variant::LocalizedText(Box::new(n.clone()))
        }
        (EVENT_NOTIFIER, NodeKind::Object { event_notifier }) => Variant::Byte(*event_notifier),
        (DATA_TYPE, NodeKind::Variable { data_type, .. }) | (DATA_TYPE, NodeKind::VariableType { data_type, .. }) => {
            Variant::NodeId(Box::new(data_type.clone()))
        }
        (VALUE_RANK, NodeKind::Variable { value_rank, .. })
        | (VALUE_RANK, NodeKind::VariableType { value_rank, .. }) => Variant::Int32(*value_rank),
        (ARRAY_DIMENSIONS, NodeKind::Variable { value_rank, .. }) if *value_rank >= 1 => {
            Variant::Array(Box::new(VariantArray {
                type_id: builtin::UINT32,
                items: vec![Variant::UInt32(0); *value_rank as usize],
                dims: None,
            }))
        }
        (ACCESS_LEVEL, NodeKind::Variable { access, .. }) => Variant::Byte(*access),
        (USER_ACCESS_LEVEL, NodeKind::Variable { access, .. }) => {
            let mask = ACCESS_WRITE | crate::history::ACCESS_HISTORY_WRITE;
            Variant::Byte(if can_write { *access } else { *access & !mask })
        }
        (ACCESS_LEVEL_EX, NodeKind::Variable { access, .. }) => Variant::UInt32(*access as u32),
        (MINIMUM_SAMPLING_INTERVAL, NodeKind::Variable { .. }) => Variant::Double(0.0),
        (HISTORIZING, NodeKind::Variable { access, .. }) => {
            Variant::Boolean(access & crate::history::ACCESS_HISTORY_READ != 0)
        }
        (EXECUTABLE, NodeKind::Method { executable }) | (USER_EXECUTABLE, NodeKind::Method { executable }) => {
            Variant::Boolean(*executable)
        }
        (DATA_TYPE_DEFINITION, NodeKind::DataType { definition: Some(d), .. }) => (**d).clone(),
        _ => return None,
    })
}

pub(super) fn read(ctx: &mut Ctx, h: &RequestHeader, r: &mut Reader, w: &mut Writer) -> SResult {
    let can_write = session_ref(ctx, h, true)?.can_write.load(Ordering::Relaxed);
    let max_age = r.f64().map_err(decode_err)?;
    let ttr = r.u32().map_err(decode_err)?;
    if max_age.is_nan() || max_age < 0.0 {
        return Err(status::BAD_MAX_AGE_INVALID);
    }
    let ts = match ttr {
        0 => Timestamps { source: true, server: false },
        1 => Timestamps { source: false, server: true },
        2 => Timestamps { source: true, server: true },
        3 => Timestamps { source: false, server: false },
        _ => return Err(status::BAD_TIMESTAMPS_TO_RETURN_INVALID),
    };
    // Minimum encoded sizes: NodeId 2, UInt32 4, String 4, QualifiedName 6.
    let n = r.length(16).map_err(decode_err)?.unwrap_or(0);
    check_count(ctx, n)?;

    let space = ctx.server.store.cached(ctx.space);
    begin(w, ids::READ_RESPONSE, h);
    w.i32(n as i32);
    for _ in 0..n {
        let (id, attribute, range, enc_name) = match r.numeric_value_id(true) {
            Some((id, attribute)) => (id, attribute, None, None),
            None => {
                let id = r.node_id().map_err(decode_err)?;
                let attribute = r.u32().map_err(decode_err)?;
                let range = r.str().map_err(decode_err)?;
                let (_, enc_name) = r.qualified_name_ref().map_err(decode_err)?;
                (id, attribute, range, enc_name)
            }
        };
        let Some(node) = space.get(&id) else {
            write_bad(w, status::BAD_NODE_ID_UNKNOWN);
            continue;
        };
        if let Some(range) = range.filter(|s| !s.is_empty()) {
            read_range(w, space, node, attribute, range, ts, can_write);
            continue;
        }
        if enc_name.is_some_and(|s| !s.is_empty()) {
            let bad = if attribute == attr::VALUE {
                status::BAD_DATA_ENCODING_UNSUPPORTED
            } else {
                status::BAD_DATA_ENCODING_INVALID
            };
            write_bad(w, bad);
            continue;
        }
        write_attribute(w, space, node, attribute, ts, can_write);
    }
    w.empty_array(); // diagnosticInfos
    Ok(())
}

pub(super) fn write(ctx: &mut Ctx, h: &RequestHeader, r: &mut Reader, w: &mut Writer) -> SResult {
    let can_write = session_ref(ctx, h, true)?.can_write.load(Ordering::Relaxed);
    let n = r.length(11).map_err(decode_err)?.unwrap_or(0);
    check_count(ctx, n)?;
    let space = ctx.server.store.cached(ctx.space);
    // AuditWriteUpdateEvents only while someone subscribes to events: one
    // relaxed load per request otherwise.
    let audit = space.events.active();
    let auditor = if audit { ctx.session.clone() } else { None };
    let now = now_ticks(); // server timestamp of the written values
    begin(w, ids::WRITE_RESPONSE, h);
    w.i32(n as i32);
    for _ in 0..n {
        let id = r.node_id().map_err(decode_err)?;
        let attribute = r.u32().map_err(decode_err)?;
        let range = r.str().map_err(decode_err)?;
        let dv = r.data_value().map_err(decode_err)?;
        let mut old = Variant::Empty;
        let code = (|| {
            let node = space.get(&id).ok_or(status::BAD_NODE_ID_UNKNOWN)?;
            if attribute == 0 || attribute > attr::ACCESS_LEVEL_EX {
                return Err(status::BAD_ATTRIBUTE_ID_INVALID);
            }
            let NodeKind::Variable { access, value, .. } = &node.kind else {
                return Err(if attribute == attr::VALUE {
                    status::BAD_ATTRIBUTE_ID_INVALID
                } else {
                    status::BAD_NOT_WRITABLE
                });
            };
            if attribute != attr::VALUE {
                return Err(status::BAD_NOT_WRITABLE);
            }
            if access & ACCESS_WRITE == 0 {
                return Err(status::BAD_NOT_WRITABLE);
            }
            if !can_write {
                return Err(status::BAD_USER_ACCESS_DENIED);
            }
            let ValueSource::Cell(cell) = value else {
                return Err(status::BAD_NOT_WRITABLE);
            };
            if dv.server_timestamp.is_some() {
                return Err(status::BAD_WRITE_NOT_SUPPORTED);
            }
            if audit {
                old = cell.read().value;
            }
            if let Some(range) = range.filter(|s| !s.is_empty()) {
                return write_range(cell, range, &dv, now);
            }
            let v = dv.value.as_ref().ok_or(status::BAD_TYPE_MISMATCH)?;
            if matches!(v, Variant::Array(_)) || v.type_id() != cell.kind() {
                return Err(status::BAD_TYPE_MISMATCH);
            }
            if matches!(v, Variant::String(None) | Variant::ByteString(None)) {
                return Err(status::BAD_TYPE_MISMATCH);
            }
            cell.write(v, dv.status.unwrap_or(status::GOOD), dv.source_timestamp.unwrap_or(now), now);
            Ok(())
        })();
        let code = code.err().unwrap_or(status::GOOD);
        if let Some(s) = &auditor {
            audit_write(ctx.server, s, space, &id, attribute, range, old, dv.value.unwrap_or_default(), code);
        }
        w.u32(code);
    }
    w.empty_array();
    Ok(())
}

/// Raises an AuditWriteUpdateEventType for one write operation (Part 5 §6.4.24).
#[cold]
#[allow(clippy::too_many_arguments)]
fn audit_write(
    server: &crate::server::Server,
    s: &crate::server::Session,
    space: &AddressSpace,
    id: &NodeId,
    attribute: u32,
    range: Option<&str>,
    old: Variant,
    new: Variant,
    code: u32,
) {
    use crate::events::types::*;
    let ok = status::is_good(code);
    let name = space.get(id).map_or_else(|| id.to_string(), |n| n.browse_name.name.to_string());
    let message = if ok { format!("Write of {name}") } else { format!("Write of {name} failed (0x{code:08X})") };
    server.audit_event(AUDIT_WRITE_UPDATE_EVENT_TYPE, s, (id.clone(), &name), &message, ok, |e| {
        e.with(WRITE_ATTRIBUTE_ID, Variant::UInt32(attribute))
            .with(WRITE_INDEX_RANGE, range.map_or(Variant::String(None), Variant::string))
            .with(WRITE_OLD_VALUE, old)
            .with(WRITE_NEW_VALUE, new)
    });
}
