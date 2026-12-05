# Step 10 — Subscriptions

Reading a value again and again to see if it changed is wasteful. OPC UA lets a client **subscribe** instead: it creates a **subscription** (a publishing cycle on the server), adds **monitored items** to it (the variables to watch), and sends **Publish** requests that the server keeps and answers only when something changed, or with a **keep-alive** after a while. This is the first service whose response does not follow its request at once: the server answers later, from a timer, on its own initiative.

| | |
|---|---|
| **Specification** | [Part 4 §5.13](https://reference.opcfoundation.org/Core/Part4/v105/docs/5.13) (Subscription service set; §5.13.1 the publishing cycle, §5.13.2 CreateSubscription, §5.13.5 Publish, §5.13.6 DeleteSubscriptions), [§5.12](https://reference.opcfoundation.org/Core/Part4/v105/docs/5.12) (MonitoredItem service set), [§7.21](https://reference.opcfoundation.org/Core/Part4/v105/docs/7.21) (MonitoringParameters), [§7.25](https://reference.opcfoundation.org/Core/Part4/v105/docs/7.25) (NotificationMessage, DataChangeNotification) |
| **You write** | `src/subscription.rs`, `src/services/subscription.rs`; a `Reply::Later`; a timer in the connection loop |
| **Tests** | [`tests/step10.rs`](../tests/step10.rs) · `cargo course scratch check 10` |
| **Solution** | [solutions/10-subscriptions.md](../solutions/10-subscriptions.md) |
| **Prerequisite** | step 9 |

## What you build

The fastua client creates a subscription, monitors Setpoint, and its Publish returns the initial value, then each new value written (by itself or another connection), then keep-alives when nothing changes. Acknowledgements are checked, items and subscriptions can be deleted, and a Publish waiting on the server does not block other requests of the same connection.

## Learning goals

- run a periodic task (the publishing cycle) in a connection thread that also waits for requests;
- answer a request later, out of order;
- understand sequence numbers, acknowledgements and keep-alives, and why each exists.

## 1. What the specification says

### 1.1 The publishing cycle

A subscription has a **PublishingInterval**. At each cycle, the server samples its monitored items; if any changed, it takes a waiting Publish request and answers it with a **NotificationMessage**. If nothing changed for **MaxKeepAliveCount** cycles, it answers a Publish with an empty message, a **keep-alive**, so the client knows the subscription is alive. The first cycle always sends something (data or a keep-alive). If the server has something to send but no Publish request for **LifetimeCount** cycles, the client is gone: the server deletes the subscription.

The client keeps a few Publish requests queued on the server (fastua's client sends one at a time). Publish requests belong to the **session**, not to one subscription: any subscription of the session may use any of them.

### 1.2 CreateSubscription (787 → 790) and DeleteSubscriptions (847 → 850)

CreateSubscription: RequestedPublishingInterval (Double, ms), RequestedLifetimeCount (UInt32), RequestedMaxKeepAliveCount (UInt32), MaxNotificationsPerPublish (UInt32), PublishingEnabled (Boolean), Priority (Byte). The response: SubscriptionId (UInt32), RevisedPublishingInterval (Double), RevisedLifetimeCount (UInt32), RevisedMaxKeepAliveCount (UInt32).

The server **revises** the numbers: miniua clamps the interval to 50 ms – 60 s (a NaN becomes 50), a keep-alive count of 0 becomes 10 (and at most 1 000), and the lifetime is at least 3 × the keep-alive count ([§5.13.2.2](https://reference.opcfoundation.org/Core/Part4/v105/docs/5.13.2.2)).

DeleteSubscriptions: SubscriptionIds (array of UInt32). Results: one StatusCode each (Bad_SubscriptionIdInvalid `0x80280000` for an unknown one), then DiagnosticInfos.

### 1.3 CreateMonitoredItems (751 → 754) and DeleteMonitoredItems (781 → 784)

CreateMonitoredItems: SubscriptionId, TimestampsToReturn, ItemsToCreate (array of MonitoredItemCreateRequest):

```
ItemToMonitor (ReadValueId, step 8) | MonitoringMode (UInt32: 0 Disabled, 1 Sampling, 2 Reporting)
RequestedParameters: ClientHandle (UInt32) | SamplingInterval (Double) | Filter (ExtensionObject)
                     QueueSize (UInt32) | DiscardOldest (Boolean)
```

Each result: StatusCode, MonitoredItemId (UInt32), RevisedSamplingInterval (Double), RevisedQueueSize (UInt32), FilterResult (ExtensionObject, null).

miniua monitors the Value attribute of variables only (else Bad_AttributeIdInvalid), samples once per publishing cycle, keeps a queue of one (the newest value wins), and supports no filter (Bad_MonitoredItemFilterUnsupported `0x80440000`). A mode above 2: Bad_MonitoringModeInvalid (`0x80410000`). An unknown subscription: Bad_SubscriptionIdInvalid for the whole request.

The **ClientHandle** is the client's own number for the item: notifications carry it, not the server's item id.

DeleteMonitoredItems: SubscriptionId, MonitoredItemIds (array of UInt32); results as for DeleteSubscriptions (Bad_MonitoredItemIdInvalid `0x80420000`).

### 1.4 Publish (826 → 829)

The request: SubscriptionAcknowledgements (array of SubscriptionId UInt32, SequenceNumber UInt32). The response:

```
SubscriptionId (UInt32)
AvailableSequenceNumbers (array of UInt32)   messages sent and not acknowledged yet
MoreNotifications (Boolean)                  false: one message holds everything
NotificationMessage: SequenceNumber (UInt32) | PublishTime (DateTime) | NotificationData (array of ExtensionObject)
Results (array of StatusCode)                one per acknowledgement of the request
DiagnosticInfos
```

A data change is one ExtensionObject of type **DataChangeNotification** (encoding 811): MonitoredItems (array of ClientHandle UInt32 + Value DataValue), DiagnosticInfos. A keep-alive has an empty NotificationData.

- Each message with data takes the next **sequence number** (1, 2, 3...; after 0xFFFFFFFF comes 1). A keep-alive carries the *next* number without using it: the client sees that nothing was lost.
- The client **acknowledges** what it received in its next Publish. The server keeps unacknowledged messages (miniua keeps the numbers of the last 10) for Republish, which miniua does not implement. An unknown number: Bad_SequenceNumberUnknown (`0x807A0000`) in Results.
- A Publish on a session without subscriptions: Bad_NoSubscription (`0x80790000`). Too many waiting Publish requests (miniua: 10): Bad_TooManyPublishRequests (`0x80780000`).
- When a session loses its last subscription, its waiting Publish requests are answered with Bad_NoSubscription.

## 2. The public items

None new: the tests use the fastua client's `create_subscription`, `create_monitored_items`, `publish` and hand-written requests.

## 3. Tasks

### Task 10.1 — Later replies ★★☆

**Why it matters:** until now every request got its response before the next request was read. A Publish is parked: the dispatch must be able to say "no response now", and the connection must keep serving other requests.

**How to proceed:** add `Reply::Later`; `handle` returns `None` for it, and `message` sends nothing. Pass the request id through the dispatch to the services (Publish needs it to answer later). Give `Session` a `publish_queue: VecDeque<PendingPublish>` where `PendingPublish` holds the request id, the request handle and the results of the acknowledgements.

### Task 10.2 — The services ★★☆

In `src/services/subscription.rs`: `create_subscription`, `delete_subscriptions`, `create_monitored_items`, `delete_monitored_items` and `publish`, as in § 1.2 to § 1.4, with the structures of task 10.3. `publish` reads the acknowledgements, applies them, queues the request and returns `Reply::Later`. Add them to the gated arm of the dispatch. Subscription ids come from a counter in `Shared`.

**Pitfalls:** the element size of a MonitoredItemCreateRequest for `r.array` is 30 bytes (the smallest encoding of each field); decode every item before refusing anything per item.

### Task 10.3 — Subscriptions and items ★★★

In `src/subscription.rs`:

- `MonitoredItem`: id, node, client handle, reporting (mode 2), timestamps to return, the last sampled DataValue, the pending one. `sample(space)`: read `space.value(node)`; if the value or status differs from the last, remember it, and if reporting, make it pending.
- `Subscription`: id, interval, keep-alive and lifetime counts, items, next item id, the time of the next cycle, the next sequence number, the idle and late cycle counters, the unacknowledged numbers. `acknowledge(seq)`. `write_publish(w, ack_results)`: the body of § 1.4, taking the pending values of every item.

**Pitfalls:**

- a new item has no last value, so its first sample is a change: the client gets the initial value;
- apply the item's TimestampsToReturn to each notification (step 8's `apply_timestamps`);
- start the idle counter at the keep-alive count, so the first cycle sends a keep-alive if there is no data.

### Task 10.4 — The timer ★★★

**Why it matters:** the connection thread blocks in `read_frame` waiting for the next request. A subscription must publish even if the client sends nothing (it is waiting for the Publish response!).

**How to proceed:**

1. `next_publish_in() -> Option<Duration>`: the time until the earliest cycle of any subscription of the connection.
2. In the loop, before reading a frame, wait for data with a timeout: `stream.set_read_timeout(Some(wait))`, then `stream.peek(&mut [0u8; 1])`. Data (or end of stream): read the frame. A timeout (`WouldBlock` or `TimedOut`, depending on the OS): no frame. Reset the timeout to `None` after the peek: `read_frame` must block until the whole frame is there.
3. After each frame or timeout, `publish_due()`: for every subscription whose cycle has come, set the next cycle, sample its items under the read lock, count the idle cycle, and if there is data, or the keep-alive count is reached, pop a Publish request and send the response with `send_response`. No request: count a late cycle, and delete the subscription when it reaches the lifetime.
4. Answer the waiting Publish requests of a session left without subscriptions (§ 1.4).

**Pitfalls:**

- `set_read_timeout(Some(Duration::ZERO))` is an error: use at least 1 ms, and skip the wait when a cycle is already due;
- the next cycle is `max(previous + interval, now)`: after a long pause (a slow client), do not run every missed cycle in a burst;
- `peek` reads nothing, so a frame that arrives during the wait is read whole by `read_frame` afterwards.

### Validate

```sh
cargo course scratch check 10
```

### When you are done

UaExpert's Data Access view now updates: CurrentTime ticks, and a value written from another client appears within one publishing interval.

## 4. Toward fastua

fastua also runs subscriptions on the thread of the connection, but with nanosecond deadlines: it computes the next one ([`SessionSubs::next_deadline`](../../../crates/fastua/src/subscription/publish.rs#L170)), waits for the socket with `ppoll` (`WSAPoll` on Windows, [`unix::wait_readable`](../../../crates/fastua/src/net.rs#L82)) instead of a peek with a timeout, and runs the timers ([`Connection::run_timers`](../../../crates/fastua/src/channel.rs#L338)). Its items have real sampling intervals, queues, deadband and aggregate filters, event items; its messages are kept for Republish, split when they are too large ([`SessionSubs::write_next`](../../../crates/fastua/src/subscription/publish.rs#L193)), and subscriptions can be transferred between sessions. The services are in [`services/subscription.rs`](../../../crates/fastua/src/services/subscription.rs) ([`create_subscription`](../../../crates/fastua/src/services/subscription.rs#L50), [`publish`](../../../crates/fastua/src/services/subscription.rs#L173)). Main course: [module 9](../../modules/09-subscriptions.md).
