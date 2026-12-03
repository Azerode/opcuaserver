# Module 9 — Subscriptions and monitored items

Polling with Read costs a round trip per value. A subscription turns it around: the client says once what to watch, the server samples, queues what changed, and answers the client's Publish requests with notifications. This module builds the sampling, the queues, the filters and the publishing state machine, and shows how fastua checks up to 64 unchanged values with one atomic load.

| | |
|---|---|
| **Specification** | [Part 4 §5.13](https://reference.opcfoundation.org/Core/Part4/v105/docs/5.13) (MonitoredItem services), [§5.14](https://reference.opcfoundation.org/Core/Part4/v105/docs/5.14) (Subscription services), Part 4 §7 (DataChangeFilter, NotificationMessage), [Part 8 §5.3.2](https://reference.opcfoundation.org/Core/Part8/v105/docs/5.3.2) (EURange for percent deadbands) |
| **Code** | [`subscription/`](../../crates/fastua/src/subscription/mod.rs) (`mod.rs`: subscriptions, `item.rs`: monitored items, `group.rs`: sampling groups, `publish.rs`: Publish requests), [`services/subscription.rs`](../../crates/fastua/src/services/subscription.rs) |
| **Documentation** | [Subscriptions](../../docs/subscriptions.md) |
| **Exercises** | 9.1 to 9.10 · [solutions](../solutions/09-subscriptions.md) |
| **Prerequisite** | Modules 4 (value cells, change stamps) and 5 (sessions, dispatch) |

## Learning goals

- revise the parameters a client asks for, within the server's limits;
- queue samples with both overflow policies and the Overflow bit;
- decide whether a sample is a change: trigger, absolute and percent deadbands;
- sample only what may have changed, in groups that share a sampling interval;
- run the publishing timer: notifications, keep-alives, lifetime expiry;
- answer Publish requests, keep messages for Republish, and process acknowledgements;
- link items with SetTriggering.

## 1. What the specification says

### 1.1 Subscription

CreateSubscription asks for a **publishing interval**, a **max keep-alive count**, a **lifetime count**, a max number of notifications per Publish and a priority. The server revises them: the interval within its limits, a keep-alive count of at least 1, a lifetime of at least three keep-alive periods (so a slow client is not dropped before it gets a keep-alive), and its own cap on notifications when the client asks for 0 (no limit) or too many.

Every publishing interval, the subscription looks at what it has:

- notifications queued and publishing enabled: send a **NotificationMessage** (with a new sequence number) in answer to a queued Publish request;
- nothing to send: count a keep-alive period; after `keepalive` of them, send a **keep-alive** (a NotificationMessage with no notifications, carrying the sequence number the next real message will have);
- no Publish request queued: count a lifetime period; after `lifetime` of them, the subscription is deleted and a **StatusChangeNotification** `BadTimeout` is sent with the next Publish request of the session.

The first cycle always sends something (data or a keep-alive), so the client learns that the subscription works.

### 1.2 Publish, acknowledgements, Republish

A client keeps several Publish requests queued in the server. Each one acknowledges messages received so far (`subscriptionId, sequenceNumber` pairs); the server answers with the results of those acknowledgements, the sequence numbers still **available** for Republish, a `moreNotifications` flag, and the message. A message stays in the retransmission queue until acknowledged; `Republish(sub, seq)` returns it again (`BadMessageNotAvailable` once acknowledged or dropped). A Publish with no subscription in the session is answered `BadNoSubscription`.

### 1.3 Monitored items

CreateMonitoredItems takes, per item, what to monitor (node, attribute, index range), a **monitoring mode** (Disabled 0, Sampling 1, Reporting 2) and parameters: client handle, **sampling interval** (−1 = the publishing interval), filter, **queue size**, **discardOldest**. The server revises the interval and the queue size, samples the initial value right away, and reports it in the first message.

When the queue is full:

- `discardOldest = true`: the oldest sample goes, and the **new oldest** gets the Overflow bit in its status (`InfoType = DataValue`, `Overflow`: `0x0480` in the low bits);
- `discardOldest = false`: the newest queued sample is replaced by the new one, which gets the Overflow bit.

With a queue of one, the new value simply replaces the old one and no Overflow bit is set.

### 1.4 DataChangeFilter

A `DataChangeFilter` says what counts as a change:

- **trigger**: `Status` (0, only the status), `StatusValue` (1, the default), `StatusValueTimestamp` (2, the source timestamp too);
- **deadband**: `None` (0), `Absolute` (1: report when `|new − last reported| > deadband`), `Percent` (2: the deadband is a percentage of the `EURange` span of an AnalogItem).

A deadband on a non-numeric value, or a percent deadband on a variable without EURange, is `BadFilterNotAllowed`; a negative deadband or a percent above 100 is `BadDeadbandFilterInvalid`. A status change is always a change.

### 1.5 Triggering

`SetTriggering` links items: when the **triggering** item reports (it is in Reporting mode and queued a value), the **linked** items that are in **Sampling** mode report what they have queued. A Sampling item collects values but never reports on its own.

## 2. How fastua does it

### 2.1 Threading

The subscriptions of a session live in its [`SessionSubs`](../../crates/fastua/src/subscription/publish.rs#L51), behind a mutex. The thread of the connection the session is bound to drives them: it sleeps until the earliest deadline ([`SessionSubs::next_deadline`](../../crates/fastua/src/subscription/publish.rs#L170)), calls [`SessionSubs::tick`](../../crates/fastua/src/subscription/publish.rs#L148) (sampling and publishing timers) and [`SessionSubs::write_next`](../../crates/fastua/src/subscription/publish.rs#L193) (answer a queued Publish if something is ready). There is no subscription thread and no channel between threads.

### 2.2 Items, hot and cold

An [`Item`](../../crates/fastua/src/subscription/item.rs#L265) holds what sampling and publishing need inline (source, last values, filter, queue) and the rest in a boxed [`Cold`](../../crates/fastua/src/subscription/item.rs#L249) (node, attribute, links, last variable-length value, index range). Where a sample comes from is a [`Source`](../../crates/fastua/src/subscription/item.rs#L13): a value cell (module 4), the current time, the server status, a diagnostics counter, a fixed value (attributes other than Value never change while the node exists), an aggregate (module 12), or `Gone` after a reload removed the node. Items live in a slot vector (`items`, with a free list) and are found by id through `by_id`.

### 2.3 The sample queue

A sample is an [`Entry`](../../crates/fastua/src/subscription/item.rs#L88): 64 bits of value (module 4's `to_bits` form), status, two timestamps and a tag, 32 bytes, `Copy`. Strings and arrays have the tag `TAG_VAR` and keep their `Variant` in a side queue. [`Queue`](../../crates/fastua/src/subscription/item.rs#L101) keeps a single entry inline (`one`, `has_one`), the default queue size, and only allocates a `VecDeque` when a second entry is pushed. Invariant: `one` is used only while `many` is empty. [`Item::push`](../../crates/fastua/src/subscription/item.rs#L451) has a fast path for the common case (queue of 1, numeric value: overwrite in place) and [`Item::push_slow`](../../crates/fastua/src/subscription/item.rs#L462) applies the overflow rules.

### 2.4 Is it a change?

[`Item::sample`](../../crates/fastua/src/subscription/item.rs#L297) reads a numeric cell's seqlock (`raw`), returns at once if the cell's sequence number did not move, and otherwise asks [`Item::changed_bits`](../../crates/fastua/src/subscription/item.rs#L393), which compares bits (or values as `f64` with a deadband) without building a `Variant`. Other sources go through [`Item::offer`](../../crates/fastua/src/subscription/item.rs#L414), which compares `Variant`s. The deadband is stored absolute: [`Subscription::check_filter`](../../crates/fastua/src/subscription/mod.rs#L390) validates the filter when the item is created and converts a percent deadband with [`percent_to_absolute`](../../crates/fastua/src/subscription/item.rs#L551); after a reload, `rebind` converts it again in case the EURange changed.

### 2.5 Sampling groups and change stamps

Items with the same sampling interval share a [`Group`](../../crates/fastua/src/subscription/group.rs#L7) with one deadline. A group keeps a compact array of [`Hot`](../../crates/fastua/src/subscription/group.rs#L61) entries (cell, last seen version, slot), and [`Group::reindex`](../../crates/fastua/src/subscription/group.rs#L36) sorts it by change stamp (module 4: up to 64 cells share one stamp, which every write to any of them updates) and cuts it into [`Block`](../../crates/fastua/src/subscription/group.rs#L20) runs. [`Subscription::sample_due`](../../crates/fastua/src/subscription/mod.rs#L849) then:

1. rebinds the items if the address space was reloaded (`generation` differs);
2. for each group whose deadline passed, moves the deadline by one interval (or to `now + interval` if it fell behind: no burst of catch-up samples);
3. for each block, loads the stamp: unchanged since the last pass means none of its up to 64 cells was written, and the block is skipped;
4. otherwise, for each item of the block, compares the cell's version with the one seen last time and samples only those that moved;
5. samples the items without a cell (time, status, fixed values…) on every pass.

A new group's first deadline is phase-aligned with the publishing timer ([`Subscription::group_for`](../../crates/fastua/src/subscription/mod.rs#L359)): a value sampled just before a publish is sent in that publish.

### 2.6 Reporting

[`Subscription::sample_slot`](../../crates/fastua/src/subscription/mod.rs#L768) samples one item and, if it queued something and is in Reporting mode, adds its slot to the `dirty` list (once) and fires its links ([`Subscription::fire_links`](../../crates/fastua/src/subscription/mod.rs#L785)). [`Subscription::build_message`](../../crates/fastua/src/subscription/mod.rs#L942) walks `dirty` in order and encodes each queued entry straight into the response buffer ([`Item::write_entry`](../../crates/fastua/src/subscription/item.rs#L485), which uses module 4's `encode_raw` for numeric values), up to `max_notifications` and the response size limit; what does not fit stays dirty and sets `moreNotifications`.

### 2.7 Publishing

[`Subscription::publish_timer`](../../crates/fastua/src/subscription/mod.rs#L912) is the state machine of §1.1, condensed into counters and a `pending` flag (a message is due and waits for a Publish request). [`SessionSubs::write_next`](../../crates/fastua/src/subscription/publish.rs#L193) answers the request at the front of the queue: first an expired or cancelled request (`BadTimeout`, `BadRequestCancelledByClient`), then a pending StatusChangeNotification, then `BadNoSubscription` if the session has none, and otherwise the pending subscription with the highest priority. A data message gets a sequence number and is kept for Republish ([`Subscription::keep`](../../crates/fastua/src/subscription/mod.rs#L1063)); to avoid copying it, the connection can keep the whole response buffer once sent (`keep_later`, [`SessionSubs::keep_sent`](../../crates/fastua/src/subscription/publish.rs#L273)). The [`publish`](../../crates/fastua/src/services/subscription.rs#L173) service processes acknowledgements on arrival ([`Subscription::acknowledge`](../../crates/fastua/src/subscription/mod.rs#L1077)), queues the request, and answers at once if a message is already pending.

### 2.8 No allocation in the steady state

Queues grow once to their size, `dirty` and the retransmission buffers are reused (`pool`), acknowledgement vectors are recycled (`ack_pool`), and numeric values never become `Variant`s. The test `steady_state_publishing_does_not_allocate` installs a counting global allocator and checks that sampling, publishing and acknowledging 100 items allocate nothing once warmed up.

## 3. Exercises

Start one with `cargo course start <id>`, then check with `cargo course check <id>`.

### Concepts and exercises

Each concept of this module and the exercises where you write its code.

| Concept | Section | Exercises |
|---|---|---|
| Subscription parameters | §1.1 | 9.1 |
| Publish, acknowledgements, Republish | §1.2, §2.7 | 9.7, 9.8 |
| Monitored items: hot and cold parts | §1.3, §2.2 | 9.3 |
| The inline sample queue and overflow | §2.3 | 9.2, 9.3 |
| DataChangeFilter, triggers and deadbands | §1.4, §2.4 | 9.4 |
| Triggering links | §1.5 | 9.9 |
| Threading | §2.1 | reading; practised in 9.6, 9.7 |
| Sampling groups and change stamps | §2.5 | 9.5 |
| Reporting: the NotificationMessage | §2.6 | 9.10 |
| The publishing timer | §2.7 | 9.6 |
| No allocation in the steady state | §2.8 | 9.2, 9.10 |

### Exercise 9.1

**Revising subscription parameters** · ★☆☆ · `subscription/mod.rs`

Write `SubParams::revise(l, interval_ms, lifetime, keepalive, max_notifications, priority)`, following §1.1: an interval that is not finite or not above `l.min_publishing_interval_ms` becomes the minimum, otherwise it is capped at the maximum; keep-alive clamped to `1..=l.max_keep_alive_count`; lifetime at least three keep-alives and at most `l.max_lifetime_count` (unless three keep-alives need more); `max_notifications` 0 or above `l.max_notifications_per_publish` becomes that cap.

**Why it matters.** A client asks for publishing intervals, keep-alives and lifetimes; the server revises them to what it can sustain. The revised values are returned to the client, which then times its Publish requests on them, so they must follow the rules exactly (in particular lifetime ≥ 3 × keep-alive, which guarantees a keep-alive arrives well before the subscription expires).

**Before you start**, read:

- §1.1 (subscription parameters);
- the `Limits` struct (`l`) and the `SubParams` fields.

**Pitfalls:**

- Letting a NaN interval through: `NaN <= min` is false, so test `is_finite()` explicitly.
- Clamping the lifetime before the keep-alive: the lifetime depends on the revised keep-alive.
- Capping a lifetime below 3 × keep-alive at `max_lifetime_count`: the 3 × rule wins.

Validate: `cargo test -p fastua --lib subscription::tests::revision_rules` and `cargo test -p fastua --test subscriptions data_changes_keep_alive_ack_and_republish`

### Exercise 9.2

**A queue that stays inline** · ★★☆ · `subscription/item.rs`

Write `Queue::push_back`, `Queue::pop_front` and `Queue::pop_back`, following §2.3. Keep the invariant (`one` only while `many` is empty): the second push moves `one` into `many`. A `TAG_VAR` entry's payload goes to, and comes from, the right end of `vars`.

**Why it matters.** Most monitored items have a queue of one value. Keeping that one value inline in the item, and allocating a `VecDeque` only when a second value is queued, means a subscription with thousands of items allocates nothing in the steady state.

**Before you start**, read:

- §2.3 (the sample queue and its invariant);
- the `Queue` fields (`one`, `has_one`, `many`, `vars`) and `Entry` with its `tag`.

**Pitfalls:**

- Breaking the invariant: once `many` holds entries, `one` must be empty; on the second push, move `one` into `many` first.
- Taking a `TAG_VAR` payload from the wrong end of `vars`: `pop_front` takes the oldest payload (front), `pop_back` the newest (back).

Validate: `cargo test -p fastua --lib subscription::item::tests::variable_length_payloads_stay_in_order` and `subscription::item::tests::overflow_policies`

### Exercise 9.3

**Overflow policies** · ★★☆ · `subscription/item.rs`

Write `Item::push` (the fast path: queue size 1, no payload, no `many` buffer and an inline entry that is not `TAG_VAR`: overwrite) and `Item::push_slow` (§1.3, with `OVERFLOW_BITS` set only when the queue size is above 1).

**Why it matters.** When values change faster than the client publishes, the queue fills. The overflow rules decide which values the client still sees, and the Overflow bit tells it that some were lost: a client that draws a trend needs to know there is a gap.

**Before you start**, read:

- §1.3 (overflow rules and the Overflow bit) and §2.3;
- your `Queue` methods (9.2), `OVERFLOW_BITS`, and the `Item` fields `queue_size` and `discard_oldest`.

**Pitfalls:**

- Setting the Overflow bit with a queue of one: the specification says no bit in that case.
- With `discardOldest`, marking the new value: the bit goes on the **new oldest** entry after the drop.
- Taking the fast path for a `TAG_VAR` entry: its payload lives in `vars` and must be replaced too.

Validate: `cargo test -p fastua --lib subscription::item::tests::overflow_policies` and `cargo test -p fastua --test subscriptions queue_overflow_and_deadband`

### Exercise 9.4

**Triggers and deadbands** · ★★☆ · `subscription/item.rs`, `subscription/mod.rs`

Write `Item::changed_bits(bits, st, src)`, `percent_to_absolute(percent, (low, high))` and `Subscription::check_filter(space, node, attribute, kind, src, p)`, following §1.4 and §2.4. `changed_bits` compares with `last_status`, `last_bits` and `last_src`, using `value::bits_as_f64` for deadbands. `check_filter` returns the filter unchanged when none was sent; a filter on another attribute than Value, or a percent deadband on a node without `eu_range`, is `BadFilterNotAllowed`; a trigger above 2 is `BadMonitoredItemFilterInvalid`; a deadband that is not positive and finite is `BadDeadbandFilterInvalid`; a deadband on a non-numeric source is `BadFilterNotAllowed`.

**Why it matters.** A monitored item reports only changes. What counts as a change (status only, value, timestamp, or a value that moved more than a deadband) decides how much traffic a subscription generates: a deadband can cut a noisy sensor's notifications by a factor of a hundred.

**Before you start**, read:

- §1.4 (DataChangeFilter) and §2.4;
- `value::bits_as_f64`, the `Item` fields `last_status`, `last_bits`, `last_src`, the filter struct, and `Node::eu_range` (which uses R.7's `property`).

**Pitfalls:**

- Comparing floats bit for bit with a deadband: compare the absolute difference of the `f64` values.
- Treating a status change as no change when the value is equal: a status change is always a change.
- Accepting a percent deadband above 100.

Validate: `cargo test -p fastua --test subscriptions queue_overflow_and_deadband` and `percent_deadband_uses_eu_range`

### Exercise 9.5

**Sampling with change stamps** · ★★★ · `subscription/group.rs`, `subscription/mod.rs`

Write `Group::reindex` and `Subscription::sample_due(now, space)`, following §2.5. `reindex` sorts the `Hot` entries by the address of their cell's stamp (items without a cell last), records where those start in `always`, and builds one `Block` per run of equal stamps with `seen = u64::MAX`. In `sample_due`, read each block's stamp with `Acquire` and the cells' versions with `version_relaxed`.

**Why it matters.** A subscription may watch tens of thousands of values that rarely change. Checking each one at every sampling interval would cost more than the changes themselves. Change stamps let one load tell that none of up to 64 cells changed, so a quiet subscription costs almost nothing.

**Before you start**, read:

- §2.5 (groups, blocks and change stamps) and module 4 §2.3;
- the `Group`, `Hot` and `Block` structs, `version_relaxed` and the stamp field of a cell.

**Pitfalls:**

- Sorting by the stamp's value instead of its address: blocks group cells that share the same stamp object.
- Skipping items without a cell: they must be sampled on every pass.
- Catching up missed deadlines with several samples: move the deadline to `now + interval` instead.

Validate: `cargo test -p fastua --test subscriptions data_changes_keep_alive_ack_and_republish`, `notifications_follow_hot_reload` and `cargo test -p fastua --test no_alloc`

### Exercise 9.6

**The publishing timer** · ★★☆ · `subscription/mod.rs`

Write `Subscription::publish_timer(now, has_requests)`, following §1.1. Return false when the lifetime expires. Advance `next_publish` like a sampling group (no catch-up). Count a lifetime period only when no Publish request is queued. When a message is already pending, do nothing more. Otherwise a message is due if publishing is enabled and there are notifications, or if nothing was ever sent; else count a keep-alive period.

**Why it matters.** The publishing timer is the heartbeat of a subscription: it decides when a message is due, when a keep-alive must be sent so the client knows the server is alive, and when an abandoned subscription must die. Getting the counters wrong either floods the client with keep-alives or keeps dead subscriptions forever.

**Before you start**, read:

- §1.1 (publishing interval, keep-alive and lifetime counts);
- the `Subscription` fields `next_publish`, `lifetime_counter`, `keepalive_counter`, `pending`, `message_sent`, `publishing_enabled`.

**Pitfalls:**

- Counting a lifetime period while a Publish request is waiting: the client is alive, it just has nothing to receive.
- Sending the first message only when there are notifications: the first publishing cycle always sends something (data or keep-alive).

Validate: `cargo test -p fastua --test subscriptions data_changes_keep_alive_ack_and_republish` and `delete_lifetime_and_publish_errors`

### Exercise 9.7

**Answering a Publish request** · ★★★ · `subscription/publish.rs`

Write `SessionSubs::write_next(l, now, channel_id, max_bytes, w, keep_later)`, following §2.7. Drop requests from another channel first. Then, in order: expired or cancelled front request (a fault with `write_fault`), a StatusChangeNotification, `BadNoSubscription`, or the pending subscription with the highest priority. For a data message, make room in the retransmission queue (`l.max_retransmission_queue`), list the available sequence numbers including the new one, encode with `build_message`, patch `moreNotifications`, advance the sequence number with `next_seq`, and keep the message (now, or in `unkept` with `keep_later`). For a keep-alive, list the available numbers and send the current sequence number with no notification. Reset both counters, set `message_sent`, and write the acknowledgement results. The steps are functions of their own: `drop_requests_of_other_channels`, `highest_priority_pending` and `write_status_change` here, `Subscription::write_notification_message` and `Subscription::write_keep_alive` for the two kinds of message (all `#[inline(always)]`: this is the hot path).

**The PublishResponse you write** (after `begin_raw(w, ids::PUBLISH_RESPONSE, ticks, r.handle)`):

| Field | Type |
|---|---|
| `subscriptionId` | UInt32 |
| `availableSequenceNumbers` | array of UInt32: the messages a client may still ask to republish |
| `moreNotifications` | Boolean |
| `notificationMessage` | `sequenceNumber` UInt32, `publishTime` DateTime, `notificationData` array of ExtensionObject |
| `results`, `diagnosticInfos` | the acknowledgement results: `write_acks` writes both |

**Helpers that already exist:** `services::write_fault` (a ServiceFault for one request), `begin_raw`, `self.done(r)` (recycles the request and returns the `Ready` to send), `recycle_acks`, `Subscription::build_message(ticks, limit, w)` (encodes the NotificationMessage in place and returns `(count, more)`; `more` says whether notifications remain), `Subscription::keep` (stores a sent message for republish), `next_seq`, `has_notifications`, `CANCELLED`.

**How to proceed:**

1. Clear `self.unkept`; drop the requests of other channels at the front (recycling their acknowledgements). No request left: return `None`.
2. The front request expired (`deadline <= now`): a fault, `BadRequestCancelledByClient` if its deadline is `CANCELLED`, else `BadTimeout`.
3. A queued StatusChangeNotification (`status_msgs.pop_front()`) goes before any data: subscriptionId `m.sub_id`, an empty available array, `false`, sequence number `m.seq`, the time, then one ExtensionObject (`begin_extension_object(ids::STATUS_CHANGE_NOTIFICATION_ENCODING)` … `end_extension_object`) whose body is the status (UInt32) and an empty DiagnosticInfo (`empty_diagnostic_info`).
4. No subscription at all: a `BadNoSubscription` fault (`status::BAD_NO_SUBSCRIPTION`). Otherwise pick the pending subscription (`s.pending`) with the highest `params.priority`, the first one on a tie. None pending: return `None` and keep the request queued.

A pending subscription sends a data message when `s.publishing_enabled && s.has_notifications()`, a keep-alive otherwise. Take the time with `now_ticks()`.
5. Data message: if the retransmission queue is full, drop its oldest message (its buffer goes back to `s.pool`). Write the available numbers (the queued ones plus the new `seq`), then `false` for `moreNotifications` at a position you remember (`w.len()`). The NotificationMessage starts right after it: call that position `start`, call `build_message` with the limit `start + max_bytes`, call `end` the position after it, and patch the boolean (`w.buf[at] = more as u8`). Advance `s.seq` with `next_seq` (it skips 0) and set `s.pending = more`. Keep the bytes `start..end`: in `self.unkept = Some(Unkept { sub_id, seq, start, end })` when `keep_later`, otherwise with `s.keep(seq, w.buf, start, end, false)`.
6. Keep-alive: the queued numbers, `false`, the **current** `s.seq` (not advanced), the time, and an empty `notificationData`; set `s.pending = false`.
7. In both cases reset `keepalive_counter` and `lifetime_counter`, set `message_sent`, and write the acknowledgement results.

Run `data_changes_keep_alive_ack_and_republish` first. `delete_lifetime_and_publish_errors` covers steps 2 and 4. `--test no_alloc` fails if the steady state allocates: reuse the buffers of the pool and the acknowledgement vectors.

**Why it matters.** This is where a queued Publish request becomes a response: the one place where priority, retransmission, status changes and timeouts all meet. Every subscription message a client receives is written by this function.

**Pitfalls:**

- Advancing the sequence number for a keep-alive: a keep-alive carries the current number, not a new one.
- Forgetting to drop requests of other channels first: after a reconnection the old channel's requests are dead.
- Allocating the retransmission buffer each time: take it from the pool.

Validate: `cargo test -p fastua --test subscriptions data_changes_keep_alive_ack_and_republish`, `delete_lifetime_and_publish_errors` and `cargo test -p fastua --test no_alloc`

### Exercise 9.8

**Acknowledge and Republish** · ★☆☆ · `subscription/mod.rs`

Write `Subscription::keep(seq, buf, start, end, take)`, `Subscription::acknowledge(seq)` and `Subscription::republish(seq)`. `keep` takes a buffer from `pool` and either copies `buf[start..end]` into it or, with `take`, swaps it with `buf`; `acknowledge` returns the buffer to `pool` (`BadSequenceNumberUnknown` if the number is not kept).

**Why it matters.** A client that lost a response can ask for it again (Republish), as long as it has not acknowledged it. The server keeps the bytes of each unacknowledged message, and recycles the buffers once acknowledged, so the steady state allocates nothing.

**Before you start**, read:

- §1.2 (acknowledgements and Republish);
- the `Subscription` fields `retrans` and `pool`, and `std::mem::swap`.

**Pitfalls:**

- Allocating a new `Vec` in `keep`: take one from `pool`.
- Keeping the buffer in `retrans` after acknowledgement: return it to `pool`.

Validate: `cargo test -p fastua --test subscriptions data_changes_keep_alive_ack_and_republish` and `cargo test -p fastua --test no_alloc`

### Exercise 9.9

**Triggering links** · ★★☆ · `subscription/mod.rs`

Write `Subscription::link(trigger, target, add)` and `Subscription::fire_links(slot)`, following §1.5. `link` validates both ids (`BadMonitoredItemIdInvalid`), adding an existing link is Good, removing a missing one is an error; keep `self.links` (the total) and `linked` up to date. `fire_links` marks dirty every linked item in Sampling mode with a non-empty queue.

**Why it matters.** Triggering lets a client sample a value only when another changes (record the speed when the alarm flag rises). Items in Sampling mode collect values silently; a triggering item's report makes them report too.

**Before you start**, read:

- §1.5 (triggering);
- the `Item` field `linked` and the `Subscription` counter `links`.

**Pitfalls:**

- Counting a duplicate link twice: adding an existing link is Good but changes nothing.
- Firing links of items in Reporting or Disabled mode: only Sampling items with queued values are marked dirty.

Validate: `cargo test -p fastua --test subscriptions triggering_and_monitoring_mode`

### Exercise 9.10

**Encoding a NotificationMessage** · ★★☆ · `subscription/mod.rs`

Write `Subscription::build_message(now_ticks, limit, w) -> (u32, bool)`, following §2.6. It writes one NotificationMessage at the end of `w` and returns the number of notifications written (data changes and events together) and whether some remain queued (`self.has_notifications()`). `limit` is an absolute position in `w` (the caller passes the start of the message plus the byte budget), so the size check is `w.len() >= limit`; `params.max_notifications` is never 0 (9.1 replaced 0 by the server's cap).

**The NotificationMessage:** `sequenceNumber` UInt32 (`self.seq`), `publishTime` DateTime, `notificationData`: an array of ExtensionObjects, here at most two:

- a **DataChangeNotification** (`ids::DATA_CHANGE_NOTIFICATION_ENCODING`): an array of MonitoredItemNotification, then an empty array of DiagnosticInfo;
- an **EventNotificationList**, written by `self.write_events(w, max, limit)`, which returns how many it wrote.

**Steps:**

1. Write the sequence number (`w.u32`) and the time (a DateTime is an Int64 of ticks: `w.i64(now_ticks)`). Write the array length of `notificationData` as `w.i32(1)` and remember its position (`w.len()` before writing): patch it at the end if the message has 0 or 2 parts.
2. **Data changes**, if `self.dirty` is not empty: open the ExtensionObject (`begin_extension_object`), write a placeholder count, and walk the dirty slots in order. For each item still present (`self.items[slot]`), write its queued entries from the front (`it.queue.front()`; for an entry tagged `TAG_VAR`, its variable-length value is `it.queue.front_var()`) with `it.write_entry(w, &e, var)`, popping each one, until the item is empty, the total reaches `params.max_notifications` or `w.len()` reaches `limit`. An item emptied is no longer dirty (`it.dirty = false`). `done` is the number of slots at the front of `self.dirty` that are finished; the walk stops at the first item that still has entries when a limit is reached, and that item and the ones after it stay dirty. Remove the finished slots in one `drain(..done)`: the others stay, in order, for the next message. Patch the count, write the empty DiagnosticInfo array (an Int32 0), close the ExtensionObject.
3. **Events**, if there are some, the limits are not reached and `self.events_ready()`: `write_events` with what is left of `max_notifications`.
4. Patch the part count if needed, and return.

Hint: `it.queue.front()` returns a reference; copy the entry out (`while let Some(&e) = it.queue.front()`) before calling `write_entry` and `pop_front`. An item removed while dirty (`None` in `self.items`) is skipped but still counts as done. Patch counts with `w.patch_u32`, as the size is only known at the end; never collect entries into a vector first (§2.8).

**Why it matters.** Every data notification a client receives is encoded by this function, straight into the response buffer. It must respect two limits at once (notification count and bytes) and stop cleanly in the middle of an item's queue, so that the next message continues exactly where this one stopped.

**Pitfalls:**

- Marking an item not dirty when the limit stopped it mid-queue: it still has entries for the next message.
- Writing the part count as 2 when there are no events: it is 1 for data only, 0 when nothing was written.

Validate: `cargo test -p fastua --test subscriptions data_changes_keep_alive_ack_and_republish`, `queue_overflow_and_deadband` and `cargo test -p fastua --test events session_and_reload_events`

## Going further

- `Hot::seen` starts at 1 and `resend_initial_values` sets it back to 1. Why 1, given what an odd seqlock sequence number means (module 4)?
- A group that fell behind skips to `now + interval` instead of sampling once per missed interval. What would a burst of catch-up samples do to a queue of size 1, and to one of size 100?
- `write_next` keeps the message only after the response is sent when `keep_later` is set. What goes wrong if the response is encrypted in place before the message is kept (see `keep_sent`)?
- TransferSubscriptions moves a subscription to another session, possibly on another connection thread ([`transfer_subscriptions`](../../crates/fastua/src/services/subscription.rs#L131)). What must happen to the timers, and why does `reset_timers` exist?
