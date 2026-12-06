# Solution — Step 28, the subscription services

[Statement](../steps/28-subscription-services.md) · Reference code: fastua's [`services/subscription.rs`](../../../crates/fastua/src/services/subscription.rs) and the subscription half of [`channel.rs`](../../../crates/fastua/src/channel.rs). The quotes leave out TransferSubscriptions, Cancel and Call (step 29), and the event and aggregate filters (`Special::Events`, `Special::Aggregate`: steps 30 and 32).

## Solution 28.1 — The Subscription services

[`create_subscription`](../../../crates/fastua/src/services/subscription.rs#L50) · [`modify_subscription`](../../../crates/fastua/src/services/subscription.rs#L76) · [`set_publishing_mode`](../../../crates/fastua/src/services/subscription.rs#L92) · [`delete_subscriptions`](../../../crates/fastua/src/services/subscription.rs#L114) · [`read_ids`](../../../crates/fastua/src/services/subscription.rs#L34) · [`write_codes`](../../../crates/fastua/src/services/subscription.rs#L40) · [`Server::next_subscription_id`](../../../crates/fastua/src/server.rs#L731)

**Approach, step by step:**

1. The session first (activated: `session(ctx, h, true)`), then the request's fields.
2. Revise, check the session's limit, allocate a server-wide id, create.
3. Release the session's lock, ask the connection to drive the session, answer.

```rust
pub(super) fn create_subscription(ctx: &mut Ctx, h: &RequestHeader, r: &mut Reader, w: &mut Writer) -> SResult {
    let s = session(ctx, h, true)?;
    let mut parse = || -> DResult<(f64, u32, u32, u32, bool, u8)> {
        Ok((r.f64()?, r.u32()?, r.u32()?, r.u32()?, r.bool()?, r.u8()?))
    };
    let (interval, lifetime, keepalive, max_notif, enabled, priority) = parse().map_err(decode_err)?;
    let l = ctx.server.limits();
    let params = SubParams::revise(l, interval, lifetime, keepalive, max_notif, priority);
    let mut st = lock(&s);
    if st.subs.len() >= l.max_subscriptions_per_session {
        return Err(BAD_TOO_MANY_SUBSCRIPTIONS);
    }
    let id = ctx.server.next_subscription_id();
    let mut sub = Subscription::new(id, params, enabled, mono_ns());
    sub.track(&ctx.server.store.info().diagnostics);
    st.subs.push(sub);
    drop(st);
    ctx.conn.drive(&s);
    begin(w, ids::CREATE_SUBSCRIPTION_RESPONSE, h);
    w.u32(id);
    w.f64(params.interval_ms);
    w.u32(params.lifetime);
    w.u32(params.keepalive);
    Ok(())
}
```

```rust
pub(super) fn delete_subscriptions(ctx: &mut Ctx, h: &RequestHeader, r: &mut Reader, w: &mut Writer) -> SResult {
    let s = session(ctx, h, true)?;
    let ids = read_ids(ctx, r)?;
    let mut st = lock(&s);
    let codes: Vec<u32> = ids
        .iter()
        .map(|&id| if st.remove(id).is_some() { status::GOOD } else { BAD_SUBSCRIPTION_ID_INVALID })
        .collect();
    drop(st);
    // Queued Publish requests of a session left without subscriptions are
    // answered with Bad_NoSubscription by the connection's next tick.
    ctx.conn.timers_dirty = true;
    begin(w, ids::DELETE_SUBSCRIPTIONS_RESPONSE, h);
    write_codes(w, codes.into_iter());
    Ok(())
}
```

**How it works:** the six fields are decoded by one closure returning `DResult`, so each `?` inside it propagates a decoding error and the service maps it once (`map_err(decode_err)`). `sub.track(..)` counts the subscription in the server diagnostics (step 29: until then, leave it out). `drive` puts the session in the connection's list: from now on the connection thread waits for this subscription's deadlines too. Deleting needs no `drive` but marks the timers dirty: if the session has no subscription left, its queued Publish requests are answered Bad_NoSubscription at the next pass of `run_timers` (step 27's `write_next`).

**Common mistakes:** a per-session subscription counter for the ids (two sessions would both have subscription 1, and TransferSubscriptions could not tell them apart); creating the subscription before checking the limit.

## Solution 28.2 — Publish and Republish

[`publish`](../../../crates/fastua/src/services/subscription.rs#L173) · [`republish`](../../../crates/fastua/src/services/subscription.rs#L222)

**Approach, step by step:**

1. Refuse at once when there is nothing to publish for.
2. Acknowledge, then queue the request with its deadline.
3. Try to answer now; tell the connection whether a response was written and for which request.

```rust
pub(super) fn publish(ctx: &mut Ctx, h: &RequestHeader, r: &mut Reader, w: &mut Writer) -> SResult {
    let s = session_ref(ctx, h, true)?.clone();
    let n = r.length(8).map_err(decode_err)?.unwrap_or(0);
    let l = ctx.server.limits();
    let mut st = lock(&s);
    if st.subs.is_empty() && !st.has_status_changes() {
        return Err(BAD_NO_SUBSCRIPTION);
    }
    // Acknowledgements are processed on arrival (Part 4 §5.13.5.2).
    let mut acks = st.ack_buffer();
    for _ in 0..n {
        let (Ok(sub), Ok(seq)) = (r.u32(), r.u32()) else {
            st.recycle_acks(acks);
            return Err(status::BAD_DECODING_ERROR);
        };
        let code = st.acknowledge(sub, seq);
        acks.push(code);
    }
    let now = mono_ns();
    let deadline = match h.timeout_hint {
        0 => u64::MAX,
        t => now + t as u64 * 1_000_000,
    };
    let req = PublishRequest {
        request_id: ctx.conn.request_id,
        channel_id: ctx.channel_id,
        handle: h.handle,
        deadline,
        acks,
    };
    if let Err((code, req)) = st.queue(l, req) {
        st.recycle_acks(req.acks);
        return Err(code);
    }
    // A late subscription is answered right away, otherwise the request
    // waits for the next publishing cycle.
    // Over HTTPS, several connections share a session's queue: a response
    // goes out on its own request's connection only.
    let ours = !ctx.security.https || st.request_position(ctx.conn.request_id, ctx.channel_id) == Some(0);
    match if ours { st.write_next(l, now, ctx.channel_id, ctx.conn.max_response, w, false) } else { None } {
        Some(ready) if ready.request_id != ctx.conn.request_id => ctx.conn.reply_to = Some(ready.request_id),
        Some(_) => {}
        None => ctx.conn.deferred = true,
    }
    drop(st);
    ctx.conn.drive(&s);
    Ok(())
}
```

```rust
pub(super) fn republish(ctx: &mut Ctx, h: &RequestHeader, r: &mut Reader, w: &mut Writer) -> SResult {
    let s = session(ctx, h, true)?;
    let id = r.u32().map_err(decode_err)?;
    let seq = r.u32().map_err(decode_err)?;
    let mut st = lock(&s);
    let sub = st.find(id).ok_or(BAD_SUBSCRIPTION_ID_INVALID)?;
    let msg = sub.republish(seq).ok_or(BAD_MESSAGE_NOT_AVAILABLE)?;
    begin(w, ids::REPUBLISH_RESPONSE, h);
    w.raw(msg);
    Ok(())
}
```

**How it works:** `write_next` answers the request at the **front** of the queue, which is not necessarily the one being dispatched: if an older request waits (nothing was ready for it until now), it is answered first, and `reply_to` tells the connection to send this response with that request's id. The request being dispatched then waits in the queue. `deferred` says nothing was written: the connection sends nothing now. The `ours` condition is for HTTPS (step 35), where several connections share a session's queue; over opc.tcp it is always true. `republish` copies the kept bytes into the response with `w.raw`: they are already an encoded NotificationMessage.

**Common mistakes:** answering the dispatched request with a message meant for an older one (the client matches responses by request handle: the older request would wait forever); returning the queue's error without giving the acknowledgement vector back (`recycle_acks`): every refused request would then allocate a new one, and the steady state of step 27 would allocate again.

## Solution 28.3 — CreateMonitoredItems

[`create_monitored_items`](../../../crates/fastua/src/services/subscription.rs#L360) · [`CreateItem::decode`](../../../crates/fastua/src/services/subscription.rs#L420) · [`read_parameters`](../../../crates/fastua/src/services/subscription.rs#L284) · [`read_data_change_filter`](../../../crates/fastua/src/services/subscription.rs#L324) · [`create_one`](../../../crates/fastua/src/services/subscription.rs#L450) · [`item_range`](../../../crates/fastua/src/services/subscription.rs#L499) · [`check_encoding`](../../../crates/fastua/src/services/subscription.rs#L510) · [`timestamps`](../../../crates/fastua/src/services/subscription.rs#L24)

**Approach, step by step:**

1. Whole-request checks: session, subscription, TimestampsToReturn, item count.
2. For each item: decode it fully (the next item starts after it), then validate and create.
3. Write each result as it comes: the response grows item by item.

```rust
pub(super) fn create_monitored_items(ctx: &mut Ctx, h: &RequestHeader, r: &mut Reader, w: &mut Writer) -> SResult {
    let s = session(ctx, h, true)?;
    let can_write = s.can_write.load(Ordering::Relaxed);
    let sub_id = r.u32().map_err(decode_err)?;
    let ts = timestamps(r.u32().map_err(decode_err)?)?;
    // ReadValueId (2+4+4+6) + mode + parameters (4+8+3+4+1).
    let n = r.length(36).map_err(decode_err)?.unwrap_or(0);
    check_count(ctx, n)?;
    let c = ItemCtx { l: ctx.server.limits(), space: ctx.server.store.cached(ctx.space), ts, now: mono_ns() };
    let mut st = lock(&s);
    let sub = st.find(sub_id).ok_or(BAD_SUBSCRIPTION_ID_INVALID)?;
    begin(w, ids::CREATE_MONITORED_ITEMS_RESPONSE, h);
    w.i32(n as i32);
    for _ in 0..n {
        let req = CreateItem::decode(r, can_write).map_err(decode_err)?;
        let mut extra = FilterOutcome::None;
        match create_one(sub, &c, req, &mut extra) {
            Ok((id, sampling, queue)) => {
                w.u32(status::GOOD);
                w.u32(id);
                w.f64(sampling);
                w.u32(queue);
            }
            Err(code) => {
                w.u32(code);
                w.u32(0);
                w.f64(0.0);
                w.u32(0);
            }
        }
        extra.write(w);
    }
    w.empty_array(); // diagnosticInfos
    drop(st);
    ctx.conn.drive(&s);
    Ok(())
}
```

```rust
fn read_parameters(r: &mut Reader) -> DResult<Result<(ItemParams, Special), u32>> {
    let client_handle = r.u32()?;
    let sampling_ms = r.f64()?;
    let (type_id, enc, body) = r.extension_object_raw()?;
    let queue_size = r.u32()?;
    let discard_oldest = r.bool()?;
    let mut p = ItemParams {
        client_handle,
        sampling_ms,
        filter: Filter::default(),
        percent_deadband: false,
        filter_present: false,
        queue_size,
        discard_oldest,
    };
    match type_id.as_ns0() {
        Some(0) if enc == 0 => {}
        Some(ids::DATA_CHANGE_FILTER_ENCODING) if enc == 1 => {
            if let Err(code) = read_data_change_filter(body, &mut p) {
                return Ok(Err(code));
            }
        }
        Some(ids::EVENT_FILTER_ENCODING) if enc == 1 => {
            let Ok(ef) = crate::events::parse_filter(body) else {
                return Ok(Err(BAD_EVENT_FILTER_INVALID));
            };
            p.filter_present = true;
            return Ok(Ok((p, Special::Events(ef.0, ef.1))));
        }
        Some(ids::AGGREGATE_FILTER_ENCODING) if enc == 1 => {
            let Ok(spec) = read_aggregate_filter(body) else { return Ok(Err(BAD_MONITORED_ITEM_FILTER_INVALID)) };
            p.filter_present = true;
            return Ok(Ok((p, Special::Aggregate(spec))));
        }
        _ => return Ok(Err(BAD_MONITORED_ITEM_FILTER_INVALID)),
    }
    Ok(Ok((p, Special::None)))
}
```

```rust
fn read_data_change_filter(body: &[u8], p: &mut ItemParams) -> Result<(), u32> {
    let mut b = Reader::new(body);
    let (Ok(trigger), Ok(deadband_type), Ok(deadband)) = (b.u32(), b.u32(), b.f64()) else {
        return Err(BAD_MONITORED_ITEM_FILTER_INVALID);
    };
    p.filter_present = true;
    p.filter.trigger = trigger;
    match deadband_type {
        0 => {}
        1 => p.filter.deadband = if deadband == 0.0 { 0.0 } else { deadband },
        2 => {
            if !(0.0..=100.0).contains(&deadband) {
                return Err(BAD_DEADBAND_FILTER_INVALID);
            }
            p.percent_deadband = true;
            p.filter.deadband = deadband;
        }
        _ => return Err(BAD_DEADBAND_FILTER_INVALID),
    }
    if deadband_type == 1 && !(deadband >= 0.0 && deadband.is_finite()) {
        return Err(BAD_DEADBAND_FILTER_INVALID);
    }
    Ok(())
}
```

```rust
fn item_range(range: Option<&str>) -> Result<Option<(usize, usize)>, u32> {
    match range.filter(|x| !x.is_empty()).map(crate::services::parse_range) {
        None => Ok(None),
        Some(Ok(r)) => Ok(Some(r)),
        Some(Err(true)) => Err(status::BAD_INDEX_RANGE_INVALID),
        // More dimensions than the (one-dimensional) values have.
        Some(Err(false)) => Ok(Some((usize::MAX, usize::MAX))),
    }
}

fn check_encoding(encoding: Option<&str>, attribute: u32) -> Result<(), u32> {
    if !encoding.is_some_and(|x| !x.is_empty()) {
        return Ok(());
    }
    Err(if attribute == attr::VALUE {
        status::BAD_DATA_ENCODING_UNSUPPORTED
    } else {
        status::BAD_DATA_ENCODING_INVALID
    })
}
```

**How it works:** `CreateItem::decode` borrows the range and the encoding name from the request buffer (`Option<&'a str>`): nothing is allocated for an item that will be refused. The filter is read as a raw ExtensionObject (type id, encoding byte, body) and dispatched on its type id; a null ExtensionObject is "no filter" (`Some(0)` with encoding 0). `create_one` turns the decoded request into step 27's `NewItem`. `extra` collects the filter result, which this step always writes as a null ExtensionObject (an EventFilterResult or AggregateFilterResult at steps 30 and 32).

**Common mistakes:** stopping the loop at the first refused item (the remaining items would not be decoded, and the response would have fewer results than the request had items); `r.length(1)` for the count (a request claiming 2³¹ items would make the server reserve memory for them).

## Solution 28.4 — Modify, SetMonitoringMode, SetTriggering, Delete

[`modify_monitored_items`](../../../crates/fastua/src/services/subscription.rs#L521) · [`modify_one`](../../../crates/fastua/src/services/subscription.rs#L558) · [`set_monitoring_mode`](../../../crates/fastua/src/services/subscription.rs#L585) · [`set_triggering`](../../../crates/fastua/src/services/subscription.rs#L604) · [`delete_monitored_items`](../../../crates/fastua/src/services/subscription.rs#L632)

```rust
pub(super) fn set_triggering(ctx: &mut Ctx, h: &RequestHeader, r: &mut Reader, w: &mut Writer) -> SResult {
    let s = session(ctx, h, true)?;
    let sub_id = r.u32().map_err(decode_err)?;
    let trigger = r.u32().map_err(decode_err)?;
    let add = r.array(4, |r| r.u32()).map_err(decode_err)?;
    let remove = r.array(4, |r| r.u32()).map_err(decode_err)?;
    if add.is_empty() && remove.is_empty() {
        return Err(status::BAD_NOTHING_TO_DO);
    }
    if add.len() + remove.len() > ctx.server.limits().max_operations_per_request {
        return Err(status::BAD_TOO_MANY_OPERATIONS);
    }
    let mut st = lock(&s);
    let sub = st.find(sub_id).ok_or(BAD_SUBSCRIPTION_ID_INVALID)?;
    if !sub.has_item(trigger) {
        return Err(BAD_MONITORED_ITEM_ID_INVALID);
    }
    // Removals first (Part 4 §5.12.5.2).
    let removed: Vec<u32> =
        remove.iter().map(|&id| sub.link(trigger, id, false).err().unwrap_or(status::GOOD)).collect();
    let added: Vec<u32> = add.iter().map(|&id| sub.link(trigger, id, true).err().unwrap_or(status::GOOD)).collect();
    drop(st);
    begin(w, ids::SET_TRIGGERING_RESPONSE, h);
    write_codes(w, added.into_iter());
    write_codes(w, removed.into_iter());
    Ok(())
}
```

```rust
pub(super) fn set_monitoring_mode(ctx: &mut Ctx, h: &RequestHeader, r: &mut Reader, w: &mut Writer) -> SResult {
    let s = session(ctx, h, true)?;
    let sub_id = r.u32().map_err(decode_err)?;
    let mode = r.u32().map_err(decode_err)?;
    let ids = read_ids(ctx, r)?;
    if mode > crate::subscription::MODE_REPORTING {
        return Err(BAD_MONITORING_MODE_INVALID);
    }
    let space = ctx.server.store.cached(ctx.space);
    let mut st = lock(&s);
    let sub = st.find(sub_id).ok_or(BAD_SUBSCRIPTION_ID_INVALID)?;
    let codes: Vec<u32> = ids.iter().map(|&id| sub.set_mode(id, mode, space).err().unwrap_or(status::GOOD)).collect();
    drop(st);
    ctx.conn.timers_dirty = true;
    begin(w, ids::SET_MONITORING_MODE_RESPONSE, h);
    write_codes(w, codes.into_iter());
    Ok(())
}
```

**How it works:** `set_triggering` computes the removals' results first and the additions' second, as §5.12.5.2 requires, then writes them in the response's order (additions, then removals). Each list's results are followed by an empty diagnostics array, which `write_codes` writes. `err().unwrap_or(status::GOOD)` turns step 27's `Result<(), u32>` into a status code. `modify_one` keeps an item's kind: until steps 30 and 32 every item is a data item, and only `Special::None` (no filter, or a DataChangeFilter) is accepted for it.

**Common mistakes:** accepting SetTriggering with both lists empty (Bad_NothingToDo); counting only one list against the operation limit.

## Solution 28.5 — The connection drives the engine

[`ConnState::drive`](../../../crates/fastua/src/services/mod.rs#L59) · [`Connection::recompute_deadline`](../../../crates/fastua/src/channel.rs#L327) · [`Connection::run_timers`](../../../crates/fastua/src/channel.rs#L338) · [`Connection::sent_intact`](../../../crates/fastua/src/channel.rs#L1087) · [`Connection::handle_request`](../../../crates/fastua/src/channel.rs#L1005)

**Approach, step by step:**

1. The connection keeps the earliest deadline of the sessions it drives, recomputed only when a service said it may have changed.
2. Past the deadline: for each driven session, `tick`, then answer every request that has something.
3. Keep each sent message for Republish, without a copy when sending left the body intact.

```rust
fn recompute_deadline(&mut self) {
    self.conn.timers_dirty = false;
    let mut d = u64::MAX;
    for s in &self.conn.sessions {
        d = d.min(s.subs.lock().unwrap_or_else(|e| e.into_inner()).next_deadline());
    }
    self.deadline = d;
}
```

```rust
fn run_timers(&mut self, now: u64) -> Result<(), Fatal> {
    let Some(ch_id) = self.channel.as_ref().map(|c| c.id) else { return Ok(()) };
    let mut sessions = std::mem::take(&mut self.conn.sessions);
    let mut space = self.space.take();
    self.server.store.cached(&mut space);
    let mut tx = std::mem::take(&mut self.tx);
    let server = self.server;
    let limits = server.limits();
    let max = self.conn.max_response;
    let mut deadline = u64::MAX;
    let mut result = Ok(());
    sessions.retain(|s| {
        if result.is_err() {
            return true;
        }
        if s.closed.load(std::sync::atomic::Ordering::Acquire)
            || s.channel_id.load(std::sync::atomic::Ordering::Acquire) != ch_id
        {
            return false;
        }
        let mut st = s.subs.lock().unwrap_or_else(|e| e.into_inner());
        st.tick(now, space.as_ref().unwrap());
        loop {
            tx.clear();
            tx.resize(MSG_HEADER_LEN, 0);
            let ready = st.write_next(limits, now, ch_id, max, &mut Writer::new(&mut tx), true);
            let Some(ready) = ready else { break };
            // The NotificationMessage stays in `tx` for Republish unless
            // sending changes `tx` (encryption in place, a fault instead).
            let intact = self.sent_intact(&tx);
            if !intact {
                st.keep_sent(&mut tx, false);
            }
            if let Err(e) = self.send_response(ready.request_id, &mut tx, ready.handle) {
                result = Err(e);
                return true;
            }
            if intact {
                st.keep_sent(&mut tx, true);
            }
        }
        deadline = deadline.min(st.next_deadline());
        !st.is_idle()
    });
    self.tx = tx;
    self.space = space;
    // Services may have added sessions while we iterated (not here: this
    // runs between requests), so a plain swap back is enough.
    self.conn.sessions = sessions;
    self.deadline = deadline;
    result
}
```

```rust
fn sent_intact(&self, tx: &[u8]) -> bool {
    let (policy, mode) =
        self.channel.as_ref().map(|c| (c.security.policy, c.security.mode)).unwrap_or((Policy::None, Mode::None));
    match mode {
        Mode::SignAndEncrypt => false,
        mode => {
            let sig = match mode {
                Mode::None => 0,
                _ => policy.sym_signature_len(),
            };
            let max_body = self.send_buffer as usize - MSG_HEADER_LEN - sig;
            let body_len = tx.len() - MSG_HEADER_LEN;
            !self.too_big(body_len, body_len.div_ceil(max_body).max(1))
        }
    }
}
```

**How it works:** `run_timers` takes `self.conn.sessions`, `self.space` and `self.tx` out of `self` (`std::mem::take`) so that the closure passed to `retain` can call `self.send_response` while iterating: the borrow checker would refuse a `&mut self` call while `self.conn.sessions` is borrowed. `retain` drops the sessions this connection no longer drives: closed, bound to another channel since an ActivateSession elsewhere, or idle. `sent_intact` is true when the body goes out unencrypted in a single framing pass: then the bytes in `tx` after `send_response` are still the message (the signature was appended after them). `handle_request` reads the two flags of §2.3:

```rust
let res = if std::mem::take(&mut self.conn.deferred) {
    Ok(())
} else {
    let id = self.conn.reply_to.take().unwrap_or(request_id);
    self.send_response(id, &mut tx, handle)
};
```

**Common mistakes:** holding a session's `subs` lock while sending (another connection thread that serves the same client's TransferSubscriptions would block on it for the duration of a socket write); recomputing the deadline after every request (it locks every driven session: `timers_dirty` exists to skip it when nothing changed).

## When you are done — the answer

`write_next` first calls `drop_requests_of_other_channels`: requests whose `channel_id` is not the channel now driving the session are dropped (their acknowledgement vectors recycled), never answered. A response is a message on a secure channel, framed and signed with that channel's keys and sent on its TCP connection, with the request id the client chose on that channel. The old channel may be gone (that is usually why the client reconnected), and if it is still open, its connection thread no longer drives the session (`run_timers` dropped it when the session's `channel_id` changed). The client knows this: after a reconnection it sends new Publish requests on the new channel, and a client that wants the messages it may have missed asks for them with Republish, using the available sequence numbers of the next response.

## Going further

- Main course: [module 9](../../modules/09-subscriptions.md) §2.1 and §2.7 (threading, publishing), [module 15](../../modules/15-performance-and-operations.md) §2 (`recv_with_timers`).
- Connect UaExpert to your server, subscribe to Demo.Setpoint at 100 ms, write it from another client, and watch the timestamps: server timestamp at the write, the notification's publish time at the next tick.
- Read fastua's `tests/subscriptions.rs`: the hot reload test (`notifications_follow_hot_reload`) and the index range tests go beyond this step's.
