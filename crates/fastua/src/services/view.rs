//! View service set (Part 4 §5.8): Browse, BrowseNext,
//! TranslateBrowsePathsToNodeIds, RegisterNodes, UnregisterNodes.

use super::{begin, check_count, decode_err, session, Ctx, RequestHeader, SResult};
use crate::address_space::{is_known_ref_type, ref_type_matches, AddressSpace, NodeClass, Ref};
use crate::codec::{Reader, Writer};
use crate::server::{random_bytes, ContinuationPoint, Session};
use crate::types::{ids, status, NodeId, QualifiedName};
use std::sync::Arc;

#[derive(Clone, Copy)]
struct BrowseSpec {
    direction: u32,
    ref_type: u32,
    include_subtypes: bool,
    class_mask: u32,
    result_mask: u32,
}

impl BrowseSpec {
    #[inline]
    fn matches(&self, space: &AddressSpace, r: &Ref) -> bool {
        let dir_ok = match self.direction {
            0 => r.forward,
            1 => !r.forward,
            _ => true,
        };
        dir_ok
            && ref_type_matches(r.type_id, self.ref_type, self.include_subtypes)
            && (self.class_mask == 0 || self.class_mask & space.node(r.target).class() as u32 != 0)
    }
}

fn write_reference(w: &mut Writer, space: &AddressSpace, r: &Ref, mask: u32) {
    let target = space.node(r.target);
    if mask & 0x01 != 0 {
        w.node_id(&NodeId::ns0(r.type_id));
    } else {
        w.node_id(&NodeId::NULL);
    }
    w.bool(mask & 0x02 != 0 && r.forward);
    w.local_expanded_node_id(&target.id);
    if mask & 0x08 != 0 {
        w.qualified_name(&target.browse_name);
    } else {
        w.u16(0);
        w.str(None);
    }
    if mask & 0x10 != 0 {
        w.localized_text(&target.display_name);
    } else {
        w.u8(0);
    }
    w.i32(if mask & 0x04 != 0 { target.class() as i32 } else { 0 });
    let td = if mask & 0x20 != 0 && matches!(target.class(), NodeClass::Object | NodeClass::Variable) {
        target.type_definition().map(|t| &space.node(t).id)
    } else {
        None
    };
    w.local_expanded_node_id(td.unwrap_or(&NodeId::NULL));
}

/// Writes references of `node` starting at `from` into `scratch`.
/// Returns (count, resume index if more matching references remain).
fn browse_refs(
    space: &AddressSpace,
    node: u32,
    spec: &BrowseSpec,
    from: usize,
    max: usize,
    scratch: &mut Vec<u8>,
) -> (usize, Option<usize>) {
    let refs = &space.node(node).refs;
    let mut w = Writer::new(scratch);
    let mut count = 0;
    for (i, r) in refs.iter().enumerate().skip(from) {
        if !spec.matches(space, r) {
            continue;
        }
        if count == max {
            return (count, Some(i));
        }
        write_reference(&mut w, space, r, spec.result_mask);
        count += 1;
    }
    (count, None)
}

/// Encodes one BrowseResult, creating a continuation point when needed.
#[allow(clippy::too_many_arguments)]
fn browse_one(
    w: &mut Writer,
    session: &Session,
    space: &Arc<AddressSpace>,
    node: u32,
    spec: BrowseSpec,
    from: usize,
    max: usize,
    scratch: &mut Vec<u8>,
    limit_cps: usize,
) {
    scratch.clear();
    let (count, more) = browse_refs(space, node, &spec, from, max, scratch);
    let mut cp_id = None;
    if let Some(next_ref) = more {
        let mut cps = session.continuation_points.lock().unwrap_or_else(|e| e.into_inner());
        if cps.len() >= limit_cps {
            write_browse_error(w, status::BAD_NO_CONTINUATION_POINTS);
            return;
        }
        let mut id = [0u8; 16];
        random_bytes(&mut id);
        cps.push(ContinuationPoint {
            id,
            space: space.clone(),
            node,
            direction: spec.direction,
            ref_type: spec.ref_type,
            include_subtypes: spec.include_subtypes,
            class_mask: spec.class_mask,
            result_mask: spec.result_mask,
            max_refs: max,
            next_ref,
        });
        cp_id = Some(id);
    }
    w.u32(status::GOOD);
    w.bytes(cp_id.as_ref().map(|c| &c[..]));
    w.i32(count as i32);
    w.raw(scratch);
}

