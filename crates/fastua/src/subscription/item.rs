//! MonitoredItems: sources, queues, sampling and encoding.

use super::{OVERFLOW_BITS, TRIGGER_STATUS, TRIGGER_STATUS_VALUE, TRIGGER_STATUS_VALUE_TIMESTAMP};
use crate::address_space::{encode_server_status, AddressSpace, NodeKind, ValueSource, ACCESS_READ};
use crate::codec::Writer;
use crate::server::Limits;
use crate::types::status::BAD_FILTER_NOT_ALLOWED;
use crate::types::{now_ticks, status, NodeId, Variant};
use crate::value::{self, ValueCell, ENCODED_MAX, NO_SOURCE_TS};
use std::collections::VecDeque;
use std::sync::Arc;
/// Where an item's samples come from.
pub(super) enum Source {
    /// A configured variable: change counter + seqlock.
    Cell(Arc<ValueCell>),
    /// Server_ServerStatus_CurrentTime.
    Time,
    /// Server_ServerStatus.
    Status,
    /// A server diagnostics counter.
    Diag(u8),
    /// A value that never changes (other attributes, constant variables).
    Fixed(Variant),
    /// The node disappeared in a configuration reload.
    Gone,
    /// AggregateFilter: one value per processing interval, computed from
    /// the variable's history.
    Aggregate(Box<AggState>),
}

/// AggregateFilter as requested (Part 4 §7.22.4).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct AggSpec {
    /// DateTime; 0 = now.
    pub start: i64,
    pub aggregate: u32,
    pub interval_ms: f64,
    pub config: crate::aggregates::Config,
}

/// AggregateFilterResult: (revised start, revised interval, configuration).
pub type AggRevised = (i64, f64, crate::aggregates::Config);

/// State of a monitored item with an AggregateFilter.
pub struct AggState {
    /// `None` while the variable is gone (after a reload).
    pub(super) cell: Option<Arc<ValueCell>>,
    pub(super) aggregate: u32,
    /// Ticks (100 ns).
    pub(super) interval: i64,
    /// End of the next interval to report.
    pub(super) next_end: i64,
    pub(super) config: crate::aggregates::Config,
}

impl AggState {
    /// The aggregate of `[next_end - interval, next_end)`.
    pub(super) fn compute(&self) -> crate::value::Sample {
        let (s, e) = (self.next_end - self.interval, self.next_end);
        let Some(h) = self.cell.as_ref().and_then(|c| c.history()) else {
            return crate::value::Sample {
                value: Variant::Empty,
                status: status::BAD_NODE_ID_UNKNOWN,
                source_ts: s,
                server_ts: e,
            };
        };
        h.window_with(s, e, |w| {
            crate::aggregates::compute(
                self.aggregate,
                h.kind(),
                false,
                &self.config,
                crate::aggregates::Interval { start: s, end: e, partial: false, ts: s },
                w,
            )
        })
    }
}

pub(super) const TAG_BITS: u8 = 0;
pub(super) const TAG_VAR: u8 = 1;
pub(super) const TAG_NONE: u8 = 2;

/// One queued sample: 32 bytes, `Copy`. Variable-length values (TAG_VAR)
/// keep their payload in the queue's side buffer.
#[derive(Clone, Copy)]
pub(super) struct Entry {
    pub(super) bits: u64,
    pub(super) src: i64,
    pub(super) srv: i64,
    pub(super) status: u32,
    pub(super) tag: u8,
}

/// Sample queue. A single entry (the default queue size of 1) stays inline
/// in the item: no separate buffer, no extra cache line per notification.
/// Invariant: `one` is only used while `many` is empty. The boxes keep the
/// rarely used buffers at 8 bytes each in the item.
#[allow(clippy::box_collection)]
pub(super) struct Queue {
    pub(super) one: Entry,
    pub(super) has_one: bool,
    pub(super) many: Option<Box<VecDeque<Entry>>>,
    /// Payloads of the TAG_VAR entries, in queue order.
    pub(super) vars: Option<Box<VecDeque<Variant>>>,
}

impl Queue {
    pub(super) fn new() -> Queue {
        Queue {
            one: Entry { bits: 0, src: 0, srv: 0, status: 0, tag: TAG_NONE },
            has_one: false,
            many: None,
            vars: None,
        }
    }

    #[inline]
    pub(super) fn len(&self) -> usize {
        self.has_one as usize + self.many.as_ref().map_or(0, |m| m.len())
    }

