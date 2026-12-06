# Step 28 — The subscription services

Step 27's engine answers Publish requests in a test with a fake clock. This step puts it behind the wire: the eleven services of the Subscription and MonitoredItem service sets, decoded from the request and answered item by item, and the connection's thread driving the engine between requests, so that a notification leaves the server at the publishing interval whether or not the client is sending anything. A Publish request is the one OPC UA request a server answers **later**: the dispatcher of step 22 learns to defer a response, and to send a response that belongs to another request than the one being dispatched.

| | |
|---|---|
| **Specification** | [Part 4 §5.13](https://reference.opcfoundation.org/Core/Part4/v105/docs/5.13) (Subscription service set: Create, Modify, SetPublishingMode, Publish, Republish, Delete), [§5.12](https://reference.opcfoundation.org/Core/Part4/v105/docs/5.12) (MonitoredItem service set: Create, Modify, SetMonitoringMode, SetTriggering, Delete), [§7.21](https://reference.opcfoundation.org/Core/Part4/v105/docs/7.21) (MonitoringParameters), [§7.22](https://reference.opcfoundation.org/Core/Part4/v105/docs/7.22) (MonitoringFilter, DataChangeFilter), [§7.40](https://reference.opcfoundation.org/Core/Part4/v105/docs/7.40) (TimestampsToReturn), [Part 4 §7.27](https://reference.opcfoundation.org/Core/Part4/v105/docs/7.27) (NumericRange) |
| **You write** | `src/services/subscription.rs` except TransferSubscriptions, Cancel and Call (step 29); in `src/channel.rs`, `run_timers` and `recompute_deadline` on the engine (step 20 drove your part 1 code with them) and `sent_intact`; `Server::next_subscription_id` in `src/server.rs`. Step 22's `ConnState::drive` and `timers_dirty` now matter |
| **Tests** | [`tests/step28.rs`](../tests/step28.rs) · `cargo course scratch check 28` |
| **Benchmark** | [`bench/step28.rs`](../bench/step28.rs) · `cargo course scratch bench 28` |
| **Solution** | [solutions/28-subscription-services.md](../solutions/28-subscription-services.md) · reference code: fastua's [`services/subscription.rs`](../../../crates/fastua/src/services/subscription.rs) and the subscription half of [`channel.rs`](../../../crates/fastua/src/channel.rs) |
| **Prerequisite** | step 27 |
| **Main course** | [module 9](../../modules/09-subscriptions.md) §2.1 and §2.7, [module 15](../../modules/15-performance-and-operations.md) §2 (`recv_with_timers`) |

## What you build

CreateSubscription, ModifySubscription, SetPublishingMode, DeleteSubscriptions, CreateMonitoredItems, ModifyMonitoredItems, SetMonitoringMode, SetTriggering, DeleteMonitoredItems, Publish and Republish, with the MonitoringParameters and DataChangeFilter decoded from the wire, index ranges and data encodings checked per item, and TimestampsToReturn applied. The connection thread of step 20 now drives the sessions whose subscriptions it carries: it waits for data **or** the engine's next deadline, runs `tick`, answers every Publish request that has something to carry, and keeps each sent message for Republish without copying it when it can. Your part 1 subscription code is gone after this step.

## Learning goals

- **OPC UA:** the two failure levels of every service (a ServiceFault for the request, a status per item) applied to eleven services; the MonitoringParameters structure and its filter as an ExtensionObject; DataChangeFilter deadband types (none, absolute, percent); TimestampsToReturn; data encodings on monitored items; the ordering of SetTriggering (removals before additions); why Publish is answered later, possibly on behalf of another request; acknowledgements processed on arrival.
- **Rust:** a `MutexGuard` held across the whole service and dropped explicitly before calling back into the connection; closures returning `DResult` to decode a fixed set of fields with `?`; `Result<Result<T, u32>, DecodeError>` to separate "the request is malformed" from "this item is refused"; `std::mem::take` on connection state (`deferred`, `reply_to`) so it cannot leak into the next request.
- **Performance:** the latency of a notification is mostly the publishing interval, plus the timer's precision (step 20's slack and spin); what the client sees with 1 and 1 000 changes per message; why Publish requests should be queued in advance; keeping a sent message without a copy when the transport does not change the body.