#[inline]
fn write_browse_error(w: &mut Writer, code: u32) {
    w.u32(code);
    w.bytes(None);
    w.empty_array();
}

pub(super) fn browse(ctx: &mut Ctx, h: &RequestHeader, r: &mut Reader, w: &mut Writer) -> SResult {
    let s = session(ctx, h, true)?;
    let view_id = r.node_id().map_err(decode_err)?;
    let _view_ts = r.i64().map_err(decode_err)?;
    let _view_version = r.u32().map_err(decode_err)?;
    if !view_id.is_null() {
        return Err(status::BAD_VIEW_ID_UNKNOWN);
    }
    let requested_max = r.u32().map_err(decode_err)? as usize;
    let n = r.length(17).map_err(decode_err)?.unwrap_or(0);
    check_count(ctx, n)?;
    let limits = ctx.server.limits();
    let max = if requested_max == 0 {
        limits.max_references_per_browse
    } else {
        requested_max.min(limits.max_references_per_browse)
    };
    let space = ctx.server.store.load_full();
    let mut scratch = Vec::with_capacity(1024);
    begin(w, ids::BROWSE_RESPONSE, h);
    w.i32(n as i32);
    for _ in 0..n {
        let id = r.node_id().map_err(decode_err)?;
        let direction = r.u32().map_err(decode_err)?;
        let ref_type_id = r.node_id().map_err(decode_err)?;
        let include_subtypes = r.bool().map_err(decode_err)?;
        let class_mask = r.u32().map_err(decode_err)?;
        let result_mask = r.u32().map_err(decode_err)?;
        let Some(node) = space.find(&id) else {
            write_browse_error(w, status::BAD_NODE_ID_UNKNOWN);
            continue;
        };
        if direction > 2 {
            write_browse_error(w, status::BAD_BROWSE_DIRECTION_INVALID);
            continue;
        }
        let ref_type = if ref_type_id.is_null() {
            0
        } else {
            match ref_type_id.as_ns0() {
                Some(t) if is_known_ref_type(t) => t,
                _ => {
                    write_browse_error(w, status::BAD_REFERENCE_TYPE_ID_INVALID);
                    continue;
                }
            }
        };
        let spec = BrowseSpec { direction, ref_type, include_subtypes, class_mask, result_mask };
        browse_one(w, &s, &space, node, spec, 0, max, &mut scratch, limits.max_browse_continuation_points);
    }
    w.empty_array();
    Ok(())
}

pub(super) fn browse_next(ctx: &mut Ctx, h: &RequestHeader, r: &mut Reader, w: &mut Writer) -> SResult {
    let s = session(ctx, h, true)?;
    let release = r.bool().map_err(decode_err)?;
    let n = r.length(4).map_err(decode_err)?.unwrap_or(0);
    check_count(ctx, n)?;
    let limit_cps = ctx.server.limits().max_browse_continuation_points;
    let mut scratch = Vec::with_capacity(1024);
    begin(w, ids::BROWSE_NEXT_RESPONSE, h);
    w.i32(n as i32);
    for _ in 0..n {
        let id = r.bytes().map_err(decode_err)?.unwrap_or(&[]);
        let cp = {
            let mut cps = s.continuation_points.lock().unwrap_or_else(|e| e.into_inner());
            cps.iter().position(|c| c.id[..] == *id).map(|i| cps.swap_remove(i))
        };
        let Some(cp) = cp else {
            write_browse_error(w, status::BAD_CONTINUATION_POINT_INVALID);
            continue;
        };
        if release {
            write_browse_error(w, status::GOOD);
            continue;
        }
        let spec = BrowseSpec {
            direction: cp.direction,
            ref_type: cp.ref_type,
            include_subtypes: cp.include_subtypes,
            class_mask: cp.class_mask,
            result_mask: cp.result_mask,
        };
        browse_one(w, &s, &cp.space, cp.node, spec, cp.next_ref, cp.max_refs, &mut scratch, limit_cps);
    }
    w.empty_array();
    Ok(())
}

