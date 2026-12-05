//! View services (Part 4 §5.8), step 7: Browse and BrowseNext.

use super::{begin, Reply, RequestHeader};
use crate::address_space::{AddressSpace, Node};
use crate::codec::{DecodeError, Reader, Writer};
use crate::connection::Connection;
use crate::types::{ids, status, LocalizedText, NodeId, QualifiedName};

/// Most continuation points a session keeps (Part 4 §5.8.2 lets the server
/// choose; when they are all in use, a new one is refused).
const MAX_CONTINUATION_POINTS: usize = 5;

/// One BrowseDescription.
struct BrowseDescription {
    node: NodeId,
    direction: u32,
    reference_type: NodeId,
    include_subtypes: bool,
    class_mask: u32,
    result_mask: u32,
}

/// One ReferenceDescription, with the fields the result mask did not ask
/// for already cleared.
#[derive(Clone)]
pub struct RefDesc {
    type_id: NodeId,
    forward: bool,
    target: NodeId,
    browse_name: QualifiedName,
    display_name: LocalizedText,
    class: u32,
    type_definition: NodeId,
}

/// The references of a Browse not returned yet.
pub struct ContinuationPoint {
    pub id: Vec<u8>,
    max: usize,
    rest: Vec<RefDesc>,
}

fn read_description(r: &mut Reader) -> Result<BrowseDescription, DecodeError> {
    Ok(BrowseDescription {
        node: r.node_id()?,
        direction: r.u32()?,
        reference_type: r.node_id()?,
        include_subtypes: r.bool()?,
        class_mask: r.u32()?,
        result_mask: r.u32()?,
    })
}

/// The references of one node that pass the filters of `d`.
fn browse_node(space: &AddressSpace, d: &BrowseDescription) -> Result<Vec<RefDesc>, u32> {
    let node = space.get(&d.node).ok_or(status::BAD_NODE_ID_UNKNOWN)?;
    if d.direction > 2 {
        return Err(status::BAD_BROWSE_DIRECTION_INVALID);
    }
    let any_type = d.reference_type == NodeId::NULL;
    if !any_type && space.get(&d.reference_type).is_none() {
        return Err(status::BAD_REFERENCE_TYPE_ID_INVALID);
    }
    let mut out = Vec::new();
    for r in &node.references {
        let direction_ok = match d.direction {
            0 => r.forward,
            1 => !r.forward,
            _ => true,
        };
        let ty = NodeId::ns0(r.type_id);
        let type_ok =
            any_type || ty == d.reference_type || (d.include_subtypes && space.is_subtype(&ty, &d.reference_type));
        if !direction_ok || !type_ok {
            continue;
        }
        let Some(target) = space.get(&r.target) else { continue };
        if d.class_mask != 0 && d.class_mask & target.class as u32 == 0 {
            continue;
        }
        out.push(describe(ty, r.forward, target, d.result_mask));
    }
    Ok(out)
}

/// A ReferenceDescription of `target` with the fields of `mask` (Part 4
/// §7.30: 1 type, 2 direction, 4 class, 8 browse name, 16 display name,
/// 32 type definition).
fn describe(type_id: NodeId, forward: bool, target: &Node, mask: u32) -> RefDesc {
    let on = |bit: u32| mask & bit != 0;
    RefDesc {
        type_id: if on(1) { type_id } else { NodeId::NULL },
        forward: on(2) && forward,
        target: target.id.clone(),
        browse_name: if on(8) { target.browse_name.clone() } else { QualifiedName::default() },
        display_name: if on(16) { target.display_name.clone() } else { LocalizedText::default() },
        class: if on(4) { target.class as u32 } else { 0 },
        type_definition: match target.type_definition() {
            Some(t) if on(32) => t.clone(),
            _ => NodeId::NULL,
        },
    }
}