    #[inline]
    pub(super) fn is_empty(&self) -> bool {
        !self.has_one && self.many.as_ref().is_none_or(|m| m.is_empty())
    }

    #[inline]
    pub(super) fn push_back(&mut self, e: Entry, var: Option<Variant>) {
        if let Some(v) = var {
            self.vars.get_or_insert_with(Default::default).push_back(v);
        }
        if self.is_empty() {
            self.one = e;
            self.has_one = true;
        } else {
            let m = self.many.get_or_insert_with(|| Box::new(VecDeque::with_capacity(4)));
            if self.has_one {
                m.push_back(self.one);
                self.has_one = false;
            }
            m.push_back(e);
        }
    }

    #[inline]
    pub(super) fn pop_front(&mut self) -> Option<Entry> {
        let e = if self.has_one {
            self.has_one = false;
            self.one
        } else {
            self.many.as_mut()?.pop_front()?
        };
        if e.tag == TAG_VAR {
            self.vars.as_mut().and_then(|v| v.pop_front());
        }
        Some(e)
    }

    #[inline]
    pub(super) fn pop_back(&mut self) -> Option<Entry> {
        let e = if self.has_one {
            self.has_one = false;
            self.one
        } else {
            self.many.as_mut()?.pop_back()?
        };
        if e.tag == TAG_VAR {
            self.vars.as_mut().and_then(|v| v.pop_back());
        }
        Some(e)
    }

    #[inline]
    pub(super) fn front(&self) -> Option<&Entry> {
        if self.has_one {
            Some(&self.one)
        } else {
            self.many.as_ref()?.front()
        }
    }

    /// Payload of the front entry when it is a TAG_VAR one.
    pub(super) fn front_var(&self) -> Option<&Variant> {
        self.vars.as_ref()?.front()
    }

    #[inline]
    pub(super) fn front_mut(&mut self) -> Option<&mut Entry> {
        if self.has_one {
            Some(&mut self.one)
        } else {
            self.many.as_mut()?.front_mut()
        }
    }

    pub(super) fn clear(&mut self) {
        self.has_one = false;
        if let Some(m) = &mut self.many {
            m.clear();
        }
        if let Some(v) = &mut self.vars {
            v.clear();
        }
    }
}

/// Parsed DataChangeFilter (absent = StatusValue, no deadband).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Filter {
    pub trigger: u32,
    /// Absolute deadband, 0 = none.
    pub deadband: f64,
}

impl Default for Filter {
    fn default() -> Self {
        Filter { trigger: TRIGGER_STATUS_VALUE, deadband: 0.0 }
    }
}

/// What CreateMonitoredItems / ModifyMonitoredItems ask for.
pub struct ItemParams {
    pub client_handle: u32,
    pub sampling_ms: f64,
    pub filter: Filter,
    /// Percent deadband: `filter.deadband` is a percentage of the EURange.
    pub percent_deadband: bool,
    pub filter_present: bool,
    pub queue_size: u32,
    pub discard_oldest: bool,
}

/// What a new data item monitors, and how (CreateMonitoredItems).
pub struct NewItem {
    pub node: NodeId,
    pub attribute: u32,
    /// NumericRange: only those elements are compared and reported.
    pub range: Option<(usize, usize)>,
    pub mode: u32,
    /// TimestampsToReturn: (source, server).
    pub ts: (bool, bool),
    /// The session may write the node (for items on writable variables).
    pub can_write: bool,
}

/// Item data the sampling and publishing paths do not touch.
pub(super) struct Cold {
    pub(super) node: NodeId,
    pub(super) attribute: u32,
    /// UserAccessLevel depends on the session's rights.
    pub(super) can_write: bool,
    /// Last reported variable-length value.
    pub(super) last_var: Option<Variant>,
    /// Items triggered by this one (SetTriggering).
    pub(super) links: Vec<u32>,
    /// Percent deadband (0 = none), recomputed when the EURange changes.
    pub(super) percent: f64,
    /// NumericRange of the reported value (`None` = whole value).
    pub(super) range: Option<(usize, usize)>,
}

/// A data monitored item: sampling state, filter and queue.
pub struct Item {
    pub id: u32,
    pub client_handle: u32,
    pub mode: u32,
    pub(super) cold: Box<Cold>,
    /// `cold.links` is not empty.
    pub(super) linked: bool,
    pub(super) source: Source,
    pub(super) kind: u8,
    pub(super) size: u8,
    pub(super) ts_src: bool,
    pub(super) ts_srv: bool,
    pub sampling_ms: f64,
    pub(super) group: usize,
    pub queue_size: usize,
    pub(super) discard_oldest: bool,
    pub(super) filter: Filter,
    /// Something has been sampled since creation / re-enable.
    pub(super) sampled: bool,
    pub(super) last_seq: u32,
    pub(super) last_status: u32,
    pub(super) last_bits: u64,
    pub(super) last_src: i64,
    pub(super) queue: Queue,
    /// In the subscription's `dirty` list.
    pub(super) dirty: bool,
}