pub(super) fn translate(ctx: &mut Ctx, h: &RequestHeader, r: &mut Reader, w: &mut Writer) -> SResult {
    session(ctx, h, true)?;
    let n = r.length(6).map_err(decode_err)?.unwrap_or(0);
    check_count(ctx, n)?;
    let space = ctx.server.store.cached(ctx.space);
    begin(w, ids::TRANSLATE_BROWSE_PATHS_RESPONSE, h);
    w.i32(n as i32);
    // The nodes reached so far, and those reached by the next element.
    let mut current: Vec<u32> = Vec::new();
    let mut next: Vec<u32> = Vec::new();
    for _ in 0..n {
        let start = r.node_id().map_err(decode_err)?;
        let path = r.array(10, PathElement::decode).map_err(decode_err)?;
        match follow_path(space, &start, &path, &mut current, &mut next) {
            Ok(()) => {
                w.u32(status::GOOD);
                w.i32(current.len() as i32);
                for &t in &current {
                    w.local_expanded_node_id(&space.node(t).id);
                    w.u32(u32::MAX); // remainingPathIndex: the whole path matched
                }
            }
            Err(code) => {
                w.u32(code);
                w.empty_array();
            }
        }
    }
    w.empty_array();
    Ok(())
}

/// One element of a RelativePath.
struct PathElement {
    /// Null: any reference.
    ref_type: NodeId,
    inverse: bool,
    subtypes: bool,
    name: QualifiedName,
}

impl PathElement {
    fn decode(r: &mut Reader) -> crate::codec::DResult<Self> {
        Ok(PathElement { ref_type: r.node_id()?, inverse: r.bool()?, subtypes: r.bool()?, name: r.qualified_name()? })
    }

    /// The reference type to follow and whether its subtypes count.
    fn reference(&self) -> Result<(u32, bool), u32> {
        if self.ref_type.is_null() {
            return Ok((ids::REFERENCES, true));
        }
        match self.ref_type.as_ns0() {
            Some(t) if is_known_ref_type(t) => Ok((t, self.subtypes)),
            _ => Err(status::BAD_REFERENCE_TYPE_ID_INVALID),
        }
    }
}

/// Follows `path` from `start`, one element at a time: the targets are
/// left in `current` (`next` is scratch space).
fn follow_path(
    space: &crate::address_space::AddressSpace,
    start: &NodeId,
    path: &[PathElement],
    current: &mut Vec<u32>,
    next: &mut Vec<u32>,
) -> Result<(), u32> {
    let start = space.find(start).ok_or(status::BAD_NODE_ID_UNKNOWN)?;
    if path.is_empty() {
        return Err(status::BAD_NOTHING_TO_DO);
    }
    if path.iter().any(|e| e.name.name.is_empty()) {
        return Err(status::BAD_BROWSE_NAME_INVALID);
    }
    current.clear();
    current.push(start);
    for e in path {
        let (ref_type, subtypes) = e.reference()?;
        next.clear();
        for &c in current.iter() {
            for rf in &space.node(c).refs {
                if rf.forward != e.inverse
                    && ref_type_matches(rf.type_id, ref_type, subtypes)
                    && space.node(rf.target).browse_name == e.name
                    && !next.contains(&rf.target)
                {
                    next.push(rf.target);
                }
            }
        }
        std::mem::swap(current, next);
        if current.is_empty() {
            return Err(status::BAD_NO_MATCH);
        }
    }
    Ok(())
}

pub(super) fn register_nodes(ctx: &mut Ctx, h: &RequestHeader, r: &mut Reader, w: &mut Writer) -> SResult {
    session(ctx, h, true)?;
    let ids_in = r.array(2, |r| r.node_id()).map_err(decode_err)?;
    check_count(ctx, ids_in.len())?;
    begin(w, ids::REGISTER_NODES_RESPONSE, h);
    w.i32(ids_in.len() as i32);
    for id in &ids_in {
        w.node_id(id);
    }
    Ok(())
}

pub(super) fn unregister_nodes(ctx: &mut Ctx, h: &RequestHeader, r: &mut Reader, w: &mut Writer) -> SResult {
    session(ctx, h, true)?;
    let n = r.array(2, |r| r.node_id()).map_err(decode_err)?.len();
    check_count(ctx, n)?;
    begin(w, ids::UNREGISTER_NODES_RESPONSE, h);
    Ok(())
}
