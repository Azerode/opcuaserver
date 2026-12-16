# Solutions — Module 9, subscriptions and monitored items

[Statements](../modules/09-subscriptions.md) · `cargo course solution <id>` prints the reference code.

## Solution 9.1

**Revising subscription parameters** · [`SubParams::revise`](../../crates/fastua/src/subscription/mod.rs#L112)

**Approach, step by step:**

1. Interval: minimum if not finite or not above the minimum, else `min(max)`.
2. Keep-alive: `clamp(1, max_keep_alive_count)`.
3. Lifetime: `max(3 × keep-alive)` after capping at `max_lifetime_count`.
4. Max notifications: 0 or above the cap becomes the cap.

```rust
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
```

How it works:

- **NaN and infinities.** `interval_ms > min` is false for NaN, and `is_finite` catches ±∞; both get the minimum. A negative or zero interval gets the minimum too. The test sends `0.0` and `f64::NAN`.
- **Order of revision.** The keep-alive is revised first because the lifetime depends on it. `saturating_mul(3)` avoids an overflow for a client asking for a keep-alive count near `u32::MAX` (it is clamped first anyway, but the multiplication is still guarded).
- **Lifetime bounds.** At least three keep-alives, and at most the server's maximum, **unless** three keep-alives exceed that maximum: the "at least three" rule wins, otherwise a subscription could expire between two keep-alives. That is the `l.max_lifetime_count.max(…)` in the upper bound.
- **Notifications.** 0 means "no limit" for the client; the server always has one, so 0 becomes the cap.
- The priority is not revised: it only orders subscriptions of one session (exercise 9.7).
- `data_changes_keep_alive_ack_and_republish` checks that values within the limits are returned unchanged (5 ms, 300, 10).

**Common mistakes:**

- `lifetime.clamp(3 * ka, max)` panics when `3 * ka > max`.

## Solution 9.2

**A queue that stays inline** · [`Queue::push_back`](../../crates/fastua/src/subscription/item.rs#L130), [`Queue::pop_front`](../../crates/fastua/src/subscription/item.rs#L148), [`Queue::pop_back`](../../crates/fastua/src/subscription/item.rs#L162)

**Approach, step by step:**

1. `push_back`: if nothing is queued, store inline; else, if `one` is used, move it to `many`; then push to `many`. Push the payload of a `TAG_VAR` entry to the back of `vars`.
2. `pop_front`: from `one` if used, else from the front of `many`; pop the front payload for a `TAG_VAR` entry.
3. `pop_back`: the same from the back.

```rust
fn push_back(&mut self, e: Entry, var: Option<Variant>) {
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

fn pop_front(&mut self) -> Option<Entry> {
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

fn pop_back(&mut self) -> Option<Entry> {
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
```

How it works:

- **Why inline.** Most items keep the default queue size of 1. With `one` in the item itself, a sample costs no heap access and no extra cache line; the `VecDeque` exists only for items that asked for a larger queue, and once created it is reused (`clear` keeps its capacity: no allocation in the steady state).
- **The invariant.** `one` holds the only entry, or nothing; as soon as there are two, all entries are in `many`, in order. So a push to a non-empty queue moves `one` to `many` first, and the pops never have to merge the two.
- **Payloads.** `vars` holds the `Variant`s of the `TAG_VAR` entries in the same order as those entries, so the front payload belongs to the first `TAG_VAR` entry and the back payload to the last one. Popping an entry pops its payload from the same end. `variable_length_payloads_stay_in_order` mixes a string, a number and a string in a queue of 2, and checks that discarding the first string also discarded its payload, leaving `"b"` for the second.
- `Box<VecDeque>` keeps `many` and `vars` at 8 bytes each in the item (a `VecDeque` is 32): the item stays small for the items that never use them.

**Common mistakes:**

- Forgetting to clear `has_one` when popping the inline entry.

## Solution 9.3

**Overflow policies** · [`Item::push`](../../crates/fastua/src/subscription/item.rs#L451), [`Item::push_slow`](../../crates/fastua/src/subscription/item.rs#L462)

**Approach, step by step:**

1. `push`: if the queue size is 1, there is no `many`, the entry is inline and not `TAG_VAR`: overwrite `one` and return; else call `push_slow`.
2. `push_slow`: if not full, `push_back`. If full with `discardOldest`, `pop_front`, set the bit on the new front (size > 1), then push. Otherwise `pop_back`, set the bit on the new entry (size > 1), push.

```rust
#[inline(always)]
fn push(&mut self, e: Entry, var: Option<Variant>) {
    if self.queue_size == 1 && var.is_none() && self.queue.many.is_none() && self.queue.one.tag != TAG_VAR {
        // Default queue of one: replace in place.
        self.queue.one = e;
        self.queue.has_one = true;
        return;
    }
    self.push_slow(e, var)
}

#[inline(never)]
fn push_slow(&mut self, mut e: Entry, var: Option<Variant>) {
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

How it works:

- **The fast path** is one store of 32 bytes and a flag. Its conditions guarantee that the generic path would do the same thing: queue of one, no payload to keep in order, no `many` buffer (an item whose queue size was reduced from 3 to 1 may still have one), and no `TAG_VAR` entry inline (its payload would have to be popped). `#[inline(always)]` puts it in the sampling loop; `#[inline(never)]` keeps the slow path out of it.
- **discardOldest.** The front goes, and the Overflow bit goes on the **new front**: the client sees, on the first value it gets, that values before it were lost.
- **discardNewest.** The last queued value is replaced by the new one, which carries the bit: the client sees that values between the previous one and this one were lost. The newest value is always delivered, which is what a client monitoring a level wants.
- **Queue of one.** Replacing is the normal behaviour, not an overflow: no bit (`flag` is false).
- `OVERFLOW_BITS` (`0x0480`) sets InfoType = DataValue and the Overflow flag in the low 16 bits of the StatusCode; the severity and code bits are untouched, so a Good value stays Good. `overflow_policies` pushes 1 to 5 into queues of 3 with both policies, and into a queue of 1.

**Common mistakes:**

- Leaving an orphan payload in `vars` when an entry is dropped: always pop through the queue methods.

## Solution 9.4

**Triggers and deadbands** · [`Item::changed_bits`](../../crates/fastua/src/subscription/item.rs#L393), [`percent_to_absolute`](../../crates/fastua/src/subscription/item.rs#L551), [`Subscription::check_filter`](../../crates/fastua/src/subscription/mod.rs#L390)

**Approach, step by step:**

1. `changed_bits`: different status is a change; with trigger 0 nothing else; with a deadband compare `|new - last| > deadband` as `f64`; else compare bits; with trigger 2 also compare `src`.
2. `percent_to_absolute`: `percent / 100 × (high - low)`.
3. `check_filter`: no filter, return as is; then the checks in the statement's order, converting a percent deadband to absolute with the node's EURange.

```rust
fn changed_bits(&self, bits: u64, st: u32, src: i64) -> bool {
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

fn percent_to_absolute(percent: f64, (low, high): (f64, f64)) -> f64 {
    percent / 100.0 * (high - low)
}
```

`check_filter`:

```rust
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
```

How it works:

- **Status first.** A status change is a change whatever the trigger and deadband: a value going Bad must always be reported.
- **Compared with the last reported value.** `last_bits` is updated only when a sample is queued, not on every sample. A value creeping by 1 per sample with a deadband of 5 is reported every 6 samples; comparing with the previous sample would never report it.
- **Bits.** Without a deadband, comparing the 64-bit patterns is exact and cheap: equal values written twice have equal bits (module 4 zero-extends small integers for this reason). With a deadband, `bits_as_f64` decodes the bits according to the type. `-0.0` and `+0.0` have different bits and are reported as a change without a deadband, which matches comparing the encoded values.
- **Percent deadband.** It is converted to an absolute one once, at creation (and again in `rebind` after a reload, since the EURange may change). A range of −50 to 150 and 10 % give 20, which is what `percent_deadband_uses_eu_range` checks: writes of 5, 15, 30, 45, 51 report 5, 30 and 51.
- **Validation order.** Filters are only allowed on the Value attribute; a percent deadband needs an EURange (`eu_range` finds the AnalogItem's property); a deadband must be positive and finite; and it needs a numeric value. `bits_as_f64(kind, 0)` is a way to ask "is this type numeric?" without a value. `services::subscription::read_parameters` already refused a negative absolute deadband and a percent outside 0 to 100.
- The other attributes and generated sources go through `Item::offer`, which applies the same rules to `Variant`s (`variant_as_f64`).

**Common mistakes:**

- Updating `last_*` inside `changed_bits`: they must change only when the value is actually reported.

## Solution 9.5

**Sampling with change stamps** · [`Group::reindex`](../../crates/fastua/src/subscription/group.rs#L36), [`Subscription::sample_due`](../../crates/fastua/src/subscription/mod.rs#L849)

**Approach, step by step:**

1. `reindex`: sort the hot entries by stamp address (cell-less last), record where the cell-less part starts, cut runs of equal stamps into blocks with `seen = u64::MAX`.
2. `sample_due`: rebind on a new generation; for each due group, advance the deadline; for each block, load the stamp (Acquire) and skip if unchanged; otherwise check each item's version and sample those that moved; then sample the cell-less items.

```rust
fn reindex(&mut self) {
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

`sample_due`:

```rust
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
        grp.next = now + grp.interval_ns;
    }
    if self.groups[g].stale {
        self.groups[g].reindex();
    }
    for b in 0..self.groups[g].blocks.len() {
        let blk = &mut self.groups[g].blocks[b];
        let stamp = blk.stamp.load(std::sync::atomic::Ordering::Acquire) as u64;
        if stamp == blk.seen {
            continue;
        }
        blk.seen = stamp;
        let (start, end) = (blk.start as usize, blk.end as usize);
        for i in start..end {
            let h = &mut self.groups[g].items[i];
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
```

How it works:

- **Sorting by stamp address.** New cells created by one build of the address space share stamps in blocks of 64, in configuration order (cells kept from the previous snapshot keep their stamps). Sorting the group's items by the stamp's address puts the items of one stamp next to each other, and cuts the group into runs. Items without a cell sort last (`usize::MAX`) and are sampled on every pass from `always` on.
- **`seen = u64::MAX`.** A stamp is a `u32`, so `u64::MAX` never equals it: a new block is always scanned once. Likewise `Hot::seen` starts at 1, an odd value: a cell's version (its seqlock counter, module 4) is odd only in the middle of a write, so the first pass samples every item.
- **One load per 64 unchanged values.** If the stamp did not move, no cell of the block was written since the last pass, and the whole block is skipped. On a server where most values are steady, sampling costs about one atomic load per block, not per item.
- **Ordering.** The stamp is loaded with `Acquire`, and each writer updates the stamp **after** its cell's version (module 4). So once the reader sees the new stamp, it sees the new versions too, and `version_relaxed` can be a plain load. The block's `seen` is updated before the items are checked: a write that lands during the scan moves the stamp again and is caught on the next pass.
- **No catch-up.** If the thread was late (a long request, a descheduling), the deadline jumps to `now + interval` instead of sampling once per missed interval: the samples would all read the same current value anyway.
- **Borrowing.** `sample_slot` needs `&mut self` (it updates `dirty`), so the loops index the groups instead of holding iterators over them.
- **Reload.** A new snapshot has a new `generation`; `rebind` resolves every item again (a removed node becomes `Source::Gone`, which reports `BadNodeIdUnknown` once) and marks the groups stale, so the next pass reindexes. `notifications_follow_hot_reload` checks that an item keeps reporting after the file is changed.

**Common mistakes:**

- Storing the new stamp before sampling the block: a write in between would be missed.

## Solution 9.6

**The publishing timer** · [`Subscription::publish_timer`](../../crates/fastua/src/subscription/mod.rs#L912)

**Approach, step by step:**

1. If `now` is before `next_publish`, return true. Otherwise advance `next_publish` without catch-up.
2. If no request is queued, increment the lifetime counter; return false if it reached the lifetime.
3. If a message is already pending, return true.
4. If publishing is enabled with notifications, or nothing was ever sent, mark pending; else increment the keep-alive counter and mark pending when it reaches the keep-alive count.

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

How it works:

- The specification describes the subscription as a state machine with about thirty transitions. Most of them reduce to three counters and a flag: `lifetime_counter` (cycles without a Publish request), `keepalive_counter` (cycles with nothing to send), `message_sent` (the first message went out) and `pending` (a message is due).
- **Lifetime.** Counted only when the session has no Publish request queued; `SessionSubs::queue` resets every counter when a request arrives, and `write_next` resets it when a message is sent. When it reaches `lifetime`, `tick` removes the subscription and queues a `BadTimeout` StatusChangeNotification. `delete_lifetime_and_publish_errors` waits 60 ms with a lifetime of 3 cycles of 5 ms and checks that notification.
- **Pending.** Once a message is due, the timer does nothing else until `write_next` sends it: the data keeps accumulating in the queues, and the keep-alive counter does not move.
- **The first message** is sent on the first cycle even if there is nothing to report (`!message_sent`): it is a keep-alive that tells the client the subscription is alive and gives the first sequence number.
- `write_next` decides whether the pending message is data or a keep-alive by looking at the notifications **when it answers**: a keep-alive that became due while values were queued goes out as data.

**Common mistakes:**

- Resetting counters here: `write_next` resets them when a message is actually sent.

## Solution 9.7

**Answering a Publish request** · [`SessionSubs::write_next`](../../crates/fastua/src/subscription/publish.rs#L193), [`SessionSubs::drop_requests_of_other_channels`](../../crates/fastua/src/subscription/publish.rs#L249), [`SessionSubs::highest_priority_pending`](../../crates/fastua/src/subscription/publish.rs#L258), [`write_status_change`](../../crates/fastua/src/subscription/publish.rs#L294), [`Subscription::write_notification_message`](../../crates/fastua/src/subscription/mod.rs#L1021), [`Subscription::write_keep_alive`](../../crates/fastua/src/subscription/mod.rs#L1053)

**Approach, step by step:**

1. Clean the queue front (`drop_requests_of_other_channels`), handle timeouts, status changes (`write_status_change`) and the no-subscription case.
2. Pick the pending subscription with the highest priority (`highest_priority_pending`).
3. Write either a data message with its retransmission bookkeeping (`write_notification_message`) or a keep-alive (`write_keep_alive`).
4. Reset the counters and write the acknowledgement results.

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

pub(super) fn drop_requests_of_other_channels(&mut self, channel_id: u32) {
    while self.requests.front().is_some_and(|r| r.channel_id != channel_id) {
        let r = self.requests.pop_front().unwrap();
        self.recycle_acks(r.acks);
    }
}

pub(super) fn highest_priority_pending(&self) -> Option<usize> {
    let mut best: Option<usize> = None;
    for (i, s) in self.subs.iter().enumerate() {
        if s.pending && best.is_none_or(|b| s.params.priority > self.subs[b].params.priority) {
            best = Some(i);
        }
    }
    best
}

pub(super) fn write_status_change(w: &mut Writer, m: &StatusMsg, handle: u32) {
    let ticks = coarse_now_ticks();
    crate::services::begin_raw(w, ids::PUBLISH_RESPONSE, ticks, handle);
    w.u32(m.sub_id);
    w.empty_array(); // availableSequenceNumbers
    w.bool(false);
    w.u32(m.seq);
    w.i64(ticks);
    w.i32(1);
    let at = w.begin_extension_object(ids::STATUS_CHANGE_NOTIFICATION_ENCODING);
    w.u32(m.status);
    w.empty_diagnostic_info();
    w.end_extension_object(at);
}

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
```

How it works:

- **Requests of another channel.** A session can move to a new channel (ActivateSession after a reconnect). The requests that arrived on the old channel cannot be answered on the new one (a response goes back on the channel its request came from), so they are dropped.
- **Order of answers.** A timed-out or cancelled request must be answered even if nothing else happens; `cancel` moves cancelled requests to the front with the deadline `CANCELLED` (0), so the first test catches both. Status changes come next because they announce the end of a subscription. `BadNoSubscription` covers a queued request whose last subscription was just deleted (`delete_lifetime_and_publish_errors` queues two requests, deletes the subscription, and gets two faults).
- **Priority.** Among the subscriptions with a pending message, the highest priority wins; equal priorities keep their order. `best?` returns `None` when nothing is pending: the request stays queued.
- **availableSequenceNumbers** lists what Republish can return, the new message included. When the retransmission queue is full, the oldest message is dropped first (its buffer goes back to the pool).
- **Encoded in place.** The NotificationMessage is written straight into the response; `moreNotifications` is written as `false` and patched once `build_message` knows if something did not fit. If more remains, the subscription stays `pending` and the next Publish request gets the rest at once, without waiting for a cycle.
- **Sequence numbers.** A data message takes `seq` and advances it; `next_seq` wraps from `u32::MAX` to 1 (0 is never used). A keep-alive carries the **next** sequence number without consuming it: the client can detect a lost message by comparing it with the last one it received.
- **Keeping for Republish.** By default the message is copied into a pooled buffer. With `keep_later`, the caller sends the response first and then hands the whole response buffer to `keep_sent`, which swaps it for a pooled one: no copy at all. That works only if the response was not encrypted in place; otherwise `keep_sent` copies before sending.
- Every answer recycles the request's acknowledgement vector (`done`), which keeps the steady state free of allocations.

**Common mistakes:**

- Choosing the last subscription on a priority tie: the first one wins.

## Solution 9.8

**Acknowledge and Republish** · [`Subscription::keep`](../../crates/fastua/src/subscription/mod.rs#L1067), [`Subscription::acknowledge`](../../crates/fastua/src/subscription/mod.rs#L1081), [`Subscription::republish`](../../crates/fastua/src/subscription/mod.rs#L1093)

**Approach, step by step:**

1. `keep`: pop a buffer from `pool` (or a new one), copy the slice or swap with `buf`, push `(seq, buffer)` to `retrans`.
2. `acknowledge`: find the position of `seq`, remove it, clear the buffer and return it to `pool`; unknown is the error.
3. `republish`: find `seq` and return its bytes.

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

pub fn republish(&self, seq: u32) -> Option<&[u8]> {
    self.retransmit.iter().find(|m| m.seq == seq).map(|m| &m.buf[m.start as usize..m.end as usize])
}
```

How it works:

- **Two ways to keep.** Copying `buf[start..end]` into a pooled buffer costs a copy of the message. With `take`, the response buffer itself (headers and all) becomes the kept buffer, and the caller gets the empty pooled one in exchange: `std::mem::swap` moves two pointers. `Sent` remembers where the message is inside it.
- **The pool** closes the loop: acknowledging returns the buffer, keeping takes one. After a few cycles every buffer has the capacity it needs and no allocation happens (`steady_state_publishing_does_not_allocate`).
- **Linear search.** The retransmission queue is short (a client acknowledges each message with its next Publish), and usually the acknowledged message is the first, so `position` is cheaper than a map.
- **Republish** returns the bytes of the kept NotificationMessage; the service copies them after a ResponseHeader. A message is available until acknowledged or pushed out of a full queue (`BadMessageNotAvailable`). An unknown acknowledgement is reported per pair in the Publish response, not as a failure of the request.

**Common mistakes:**

- Clearing the buffer with `Vec::new()`: drops the capacity; use `clear()`.

## Solution 9.9

**Triggering links** · [`Subscription::link`](../../crates/fastua/src/subscription/mod.rs#L736), [`Subscription::fire_links`](../../crates/fastua/src/subscription/mod.rs#L785)

**Approach, step by step:**

1. `link`: check both ids; on add, push the target if absent and increment `links`; on remove, find it (error if missing), remove and decrement.
2. `fire_links`: for each linked target in Sampling mode with a non-empty queue, mark it dirty.

```rust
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
```

How it works:

- **Links are ids, not slots.** A linked item may be deleted and its slot reused; storing ids, and resolving them with `slot` at fire time, never points at the wrong item. `delete_item` also removes links to the deleted item from every other item (that is what `self.links`, the total count, is for: when it is 0 the scan is skipped).
- **`linked`** is a `bool` in the hot part of the item, so `sample_slot` tests it without touching `cold`: an item without links pays nothing for the feature.
- **Firing.** A linked item reports **what it has queued**, without being sampled again: the value it had when the trigger changed. It is marked dirty like a reporting item; `build_message` does not care about the mode. Items in Reporting mode report on their own, and Disabled ones have nothing queued.
- **`mem::take`.** The loop needs `&mut self` (to mark other items), and the link list belongs to one of those items. Taking the list out and putting it back afterwards avoids both a clone and a borrow conflict.
- **Results.** SetTriggering returns one code per link to add and per link to remove; `triggering_and_monitoring_mode` adds a valid and an unknown link, checks that the Sampling item reports only when the trigger does, and that disabling the trigger stops everything.

**Common mistakes:**

- Allowing a link to an id that does not exist: both ids must be valid.

## Solution 9.10

**Encoding a NotificationMessage** · [`Subscription::build_message`](../../crates/fastua/src/subscription/mod.rs#L946)

**Approach, step by step:**

1. Write sequence number, time and a part count of 1 (remember where).
2. Data changes: open the ExtensionObject, placeholder count, walk dirty items writing their entries within both limits, drain finished slots, patch the count, empty DiagnosticInfo, close.
3. Events if room is left.
4. Patch the part count if it is not 1; return the count and `has_notifications()`.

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

`#[inline(never)]`: the profile-guided (PGO) release build would otherwise inline it into `write_next`, which then runs about 1.5 % more instructions per notification; the plain build keeps it out of line anyway, so its machine code does not change.

How it works:

- **Header first.** `sequenceNumber` and `publishTime` are fixed-size, so they are written directly. The number of `notificationData` parts is not known yet: `w.i32(1)` writes the common case and `parts_at` remembers where, so the count is patched only for the rare 0 or 2 parts.
- **Placeholders and patches.** The same trick is used for the number of MonitoredItemNotifications (`count_at`) and, inside `begin_extension_object` / `end_extension_object`, for the ExtensionObject's byte length. Everything is written once, straight into the response buffer: no intermediate vector, no second pass (§2.8).
- **Two limits.** `max_notifications` (a subscription parameter; 0, "no limit" for the client, was replaced by the server's `max_notifications_per_publish` when the subscription was created) caps the count; `limit` caps the size, so the message fits the client's `maxResponseMessageSize`. Both are checked **before** each entry, so a message never goes over by more than one notification.
- **Walking the dirty list.** `self.dirty` holds the slots of items with queued values, in the order they became dirty. For each, the queue is drained from the front; `front_var()` returns the variable-length part (a string, an array) stored apart from the fixed-size entry (§2.5). An item fully drained stops being dirty and `done` moves past it. A missing item (deleted since) counts as done too.
- **Stopping mid-way.** On `full`, the loop breaks before marking the current item done: it stays dirty, with its remaining entries, at the head of `dirty`. `self.dirty.drain(..done)` removes in one move only the finished prefix, so the next message resumes exactly where this one stopped and the order is kept.
- **Events after data.** An EventNotificationList is added only if there is room left (count and size) and at least one event is reportable (`events_ready`). `write_events` receives the remaining budget `max - n` and returns how many it wrote.
- **The return value.** `n` lets the caller account for the notifications; `has_notifications()` (dirty items or reportable events left) becomes the `moreNotifications` flag of the PublishResponse, which tells the client to send another Publish soon.
- **The tests.** `data_changes_keep_alive_ack_and_republish` decodes the messages (sequence numbers, values, republish of the same bytes); `queue_overflow_and_deadband` checks the order and the overflow bit of queued values; `session_and_reload_events` checks the EventNotificationList part.

**Common mistakes:**

- Marking the item not dirty when it stopped mid-way: it still has entries.