impl Item {
    /// Samples the source; queues the value if the filter says it changed.
    /// Returns true when something was queued.
    #[inline]
    pub(super) fn sample(&mut self, space: Option<&AddressSpace>) -> bool {
        // Numeric cells: everything inline, no Variant.
        if let (Source::Cell(c), true) = (&self.source, self.size != 0) {
            let r = c.raw();
            if self.sampled && r.seq == self.last_seq {
                return false;
            }
            self.last_seq = r.seq;
            if self.sampled && !self.changed_bits(r.bits, r.status, r.source_ts) {
                return false;
            }
            self.sampled = true;
            self.last_bits = r.bits;
            self.last_status = r.status;
            self.last_src = r.source_ts;
            self.push(
                Entry { bits: r.bits, src: r.source_ts, srv: r.server_ts, status: r.status, tag: TAG_BITS },
                None,
            );
            return true;
        }
        self.sample_other(space)
    }

    #[inline(never)]
    pub(super) fn sample_other(&mut self, space: Option<&AddressSpace>) -> bool {
        match &self.source {
            Source::Cell(c) => {
                let seq = c.version();
                if self.sampled && seq == self.last_seq {
                    return false;
                }
                let s = c.read();
                self.last_seq = seq;
                self.offer(s.value, s.status, s.source_ts, s.server_ts)
            }
            Source::Time => {
                let now = now_ticks();
                self.offer(Variant::DateTime(now), status::GOOD, now, now)
            }
            Source::Status => {
                let Some(space) = space else { return false };
                let now = now_ticks();
                self.offer(encode_server_status(&space.info), status::GOOD, now, now)
            }
            Source::Diag(i) => {
                let Some(space) = space else { return false };
                let now = now_ticks();
                self.offer(space.info.diagnostics.value(*i), status::GOOD, now, now)
            }
            Source::Fixed(v) => {
                if self.sampled {
                    return false;
                }
                let v = v.clone();
                let src = if self.cold.attribute == crate::services::attr::VALUE { now_ticks() } else { NO_SOURCE_TS };
                self.offer(v, status::GOOD, src, now_ticks())
            }
            Source::Aggregate(_) => {
                // Every interval completed since the last pass (at most a
                // queue's worth when the thread was held up).
                let now = now_ticks();
                let mut queued = false;
                let mut n = 0;
                while let Source::Aggregate(a) = &mut self.source {
                    if a.next_end > now {
                        break;
                    }
                    if n > self.queue_size {
                        let behind = (now - a.next_end) / a.interval;
                        a.next_end += behind * a.interval;
                    }
                    let out = a.compute();
                    a.next_end += a.interval;
                    n += 1;
                    queued |= self.offer(out.value, out.status, out.source_ts, now);
                }
                queued
            }
            Source::Gone => {
                if self.sampled && self.last_status == status::BAD_NODE_ID_UNKNOWN {
                    return false;
                }
                self.sampled = true;
                self.last_status = status::BAD_NODE_ID_UNKNOWN;
                self.cold.last_var = None;
                let now = now_ticks();
                let e =
                    Entry { bits: 0, src: NO_SOURCE_TS, srv: now, status: status::BAD_NODE_ID_UNKNOWN, tag: TAG_NONE };
                self.push(e, None);
                true
            }
        }
    }

    #[inline]
    pub(super) fn changed_bits(&self, bits: u64, st: u32, src: i64) -> bool {
        if st != self.last_status {
            return true;
        }
        match self.filter.trigger {
            TRIGGER_STATUS => false,
            t => {
                let value_changed = if self.filter.deadband > 0.0 {
                    match (value::bits_as_f64(self.kind, bits), value::bits_as_f64(self.kind, self.last_bits)) {
                        (Some(a), Some(b)) => (a - b).abs() > self.filter.deadband,
                        _ => bits != self.last_bits,
                    }
                } else {
                    bits != self.last_bits
                };
                value_changed || (t == TRIGGER_STATUS_VALUE_TIMESTAMP && src != self.last_src)
            }
        }
    }

