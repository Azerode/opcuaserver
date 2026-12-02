# Subscriptions and MonitoredItems

## In short

Rather than reading a value in a loop, a client **subscribes**: it creates a *Subscription*, adds *MonitoredItems* to it (a variable to watch, or an object's events), and the server sends only what changed, at the agreed pace. It is OPC UA's main exchange mode for supervision.

Three rates are involved:

- the **sampling interval** of a MonitoredItem: how often the server looks at the value;
- the **publishing interval** of the Subscription: how often it sends the accumulated changes;
- the **keep-alive**: when there is nothing to send for `MaxKeepAliveCount` intervals, an empty message proves the subscription is alive.

fastua implements **every** service of the MonitoredItem and Subscription Service Sets, with intervals down to 0.05 ms.

## What the specification says

| Topic | Specification |
|---|---|
| MonitoredItem model (sampling, mode, filter, queue, triggering) | [Part 4 §5.13.1](https://reference.opcfoundation.org/Core/Part4/v105/docs/5.13.1) |
| Filters | [Part 4 §5.13.1.4](https://reference.opcfoundation.org/Core/Part4/v105/docs/5.13.1.4), [§7.22](https://reference.opcfoundation.org/Core/Part4/v105/docs/7.22) |
| Queue parameters (size, `discardOldest`, Overflow bit) | [Part 4 §5.13.1.5](https://reference.opcfoundation.org/Core/Part4/v105/docs/5.13.1.5) |
| DataChangeFilter (trigger, deadband) | [Part 4 §7.22.2](https://reference.opcfoundation.org/Core/Part4/v105/docs/7.22.2) |
| Percent deadband, EURange | [Part 8 §7](https://reference.opcfoundation.org/Core/Part8/v105/docs/7), [§5.3.2](https://reference.opcfoundation.org/Core/Part8/v105/docs/5.3.2) |
| Subscription model (state machine, keep-alive, lifetime) | [Part 4 §5.14](https://reference.opcfoundation.org/Core/Part4/v105/docs/5.14) |
| Republish | [Part 4 §5.14.6](https://reference.opcfoundation.org/Core/Part4/v105/docs/5.14.6) |
| TransferSubscriptions | [Part 4 §5.14.7](https://reference.opcfoundation.org/Core/Part4/v105/docs/5.14.7) |
| Re-establishing connections | [Part 4 §6.7](https://reference.opcfoundation.org/Core/Part4/v105/docs/6.7) |
| DataChangeNotification | [Part 4 §7.25.2](https://reference.opcfoundation.org/Core/Part4/v105/docs/7.25.2) |

## Services

| Service | What it does in fastua |
|---|---|
| CreateSubscription | Creates a subscription. Publishing interval bounded by `--min-publishing-interval` (1 ms by default) and 1 h; keep-alive and lifetime counts revised (lifetime at least three keep-alives). At most 100 subscriptions per session. |
| ModifySubscription | Changes interval, counts, `MaxNotificationsPerPublish`, priority. |
| SetPublishingMode | Enables or suspends publishing (items keep sampling). |
| DeleteSubscriptions | Deletes subscriptions and their items. |
| CreateMonitoredItems | Adds items (at most 100 000 per subscription): node, attribute, IndexRange, mode, sampling interval, filter, queue size, `discardOldest`. The initial value is sent with the first publish. |
| ModifyMonitoredItems | Changes interval, filter, queue. |
| SetMonitoringMode | `Disabled`, `Sampling` (samples without reporting) or `Reporting`. |
| SetTriggering | Links items: when a triggering item reports, the linked items in `Sampling` mode report too. |
| DeleteMonitoredItems | Deletes items. |
| Publish | The client queues Publish requests in advance (at most 32 per session); the server answers one when a subscription has something to send. Each Publish also acknowledges received messages. |
| Republish | Resends an unacknowledged message (the last 64 are kept per subscription). |
| TransferSubscriptions | Moves a subscription to another session. |

## One cycle

```mermaid
sequenceDiagram
    participant C as Client
    participant T as Connection thread
    participant G as Sampling group
    participant Q as Item queues
    C->>T: Publish (queued request)
    C->>T: Publish (queued request)
    loop every sampling interval
        T->>G: samples the items that are due
        G->>Q: copies changed values (32-byte entries)
    end
    Note over T: end of the publishing interval
    T->>T: encodes the NotificationMessage straight<br/>into the PublishResponse
    T-->>C: PublishResponse (sequence number n)
    C->>T: Publish (acknowledges n)
    Note over T: n leaves the retransmission queue
```

The thread of the connection the session is bound to waits in `ppoll` for **the next request or the next deadline** (sampling or publishing), with a timer slack of 1 ns. With `--busy-poll` it spins up to the deadline. There is no separate timer thread: no cross-thread wake-up.

A notification leaves **at the end of the publishing interval**, as the specification requires: the publishing interval sets the latency. Measured in CI: write → notification in 0.53 ms (p50) with 1 ms intervals, and in 64 µs with 0.1 ms intervals and `--busy-poll`.

## Sampling

**Functional**: an item reports only when its value (or status, depending on the filter) changed since the last sample. Items with an IndexRange compare and report only the selected elements.

**Technical** ([`subscription/`](../crates/fastua/src/subscription/mod.rs)):

- items are grouped by sampling interval; sampling timers are phase-aligned with the publishing timer, so a change never waits more than one interval;
- value cells are created in **blocks of 64** sharing a *change stamp*. Every write stores into it, after the value, a value unique to (cell, write) (a `release` store, about 1 ns on the write);
- a group keeps its items sorted by block. A pass loads each block's stamp once and **skips the block when it did not move**: an unchanged value costs a few hundredths of a nanosecond (0.02 ns per item in CI). In a block that moved, each item's change counter is compared (plain loads, ordered by the stamp's `acquire` load);
- a changed numeric value is copied out of the seqlock into a fixed 32-byte entry, kept inline for the default queue size of 1; full cost of a changed value (sample + queue + encoding): 22 ns per item.

## Filters

### DataChangeFilter

- **Triggers**: `Status`, `StatusValue` (default) and `StatusValueTimestamp`.
- **Absolute deadband**: reports only if `|new − last reported| > deadband`.
- **Percent deadband** ([Part 8 §7](https://reference.opcfoundation.org/Core/Part8/v105/docs/7)): on variables that have an `EURange` (AnalogItemType). The percentage becomes an absolute deadband of `pct / 100 × (High − Low)`, recomputed when a reload changes the range. A variable without EURange returns `BadFilterNotAllowed`.

### AggregateFilter

An item can receive one aggregated value per interval (average, minimum…) instead of each change, on a historized variable. See [Aggregates](aggregates.md#aggregatefilter-on-monitoreditems).

### EventFilter

For event items. See [Events](events.md).

## Queues

- Requested size bounded at 10 000; 1 by default.
- When the queue is full, `discardOldest = true` drops the oldest value, otherwise the newest one is replaced; the value kept at the edge of the loss carries the **Overflow** bit of its StatusCode, as [Part 4 §5.13.1.5](https://reference.opcfoundation.org/Core/Part4/v105/docs/5.13.1.5) describes.

## Publishing state machine

- **Keep-alive and lifetime** per subscription. If the client stops sending Publish requests for `LifetimeCount` intervals, the subscription expires and a `StatusChangeNotification` with `BadTimeout` is sent.
- **`MaxNotificationsPerPublish`** honoured; the rest goes into the following responses with `MoreNotifications`.
- **Priorities**: when several subscriptions of a session are ready, the highest priority gets the next Publish request.
- **Publish request timeout**: a request waiting beyond its `timeoutHint` is answered with `BadTimeout`.
- **Acknowledgements** processed when each Publish arrives.
- **Retransmission**: unacknowledged messages stay available for Republish (64 per subscription).

**Technical**: the NotificationMessage is encoded straight into the PublishResponse. Once sent, that buffer itself is **kept for Republish** and the connection continues with a recycled one: no copy (except with SignAndEncrypt, where the message is copied before in-place encryption). Once queues and buffers have reached their size, **nothing is allocated** in steady state for numeric values; [`tests/no_alloc.rs`](../crates/fastua/tests/no_alloc.rs) checks this with a counting allocator over 1 000 publish cycles.

## Moving a subscription

Useful when a client loses its connection and opens a fresh session ([Part 4 §6.7](https://reference.opcfoundation.org/Core/Part4/v105/docs/6.7)):

- **TransferSubscriptions** moves a subscription to a session with the **same user identity**, optionally resending the initial values (`sendInitialValues`). The old session receives a `StatusChangeNotification` `GoodSubscriptionTransferred`.
- Subscriptions of a session closed with `deleteSubscriptions = false` stay transferable until their lifetime ends.
- A session's mutex is only contended in this case, when another connection takes or gives a subscription.

## Server object methods

Defined by `ServerType` ([Part 5 §6.3.1](https://reference.opcfoundation.org/Core/Part5/v105/docs/6.3.1)), called through Call:

- **GetMonitoredItems(SubscriptionId)** returns the server and client handles of the subscription's items;
- **ResendData(SubscriptionId)** resends the current value of every item at the next publish.

## Hot reload

Items follow reloads: a variable that keeps its NodeId and type keeps its cell, so items continue without interruption. A node that disappears reports `BadNodeIdUnknown`.

## Limits

- Percent deadbands need a configured `EURange`.
- The "republish", "transfer" and "late publish" diagnostic counters are not tracked (0).

## Tests

- [`tests/subscriptions.rs`](../crates/fastua/tests/subscriptions.rs): every service, queues, triggering, transfers, lifetimes.
- [`tests/no_alloc.rs`](../crates/fastua/tests/no_alloc.rs): no allocation in steady state.
- `cargo run --release --example bench`: sampling cost and write → notification latency.
- In CI: asyncua (absolute and percent deadbands, reload), node-opcua, open62541 and the .NET stack (subscription, GetMonitoredItems, TransferSubscriptions to a second session).
