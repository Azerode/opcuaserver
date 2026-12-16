//! Subscriptions and MonitoredItems (Part 4 §5.12, §5.13).
//!
//! A session owns its subscriptions. The thread of the connection the session
//! is bound to drives them: it sleeps in `ppoll` until the next sampling or
//! publishing deadline, samples the items that are due, and answers queued
//! Publish requests. The session mutex is only contended when another
//! connection transfers a subscription.
//!
//! Hot path costs: an item whose value did not change since the last sample
//! costs one atomic load (the cell's change counter). A changed numeric value
//! is copied out of the seqlock into a preallocated ring; publishing encodes
//! the ring straight into a reused buffer. Steady state allocates nothing for
//! numeric values: queues grow once to their size, NotificationMessage and
//! retransmission buffers are recycled.

use group::{Group, Hot};
use item::{check_notifier, event_queue_size, percent_to_absolute, resolve, Cold, Queue, Source, TAG_VAR};
pub use item::{AggRevised, AggSpec, AggState, Filter, Item, ItemParams, NewItem};
use publish::Sent;
pub use publish::{PublishRequest, Ready, SessionSubs};
mod group;
mod item;
mod publish;

use crate::address_space::AddressSpace;
use crate::codec::Writer;
use crate::events::{EventFilter, EventItem};
use crate::server::Limits;
use crate::types::status::{
    BAD_DEADBAND_FILTER_INVALID, BAD_FILTER_NOT_ALLOWED, BAD_MONITORED_ITEM_FILTER_INVALID,
    BAD_MONITORED_ITEM_FILTER_UNSUPPORTED, BAD_MONITORED_ITEM_ID_INVALID, BAD_MONITORING_MODE_INVALID,
    BAD_SEQUENCE_NUMBER_UNKNOWN, BAD_TOO_MANY_MONITORED_ITEMS,
};
use crate::types::*;
use crate::value;
use std::collections::VecDeque;
use std::sync::Arc;

pub const MODE_DISABLED: u32 = 0;
pub const MODE_SAMPLING: u32 = 1;
pub const MODE_REPORTING: u32 = 2;

/// DataChangeTrigger (Part 4 §7.22.2).
pub const TRIGGER_STATUS: u32 = 0;
pub const TRIGGER_STATUS_VALUE: u32 = 1;
pub const TRIGGER_STATUS_VALUE_TIMESTAMP: u32 = 2;

/// StatusCode InfoType = DataValue | Overflow (Part 4 §7.39.1).
const OVERFLOW_BITS: u32 = 0x0480;

/// Monotonic clock in nanoseconds (vDSO, no syscall).
#[cfg(unix)]
#[inline]
#[allow(clippy::unnecessary_cast)] // time_t / c_long are not i64 on every target
pub fn mono_ns() -> u64 {
    let mut t = libc::timespec { tv_sec: 0, tv_nsec: 0 };
    // SAFETY: valid pointer; CLOCK_MONOTONIC always exists.
    unsafe { libc::clock_gettime(libc::CLOCK_MONOTONIC, &mut t) };
    t.tv_sec as u64 * 1_000_000_000 + t.tv_nsec as u64
}

/// Monotonic clock in nanoseconds on Windows: QueryPerformanceCounter, which
/// like CLOCK_MONOTONIC counts from boot.
#[cfg(windows)]
#[inline]
pub fn mono_ns() -> u64 {
    use std::sync::atomic::{AtomicU64, Ordering};
    use windows_sys::Win32::System::Performance::{QueryPerformanceCounter, QueryPerformanceFrequency};
    static FREQ: AtomicU64 = AtomicU64::new(0);
    let mut f = FREQ.load(Ordering::Relaxed);
    if f == 0 {
        let mut v = 0i64;
        // SAFETY: valid pointer; never fails since Windows XP.
        unsafe { QueryPerformanceFrequency(&mut v) };
        f = v.max(1) as u64;
        FREQ.store(f, Ordering::Relaxed);
    }
    let mut c = 0i64;
    // SAFETY: valid pointer.
    unsafe { QueryPerformanceCounter(&mut c) };
    if f == 10_000_000 {
        // The usual frequency since Windows 10: no 128-bit division.
        return c as u64 * 100;
    }
    (c as u64 as u128 * 1_000_000_000 / f as u128) as u64
}

#[inline]
fn ms_to_ns(ms: f64) -> u64 {
    (ms * 1e6) as u64
}

#[inline]
fn next_seq(s: u32) -> u32 {
    s.checked_add(1).unwrap_or(1)
}

// ---------------------------------------------------------------- items

/// Publishing parameters as revised by the server.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SubParams {
    pub interval_ms: f64,
    pub lifetime: u32,
    pub keepalive: u32,
    pub max_notifications: u32,
    pub priority: u8,
}

impl SubParams {
    /// Part 4 §5.13.2.2 revision rules.
    pub fn revise(
        l: &Limits,
        interval_ms: f64,
        lifetime: u32,
        keepalive: u32,
        max_notifications: u32,
        priority: u8,
    ) -> SubParams {
        let interval_ms = if interval_ms.is_finite() && interval_ms > l.min_publishing_interval_ms {
            interval_ms.min(l.max_publishing_interval_ms)
        } else {
            l.min_publishing_interval_ms
        };
        let keepalive = keepalive.clamp(1, l.max_keep_alive_count);
        // The lifetime must be at least three keep-alive periods.
        let lifetime =
            lifetime.max(keepalive.saturating_mul(3)).min(l.max_lifetime_count.max(keepalive.saturating_mul(3)));
        let cap = l.max_notifications_per_publish;
        let max_notifications = if max_notifications == 0 || max_notifications > cap { cap } else { max_notifications };
        SubParams { interval_ms, lifetime, keepalive, max_notifications, priority }
    }
}