    /// Variable-length / generated values: compare and queue.
    pub(super) fn offer(&mut self, mut v: Variant, mut st: u32, src: i64, srv: i64) -> bool {
        if let Some(range) = self.cold.range {
            match crate::services::apply_range(&v, range) {
                Ok(x) => v = x,
                Err(code) => (v, st) = (Variant::Empty, code),
            }
        }
        if self.sampled {
            let same_status = st == self.last_status;
            let changed = match self.filter.trigger {
                TRIGGER_STATUS => !same_status,
                t => {
                    let value_changed = match (&self.cold.last_var, self.filter.deadband > 0.0) {
                        (Some(last), true) => match (value::variant_as_f64(&v), value::variant_as_f64(last)) {
                            (Some(a), Some(b)) => (a - b).abs() > self.filter.deadband,
                            _ => *last != v,
                        },
                        (Some(last), false) => *last != v,
                        (None, _) => true,
                    };
                    !same_status || value_changed || (t == TRIGGER_STATUS_VALUE_TIMESTAMP && src != self.last_src)
                }
            };
            if !changed {
                return false;
            }
        }
        self.sampled = true;
        self.last_status = st;
        self.last_src = src;
        self.cold.last_var = Some(v.clone());
        self.push(Entry { bits: 0, src, srv, status: st, tag: TAG_VAR }, Some(v));
        true
    }

    /// Queues a sample, applying the overflow rules (Part 4 §5.12.1.5).
    #[inline(always)]
    pub(super) fn push(&mut self, e: Entry, var: Option<Variant>) {
        if self.queue_size == 1 && var.is_none() && self.queue.many.is_none() && self.queue.one.tag != TAG_VAR {
            // Default queue of one: replace in place.
            self.queue.one = e;
            self.queue.has_one = true;
            return;
        }
        self.push_slow(e, var)
    }

    #[inline(never)]
    pub(super) fn push_slow(&mut self, mut e: Entry, var: Option<Variant>) {
        if self.queue.len() >= self.queue_size {
            let flag = self.queue_size > 1;
            if self.discard_oldest {
                self.queue.pop_front();
                if flag {
                    if let Some(f) = self.queue.front_mut() {
                        f.status |= OVERFLOW_BITS;
                    }
                }
            } else {
                self.queue.pop_back();
                if flag {
                    e.status |= OVERFLOW_BITS;
                }
            }
        }
        self.queue.push_back(e, var);
    }

    /// Encodes `clientHandle | DataValue` of one queued sample (`var`: the
    /// payload of a TAG_VAR entry).
    #[inline]
    pub(super) fn write_entry(&self, w: &mut Writer, e: &Entry, var: Option<&Variant>) {
        w.u32(self.client_handle);
        match (e.tag, var) {
            (TAG_BITS, _) => {
                let mut buf = [0u8; ENCODED_MAX];
                let n = value::encode_raw(
                    self.kind,
                    self.size,
                    e.bits,
                    e.status,
                    e.src,
                    e.srv,
                    self.ts_src,
                    self.ts_srv,
                    &mut buf,
                );
                w.raw_prefix(&buf, n);
            }
            (TAG_VAR, Some(v)) => {
                let bad = e.status != status::GOOD;
                let src = self.ts_src && e.src != NO_SOURCE_TS;
                w.u8(0x01 | (bad as u8) << 1 | (src as u8) << 2 | (self.ts_srv as u8) << 3);
                w.variant(v);
                if bad {
                    w.u32(e.status);
                }
                if src {
                    w.i64(e.src);
                }
                if self.ts_srv {
                    w.i64(e.srv);
                }
            }
            _ => {
                w.u8(0x02 | (self.ts_srv as u8) << 3);
                w.u32(e.status);
                if self.ts_srv {
                    w.i64(e.srv);
                }
            }
        }
    }
}

/// Resolves what an item samples. `Err` is the per-item status code.
/// Event items need an Object whose EventNotifier has SubscribeToEvents.
pub(super) fn check_notifier(space: &AddressSpace, node: &NodeId) -> Result<(), u32> {
    let n = space.get(node).ok_or(status::BAD_NODE_ID_UNKNOWN)?;
    match n.kind {
        NodeKind::Object { event_notifier } if event_notifier & 1 != 0 => Ok(()),
        NodeKind::Object { .. } => Err(BAD_FILTER_NOT_ALLOWED),
        _ => Err(status::BAD_ATTRIBUTE_ID_INVALID),
    }
}

