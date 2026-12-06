# Step 29 — Subscriptions across sessions and channels

A subscription belongs to a session, and a session to a channel, but none of them is meant to last as long as the client needs the data. Networks drop connections, clients restart, an operator station hands its subscriptions to a backup. OPC UA lets a subscription outlive all three: the session moves to a new channel with its subscriptions (step 26 moved the session, this step moves what it drives), a closed session can leave its subscriptions behind, and another session of the same user can take them over without missing a sequence number. This step also brings the last pieces of the Subscription service set's neighbourhood: Cancel, the Server object's methods GetMonitoredItems and ResendData, and the subscription counters of the server diagnostics. With it, part 4 is complete.

| | |
|---|---|
| **Specification** | [Part 4 §5.13.7](https://reference.opcfoundation.org/Core/Part4/v105/docs/5.13.7) (TransferSubscriptions), [§5.6.4](https://reference.opcfoundation.org/Core/Part4/v105/docs/5.6.4) (CloseSession and `deleteSubscriptions`), [§5.6.5](https://reference.opcfoundation.org/Core/Part4/v105/docs/5.6.5) (Cancel), [§5.11.2](https://reference.opcfoundation.org/Core/Part4/v105/docs/5.11.2) (Call), [Part 5 §9.1](https://reference.opcfoundation.org/Core/Part5/v105/docs/9.1) (GetMonitoredItems), [§9.2](https://reference.opcfoundation.org/Core/Part5/v105/docs/9.2) (ResendData), [Part 5 §12.15](https://reference.opcfoundation.org/Core/Part5/v105/docs/12.15) (SubscriptionDiagnosticsDataType), [Part 4 §6.7](https://reference.opcfoundation.org/Core/Part4/v105/docs/6.7) (re-establishing connections) |
| **You write** | in `src/services/subscription.rs`, `transfer_subscriptions`, `cancel` and `call` (without the condition methods of step 33); in `src/services/session.rs`, the subscriptions of `bind` and `close_session`; in `src/server.rs`, `Orphan`, `orphan`, `adopt`, `sessions` and the orphan expiry; `Subscription::track` and `write_diagnostics`, and the subscription counters and array of `src/diagnostics.rs` |
| **Tests** | [`tests/step29.rs`](../tests/step29.rs) · `cargo course scratch check 29` |
| **Benchmark** | [`bench/step29.rs`](../bench/step29.rs) · `cargo course scratch bench 29` |
| **Solution** | [solutions/29-subscriptions-across-sessions.md](../solutions/29-subscriptions-across-sessions.md) · reference code: fastua's [`services/subscription.rs`](../../../crates/fastua/src/services/subscription.rs), [`services/session.rs`](../../../crates/fastua/src/services/session.rs), [`server.rs`](../../../crates/fastua/src/server.rs) |
| **Prerequisite** | step 28 |
| **Main course** | [module 9](../../modules/09-subscriptions.md), [module 10](../../modules/10-events-and-methods.md) §1.4 (Call), [module 5](../../modules/05-sessions.md) |

## What you build

TransferSubscriptions, which takes subscriptions from another live session or from the server's **orphans** (subscriptions of closed sessions) when the user is the same, tells the old session with a StatusChangeNotification, and optionally resends the initial values. CloseSession with `deleteSubscriptions = false` keeps the subscriptions as orphans until their lifetime ends. ActivateSession on a new channel hands the session's subscriptions to the new connection's thread. Cancel answers queued Publish requests with Bad_RequestCancelledByClient. Call runs GetMonitoredItems and ResendData on the Server object. The server counts current and cumulated subscriptions and lists every live subscription in `SubscriptionDiagnosticsArray`.

## Learning goals

- **OPC UA:** the three ways a subscription survives (session moved, session closed, subscription transferred) and what the client does in each; why a transfer is limited to the same user; `GoodSubscriptionTransferred`; `sendInitialValues`; the available sequence numbers a transfer returns and what the client does with them (Republish); Cancel and request handles; method calls on the Server object with typed input arguments and per-argument results; the subscription diagnostics.
- **Rust:** moving a value between two `Mutex`es without holding both (take it out of one, release, put it into the other); `Arc::ptr_eq` to tell two handles of the same session apart from two sessions; `Option<Result<T, ()>>` for "not found / found but refused / found"; slice patterns (`[]`, `[Variant::UInt32(id)]`, `[_]`, `_`) to validate a method's arguments in one `match`; `Drop` to keep a counter right whatever path a subscription leaves by.
- **Performance:** a transfer moves a whole subscription (items, queues, retransmission buffers) with no copy: `Subscription` is moved, not cloned; locks are taken one at a time; diagnostics counters are atomics, the array is encoded only when read.

## Before you start

`cargo course scratch check 28` passes. Read Part 4 §5.13.7 (TransferSubscriptions: who may, what the old session receives) and §6.7 (the client's view of a reconnection: when it reactivates its session, when it creates a new one and transfers).

## 1. OPC UA: the rules

### 1.1 Three ways to survive

| What the client lost | What it does | What the server does |
|---|---|---|
| the TCP connection (channel) | opens a new channel, ActivateSession with its session's token | the session moves (step 26); its subscriptions are now driven by the new connection; Publish requests queued on the old channel are dropped |
| the session (timed out, or the client wants a new one) | creates a new session, TransferSubscriptions | the subscriptions move to the new session |
| nothing, but another application should take over | the other application's session calls TransferSubscriptions | the same; the old session receives a StatusChangeNotification Good_SubscriptionTransferred |

**TransferSubscriptions** (§5.13.7) takes a list of subscription ids and `sendInitialValues`. For each id: a subscription of the calling session is already "transferred" (Good); a subscription of another live session, or an orphan, of the **same user identity** moves to the caller (Good, with its available sequence numbers); one of another user is Bad_UserAccessDenied; an unknown id is Bad_SubscriptionIdInvalid. A moved subscription keeps its id, its items, its queues, its sequence numbers and its retransmission queue: the client asks Republish for what it missed. With `sendInitialValues`, every item reports its current value again in the next message. The old live session gets a StatusChangeNotification with Good_SubscriptionTransferred on its next Publish request.

**CloseSession** with `deleteSubscriptions = false` keeps the session's subscriptions for a transfer, until their lifetime (publishing interval × lifetime count) expires. fastua keeps them as **orphans** in the server, with the identity of the closed session.

### 1.2 Cancel

`Cancel(requestHandle)` (§5.6.5) cancels the outstanding requests the session sent with that handle; the response gives how many. In fastua only Publish requests wait, so Cancel finds them in the session's queue; each one is answered with a ServiceFault Bad_RequestCancelledByClient, carrying its own request handle.

### 1.3 The Server methods

Call (§5.11.2) takes (object, method, input arguments) triples and returns, per call, a status, a status per input argument, and the output arguments. The method must be a component of the object (Bad_MethodInvalid), the object must exist (Bad_NodeIdUnknown). The Server object (`i=2253`) has:

| Method | Input | Output |
|---|---|---|
| GetMonitoredItems (`i=11492`) | SubscriptionId (UInt32) | server handles (UInt32 array), client handles (UInt32 array) |
| ResendData (`i=12873`) | SubscriptionId (UInt32) | none: the next message holds the current value of every data item |

Argument errors: none given is Bad_ArgumentsMissing, more than one Bad_TooManyArguments, a wrong type Bad_InvalidArgument with Bad_TypeMismatch as that argument's result. The subscription must be the calling session's (Bad_SubscriptionIdInvalid otherwise).

### 1.4 Diagnostics

`ServerDiagnosticsSummary` (step 19) has CurrentSubscriptionCount (`i=2285`) and CumulatedSubscriptionCount (`i=2286`); `SubscriptionDiagnosticsArray` (`i=2290`) holds a SubscriptionDiagnosticsDataType per live subscription: session id, subscription id, priority, publishing interval, max keep-alive and lifetime counts, max notifications, publishing enabled, 14 request counters (fastua does not keep them: 0), the current keep-alive and lifetime counters, the unacknowledged message count, the discarded message count, the monitored item count, the disabled monitored item count, the monitoring queue overflow count, the next sequence number, the event queue overflow count.

## 2. The Rust you need

### 2.1 One lock at a time

```rust
let mut os = lock(&other);                  // the other session's subscriptions
let sub = os.remove(id).unwrap();           // moved out: no clone
os.status_change(id, sub.sequence(), GOOD_SUBSCRIPTION_TRANSFERRED);
// `os` dropped at the end of the function, then:
lock(&s).subs.push(sub);                    // into the caller's session
```

Holding two sessions' locks at once invites a deadlock: two clients transferring from each other at the same time would each hold one lock and wait for the other. Taking the subscription out, releasing, then locking the destination is safe; the subscription is in nobody's session for a moment, which no other thread can observe because only this thread holds it.

### 2.2 Three outcomes

```rust
fn take_from_other_session(..) -> Option<Result<Subscription, ()>>
```

`None`: no session has it (try the orphans). `Some(Err(()))`: it exists but belongs to another user. `Some(Ok(sub))`: moved. `.or_else(|| ctx.server.adopt(id, &identity))` chains the two places to look with the same shape.

### 2.3 Slice patterns

```rust
match args {
    [] => Err((BAD_ARGUMENTS_MISSING, Vec::new())),
    [Variant::UInt32(id)] => Ok(*id),
    [_] => Err((BAD_INVALID_ARGUMENT, vec![status::BAD_TYPE_MISMATCH])),
    _ => Err((BAD_TOO_MANY_ARGUMENTS, Vec::new())),
}
```

Length and type checked in one `match`, in the order the arms are tried.

### 2.4 A counter that cannot drift

`Subscription::track` increments CurrentSubscriptionCount and keeps the counters' `Arc`; `impl Drop for Subscription` decrements it. Deleted, expired, dropped with its session, or never adopted after an orphan's lifetime: whatever path a subscription leaves by, the count stays right. A transfer moves the subscription (no drop, no new `track`): the count does not change.

## 3. Performance: what to expect

| Measure (`bench/step29.rs`, loopback, a subscription of 1 000 items) | fastua, dev VM |
|---|---|
| TransferSubscriptions | ~50 µs |
| Call GetMonitoredItems | ~50 µs |
| ResendData up to the 1 000 values received (1 ms interval) | ~1 ms |

**A transfer is a move.** 50 µs is mostly two round trips of TCP and the lookups; the subscription and its 1 000 items are not copied: `Vec::swap_remove` returns the `Subscription` (a few hundred bytes: its vectors are pointers), `push` puts it in the other session. A transfer that cloned the items would cost per item.

**ResendData** marks the items unsampled and their blocks unseen (step 27): the next pass samples all of them and the next message carries them. The time is the publishing interval again; the work (1 000 samples and their encoding, ~25 µs) hides in it.

## 4. The public items

```rust
// src/server.rs
pub struct Orphan { pub identity: Arc<str>, pub expires_ms: u64, pub sub: Subscription }
impl Server {
    pub fn sessions(&self) -> Vec<Arc<Session>>;
    pub fn orphan(&self, identity: Arc<str>, subs: Vec<Subscription>);
    pub fn adopt(&self, id: u32, identity: &str) -> Option<Result<Subscription, ()>>;
}
// src/subscription/mod.rs
impl Subscription {
    pub fn track(&mut self, d: &Arc<crate::diagnostics::Diagnostics>);
    pub fn write_diagnostics(&self, w: &mut Writer);    // after the SessionId
    pub fn handles(&self) -> (Vec<u32>, Vec<u32>);      // (server, client)
}
```

The services are `pub(super)`; the tests use the wire.

## 5. Tasks

### Task 29.1 — TransferSubscriptions ★★★

**How to proceed:** the session (activated), the ids (`read_ids`), `sendInitialValues`, the caller's identity. For each id: already ours → `write_transferred`; else `take_from_other_session` (every live session but the caller, `Arc::ptr_eq`; same identity or `Err`; remove, leave a Good_SubscriptionTransferred status change behind) or `server.adopt`; on success `resend_initial_values` if asked, `reset_timers(now)` (the publishing timer restarts on this connection), `write_transferred`, push. Finally `drive` the session.

**Pitfalls:** locking the caller's session while looking through the others (§2.1); forgetting `reset_timers` (a subscription that waited as an orphan would expire at its first tick, its lifetime counter having run).

### Task 29.2 — Orphans and CloseSession ★★☆

**How to proceed:** `Orphan`; `Server::orphan` (expiry = now + `lifetime_ms`), `adopt` (find by id; `Err(())` for another identity; `swap_remove`); prune expired orphans in the 1 s sweep (`expire_sessions`). In `close_session`, take the subscriptions out of the session and, with `deleteSubscriptions = false`, orphan them under the session's identity. In `bind`, `drive` the session if its subscriptions are not idle: they follow it to the new channel.

**Pitfalls:** orphans kept forever (a client that closes without deleting, in a loop, fills the server's memory); comparing identities by session id instead of user (a new session has a new id: the transfer would always be refused).

### Task 29.3 — Cancel ★☆☆

**How to proceed:** the session, the request handle, `SessionSubs::cancel(handle)` (step 27), `drive` if something was cancelled (the faults go out at the next pass of `run_timers`), answer the count.

**Pitfalls:** writing the faults from `cancel` itself (it is a response to another request: only the connection's `run_timers` answers queued Publish requests).

### Task 29.4 — Call and the Server methods ★★☆

**How to proceed:** `call`: the session, the count, for each triple `call_method`: `check_method_of` (the object exists; the method exists, is a Method, and is a HasComponent target of the object), then `call_server_method`: GetMonitoredItems and ResendData share `subscription_argument` and the session's subscription lookup; GetMonitoredItems returns two UInt32 arrays from `Subscription::handles`, ResendData calls `resend_initial_values` and sets `resend` so that `call` drives the session. Write, per call, the status, the argument results, an empty diagnostics array, the outputs.

**Pitfalls:** `Variant::Array` items of type `UInt32` written as `Int32` (the client checks the type); answering Bad_MethodInvalid for an unknown object (Bad_NodeIdUnknown).

### Task 29.5 — Subscription diagnostics ★☆☆

**How to proceed:** `track` (call it in CreateSubscription), `impl Drop for Subscription`, `write_diagnostics` per §1.4; in `diagnostics.rs`, the two counters in the summary and the array: for every live session, under its `subs` lock, one ExtensionObject `SubscriptionDiagnosticsDataType` (encoding id `i=876`) per subscription.

**Pitfalls:** counting CurrentSubscriptionCount in `create_subscription` and `delete_subscriptions` only (expired and dropped subscriptions would never be subtracted).

### Validate

```sh
cargo course scratch check 29
```

### Measure

`cargo course scratch bench 29`. Then make `take_from_other_session` clone the subscription's items instead of moving the subscription (you will need `Clone` on a few types) and measure the first line again with 10 000 items.

### When you are done

A client transfers a subscription whose retransmission queue holds messages 7 and 8; it had received 7 but not 8 before its old session died. What does it do with the available sequence numbers the transfer returns, and what would it lose if the server dropped the retransmission queue on transfer? (Answer in the solution.)

## 6. Next

Part 5, steps 30 to 33: events, history and persistence, aggregates, alarms and conditions. The event items, aggregate items and condition methods left out of this part come back there.