/// A subscription: its monitored items grouped by sampling interval, the
/// publishing timer state and the retransmission queue.
pub struct Subscription {
    pub id: u32,
    pub params: SubParams,
    interval_ns: u64,
    pub publishing_enabled: bool,
    next_publish: u64,
    keepalive_counter: u32,
    lifetime_counter: u32,
    message_sent: bool,
    /// A message (data or keep-alive) is due and waits for a Publish request.
    pending: bool,
    /// Sequence number of the next NotificationMessage.
    seq: u32,
    items: Vec<Option<Item>>,
    free: Vec<u32>,
    by_id: FxHashMap<u32, u32>,
    next_item_id: u32,
    groups: Vec<Group>,
    /// Slots with queued samples to report, in order.
    dirty: Vec<u32>,
    links: usize,
    /// Event monitored items (EventNotifier attribute + EventFilter).
    events: Vec<EventItem>,
    retransmit: VecDeque<Sent>,
    pool: Vec<Vec<u8>>,
    generation: u64,
    /// Counts this subscription in CurrentSubscriptionCount while it lives.
    diagnostics: Option<Arc<crate::diagnostics::Diagnostics>>,
}

impl Drop for Subscription {
    fn drop(&mut self) {
        if let Some(d) = &self.diagnostics {
            crate::diagnostics::dec(&d.current_subscriptions);
        }
    }
}

impl Subscription {
    /// Counts the subscription in the server diagnostics until it is dropped.
    pub fn track(&mut self, d: &Arc<crate::diagnostics::Diagnostics>) {
        crate::diagnostics::inc(&d.current_subscriptions);
        crate::diagnostics::inc(&d.cumulated_subscriptions);
        self.diagnostics = Some(d.clone());
    }

    /// A new subscription; its first publishing cycle ends one interval after `now`.
    pub fn new(id: u32, params: SubParams, enabled: bool, now: u64) -> Subscription {
        let interval_ns = ms_to_ns(params.interval_ms);
        Subscription {
            id,
            params,
            interval_ns,
            publishing_enabled: enabled,
            next_publish: now + interval_ns,
            keepalive_counter: 0,
            lifetime_counter: 0,
            message_sent: false,
            pending: false,
            seq: 1,
            items: Vec::new(),
            free: Vec::new(),
            by_id: FxHashMap::default(),
            next_item_id: 1,
            groups: Vec::new(),
            dirty: Vec::new(),
            links: 0,
            events: Vec::new(),
            retransmit: VecDeque::new(),
            pool: Vec::new(),
            generation: 0,
            diagnostics: None,
        }
    }

    /// ModifySubscription: new parameters, timers restarted from `now`.
    pub fn modify(&mut self, params: SubParams, now: u64) {
        self.params = params;
        self.interval_ns = ms_to_ns(params.interval_ms);
        self.next_publish = now + self.interval_ns;
        self.lifetime_counter = 0;
    }

    /// Lifetime in milliseconds (orphan expiry).
    pub fn lifetime_ms(&self) -> f64 {
        self.params.interval_ms * self.params.lifetime as f64
    }

    /// Sequence number of the next NotificationMessage.
    pub fn sequence(&self) -> u32 {
        self.seq
    }

    /// Number of monitored items, data and event.
    pub fn item_count(&self) -> usize {
        self.by_id.len() + self.events.len()
    }

    /// SubscriptionDiagnosticsDataType (Part 5 §12.15) after its SessionId.
    /// Counters the server does not keep are 0.
    pub fn write_diagnostics(&self, w: &mut Writer) {
        let disabled = self.items.iter().flatten().filter(|i| i.mode == 0).count()
            + self.events.iter().filter(|e| e.mode == 0).count();
        w.u32(self.id);
        w.u8(self.params.priority);
        w.f64(self.params.interval_ms);
        w.u32(self.params.keepalive);
        w.u32(self.params.lifetime);
        w.u32(self.params.max_notifications);
        w.bool(self.publishing_enabled);
        for _ in 0..14 {
            w.u32(0); // ModifyCount .. LatePublishRequestCount
        }
        w.u32(self.keepalive_counter);
        w.u32(self.lifetime_counter);
        w.u32(self.retransmit.len() as u32);
        w.u32(0); // DiscardedMessageCount
        w.u32(self.item_count() as u32);
        w.u32(disabled as u32);
        w.u32(0); // MonitoringQueueOverflowCount
        w.u32(self.seq);
        w.u32(0); // EventQueueOverflowCount
    }

    fn event_index(&self, id: u32) -> Option<usize> {
        self.events.iter().position(|e| e.id == id)
    }

    /// Event items have something to report.
    #[inline]
    fn events_ready(&self) -> bool {
        !self.events.is_empty() && self.events.iter().any(|e| e.reportable())
    }

    /// Something to put in the next NotificationMessage.
    #[inline]
    fn has_notifications(&self) -> bool {
        !self.dirty.is_empty() || self.events_ready()
    }