/// Event queues hold at least two entries (an overflow event and the
/// newest event); 0 asks for the server default.
pub(super) fn event_queue_size(l: &Limits, requested: u32) -> usize {
    let max = l.max_queue_size.max(2) as usize;
    match requested {
        0 => 1000.min(max),
        q => (q as usize).clamp(2, max),
    }
}

/// Percent deadband (Part 8, §5.3.2.2): a share of the EURange span.
pub(super) fn percent_to_absolute(percent: f64, (low, high): (f64, f64)) -> f64 {
    percent / 100.0 * (high - low)
}

pub(super) fn resolve(
    space: &AddressSpace,
    node: &NodeId,
    attribute: u32,
    can_write: bool,
) -> Result<(Source, u8, u8), u32> {
    use crate::services::attr;
    let n = space.get(node).ok_or(status::BAD_NODE_ID_UNKNOWN)?;
    if attribute == attr::VALUE {
        let NodeKind::Variable { value, access, .. } = &n.kind else {
            return Err(status::BAD_ATTRIBUTE_ID_INVALID);
        };
        if access & ACCESS_READ == 0 {
            return Err(status::BAD_NOT_READABLE);
        }
        return Ok(match value {
            ValueSource::Cell(c) => (Source::Cell(c.clone()), c.kind(), c.inline_size()),
            ValueSource::Static(v) => (Source::Fixed(v.clone()), 0, 0),
            ValueSource::CurrentTime => (Source::Time, 0, 0),
            ValueSource::ServerStatus => (Source::Status, 0, 0),
            ValueSource::Diagnostics(i) => (Source::Diag(*i), 0, 0),
        });
    }
    // Other attributes do not change while the node exists: read once.
    let v = crate::services::attribute_value(n, attribute, can_write).ok_or(status::BAD_ATTRIBUTE_ID_INVALID)?;
    Ok((Source::Fixed(v), 0, 0))
}

// ---------------------------------------------------------------- subscriptions

#[cfg(test)]
mod tests {
    use super::*;
    use crate::subscription::MODE_REPORTING;
    use crate::types::builtin;

    fn entry(bits: u64) -> Entry {
        Entry { bits, src: 0, srv: 0, status: 0, tag: TAG_BITS }
    }

    fn item(queue_size: usize, discard_oldest: bool) -> Item {
        Item {
            id: 1,
            client_handle: 1,
            mode: MODE_REPORTING,
            cold: Box::new(Cold {
                node: NodeId::NULL,
                attribute: 13,
                can_write: false,
                last_var: None,
                links: Vec::new(),
                percent: 0.0,
                range: None,
            }),
            linked: false,
            source: Source::Gone,
            kind: builtin::DOUBLE,
            size: 8,
            ts_src: false,
            ts_srv: false,
            sampling_ms: 1.0,
            group: 0,
            queue_size,
            discard_oldest,
            filter: Filter::default(),
            sampled: false,
            last_seq: 0,
            last_status: 0,
            last_bits: 0,
            last_src: 0,
            queue: Queue::new(),
            dirty: false,
        }
    }

    fn drain(it: &mut Item) -> Vec<(u64, bool)> {
        let mut v = Vec::new();
        while let Some(e) = it.queue.pop_front() {
            v.push((e.bits, e.status & OVERFLOW_BITS == OVERFLOW_BITS));
        }
        v
    }

    #[test]
    fn overflow_policies() {
        let mut it = item(3, true);
        for b in 1..=5 {
            it.push(entry(b), None);
        }
        assert_eq!(drain(&mut it), vec![(3, true), (4, false), (5, false)]);

        let mut it = item(3, false);
        for b in 1..=5 {
            it.push(entry(b), None);
        }
        assert_eq!(drain(&mut it), vec![(1, false), (2, false), (5, true)]);

        // Queue of one: the newest value replaces, no overflow bit.
        let mut it = item(1, true);
        for b in 1..=5 {
            it.push(entry(b), None);
        }
        assert_eq!(drain(&mut it), vec![(5, false)]);
    }

    #[test]
    fn variable_length_payloads_stay_in_order() {
        let mut it = item(2, true);
        it.push(Entry { tag: TAG_VAR, ..entry(0) }, Some(Variant::string("a")));
        it.push(entry(7), None);
        it.push(Entry { tag: TAG_VAR, ..entry(0) }, Some(Variant::string("b")));
        // "a" was discarded with its payload.
        assert_eq!(it.queue.front().unwrap().bits, 7);
        it.queue.pop_front();
        assert_eq!(it.queue.front_var(), Some(&Variant::string("b")));
    }
}
