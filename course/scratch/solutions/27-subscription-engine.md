# Solution — Step 27, the subscription engine

[Statement](../steps/27-subscription-engine.md) · Reference code: fastua's [`subscription/mod.rs`](../../../crates/fastua/src/subscription/mod.rs), [`item.rs`](../../../crates/fastua/src/subscription/item.rs), [`group.rs`](../../../crates/fastua/src/subscription/group.rs) and [`publish.rs`](../../../crates/fastua/src/subscription/publish.rs). The quotes leave out the event items (step 30) and the aggregate items (step 32): in fastua, `events` is a `Vec<EventItem>` that `build_message` also drains, and `Source::Aggregate` is one more arm of `sample_other`.

## Solution 27.1 — Parameters and the item model

[`SubParams::revise`](../../../crates/fastua/src/subscription/mod.rs#L112) · [`Source`](../../../crates/fastua/src/subscription/item.rs#L13) · [`Entry`](../../../crates/fastua/src/subscription/item.rs#L88) · [`Item`](../../../crates/fastua/src/subscription/item.rs#L265) · [`resolve`](../../../crates/fastua/src/subscription/item.rs#L555)

**Approach, step by step:**

1. `revise` is one expression per parameter, in the order of the table of §1.1 (the lifetime depends on the revised keep-alive).
2. The item types: what an item samples (`Source`), one queued sample (`Entry`), and the item split into what sampling touches and what it does not (`Cold`).
3. `resolve` turns (node, attribute) into a `Source` once, at creation: the sampling pass never looks the node up again.

```rust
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
```

```rust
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
```

**How it works:** `revise` clamps with `clamp` and `min`/`max`; the lifetime rule is the only one with two inputs: at least `3 × keepalive`, at most the server's maximum, unless three keep-alives already exceed it (a client that asks for a huge keep-alive count gets a lifetime that still allows three). `resolve` decides once what sampling will cost: a `Cell` (a configured variable, step 15) with its kind and inline size, so that `sample` knows whether the value fits in 64 bits; `Fixed` for attributes that do not change while the node exists (the BrowseName of a variable will not change until a reload, and a reload rebinds the item).

**Common mistakes:** `keepalive.saturating_mul(3)` forgotten (a keep-alive count near `u32::MAX` overflows); reading other attributes on every pass (they cannot change: `Fixed` is sampled once).

## Solution 27.2 — The sample queue

[`Queue`](../../../crates/fastua/src/subscription/item.rs#L101) · [`Queue::push_back`](../../../crates/fastua/src/subscription/item.rs#L130) · [`Queue::pop_front`](../../../crates/fastua/src/subscription/item.rs#L148) · [`Item::push`](../../../crates/fastua/src/subscription/item.rs#L451) · [`Item::push_slow`](../../../crates/fastua/src/subscription/item.rs#L462)

**Approach, step by step:**

1. The queue holds one entry inline; a second entry moves both into a boxed `VecDeque` allocated once.
2. Payloads of variable-length values go in a second boxed `VecDeque`, popped together with their entry.
3. `push` overwrites in place for the common case; `push_slow` applies the overflow rules.

```rust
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
```

```rust
pub(super) fn push(&mut self, e: Entry, var: Option<Variant>) {
    if self.queue_size == 1 && var.is_none() && self.queue.many.is_none() && self.queue.one.tag != TAG_VAR {
        // Default queue of one: replace in place.
        self.queue.one = e;
        self.queue.has_one = true;
        return;
    }
    self.push_slow(e, var)
}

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
```

**How it works:** the default queue size is 1, and most items in a plant use it. With `one` inline, such an item never allocates and its sample sits in the same cache lines as the rest of the item. `many` and `vars` are `Option<Box<..>>`: 8 bytes each in the item while unused (a bare `VecDeque` is 32). In `push_slow`, a full queue makes room first: DiscardOldest pops the front and flags the new front, DiscardNewest pops the back and flags the sample that replaces it; the flag (`OVERFLOW_BITS` = `0x0480`, InfoType DataValue + Overflow) only when the queue holds more than one sample.

**Common mistakes:** `pop_back` that pops the front payload (the side queue must be popped from the same end as the entries); a fast path in `push` that also catches a queue whose `one` holds a `TAG_VAR` entry (its payload would stay in `vars`).

## Solution 27.3 — Sampling and change detection

[`Item::sample`](../../../crates/fastua/src/subscription/item.rs#L297) · [`Item::sample_other`](../../../crates/fastua/src/subscription/item.rs#L322) · [`Item::changed_bits`](../../../crates/fastua/src/subscription/item.rs#L393) · [`Item::offer`](../../../crates/fastua/src/subscription/item.rs#L414) · [`Item::write_entry`](../../../crates/fastua/src/subscription/item.rs#L485)

**Approach, step by step:**

1. Numeric cells first, entirely on bits: the seqlock's `raw()` read, the sequence number check, the filter on bits, a `TAG_BITS` entry.
2. Everything else in a separate, non-inlined function that works on `Variant`s.
3. Encoding mirrors the two paths: bits through `encode_raw`, `Variant`s with the DataValue mask written by hand.

```rust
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
```

```rust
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
```

```rust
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
```

**How it works:** the sampling pass of task 27.5 calls `sample` only for items whose cell version moved, so `r.seq == self.last_seq` is a second line of defence (a write between the pass's version check and the `raw()` read is caught at the next pass). `changed_bits` compares raw bits: equal bits are equal values for every numeric type (two NaNs with the same bits included, which a float comparison would call different). The deadband compares as `f64`. Status first: whatever the trigger, a new status is a change. In `sample_other`, a fixed value is offered once (`sampled`), the time and the server status on every pass (they change all the time), `Gone` once.

**Common mistakes:** a deadband applied to the first sample (nothing to compare with: `sampled` false means queue it); comparing a ranged value with the whole last value (apply the range before comparing, as `offer` does).

## Solution 27.4 — Items in a subscription

[`Subscription::create_item`](../../../crates/fastua/src/subscription/mod.rs#L538) · [`Subscription::check_filter`](../../../crates/fastua/src/subscription/mod.rs#L390) · [`Subscription::revise_item`](../../../crates/fastua/src/subscription/mod.rs#L376) · [`Subscription::insert_item`](../../../crates/fastua/src/subscription/mod.rs#L602) · [`Subscription::modify_item`](../../../crates/fastua/src/subscription/mod.rs#L622) · [`Subscription::delete_item`](../../../crates/fastua/src/subscription/mod.rs#L670) · [`Subscription::set_mode`](../../../crates/fastua/src/subscription/mod.rs#L702) · [`Subscription::link`](../../../crates/fastua/src/subscription/mod.rs#L736)

**Approach, step by step:**

1. Validate everything that can fail before changing anything: mode, item count, source, filter.
2. Revise, number, place the item in a slot and in its sampling group.
3. Take the initial value right away.

```rust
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
```

```rust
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
```

```rust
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
```

```rust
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
```

**How it works:** `create_item` returns `Err(status)` for one item: the service writes it in that item's result and goes on with the next (step 28). The filter is stored with an **absolute** deadband: the percentage is kept in `cold.percent` so that `rebind` can convert it again after a reload changes the EURange. `delete_item` takes the item out of its slot, its group, `dirty`, and every link list that points at it (`self.links` counts links so that the common case, no triggering at all, skips that walk). `set_mode` from Disabled clears `sampled`: the next sample is a new initial value, reported even if the value did not change.

**Common mistakes:** inserting the item before the filter is checked (a refused item would stay in its group); a group change in `modify_item` that leaves the `Hot` entry in the old group.

## Solution 27.5 — Sampling groups and the pass

[`Group::reindex`](../../../crates/fastua/src/subscription/group.rs#L36) · [`Subscription::group_for`](../../../crates/fastua/src/subscription/mod.rs#L359) · [`Subscription::sample_due`](../../../crates/fastua/src/subscription/mod.rs#L849) · [`Subscription::sample_slot`](../../../crates/fastua/src/subscription/mod.rs#L768) · [`Subscription::fire_links`](../../../crates/fastua/src/subscription/mod.rs#L785) · [`Subscription::rebind`](../../../crates/fastua/src/subscription/mod.rs#L801)

**Approach, step by step:**

1. A group per sampling interval; its items as compact `Hot` entries.
2. Sort them by change stamp once (when the group changed), cut into blocks of one stamp.
3. The pass skips a block whose stamp did not move, then an item whose version did not move.

```rust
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
```

```rust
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
```

```rust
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
```

```rust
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
```

**How it works:** a change stamp is an `AtomicU32` shared by up to 64 cells (step 15); every write stores a value unique to that write. If the stamp equals what the block saw last time, none of its cells was written since: one `Acquire` load decides for up to 64 items. The `Acquire` orders the `Relaxed` version loads after it: if the stamp moved, the versions read after it are at least as new as the write that moved it. `seen = u64::MAX` (a value a `u32` stamp never has) forces the first scan after a reindex. Items without a cell (time, status, fixed values) come after the blocks (`always`) and are sampled on every pass. A group that fell behind (the thread was descheduled) jumps to `now + interval` instead of sampling several times in a row. `sample_slot` is `#[inline(always)]`: it is the body of the inner loop.

**Common mistakes:** sorting `items` on every pass (sort only when `stale`); forgetting `rebind` after a reload (the items would keep sampling the old cells, which no write reaches any more).

## Solution 27.6 — The publishing timer and the message

[`Subscription::publish_timer`](../../../crates/fastua/src/subscription/mod.rs#L912) · [`Subscription::build_message`](../../../crates/fastua/src/subscription/mod.rs#L946) · [`Subscription::write_notification_message`](../../../crates/fastua/src/subscription/mod.rs#L1021) · [`Subscription::write_keep_alive`](../../../crates/fastua/src/subscription/mod.rs#L1053) · [`Subscription::keep`](../../../crates/fastua/src/subscription/mod.rs#L1067) · [`Subscription::acknowledge`](../../../crates/fastua/src/subscription/mod.rs#L1081) · [`Subscription::republish`](../../../crates/fastua/src/subscription/mod.rs#L1093)

**Approach, step by step:**

1. The timer is §1.2 with three counters and a `pending` flag.
2. The message is encoded straight into the response; array counts are written as 0 and patched afterwards.
3. The retransmission queue holds encoded messages, in recycled buffers.

```rust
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
```

```rust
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
```

```rust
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
```

```rust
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
```

**How it works:** `publish_timer` returns false only when the lifetime ends; the caller removes the subscription. `!self.message_sent` makes the first cycle send a message even without notifications. `build_message` walks `dirty` in the order samples were reported; it stops in the middle of an item's queue when the limit is reached, leaves that item (and the rest of `dirty`) for the next message, and `has_notifications()` tells the caller that more is pending. `write_notification_message` writes `moreNotifications` as false, then patches the byte once the message is built. `keep` either copies the message into a recycled buffer or, with `take`, swaps the whole response buffer in (the message is then `buf[start..end]` of it) and gives the caller a recycled one: no copy of a message that can be megabytes.

**Common mistakes:** dropping the oldest kept message after encoding the new one (the available list in the response would include a number that is already gone); `w.buf[more_at] = more as u8` before `build_message` (more is not known yet).

## Solution 27.7 — SessionSubs

[`SessionSubs::queue`](../../../crates/fastua/src/subscription/publish.rs#L109) · [`SessionSubs::tick`](../../../crates/fastua/src/subscription/publish.rs#L148) · [`SessionSubs::next_deadline`](../../../crates/fastua/src/subscription/publish.rs#L170) · [`SessionSubs::write_next`](../../../crates/fastua/src/subscription/publish.rs#L193) · [`SessionSubs::keep_sent`](../../../crates/fastua/src/subscription/publish.rs#L273) · [`SessionSubs::cancel`](../../../crates/fastua/src/subscription/publish.rs#L129)

**Approach, step by step:**

1. `tick` runs every subscription's sampling and timer; expired subscriptions leave a status message behind.
2. `write_next` answers the front request with the first thing that applies, in the order of §1.5.
3. `next_deadline` tells the connection when to call again: 0 when a request can be answered now.

```rust
pub fn tick(&mut self, now: u64, space: &AddressSpace) {
    let has_requests = !self.requests.is_empty();
    let mut i = 0;
    while i < self.subs.len() {
        let s = &mut self.subs[i];
        s.sample_due(now, space);
        if s.publish_timer(now, has_requests) {
            i += 1;
        } else {
            crate::log!("subscription {} expired (lifetime)", s.id);
            let s = self.subs.swap_remove(i);
            self.status_msgs.push_back(StatusMsg { sub_id: s.id, seq: s.seq, status: status::BAD_TIMEOUT });
        }
    }
}
```

```rust
pub fn next_deadline(&self) -> u64 {
    if !self.requests.is_empty()
        && (!self.status_msgs.is_empty() || self.subs.is_empty() || self.subs.iter().any(|s| s.pending))
    {
        return 0;
    }
    let mut d = u64::MAX;
    for s in &self.subs {
        d = d.min(s.next_deadline());
    }
    for r in &self.requests {
        d = d.min(r.deadline);
    }
    d
}
```

```rust
pub fn write_next(
    &mut self,
    l: &Limits,
    now: u64,
    channel_id: u32,
    max_bytes: usize,
    w: &mut Writer,
    keep_later: bool,
) -> Option<Ready> {
    // A message nobody kept (the caller did not send it) is dropped.
    self.unkept = None;
    self.drop_requests_of_other_channels(channel_id);
    let front = self.requests.front()?;
    if front.deadline <= now {
        let r = self.requests.pop_front().unwrap();
        let code =
            if r.deadline == CANCELLED { status::BAD_REQUEST_CANCELLED_BY_CLIENT } else { status::BAD_TIMEOUT };
        crate::services::write_fault(w, r.handle, code);
        return Some(self.done(r));
    }
    if let Some(m) = self.status_msgs.pop_front() {
        let r = self.requests.pop_front().unwrap();
        write_status_change(w, &m, r.handle);
        write_acks(w, &r.acks);
        return Some(self.done(r));
    }
    if self.subs.is_empty() {
        let r = self.requests.pop_front().unwrap();
        crate::services::write_fault(w, r.handle, BAD_NO_SUBSCRIPTION);
        return Some(self.done(r));
    }
    let best = self.highest_priority_pending()?;
    let s = &mut self.subs[best];
    let r = self.requests.pop_front().unwrap();
    let ticks = now_ticks();
    crate::services::begin_raw(w, ids::PUBLISH_RESPONSE, ticks, r.handle);
    w.u32(s.id);
    if s.publishing_enabled && s.has_notifications() {
        let (seq, start, end) = s.write_notification_message(l, ticks, max_bytes, w);
        if keep_later {
            self.unkept = Some(Unkept { sub_id: s.id, seq, start, end });
        } else {
            s.keep(seq, w.buf, start, end, false);
        }
    } else {
        s.write_keep_alive(ticks, w);
    }
    s.keepalive_counter = 0;
    s.lifetime_counter = 0;
    s.message_sent = true;
    write_acks(w, &r.acks);
    Some(self.done(r))
}
```

**How it works:** a Publish request is not tied to a subscription: any of the session's subscriptions may use it, and the one with the highest priority does. Requests are answered in arrival order, so a client that sends several gets its responses in order. `cancel` gives a request the deadline `CANCELLED` (0, a time that has always passed) and moves it to the front: the next `write_next` answers it with Bad_RequestCancelledByClient. `keep_later` exists for the connection of step 28: when sending does not modify the response buffer (no encryption in place), the whole buffer becomes the kept copy after sending (`keep_sent(buf, true)`), otherwise the message is copied out before sending (`keep_sent(buf, false)`).

**Common mistakes:** answering with Bad_NoSubscription while a status message waits (the client must learn that its subscription expired); resetting the lifetime counters in `write_next` only (queuing a request already proves the client is alive).

## When you are done — the answer

With the alignment, the group's deadlines fall on the publishing timer's: the sample taken at time *t* is in the message sent at *t* (the same `tick` samples, then publishes). A write just after a sample waits one sampling interval for the next sample, which goes out in the same tick: worst case about one interval, 100 ms. Without alignment, the sampling deadlines can fall just after the publishing deadlines: a sample taken just after a publish waits a whole publishing interval, and a write just after a sample waits one sampling interval more, so nearly 200 ms. Aligning costs nothing (a modulo at group creation) and halves the worst-case latency when the sampling interval divides the publishing interval.

## Going further

- Main course: [module 9](../../modules/09-subscriptions.md), exercises 9.1 (revision), 9.2 and 9.3 (the queue), 9.4 (filters), 9.5 (stamps), 9.6 (the timer), 9.7 (`write_next`), 9.8 (acknowledge and Republish), 9.9 (triggering) and 9.10 (the message).
- Read fastua's `steady_state_publishing_does_not_allocate` test in [`tests/no_alloc.rs`](../../../crates/fastua/tests/no_alloc.rs): a counting global allocator proves the claim of §3. Port it to your crate.
- In `bench/step27.rs`, give every item a queue of 10 and measure the "all changed" line: the cost of `push_slow` and of the boxed `VecDeque` against the inline entry.