    /// CreateMonitoredItems for an event item. Returns (id, revised queue size).
    pub fn create_event_item(
        &mut self,
        l: &Limits,
        space: &AddressSpace,
        node: NodeId,
        mode: u32,
        p: &ItemParams,
        filter: EventFilter,
    ) -> Result<(u32, u32), u32> {
        if mode > MODE_REPORTING {
            return Err(BAD_MONITORING_MODE_INVALID);
        }
        if self.item_count() >= l.max_monitored_items_per_subscription {
            return Err(BAD_TOO_MANY_MONITORED_ITEMS);
        }
        check_notifier(space, &node)?;
        let queue_size = event_queue_size(l, p.queue_size);
        let id = self.next_item_id;
        self.next_item_id = self.next_item_id.checked_add(1).unwrap_or(1);
        let bus = space.events.clone();
        let mut item = EventItem::new(id, p.client_handle, mode, node, filter, queue_size, p.discard_oldest, bus);
        item.subscription = self.id;
        self.events.push(item);
        Ok((id, queue_size as u32))
    }

    /// ModifyMonitoredItems for an event item; `filter` replaces the old one.
    pub fn modify_event_item(
        &mut self,
        l: &Limits,
        id: u32,
        p: &ItemParams,
        filter: Option<EventFilter>,
    ) -> Result<u32, u32> {
        let i = self.event_index(id).ok_or(BAD_MONITORED_ITEM_ID_INVALID)?;
        let e = &mut self.events[i];
        let Some(filter) = filter else {
            return Err(BAD_MONITORED_ITEM_FILTER_INVALID);
        };
        let queue_size = event_queue_size(l, p.queue_size);
        e.client_handle = p.client_handle;
        e.filter = filter;
        e.resize(queue_size, p.discard_oldest);
        Ok(queue_size as u32)
    }

    /// The item is an event item.
    pub fn is_event_item(&self, id: u32) -> bool {
        self.event_index(id).is_some()
    }

    /// (server handles, client handles) of every item (GetMonitoredItems).
    pub fn handles(&self) -> (Vec<u32>, Vec<u32>) {
        let data = self.items.iter().flatten().map(|it| (it.id, it.client_handle));
        let events = self.events.iter().map(|e| (e.id, e.client_handle));
        data.chain(events).unzip()
    }

    /// Pulls new events into the event items' queues.
    #[cold]
    #[inline(never)]
    fn poll_events(&mut self) {
        for e in &mut self.events {
            e.poll();
        }
    }