## Before you start

`cargo course scratch check 27` passes. Read Part 4 §5.13.5 (Publish, in particular "the Server shall process acknowledgements" and the behaviour without subscriptions), §5.12.2 (CreateMonitoredItems: which errors are per item) and §7.22.2 (DataChangeFilter: deadband types and their checks).

## 1. OPC UA: the rules

### 1.1 Faults and item results

As in step 22, a service fails as a whole only for reasons that concern the whole request: an unknown subscription id for services that take one (Bad_SubscriptionIdInvalid), an invalid TimestampsToReturn (Bad_TimestampsToReturnInvalid), an invalid monitoring mode in SetMonitoringMode (Bad_MonitoringModeInvalid), no operation (Bad_NothingToDo), too many (Bad_TooManyOperations), too many subscriptions in the session (Bad_TooManySubscriptions). Everything else is a status per item, in request order, and the other items go ahead. A refused monitored item has id 0, sampling interval 0 and queue size 0 in its result.

### 1.2 The Subscription services

| Service | Request | Response |
|---|---|---|
| CreateSubscription | interval, lifetime, keep-alive, max notifications, publishing enabled, priority | id, revised interval, lifetime, keep-alive |
| ModifySubscription | id and the same parameters but enabled | revised interval, lifetime, keep-alive |
| SetPublishingMode | enabled, ids | a status per id |
| DeleteSubscriptions | ids | a status per id |
| Publish | acknowledgements (subscription id, sequence number) | subscription id, available sequence numbers, more notifications, NotificationMessage, a status per acknowledgement |
| Republish | subscription id, sequence number | NotificationMessage, or Bad_MessageNotAvailable |

Subscription ids are unique in the server (not only in the session): TransferSubscriptions (step 29) moves a subscription between sessions by its id. Only the session that owns a subscription sees it.

