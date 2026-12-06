# Step 27 — The subscription engine

Your part 1 subscriptions (step 10) sample every item on every publishing cycle, build a `Variant` for each value, and allocate a message each time. That is fine for ten items. A plant sends tens of thousands of values to each client, most of which do not change between two cycles, and the server must find the few that did in microseconds, without allocating and without a thread of its own. This step writes fastua's subscription engine: items grouped by sampling interval, a pass over 10 000 unchanged values that reads about 160 change counters instead of 10 000 values, queues that live inside the item, deadbands and triggers compared on raw bits, and NotificationMessages encoded straight into the response buffer. The engine runs in process here; step 28 puts the services in front of it.

| | |
|---|---|
| **Specification** | [Part 4 §5.13.1](https://reference.opcfoundation.org/Core/Part4/v105/docs/5.13.1) (subscription model, the publishing timer state table), [§5.13.2](https://reference.opcfoundation.org/Core/Part4/v105/docs/5.13.2) (revision rules), [§5.12.1](https://reference.opcfoundation.org/Core/Part4/v105/docs/5.12.1) (monitored item model: sampling interval, monitoring mode, queue parameters, triggering), [Part 4 §7.22.2](https://reference.opcfoundation.org/Core/Part4/v105/docs/7.22.2) (DataChangeFilter), [Part 8 §6.2](https://reference.opcfoundation.org/Core/Part8/v105/docs/6.2) (AnalogItem EURange, percent deadband), [Part 4 §7.25](https://reference.opcfoundation.org/Core/Part4/v105/docs/7.25) (NotificationMessage), [Part 4 §7.39.1](https://reference.opcfoundation.org/Core/Part4/v105/docs/7.39.1) (the Overflow bit of a StatusCode) |
| **You write** | `src/subscription/item.rs`, `src/subscription/group.rs`, `src/subscription/publish.rs` and `src/subscription/mod.rs` for data items. Event items (`create_event_item`, `poll_events`, `write_events`) come at step 30 and aggregate items (`Source::Aggregate`, `create_aggregate_item`) at step 32; `track` and `write_diagnostics` at step 29 |
| **Tests** | [`tests/step27.rs`](../tests/step27.rs) · `cargo course scratch check 27` |
| **Benchmark** | [`bench/step27.rs`](../bench/step27.rs) · `cargo course scratch bench 27` |
| **Solution** | [solutions/27-subscription-engine.md](../solutions/27-subscription-engine.md) · reference code: fastua's [`subscription/`](../../../crates/fastua/src/subscription/mod.rs) |
| **Prerequisite** | step 26 |
| **Main course** | [module 9](../../modules/09-subscriptions.md), exercises 9.1 to 9.10 |

## What you build

A `Subscription` with its publishing timer, keep-alive and lifetime counters, its monitored items grouped by sampling interval, and its retransmission queue; the `Item` with its source, filter and sample queue; and `SessionSubs`, the subscriptions and queued Publish requests of one session, which answers a Publish request with a NotificationMessage, a keep-alive, a StatusChangeNotification or a fault. Everything is driven from outside by three calls, with the time as an argument: `tick(now)` runs the timers that are due, `write_next(now, ..)` answers a request if anything is ready, `next_deadline()` says when to call again. That is what makes the engine testable without a network and without sleeping: the tests of this step use a fake clock.

## Learning goals

- **OPC UA:** the publishing cycle (§5.13.1.2): when a message, a keep-alive or nothing is sent, and how the lifetime ends a subscription nobody publishes for; the revision rules of the parameters; sampling interval versus publishing interval; monitoring modes and triggering links; DataChangeFilter triggers, absolute and percent deadbands; queue overflow with DiscardOldest and the Overflow bit; sequence numbers, the retransmission queue, acknowledgements and Republish; priorities between subscriptions.
- **Rust:** slot vectors with a free list instead of `HashMap<u32, Item>` for the hot data; splitting a struct into hot and cold parts (`Box<Cold>`); an inline queue that allocates only when it holds two entries; indexing instead of iterating when the loop body needs `&mut self`; `std::mem::take` and `std::mem::swap` to move buffers without copying; `#[inline(always)]`, `#[inline(never)]` and `#[cold]` to keep the hot path small; `Acquire`/`Relaxed` loads on a change stamp.
- **Performance:** what a sampling pass costs when nothing changed (one atomic load per 64 cells), when 1 % changed, when everything changed; why encoding a numeric sample from its bits beats building a `Variant`; zero allocation in the steady state; keeping a sent message for Republish without copying it.

## Before you start

`cargo course scratch check 26` passes. Read Part 4 §5.13.1.1 and the state table of §5.13.1.2 (only the rows with "Publish request queued" and "publishing timer expires" matter here), §5.12.1.5 (queue parameters) and §7.22.2. Then read your step 10 code again: this step keeps its wire format and replaces everything behind it.

## 1. OPC UA: the rules

### 1.1 Revised parameters

The server revises what the client asks for (§5.13.2.2):

| Parameter | Revision |
|---|---|
| publishing interval | below the minimum, NaN or negative: the minimum; above the maximum: the maximum |
| keep-alive count | clamped to [1, max]; 0 becomes 1 |
| lifetime count | at least three keep-alive counts, at most the server's maximum (unless three keep-alives are more) |
| max notifications per publish | 0 = no limit, which is the server's limit; above it: the limit |
| sampling interval of an item | negative or NaN: the publishing interval; 0 or below the minimum: the minimum; above the maximum: the maximum |
| queue size | 0 becomes 1; at most the server's maximum |

The limits are the server's `Limits` (step 19).

### 1.2 The publishing cycle

Each subscription has a publishing timer. When it expires:

- if no Publish request is queued, the **lifetime counter** grows; at the lifetime count, the subscription is deleted and a StatusChangeNotification with Bad_Timeout waits for the session's next Publish request;
- if the subscription has notifications to send and publishing is enabled, or **if it has never sent anything**, a message is due;
- otherwise the **keep-alive counter** grows; at the keep-alive count, a keep-alive is due.

A due message waits for a Publish request ("pending"). Queuing a Publish request resets every lifetime counter of the session; sending a message (data or keep-alive) resets both counters of its subscription. The first message of a subscription goes out after one interval, empty if need be: it tells the client the subscription works.

### 1.3 Monitored items

An item samples one attribute of one node at its **sampling interval**, which is independent of the publishing interval: an item sampled every 10 ms in a subscription that publishes every 100 ms queues up to ten samples per message. The first sample is taken when the item is created (the **initial value**), and is reported in the first message even if nothing changes.

**Monitoring mode:** Disabled (neither sampled nor reported; the queue is emptied), Sampling (sampled and queued, not reported), Reporting. Going from Disabled to Sampling or Reporting takes a new initial value.

**Triggering:** a Reporting item can be linked to other items. When it reports, each linked item in Sampling mode reports what its queue holds (§5.12.1.6).

**Is it a change?** The DataChangeFilter decides (§7.22.2). Trigger Status: only a status change counts. StatusValue (the default): status or value. StatusValueTimestamp: also a new source timestamp. A **deadband** applies to the value part: absolute (|new − last reported| > deadband) or percent of the EURange span of an AnalogItem (Part 8). A deadband needs a numeric value; a percent deadband needs an EURange. The filter is refused per item: Bad_FilterNotAllowed (not the Value attribute, not numeric, no EURange, an index range), Bad_DeadbandFilterInvalid (negative, NaN), Bad_MonitoredItemFilterInvalid (unknown trigger).

**Queue overflow** (§5.12.1.5): a full queue discards its oldest sample (DiscardOldest) or the newest one (DiscardNewest) to make room. When the queue size is more than 1, the sample next to the gap gets the **Overflow** bits (InfoType DataValue + Overflow, `0x0480` in the low bits of the StatusCode): with DiscardOldest the new oldest sample, with DiscardNewest the sample that replaced the newest. A queue of one simply keeps the last value.

### 1.4 Messages, sequence numbers, Republish

A NotificationMessage carries a **sequence number**, a publish time and notification data (a DataChangeNotification: client handle and DataValue per sample). Sequence numbers start at 1, grow by one per data message and skip 0 when they wrap. A keep-alive carries the sequence number the *next* data message will have, without using it. With `maxNotificationsPerPublish` reached, or the response size limit, the rest of the queued samples go in the next message, which is due at once (`moreNotifications` = true).

The server keeps each data message in a **retransmission queue** until the client acknowledges it in a later Publish request; Republish returns a kept message. Every Publish response lists the sequence numbers still available. When the queue is full, the oldest message is dropped. Acknowledging an unknown number is Bad_SequenceNumberUnknown, an unknown subscription Bad_SubscriptionIdInvalid.

### 1.5 Publish requests

A session queues Publish requests (at most `max_publish_requests`: Bad_TooManyPublishRequests). The front request is answered with, in this order: a fault if it timed out (Bad_Timeout, from its timeout hint) or was cancelled (Bad_RequestCancelledByClient, step 29), a pending StatusChangeNotification, Bad_NoSubscription if the session has no subscription, or the message of the pending subscription with the **highest priority**. Requests that arrived on a channel the session has since left are dropped.

## 2. The Rust you need

### 2.1 Slots instead of a map

```rust
items: Vec<Option<Item>>,        // a slot per item, None when deleted
free: Vec<u32>,                  // deleted slots, reused first
by_id: FxHashMap<u32, u32>,      // item id -> slot: for the services only
dirty: Vec<u32>,                 // slots with queued samples to report, in order
```

The sampling pass and the encoding work on slot numbers (`u32`, indexes into a `Vec`), never on the hash map: a map lookup per sample would cost more than the sample. The map serves the services (Modify, Delete), which address items by id.

### 2.2 Hot and cold

```rust
pub struct Item { .., pub(super) cold: Box<Cold>, .. }      // node, attribute, links, last Variant, range
pub(super) struct Hot { cell: Option<Arc<ValueCell>>, seen: u32, slot: u32 }   // 16 bytes
```

What the sampling pass reads for an unchanged item is a `Hot` (16 bytes, four per cache line) and the cell's version. The `Item` (about 200 bytes) is touched only when the value moved, and what is needed only by the services sits behind one more pointer. Data layout is a performance decision.

### 2.3 Borrowing inside a loop

```rust
for b in 0..self.groups[g].blocks.len() {
    let blk = &mut self.groups[g].blocks[b];
    ..
    self.sample_slot(slot, Some(space));      // needs &mut self
}
```

An iterator over `self.groups[g].blocks` would borrow `self` for the whole loop, and `sample_slot(&mut self)` could not be called inside it. Indexing re-borrows on every turn. The same trick with `std::mem::take`: `fire_links` takes the link list out of the item, walks it while changing other items, and puts it back.

### 2.4 Inlining hints

`Item::sample` is `#[inline]` and handles numeric cells; everything else goes to `sample_other`, `#[inline(never)]`, so the hot function stays small enough to be inlined into the loop. `fire_links`, `rebind`, `poll_events` are `#[cold]`: the compiler moves them out of the way. `push` (queue of one: overwrite in place) is `#[inline(always)]`, `push_slow` (overflow rules) is not.

## 3. Performance: what to expect

| Measure (`bench/step27.rs`, 10 000 Double items, 1 ms sampling) | fastua, dev VM |
|---|---|
| CreateMonitoredItems, per item | ~70-90 ns |
| sampling pass, nothing changed, all 10 000 items | ~200 ns |
| publishing cycle, 1 % changed, per item | ~1.1 ns |
| publishing cycle, everything changed, per item | ~25-35 ns |

**Unchanged values cost almost nothing.** Each value cell belongs to a **change stamp** shared by up to 64 cells (step 15): every write to any of them stores a new stamp value. A group sorts its items by stamp into blocks; a pass loads each block's stamp and skips the block when it has not moved. 10 000 items in blocks of 64 is about 160 loads, a few hundred nanoseconds for the whole pass. Without stamps, the pass would read each cell's version: ~1 ns per item, 10 µs per pass, every millisecond, per client.

**Changed values: no `Variant`.** A numeric cell's seqlock gives 64 bits, a status and two timestamps (`raw`); the item compares the bits (or the values as `f64` with a deadband), queues a 32-byte `Copy` entry, and the message encodes it from the bits with step 15's `encode_raw`. A `Variant` would cost an allocation for strings and a match per step. Strings and arrays take the slower `offer` path.

**No allocation in the steady state.** A queue of one lives inside the item; larger queues grow once; `dirty`, the acknowledgement vectors (`ack_pool`) and the retransmission buffers (`pool`) are reused. The message is encoded straight into the response buffer; to keep it for Republish, the connection gives the whole buffer to the subscription after sending it (`keep_sent` with `take`) and takes a recycled one: no copy either (step 28 wires this).

## 4. The public items

The tests use:

```rust
// src/subscription/mod.rs
pub const MODE_DISABLED: u32 = 0; pub const MODE_SAMPLING: u32 = 1; pub const MODE_REPORTING: u32 = 2;
pub const TRIGGER_STATUS: u32 = 0; pub const TRIGGER_STATUS_VALUE: u32 = 1; pub const TRIGGER_STATUS_VALUE_TIMESTAMP: u32 = 2;
pub fn mono_ns() -> u64;                                   // step 20
pub struct SubParams { pub interval_ms: f64, pub lifetime: u32, pub keepalive: u32, pub max_notifications: u32, pub priority: u8 }
impl SubParams { pub fn revise(l: &Limits, interval_ms: f64, lifetime: u32, keepalive: u32, max_notifications: u32, priority: u8) -> SubParams }
pub struct Subscription { pub id: u32, pub params: SubParams, pub publishing_enabled: bool, .. }
impl Subscription {
    pub fn new(id: u32, params: SubParams, enabled: bool, now: u64) -> Subscription;
    pub fn modify(&mut self, params: SubParams, now: u64);
    pub fn create_item(&mut self, l: &Limits, space: &AddressSpace, item: NewItem, p: &ItemParams, now: u64) -> Result<(u32, f64, u32), u32>;
    pub fn modify_item(&mut self, l: &Limits, space: &AddressSpace, id: u32, ts: (bool, bool), p: &ItemParams, now: u64) -> Result<(f64, u32), u32>;
    pub fn delete_item(&mut self, id: u32) -> Result<(), u32>;
    pub fn set_mode(&mut self, id: u32, mode: u32, space: &AddressSpace) -> Result<(), u32>;
    pub fn link(&mut self, trigger: u32, target: u32, add: bool) -> Result<(), u32>;
    pub fn item(&self, id: u32) -> Option<&Item>; pub fn item_count(&self) -> usize; pub fn has_item(&self, id: u32) -> bool;
    pub fn sample_due(&mut self, now: u64, space: &AddressSpace); pub fn next_deadline(&self) -> u64;
    pub fn acknowledge(&mut self, seq: u32) -> u32; pub fn republish(&self, seq: u32) -> Option<&[u8]>;
    pub fn available(&self) -> impl Iterator<Item = u32> + '_; pub fn sequence(&self) -> u32;
    pub fn lifetime_ms(&self) -> f64; pub fn resend_initial_values(&mut self); pub fn reset_timers(&mut self, now: u64);
}
// src/subscription/item.rs (re-exported)
pub struct Filter { pub trigger: u32, pub deadband: f64 }                      // Default: StatusValue, 0
pub struct ItemParams { pub client_handle: u32, pub sampling_ms: f64, pub filter: Filter, pub percent_deadband: bool,
                        pub filter_present: bool, pub queue_size: u32, pub discard_oldest: bool }
pub struct NewItem { pub node: NodeId, pub attribute: u32, pub range: Option<(usize, usize)>, pub mode: u32,
                     pub ts: (bool, bool), pub can_write: bool }
pub struct Item { pub id: u32, pub client_handle: u32, pub mode: u32, pub sampling_ms: f64, pub queue_size: usize, .. }
// src/subscription/publish.rs (re-exported)
pub struct PublishRequest { pub request_id: u32, pub channel_id: u32, pub handle: u32, pub deadline: u64, pub acks: Vec<u32> }
pub struct Ready { pub request_id: u32, pub handle: u32 }
#[derive(Default)] pub struct SessionSubs { pub subs: Vec<Subscription>, .. }
impl SessionSubs {
    pub fn queue(&mut self, l: &Limits, req: PublishRequest) -> Result<(), (u32, PublishRequest)>;
    pub fn tick(&mut self, now: u64, space: &AddressSpace);
    pub fn write_next(&mut self, l: &Limits, now: u64, channel_id: u32, max_bytes: usize, w: &mut Writer, keep_later: bool) -> Option<Ready>;
    pub fn keep_sent(&mut self, buf: &mut Vec<u8>, take: bool) -> bool;
    pub fn next_deadline(&self) -> u64; pub fn acknowledge(&mut self, sub_id: u32, seq: u32) -> u32;
    pub fn cancel(&mut self, handle: u32) -> u32; pub fn status_change(&mut self, sub_id: u32, seq: u32, code: u32);
    pub fn find(&mut self, id: u32) -> Option<&mut Subscription>; pub fn remove(&mut self, id: u32) -> Option<Subscription>;
    pub fn queued_requests(&self) -> usize; pub fn request_position(&self, request_id: u32, channel_id: u32) -> Option<usize>;
    pub fn is_idle(&self) -> bool; pub fn has_status_changes(&self) -> bool;
    pub fn ack_buffer(&mut self) -> Vec<u32>; pub fn recycle_acks(&mut self, v: Vec<u32>);
}
```

`write_next` writes the whole response body from the type id on (`services::begin_raw` for a PublishResponse, `services::write_fault` for a fault): the tests decode it with the test client's `parse_publish`. `deadline` is a `mono_ns` time, `u64::MAX` for none. Until step 28 your part 1 Publish service keeps working; you may already call this engine from it, but nothing requires it yet.

## 5. Tasks

### Task 27.1 — Parameters and the item model ★☆☆

**How to proceed:** `SubParams::revise` per §1.1. In `item.rs`: `Source` (`Cell`, `Time`, `Status`, `Diag`, `Fixed`, `Gone`), `Entry` (bits, source and server timestamps, status, tag: `TAG_BITS`, `TAG_VAR`, `TAG_NONE`), `Filter`, `ItemParams`, `NewItem`, `Cold` and `Item`. `resolve(space, node, attribute, can_write)` finds what an item samples: the Value attribute of a variable gives its value source (a cell gives its kind and inline size), any other attribute a `Fixed` value read once (`services::attribute_value`); an unknown node is Bad_NodeIdUnknown, Value on a non-variable Bad_AttributeIdInvalid, an unreadable variable Bad_NotReadable.

**Pitfalls:** a `Fixed` value of the Value attribute (a constant variable) has a source timestamp, other attributes do not (`NO_SOURCE_TS`).

### Task 27.2 — The sample queue ★★☆

**How to proceed:** `Queue` with an inline entry (`one`, `has_one`), an optional boxed `VecDeque<Entry>` and an optional boxed `VecDeque<Variant>` for the payloads of `TAG_VAR` entries, in queue order. Invariant: `one` is used only while `many` is empty; pushing a second entry moves `one` into `many`. `push_back`, `pop_front`, `pop_back` (both also pop the payload of a `TAG_VAR` entry), `front`, `front_var`, `front_mut`, `len`, `is_empty`, `clear`. Then `Item::push` (queue of one, numeric value: overwrite in place) and `push_slow` with the overflow rules of §1.3.

**Pitfalls:** the payload queue out of step with the entries (pop it whenever you pop a `TAG_VAR` entry, from the same end); setting the Overflow bit on a queue of one.

### Task 27.3 — Sampling and change detection ★★★

**How to proceed:** `Item::sample`: a numeric cell (`size != 0`) is read with `raw()`; unchanged sequence number: return; otherwise `changed_bits` decides (§1.3, deadband on `bits_as_f64`), and the entry is pushed with `TAG_BITS`. Everything else goes to `sample_other`: a cell read as a `Variant` (strings, arrays), the current time, the server status, a diagnostics counter, a fixed value (once), `Gone` (one Bad_NodeIdUnknown entry). These call `offer`, which applies the index range (`services::apply_range`), compares with the last reported `Variant` (`cold.last_var`) and queues a `TAG_VAR` entry. `write_entry` encodes `clientHandle | DataValue`: `value::encode_raw` for `TAG_BITS`, the DataValue mask by hand for the others.

**Pitfalls:** the first sample must always be queued (`sampled` is false); a status change is always a change, whatever the trigger; with trigger Status, a value change alone is not.

### Task 27.4 — Items in a subscription ★★★

**How to proceed:** `Subscription::new` and `modify` (timers from `now`). `create_item`: check the mode, the item count, `resolve`, refuse a deadband with an index range, `check_filter` (§1.3; convert a percent deadband with the node's `eu_range` and `percent_to_absolute`), `revise_item`, a new id, `group_for(sampling, now)`, `insert_item` (free slot or new one, `by_id`, a `Hot` in the group), then sample the initial value unless Disabled. `modify_item` (move the `Hot` to another group if the interval changed; shrink the queue with the discard policy), `delete_item` (also from `dirty` and from every link list), `set_mode` (§1.3), `link`, `item`, `item_count`, `has_item`.

**Pitfalls:** an item id must never be reused while the subscription lives (keep a counter; skip 0 when it wraps); forgetting `stale = true` on a group whose items changed.

### Task 27.5 — Sampling groups and the pass ★★★

**How to proceed:** `Group` (interval, next deadline, `Hot` items, blocks, `always`, `stale`) and `Group::reindex`: sort the items by the address of their cell's stamp (items without a cell last), cut runs of equal stamps into `Block`s with `seen = u64::MAX`, set `always`. `group_for` reuses a group with the same interval (or an empty one) and aligns a new group's first deadline on the publishing timer. `sample_due(now, space)`: rebind after a reload (`space.generation` differs: re-resolve each item's source, `Gone` if the node is gone, recompute percent deadbands); for each due group, advance its deadline (no catch-up burst), reindex if stale, skip blocks whose stamp did not move, sample items whose cell version moved, then the `always` items. `sample_slot` adds a Reporting item that queued something to `dirty` (once) and fires its links.

**Pitfalls:** loading the stamp with `Relaxed` (the version loads after it are `Relaxed` and need the `Acquire` before them); updating `seen` of a block before checking it.

### Task 27.6 — The publishing timer and the message ★★★

**How to proceed:** `publish_timer(now, has_requests)` per §1.2, returning false when the lifetime ends. `build_message(ticks, limit, w)`: sequence number, publish time, a one-element array holding a DataChangeNotification (extension object), whose `MonitoredItemNotification` array is written by walking `dirty` and popping each item's queue until `max_notifications` or `limit` is reached; patch the count; return (notifications written, more left). `write_notification_message` (make room in the retransmission queue, available sequence numbers including the new one, `moreNotifications` patched after the message, `next_seq`), `write_keep_alive`, `keep`, `acknowledge`, `republish`, `available`, `sequence`, `next_deadline`, `resend_initial_values`, `reset_timers`, `lifetime_ms`.

**Pitfalls:** clearing an item's `dirty` flag when its queue was cut short by the limit (it still has samples); a keep-alive that advances the sequence number.

### Task 27.7 — SessionSubs ★★☆

**How to proceed:** `queue` (limit; reset the lifetime counters), `tick` (for each subscription `sample_due` then `publish_timer`; an expired one is removed and leaves a `StatusMsg` with Bad_Timeout), `write_next` in the order of §1.5 (requests of other channels dropped first; a cancelled request has deadline `CANCELLED` = 0), `keep_sent`, `cancel` (move the request to the front with deadline 0), `status_change`, `next_deadline` (0 when a request can be answered now), and the small accessors. A data message is kept at once (`keep`) unless `keep_later`, in which case `unkept` remembers where it is in the response until `keep_sent`.

**Pitfalls:** answering a request with a subscription whose message is not pending (only `pending` ones); forgetting to recycle the acknowledgement vector of a request that is answered or dropped.

### Validate

```sh
cargo course scratch check 27
```

### Measure

`cargo course scratch bench 27`. Then make `Group::reindex` put every item in its own block (as if each cell had its own stamp) and measure the unchanged pass again: what does a stamp per 64 cells save per pass, and per second at 1 ms sampling?

### When you are done

`Subscription::group_for` phase-aligns a new sampling group with the publishing timer. With a 100 ms publishing interval and a 100 ms sampling interval, what is the worst delay between a write and its notification with this alignment, and without it (a group whose first deadline is `now + interval` at creation)? (Answer in the solution.)

## 6. Next

Step 28: the subscription services over the network, CreateSubscription to Republish, with filters decoded from the wire and the connection thread driving this engine between requests.