/// Writes one BrowseResult.
fn write_result(w: &mut Writer, code: u32, cp: Option<&[u8]>, refs: &[RefDesc]) {
    w.u32(code);
    w.bytes(cp);
    w.array(refs, |w, d| {
        w.node_id(&d.type_id);
        w.bool(d.forward);
        w.expanded_node_id(&d.target);
        w.qualified_name(&d.browse_name);
        w.localized_text(&d.display_name);
        w.u32(d.class);
        w.expanded_node_id(&d.type_definition);
    });
}

/// Cuts `refs` to `max` (0 means no limit) and keeps the rest in a new
/// continuation point of session `s`. Returns the result's status and the
/// continuation point id.
fn page(conn: &mut Connection, s: usize, mut refs: Vec<RefDesc>, max: usize) -> (u32, Option<Vec<u8>>, Vec<RefDesc>) {
    if max == 0 || refs.len() <= max {
        return (status::GOOD, None, refs);
    }
    let session = &mut conn.sessions[s];
    if session.continuation_points.len() >= MAX_CONTINUATION_POINTS {
        return (status::BAD_NO_CONTINUATION_POINTS, None, Vec::new());
    }
    let rest = refs.split_off(max);
    let mut id = vec![0u8; 8];
    crate::crypto::random_bytes(&mut id);
    session.continuation_points.push(ContinuationPoint { id: id.clone(), max, rest });
    (status::GOOD, Some(id), refs)
}

/// Browse: the references of each node, `requestedMaxReferencesPerNode`
/// at a time.
pub fn browse(
    conn: &mut Connection,
    s: usize,
    r: &mut Reader,
    hdr: &RequestHeader,
    w: &mut Writer,
) -> Result<Reply, u32> {
    let view = r.node_id()?;
    let _view_timestamp = r.i64()?;
    let _view_version = r.u32()?;
    let max = r.u32()? as usize;
    let descriptions = r.array(17, read_description)?;
    if view != NodeId::NULL {
        return Err(status::BAD_VIEW_ID_UNKNOWN);
    }
    if descriptions.is_empty() {
        return Err(status::BAD_NOTHING_TO_DO);
    }
    let found: Vec<_> = {
        let space = conn.server.space.read().unwrap();
        descriptions.iter().map(|d| browse_node(&space, d)).collect()
    };
    begin(w, ids::BROWSE_RESPONSE, hdr);
    w.i32(found.len() as i32);
    for refs in found {
        match refs {
            Err(code) => write_result(w, code, None, &[]),
            Ok(refs) => {
                let (code, cp, refs) = page(conn, s, refs, max);
                write_result(w, code, cp.as_deref(), &refs);
            }
        }
    }
    w.i32(0); // diagnostic infos
    Ok(Reply::Now)
}

/// BrowseNext: the next references of each continuation point, or their
/// release.
pub fn browse_next(
    conn: &mut Connection,
    s: usize,
    r: &mut Reader,
    hdr: &RequestHeader,
    w: &mut Writer,
) -> Result<Reply, u32> {
    let release = r.bool()?;
    let ids_ = r.array(4, |r| Ok(r.bytes()?.unwrap_or(&[]).to_vec()))?;
    if ids_.is_empty() {
        return Err(status::BAD_NOTHING_TO_DO);
    }
    begin(w, ids::BROWSE_NEXT_RESPONSE, hdr);
    w.i32(ids_.len() as i32);
    for id in ids_ {
        let points = &mut conn.sessions[s].continuation_points;
        let Some(at) = points.iter().position(|p| p.id == id) else {
            write_result(w, status::BAD_CONTINUATION_POINT_INVALID, None, &[]);
            continue;
        };
        let cp = points.remove(at);
        if release {
            write_result(w, status::GOOD, None, &[]);
        } else {
            let (code, next, refs) = page(conn, s, cp.rest, cp.max);
            write_result(w, code, next.as_deref(), &refs);
        }
    }
    w.i32(0); // diagnostic infos
    Ok(Reply::Now)
}