**Publish** without any subscription in the session is Bad_NoSubscription at once. Otherwise the acknowledgements are processed **on arrival** (the server can free the retransmission buffers right away), the request is queued, and answered when the engine has something (step 27's `write_next`), which may be at once if a message is already pending. A request that waits must not block the connection: the client sends other requests meanwhile, and they are answered first.

### 1.3 The MonitoredItem services

A **MonitoredItemCreateRequest** is a ReadValueId (node, attribute, index range, data encoding), a monitoring mode and **MonitoringParameters**: client handle, sampling interval, filter (an ExtensionObject: null, DataChangeFilter, EventFilter or AggregateFilter), queue size, discard oldest. TimestampsToReturn applies to the whole request: Source (0), Server (1), Both (2), Neither (3).

**Per item checks** before step 27's `create_item`: an index range that does not parse is Bad_IndexRangeInvalid; a data encoding is not supported on monitored items (Bad_DataEncodingUnsupported on Value, Bad_DataEncodingInvalid on other attributes); a filter that is not a DataChangeFilter (until steps 30 and 32 bring events and aggregates), a DataChangeFilter that does not decode, is Bad_MonitoredItemFilterInvalid; a deadband type other than 0, 1, 2, a negative or non-finite absolute deadband, or a percent outside [0, 100] is Bad_DeadbandFilterInvalid. The rest (unknown node, filter not allowed on this node...) comes from `create_item`.

**ModifyMonitoredItems** takes item ids and new MonitoringParameters; the result is the revised sampling interval and queue size. **SetMonitoringMode** takes a mode and item ids. **SetTriggering** takes a triggering item, links to add and links to remove: the removals are applied first, then the additions; an unknown triggering item fails the whole request (Bad_MonitoredItemIdInvalid), unknown links fail per link. **DeleteMonitoredItems** takes item ids.

### 1.4 Who sends the notifications

A notification is a response to a Publish request that arrived earlier, sent when the publishing timer fires. In fastua the thread of the connection the session is bound to does it (step 20, `recv_with_timers`): every subscription service that may change a deadline marks the connection's timers dirty, and services that create the first subscription or queue a Publish request ask the connection to **drive** the session. The connection then waits for data or the earliest deadline of the sessions it drives, and when the deadline passes, runs `tick` and answers what is ready (`run_timers`).

## 2. The Rust you need

### 2.1 Two levels of `Result`

```rust
fn read_parameters(r: &mut Reader) -> DResult<Result<(ItemParams, Special), u32>>
```

The outer `DResult` is "the request does not decode": the service stops and answers Bad_DecodingError. The inner `Result` is "this item's filter is refused": the service writes the status in the item's result and goes on. Mixing the two in one `Result<_, u32>` would either refuse a whole request for one bad filter or carry on decoding after a framing error.

### 2.2 A lock across a loop, and the moment to drop it

```rust
let mut st = lock(&s);
let sub = st.find(sub_id).ok_or(BAD_SUBSCRIPTION_ID_INVALID)?;
for _ in 0..n { .. create_one(sub, &c, req, &mut extra) .. }
drop(st);
ctx.conn.drive(&s);
```

One lock for the whole request, not one per item. The guard must be dropped before `drive`, and before anything that could lock the same session again (the connection's `run_timers` locks it too: a `Mutex` is not reentrant, and locking it twice from one thread deadlocks).

### 2.3 Deferred responses

```rust
pub struct ConnState { pub request_id: u32, pub deferred: bool, pub reply_to: Option<u32>, pub sessions: Vec<Arc<Session>>, pub timers_dirty: bool, pub max_response: usize }
```

`publish` sets `deferred` when it queued the request without answering, and `reply_to` when the response it wrote answers an **older** queued request (the requests of a session are answered in order). The connection reads both with `std::mem::take` after `dispatch`, so a flag set by one request cannot apply to the next.

## 3. Performance: what to expect

| Measure (`bench/step28.rs`, loopback, 1 ms intervals) | fastua, dev VM |
|---|---|
| Write by one client → notification at another, median | ~0.98 ms |
| the same, 99th percentile | ~1.1 ms |
| the same with 1 000 items on the variable, median | ~0.98 ms |
| CreateMonitoredItems of 1 000 items, per item | ~160-170 ns |

**The delay is the interval.** The benchmark's client queues a Publish, writes, and waits: the write lands just after a publishing tick (the previous notification left at that tick), so it waits almost a whole interval for the next one. What the server controls is the rest: how late the tick fires (the p99, given by step 20's precise wait and timer slack), and the cost of sampling and encoding, which 1 000 items barely move (step 27: ~25 ns per changed item, 25 µs for 1 000). A client that needs lower latency asks for a shorter interval; a server that wakes late adds to every notification.

**Queue Publish requests in advance.** A message can only leave when a request is queued: a client that sends its next Publish only after receiving a response adds a round trip to every notification. Real clients keep several requests queued (fastua accepts `max_publish_requests`, 32 by default).

**No copy for Republish.** After sending, the response buffer still holds the message unless sending changed it: with Sign or no security, the signature is appended and the body is untouched, so the whole buffer goes to the retransmission queue (`keep_sent(.., true)`) and the connection takes a recycled one. With SignAndEncrypt the body is encrypted in place: the message is copied out first (`keep_sent(.., false)`). `sent_intact` decides.

## 4. The public items

The services are `pub(super)`, called from step 22's `dispatch`; the tests use the wire. The supporting items:

```rust
// src/services/mod.rs
pub struct ConnState { pub request_id: u32, pub deferred: bool, pub reply_to: Option<u32>,
                       pub sessions: Vec<Arc<Session>>, pub timers_dirty: bool, pub max_response: usize }
impl ConnState { pub fn new(max_response: usize) -> ConnState; pub fn drive(&mut self, s: &Arc<Session>) }
// src/server.rs
pub struct Session { .., pub subs: Mutex<SessionSubs>, .. }
impl Server { pub fn next_subscription_id(&self) -> u32 }
```

## 5. Tasks

### Task 28.1 — The Subscription services ★★☆

**How to proceed:** `create_subscription`: session (activated), decode the six fields with one closure, `SubParams::revise`, check the session's count, `next_subscription_id` (an atomic counter that skips 0), `Subscription::new(id, params, enabled, mono_ns())`, push, release the lock, `drive`, answer. `modify_subscription` (`modify`, `timers_dirty`), `set_publishing_mode`, `delete_subscriptions` with a status per id (`read_ids` checks the count; `write_codes` writes the array and an empty diagnostics array).

**Pitfalls:** answering the revised parameters of the request instead of `params`; deleting a subscription without marking the timers dirty (queued Publish requests must be answered Bad_NoSubscription at the next tick).

### Task 28.2 — Publish and Republish ★★★

**How to proceed:** `publish`: Bad_NoSubscription if the session has no subscription and no status change waiting; acknowledge each (subscription, sequence number) pair into a recycled vector (`ack_buffer`); the deadline from the request header's timeout hint (0 = none); `queue` (a refused request recycles its vector and faults); then `write_next(.., keep_later = false)` at once: `Some(ready)` for another request sets `reply_to`, `None` sets `deferred`. Release the lock, `drive`. `republish`: the kept message, or Bad_MessageNotAvailable.

**Pitfalls:** processing acknowledgements after queuing (a message acknowledged by this very request would be listed as available in its response); forgetting `drive` (nobody answers the request at the next tick).

### Task 28.3 — CreateMonitoredItems ★★★

**How to proceed:** `timestamps(ttr)`; the item count (`r.length(36)`: the smallest encoded item, to refuse a huge count before allocating); an `ItemCtx` with the limits, the address space, the timestamps and `now`; the subscription under the lock; for each item, `CreateItem::decode` (ReadValueId, mode, `read_parameters`), then `create_one`: `item_range`, `check_encoding`, `create_item`; write status, id, sampling, queue, and a null filter result. `read_parameters` and `read_data_change_filter` per §1.3.

**Pitfalls:** `parse_range` returning more dimensions than the value has: fastua keeps the item and lets sampling report Bad_IndexRangeNoData rather than refusing it; a percent deadband of exactly 0 or 100 (both valid).

### Task 28.4 — Modify, SetMonitoringMode, SetTriggering, Delete ★★☆

**How to proceed:** `modify_monitored_items` with `modify_one` (until steps 30 and 32, any filter other than a DataChangeFilter is Bad_FilterNotAllowed on a data item); `set_monitoring_mode` (the mode is checked for the whole request); `set_triggering` (both lists empty: Bad_NothingToDo; their sum over the operation limit: Bad_TooManyOperations; unknown trigger: fault; removals, then additions, two result arrays); `delete_monitored_items`.

**Pitfalls:** writing the additions' results before the removals' are computed and then applying them in the wrong order (a link removed and re-added in one request must end up present).

### Task 28.5 — The connection drives the engine ★★★

**How to proceed:** step 22's `ConnState::drive` adds the session once and sets `timers_dirty`; the services of this step call it. In `channel.rs`: `recompute_deadline` takes the minimum of `next_deadline()` over the driven sessions; `run_timers(now)` takes the session list out of `self.conn` (to borrow `self` freely), and for each session still bound to this channel: lock, `tick`, then loop `write_next(.., keep_later = true)` into `tx` after its header room, `sent_intact` → `keep_sent(.., false)` before sending or `keep_sent(.., true)` after, `send_response`. Sessions that are idle, closed or moved are dropped from the list. `handle_request` reads `deferred` and `reply_to` after `dispatch`.

**Pitfalls:** answering only one request per tick (a session may have several messages ready: `more` notifications, several subscriptions); keeping the message after an in-place encryption (the kept bytes would be ciphertext).

### Validate

```sh
cargo course scratch check 28
```

### Measure

`cargo course scratch bench 28`. Then change the benchmark's client to wait a random 0 to 1 ms before each write: what does the median become, and why? Then set `busy_poll` in the server's configuration (step 20) and compare the p99.

### When you are done

A client sends Publish requests on a channel, then reconnects on a new channel and activates its session there (step 26). Its old requests are still queued in the session. What does `write_next` do with them, and why can they not be answered on the old channel? (Answer in the solution.)

## 6. Next

Step 29: subscriptions that outlive a session or a channel: TransferSubscriptions, closing a session without deleting its subscriptions, Cancel, the Server methods GetMonitoredItems and ResendData, and the subscription diagnostics.
