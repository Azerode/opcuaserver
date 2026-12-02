//! Sampling groups: the items sampled at one interval.

use super::item::Source;
use crate::value::ValueCell;
use std::sync::Arc;
/// Items sharing a sampling interval.
pub(super) struct Group {
    pub(super) interval_ns: u64,
    pub(super) next: u64,
    pub(super) items: Vec<Hot>,
    /// `items` sorted by change stamp, cut into runs of one stamp each.
    pub(super) blocks: Vec<Block>,
    /// `items[always..]` have no cell: sampled on every pass.
    pub(super) always: usize,
    /// `items` changed since `blocks` was built.
    pub(super) stale: bool,
}

/// Items of a group whose cells share one change stamp.
pub(super) struct Block {
    pub(super) stamp: &'static std::sync::atomic::AtomicU32,
    /// Stamp seen at the last pass; `u64::MAX` = scan unconditionally.
    pub(super) seen: u64,
    pub(super) start: u32,
    pub(super) end: u32,
}

impl Group {
    pub(super) fn new(interval_ns: u64, next: u64, items: Vec<Hot>) -> Group {
        Group { interval_ns, next, items, blocks: Vec::new(), always: 0, stale: true }
    }

    /// Sorts the items by stamp and rebuilds the block runs (after items
    /// were added, moved or rebound; never in the steady state).
    #[cold]
    pub(super) fn reindex(&mut self) {
        let key = |h: &Hot| h.cell.as_ref().map_or(usize::MAX, |c| c.stamp() as *const _ as usize);
        self.items.sort_unstable_by_key(key);
        self.blocks.clear();
        self.always = self.items.len();
        let mut i = 0;
        while i < self.items.len() {
            let Some(c) = &self.items[i].cell else {
                self.always = i;
                break;
            };
            let stamp = c.stamp();
            let start = i;
            while i < self.items.len() && self.items[i].cell.as_ref().is_some_and(|c| std::ptr::eq(c.stamp(), stamp)) {
                i += 1;
            }
            self.blocks.push(Block { stamp, seen: u64::MAX, start: start as u32, end: i as u32 });
        }
        self.stale = false;
    }
}

/// What a sampling pass touches for one item: 16 contiguous bytes, so a pass
/// over unchanged values reads this array and each cell's change counter,
/// never the (large) item.
pub(super) struct Hot {
    pub(super) cell: Option<Arc<ValueCell>>,
    /// Change counter seen at the last pass (odd = sample unconditionally).
    pub(super) seen: u32,
    pub(super) slot: u32,
}

impl Hot {
    pub(super) fn new(slot: u32, source: &Source) -> Hot {
        let cell = match source {
            Source::Cell(c) => Some(c.clone()),
            _ => None,
        };
        Hot { cell, seen: 1, slot }
    }
}