    /// Sequence numbers still in the retransmission queue.
    pub fn available(&self) -> impl Iterator<Item = u32> + '_ {
        self.retransmit.iter().map(|m| m.seq)
    }

    fn slot(&self, id: u32) -> Option<u32> {
        self.by_id.get(&id).copied()
    }

    /// Data monitored item `id`.
    pub fn item(&self, id: u32) -> Option<&Item> {
        self.slot(id).and_then(|s| self.items[s as usize].as_ref())
    }

    fn group_for(&mut self, sampling_ms: f64, now: u64) -> usize {
        let ns = ms_to_ns(sampling_ms);
        if let Some(i) = self.groups.iter().position(|g| g.interval_ns == ns) {
            return i;
        }
        // Phase-aligned with the publishing timer: when the sampling interval
        // divides the publishing interval, the last sample before a publish
        // is taken in the same tick, so a change waits at most one interval.
        let next = if ns > 0 && self.next_publish > now { now + (self.next_publish - now) % ns } else { now + ns };
        if let Some(i) = self.groups.iter().position(|g| g.items.is_empty()) {
            self.groups[i] = Group::new(ns, next, std::mem::take(&mut self.groups[i].items));
            return i;
        }
        self.groups.push(Group::new(ns, next, Vec::new()));
        self.groups.len() - 1
    }

    fn revise_item(l: &Limits, sub_interval: f64, p: &ItemParams) -> (f64, usize) {
        let sampling = if p.sampling_ms < 0.0 || p.sampling_ms.is_nan() {
            sub_interval
        } else if p.sampling_ms < l.min_sampling_interval_ms {
            l.min_sampling_interval_ms
        } else {
            p.sampling_ms.min(l.max_sampling_interval_ms)
        };
        let queue = p.queue_size.clamp(1, l.max_queue_size.max(1)) as usize;
        (sampling, queue)
    }

    /// Checks a filter against the item's data; `Err` is the item status.
    /// Validates the filter and returns it with the deadband made absolute.
    fn check_filter(
        space: &AddressSpace,
        node: &NodeId,
        attribute: u32,
        kind: u8,
        src: &Source,
        p: &ItemParams,
    ) -> Result<Filter, u32> {
        if !p.filter_present {
            return Ok(p.filter);
        }
        if attribute != crate::services::attr::VALUE {
            return Err(BAD_FILTER_NOT_ALLOWED);
        }
        if p.filter.trigger > TRIGGER_STATUS_VALUE_TIMESTAMP {
            return Err(BAD_MONITORED_ITEM_FILTER_INVALID);
        }
        let mut f = p.filter;
        if p.percent_deadband {
            // Only AnalogItems (EURange) support percent deadbands.
            let range = space.get(node).and_then(|n| n.eu_range(space)).ok_or(BAD_FILTER_NOT_ALLOWED)?;
            f.deadband = percent_to_absolute(p.filter.deadband, range);
        }
        if f.deadband != 0.0 {
            if !(f.deadband > 0.0 && f.deadband.is_finite()) {
                return Err(BAD_DEADBAND_FILTER_INVALID);
            }
            let numeric = match src {
                Source::Cell(_) => value::bits_as_f64(kind, 0).is_some(),
                Source::Fixed(v) => value::variant_as_f64(v).is_some(),
                _ => false,
            };
            if !numeric {
                return Err(BAD_FILTER_NOT_ALLOWED);
            }
        }
        Ok(f)
    }

    /// CreateMonitoredItems with an AggregateFilter. The values come from
    /// the variable's history, so the variable must be historized.
    pub fn create_aggregate_item(
        &mut self,
        l: &Limits,
        space: &AddressSpace,
        item: NewItem,
        p: &ItemParams,
        spec: &AggSpec,
        now: u64,
    ) -> Result<((u32, f64, u32), AggRevised), u32> {
        let mode = item.mode;
        let (state, p2, revised) = self.aggregate_state(l, space, &item.node, item.attribute, p, spec)?;
        let r = self.create_item(l, space, NewItem { mode: MODE_DISABLED, ..item }, &p2, now)?;
        self.set_aggregate(r.0, state);
        if mode != MODE_DISABLED {
            self.set_mode(r.0, mode, space)?;
        }
        Ok((r, revised))
    }

    /// ModifyMonitoredItems of an aggregate item.
    #[allow(clippy::too_many_arguments)]
    pub fn modify_aggregate_item(
        &mut self,
        l: &Limits,
        space: &AddressSpace,
        id: u32,
        ts: (bool, bool),
        p: &ItemParams,
        spec: &AggSpec,
        now: u64,
    ) -> Result<((f64, u32), AggRevised), u32> {
        let it = self.item(id).ok_or(BAD_MONITORED_ITEM_ID_INVALID)?;
        let (node, attribute) = (it.cold.node.clone(), it.cold.attribute);
        let (state, p2, revised) = self.aggregate_state(l, space, &node, attribute, p, spec)?;
        let r = self.modify_item(l, space, id, ts, &p2, now)?;
        self.set_aggregate(id, state);
        Ok((r, revised))
    }

    /// True when item `id` has an AggregateFilter.
    pub fn is_aggregate_item(&self, id: u32) -> bool {
        self.item(id).is_some_and(|it| matches!(it.source, Source::Aggregate(_)))
    }

    fn aggregate_state(
        &self,
        l: &Limits,
        space: &AddressSpace,
        node: &NodeId,
        attribute: u32,
        p: &ItemParams,
        spec: &AggSpec,
    ) -> Result<(AggState, ItemParams, AggRevised), u32> {
        use crate::aggregates as agg;
        if attribute != crate::services::attr::VALUE {
            return Err(BAD_FILTER_NOT_ALLOWED);
        }
        let (source, kind, _) = resolve(space, node, attribute, true)?;
        let Source::Cell(cell) = source else { return Err(BAD_MONITORED_ITEM_FILTER_UNSUPPORTED) };
        if cell.history().is_none() {
            return Err(BAD_MONITORED_ITEM_FILTER_UNSUPPORTED);
        }
        let aggregate = agg::supported(&NodeId::ns0(spec.aggregate)).ok_or(status::BAD_AGGREGATE_NOT_SUPPORTED)?;
        if !agg::accepts(aggregate, kind) {
            return Err(status::BAD_AGGREGATE_INVALID_INPUTS);
        }
        let config = spec.config.revise()?;
        let interval_ms = if spec.interval_ms.is_finite() && spec.interval_ms > 0.0 {
            spec.interval_ms.max(l.min_sampling_interval_ms)
        } else {
            self.params.interval_ms
        };
        let interval = (interval_ms * 10_000.0) as i64;
        let now = now_ticks();
        let start = if spec.start > 0 { spec.start } else { now };
        let next_end = if start >= now { start + interval } else { start + ((now - start) / interval + 1) * interval };
        // Sample ten times per interval: a result leaves at most a tenth of
        // an interval after its end.
        let p2 = ItemParams {
            client_handle: p.client_handle,
            sampling_ms: (interval_ms / 10.0).max(l.min_sampling_interval_ms),
            filter: Filter { trigger: TRIGGER_STATUS_VALUE_TIMESTAMP, deadband: 0.0 },
            percent_deadband: false,
            filter_present: true,
            queue_size: p.queue_size,
            discard_oldest: p.discard_oldest,
        };
        let state = AggState { cell: Some(cell), aggregate, interval, next_end, config };
        Ok((state, p2, (start, interval_ms, config)))
    }

    /// Makes item `id` an aggregate item.
    fn set_aggregate(&mut self, id: u32, state: AggState) {
        let Some(slot) = self.slot(id) else { return };
        let it = self.items[slot as usize].as_mut().unwrap();
        it.source = Source::Aggregate(Box::new(state));
        it.size = 0;
        it.sampled = false;
        let g = &mut self.groups[it.group];
        for h in g.items.iter_mut().filter(|h| h.slot == slot) {
            *h = Hot::new(slot, &it.source);
        }
        g.stale = true;
    }

    /// CreateMonitoredItems for one data item: (id, revised sampling,
    /// revised queue size). The initial value is sampled right away.
    pub fn create_item(
        &mut self,
        l: &Limits,
        space: &AddressSpace,
        item: NewItem,
        p: &ItemParams,
        now: u64,
    ) -> Result<(u32, f64, u32), u32> {
        let NewItem { node, attribute, range, mode, ts, can_write } = item;
        if mode > MODE_REPORTING {
            return Err(BAD_MONITORING_MODE_INVALID);
        }
        if self.item_count() >= l.max_monitored_items_per_subscription {
            return Err(BAD_TOO_MANY_MONITORED_ITEMS);
        }
        let (source, kind, mut size) = resolve(space, &node, attribute, can_write)?;
        if range.is_some() {
            if p.filter.deadband != 0.0 {
                // Deadbands on ranges apply per element: arrays only.
                return Err(BAD_FILTER_NOT_ALLOWED);
            }
            size = 0; // ranged values take the Variant path
        }
        let filter = Self::check_filter(space, &node, attribute, kind, &source, p)?;
        let percent = if p.percent_deadband { p.filter.deadband } else { 0.0 };
        let (sampling_ms, queue_size) = Self::revise_item(l, self.params.interval_ms, p);
        let id = self.next_item_id;
        self.next_item_id = self.next_item_id.checked_add(1).unwrap_or(1);
        let group = self.group_for(sampling_ms, now);
        let item = Item {
            id,
            client_handle: p.client_handle,
            mode,
            cold: Box::new(Cold { node, attribute, can_write, last_var: None, links: Vec::new(), percent, range }),
            linked: false,
            source,
            kind,
            size,
            ts_src: ts.0,
            ts_srv: ts.1,
            sampling_ms,
            group,
            queue_size,
            discard_oldest: p.discard_oldest,
            filter,
            sampled: false,
            last_seq: 0,
            last_status: 0,
            last_bits: 0,
            last_src: 0,
            queue: Queue::new(),
            dirty: false,
        };
        let slot = self.insert_item(item, group);
        self.generation = space.generation;
        // The initial value is sampled right away (Part 4 §5.12.1.2).
        if mode != MODE_DISABLED {
            self.sample_slot(slot, Some(space));
        }
        Ok((id, sampling_ms, queue_size as u32))
    }

    /// Stores a new item in a free slot (or a new one), indexes it by id
    /// and adds it to its sampling group.
    fn insert_item(&mut self, item: Item, group: usize) -> u32 {
        let id = item.id;
        let slot = match self.free.pop() {
            Some(s) => {
                self.items[s as usize] = Some(item);
                s
            }
            None => {
                self.items.push(Some(item));
                (self.items.len() - 1) as u32
            }
        };
        self.by_id.insert(id, slot);
        let hot = Hot::new(slot, &self.items[slot as usize].as_ref().unwrap().source);
        self.groups[group].items.push(hot);
        self.groups[group].stale = true;
        slot
    }

    /// ModifyMonitoredItems for one item: (revised sampling, revised queue).
    pub fn modify_item(
        &mut self,
        l: &Limits,
        space: &AddressSpace,
        id: u32,
        ts: (bool, bool),
        p: &ItemParams,
        now: u64,
    ) -> Result<(f64, u32), u32> {
        let slot = self.slot(id).ok_or(BAD_MONITORED_ITEM_ID_INVALID)?;
        let it = self.items[slot as usize].as_ref().ok_or(BAD_MONITORED_ITEM_ID_INVALID)?;
        if it.cold.range.is_some() && p.filter.deadband != 0.0 {
            return Err(BAD_FILTER_NOT_ALLOWED);
        }
        let filter = Self::check_filter(space, &it.cold.node, it.cold.attribute, it.kind, &it.source, p)?;
        let (sampling_ms, queue_size) = Self::revise_item(l, self.params.interval_ms, p);
        let old_group = it.group;
        let new_group = if it.sampling_ms == sampling_ms { old_group } else { self.group_for(sampling_ms, now) };
        if new_group != old_group {
            let g = &mut self.groups[old_group].items;
            if let Some(i) = g.iter().position(|h| h.slot == slot) {
                let hot = g.swap_remove(i);
                self.groups[new_group].items.push(hot);
                self.groups[old_group].stale = true;
                self.groups[new_group].stale = true;
            }
        }
        let it = self.items[slot as usize].as_mut().unwrap();
        it.group = new_group;
        it.sampling_ms = sampling_ms;
        it.client_handle = p.client_handle;
        it.ts_src = ts.0;
        it.ts_srv = ts.1;
        it.filter = filter;
        it.cold.percent = if p.percent_deadband { p.filter.deadband } else { 0.0 };
        it.discard_oldest = p.discard_oldest;
        it.queue_size = queue_size;
        while it.queue.len() > queue_size {
            if it.discard_oldest {
                it.queue.pop_front();
            } else {
                it.queue.pop_back();
            }
        }
        Ok((sampling_ms, queue_size as u32))
    }

    /// DeleteMonitoredItems for one item, data or event.
    pub fn delete_item(&mut self, id: u32) -> Result<(), u32> {
        let Some(slot) = self.by_id.remove(&id) else {
            let i = self.event_index(id).ok_or(BAD_MONITORED_ITEM_ID_INVALID)?;
            self.events.swap_remove(i);
            return Ok(());
        };
        let it = self.items[slot as usize].take().unwrap();
        let g = &mut self.groups[it.group];
        if let Some(i) = g.items.iter().position(|h| h.slot == slot) {
            g.items.swap_remove(i);
            g.stale = true;
        }
        if it.dirty {
            self.dirty.retain(|&s| s != slot);
        }
        self.links -= it.cold.links.len();
        if self.links > 0 {
            // Links pointing at the deleted item go too.
            let mut removed = 0;
            for o in self.items.iter_mut().flatten() {
                let before = o.cold.links.len();
                o.cold.links.retain(|&l| l != id);
                removed += before - o.cold.links.len();
                o.linked = !o.cold.links.is_empty();
            }
            self.links -= removed;
        }
        self.free.push(slot);
        Ok(())
    }

    /// SetMonitoringMode for one item (Disabled, Sampling or Reporting).
    pub fn set_mode(&mut self, id: u32, mode: u32, space: &AddressSpace) -> Result<(), u32> {
        if mode > MODE_REPORTING {
            return Err(BAD_MONITORING_MODE_INVALID);
        }
        let Some(slot) = self.slot(id) else {
            let i = self.event_index(id).ok_or(BAD_MONITORED_ITEM_ID_INVALID)?;
            let e = &mut self.events[i];
            e.mode = mode;
            if mode == MODE_DISABLED {
                e.clear();
            }
            return Ok(());
        };
        let it = self.items[slot as usize].as_mut().unwrap();
        let old = it.mode;
        it.mode = mode;
        if mode == MODE_DISABLED {
            it.queue.clear();
            if it.dirty {
                it.dirty = false;
                self.dirty.retain(|&s| s != slot);
            }
        } else if old == MODE_DISABLED {
            // Re-enabled: a fresh initial value.
            it.sampled = false;
            self.sample_slot(slot, Some(space));
        } else if mode == MODE_REPORTING && !it.queue.is_empty() && !it.dirty {
            it.dirty = true;
            self.dirty.push(slot);
        }
        Ok(())
    }

    /// SetTriggering: adds / removes links of `trigger`.
    pub fn link(&mut self, trigger: u32, target: u32, add: bool) -> Result<(), u32> {
        if self.slot(target).is_none() {
            return Err(BAD_MONITORED_ITEM_ID_INVALID);
        }
        let slot = self.slot(trigger).ok_or(BAD_MONITORED_ITEM_ID_INVALID)?;
        let it = self.items[slot as usize].as_mut().unwrap();
        let at = it.cold.links.iter().position(|&l| l == target);
        let r = match (add, at) {
            (true, None) => {
                it.cold.links.push(target);
                self.links += 1;
                Ok(())
            }
            (true, Some(_)) => Ok(()),
            (false, Some(i)) => {
                it.cold.links.swap_remove(i);
                self.links -= 1;
                Ok(())
            }
            (false, None) => Err(BAD_MONITORED_ITEM_ID_INVALID),
        };
        it.linked = !it.cold.links.is_empty();
        r
    }

    /// True when the subscription has item `id`, data or event.
    pub fn has_item(&self, id: u32) -> bool {
        self.by_id.contains_key(&id) || self.event_index(id).is_some()
    }

    /// Samples one item and does the reporting / triggering bookkeeping.
    #[inline(always)]
    fn sample_slot(&mut self, slot: u32, space: Option<&AddressSpace>) {
        let Some(it) = self.items[slot as usize].as_mut() else { return };
        if it.mode == MODE_DISABLED || !it.sample(space) || it.mode != MODE_REPORTING {
            return;
        }
        if !it.dirty {
            it.dirty = true;
            self.dirty.push(slot);
        }
        if it.linked {
            self.fire_links(slot);
        }
    }

    /// A reporting item queued a sample: linked items in Sampling mode
    /// report what they have queued (Part 4 §5.12.1.6).
    #[cold]
    fn fire_links(&mut self, slot: u32) {
        let links = std::mem::take(&mut self.items[slot as usize].as_mut().unwrap().cold.links);
        for &id in &links {
            if let Some(s) = self.slot(id) {
                let t = self.items[s as usize].as_mut().unwrap();
                if t.mode == MODE_SAMPLING && !t.queue.is_empty() && !t.dirty {
                    t.dirty = true;
                    self.dirty.push(s);
                }
            }
        }
        self.items[slot as usize].as_mut().unwrap().cold.links = links;
    }

    /// Re-resolves the sources after a configuration reload.
    #[cold]
    fn rebind(&mut self, space: &AddressSpace) {
        self.generation = space.generation;
        for it in self.items.iter_mut().flatten() {
            if it.cold.percent > 0.0 {
                if let Some(range) = space.get(&it.cold.node).and_then(|n| n.eu_range(space)) {
                    it.filter.deadband = percent_to_absolute(it.cold.percent, range);
                }
            }
            if let Source::Aggregate(a) = &mut it.source {
                a.cell = match resolve(space, &it.cold.node, it.cold.attribute, it.cold.can_write) {
                    Ok((Source::Cell(c), ..)) if c.history().is_some() => Some(c),
                    _ => None,
                };
                continue;
            }
            match resolve(space, &it.cold.node, it.cold.attribute, it.cold.can_write) {
                Ok((src, kind, size)) => {
                    let same = match (&it.source, &src) {
                        (Source::Cell(a), Source::Cell(b)) => Arc::ptr_eq(a, b),
                        (Source::Fixed(a), Source::Fixed(b)) => a == b,
                        (Source::Time, Source::Time) | (Source::Status, Source::Status) => true,
                        (Source::Diag(a), Source::Diag(b)) => a == b,
                        _ => false,
                    };
                    if !same {
                        it.source = src;
                        it.kind = kind;
                        it.size = if it.cold.range.is_some() { 0 } else { size };
                        // Compare with the last reported value on the next sample.
                        it.last_seq = it.last_seq.wrapping_add(1);
                        if !matches!(it.source, Source::Cell(_)) {
                            it.sampled = false;
                        }
                    }
                }
                Err(_) => it.source = Source::Gone,
            }
        }
        for g in &mut self.groups {
            for h in &mut g.items {
                *h = Hot::new(h.slot, &self.items[h.slot as usize].as_ref().unwrap().source);
            }
            g.stale = true;
        }
    }

    /// Samples every group whose deadline has passed.
    #[inline]
    pub fn sample_due(&mut self, now: u64, space: &AddressSpace) {
        if self.generation != space.generation {
            self.rebind(space);
        }
        if !self.events.is_empty() {
            self.poll_events();
        }
        for g in 0..self.groups.len() {
            let grp = &mut self.groups[g];
            if grp.next > now || grp.items.is_empty() {
                continue;
            }
            grp.next += grp.interval_ns;
            if grp.next <= now {
                // Fell behind (or the thread was descheduled): no catch-up burst.
                grp.next = now + grp.interval_ns;
            }
            if self.groups[g].stale {
                self.groups[g].reindex();
            }
            // Indexing (not iterating) keeps the borrow checker happy while
            // `sample_slot` updates the dirty list.
            for b in 0..self.groups[g].blocks.len() {
                let blk = &mut self.groups[g].blocks[b];
                // A block of unchanged cells: one load for up to 64 items.
                let stamp = blk.stamp.load(std::sync::atomic::Ordering::Acquire) as u64;
                if stamp == blk.seen {
                    continue;
                }
                blk.seen = stamp;
                let (start, end) = (blk.start as usize, blk.end as usize);
                for i in start..end {
                    let h = &mut self.groups[g].items[i];
                    // Ordered by the stamp load above.
                    let v = h.cell.as_ref().unwrap().version_relaxed();
                    if v == h.seen {
                        continue;
                    }
                    h.seen = v;
                    let slot = h.slot;
                    self.sample_slot(slot, Some(space));
                }
            }
            for i in self.groups[g].always..self.groups[g].items.len() {
                let slot = self.groups[g].items[i].slot;
                self.sample_slot(slot, Some(space));
            }
        }
    }

    /// Next time the subscription needs a sampling or publishing pass.
    pub fn next_deadline(&self) -> u64 {
        let mut d = self.next_publish;
        for g in &self.groups {
            if !g.items.is_empty() {
                d = d.min(g.next);
            }
        }
        d
    }

    /// Publishing timer (Part 4 §5.13.1.2 state table, condensed). Returns
    /// false when the lifetime expired.
    fn publish_timer(&mut self, now: u64, has_requests: bool) -> bool {
        if self.next_publish > now {
            return true;
        }
        self.next_publish += self.interval_ns;
        if self.next_publish <= now {
            self.next_publish = now + self.interval_ns;
        }
        if !has_requests {
            self.lifetime_counter += 1;
            if self.lifetime_counter >= self.params.lifetime {
                return false;
            }
        }
        if self.pending {
            return true;
        }
        if (self.publishing_enabled && self.has_notifications()) || !self.message_sent {
            self.pending = true;
        } else {
            self.keepalive_counter += 1;
            if self.keepalive_counter >= self.params.keepalive {
                self.pending = true;
            }
        }
        true
    }

    /// Encodes the next NotificationMessage at the end of `w`, stopping
    /// once `w` reaches `limit` bytes. Returns (notifications, more queued).
    /// Never inlined: the plain build keeps it out of line already, and a
    /// PGO build inlining it into `write_next` runs ~1.5 % more instructions
    /// per notification (register pressure).
    #[inline(never)]
    fn build_message(&mut self, now_ticks: i64, limit: usize, w: &mut Writer) -> (u32, bool) {
        w.u32(self.seq);
        w.i64(now_ticks);
        let parts_at = w.len();
        w.i32(1);
        let max = self.params.max_notifications;
        let mut n = 0u32;
        let mut parts = 0;
        if !self.dirty.is_empty() {
            parts += 1;
            let at = w.begin_extension_object(ids::DATA_CHANGE_NOTIFICATION_ENCODING);
            let count_at = w.len();
            w.i32(0);
            let mut done = 0;
            let mut full = false;
            for k in 0..self.dirty.len() {
                let slot = self.dirty[k];
                let Some(it) = self.items[slot as usize].as_mut() else {
                    done = k + 1;
                    continue;
                };
                while let Some(&e) = it.queue.front() {
                    if n >= max || w.len() >= limit {
                        full = true;
                        break;
                    }
                    let var = if e.tag == TAG_VAR { it.queue.front_var() } else { None };
                    it.write_entry(w, &e, var);
                    it.queue.pop_front();
                    n += 1;
                }
                if full {
                    break;
                }
                it.dirty = false;
                done = k + 1;
            }
            self.dirty.drain(..done);
            w.patch_u32(count_at, n);
            w.i32(0); // diagnosticInfos
            w.end_extension_object(at);
        }
        if !self.events.is_empty() && n < max && w.len() < limit && self.events_ready() {
            parts += 1;
            n += self.write_events(w, max - n, limit);
        }
        if parts != 1 {
            w.patch_u32(parts_at, parts);
        }
        (n, self.has_notifications())
    }

    /// EventNotificationList with the reportable event items' queues.
    #[cold]
    #[inline(never)]
    fn write_events(&mut self, w: &mut Writer, max: u32, max_bytes: usize) -> u32 {
        let at = w.begin_extension_object(crate::events::EVENT_NOTIFICATION_LIST_ENCODING);
        let count_at = w.len();
        w.i32(0);
        let mut n = 0;
        for e in &mut self.events {
            if e.mode == MODE_REPORTING {
                n += e.write(w, max - n, max_bytes);
            }
        }
        w.patch_u32(count_at, n);
        w.end_extension_object(at);
        n
    }

    /// The NotificationMessage of a Publish response, encoded in place
    /// after the subscription id: available sequence numbers, the message,
    /// and whether more notifications remain. Returns the message's
    /// sequence number and its position in `w` (kept for Republish).
    #[inline(always)]
    fn write_notification_message(
        &mut self,
        l: &Limits,
        ticks: i64,
        max_bytes: usize,
        w: &mut Writer,
    ) -> (u32, usize, usize) {
        if self.retransmit.len() >= l.max_retransmission_queue.max(1) {
            // The oldest unacknowledged message is no longer available.
            let m = self.retransmit.pop_front().unwrap();
            self.pool.push(m.buf);
        }
        let seq = self.seq;
        w.i32(self.retransmit.len() as i32 + 1);
        for m in &self.retransmit {
            w.u32(m.seq);
        }
        w.u32(seq);
        let more_at = w.len();
        w.bool(false);
        // Encoded in place: no copy into the response.
        let start = w.len();
        let (_, more) = self.build_message(ticks, start + max_bytes, w);
        let end = w.len();
        w.buf[more_at] = more as u8;
        self.seq = next_seq(seq);
        self.pending = more;
        (seq, start, end)
    }

    /// Keep-alive: the next sequence number, no notifications.
    #[inline(always)]
    fn write_keep_alive(&mut self, ticks: i64, w: &mut Writer) {
        w.i32(self.retransmit.len() as i32);
        for m in &self.retransmit {
            w.u32(m.seq);
        }
        w.bool(false);
        w.u32(self.seq);
        w.i64(ticks);
        w.i32(0);
        self.pending = false;
    }

    /// Keeps a sent message for Republish: copied out of `buf`, or, with
    /// `take`, `buf` itself is kept and replaced by a recycled buffer (no copy).
    fn keep(&mut self, seq: u32, buf: &mut Vec<u8>, start: usize, end: usize, take: bool) {
        let mut spare = self.pool.pop().unwrap_or_default();
        spare.clear();
        let (start, end) = if take {
            std::mem::swap(buf, &mut spare);
            (start, end)
        } else {
            spare.extend_from_slice(&buf[start..end]);
            (0, end - start)
        };
        self.retransmit.push_back(Sent { seq, buf: spare, start: start as u32, end: end as u32 });
    }

    /// Removes an acknowledged message from the retransmission queue.
    pub fn acknowledge(&mut self, seq: u32) -> u32 {
        match self.retransmit.iter().position(|m| m.seq == seq) {
            Some(i) => {
                let m = self.retransmit.remove(i).unwrap();
                self.pool.push(m.buf);
                status::GOOD
            }
            None => BAD_SEQUENCE_NUMBER_UNKNOWN,
        }
    }

    /// The message `seq` for Republish, if still queued.
    pub fn republish(&self, seq: u32) -> Option<&[u8]> {
        self.retransmit.iter().find(|m| m.seq == seq).map(|m| &m.buf[m.start as usize..m.end as usize])
    }

    /// After TransferSubscriptions with sendInitialValues.
    pub fn resend_initial_values(&mut self) {
        for it in self.items.iter_mut().flatten() {
            it.sampled = false;
        }
        for g in &mut self.groups {
            g.next = 0;
            for h in &mut g.items {
                h.seen = 1;
            }
            g.stale = true;
        }
    }

    /// Sampling and publishing happen on another thread from now on.
    pub fn reset_timers(&mut self, now: u64) {
        self.next_publish = now + self.interval_ns;
        self.lifetime_counter = 0;
    }
}

// ---------------------------------------------------------------- per session

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn revision_rules() {
        let l = Limits::default();
        let p = SubParams::revise(&l, 0.0, 1, 0, 0, 3);
        assert_eq!(p.interval_ms, l.min_publishing_interval_ms);
        assert_eq!(p.keepalive, 1);
        assert_eq!(p.lifetime, 3, "lifetime >= 3 keep-alives");
        assert_eq!(p.max_notifications, l.max_notifications_per_publish);
        let p = SubParams::revise(&l, f64::NAN, 100, 10, 5, 0);
        assert_eq!(
            (p.interval_ms, p.lifetime, p.keepalive, p.max_notifications),
            (l.min_publishing_interval_ms, 100, 10, 5)
        );
        assert_eq!(SubParams::revise(&l, 1e12, 30, 10, 0, 0).interval_ms, l.max_publishing_interval_ms);
    }
}
