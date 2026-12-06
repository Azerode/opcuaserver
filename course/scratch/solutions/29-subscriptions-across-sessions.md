# Solution — Step 29, subscriptions across sessions and channels

[Statement](../steps/29-subscriptions-across-sessions.md) · Reference code: fastua's [`services/subscription.rs`](../../../crates/fastua/src/services/subscription.rs), [`services/session.rs`](../../../crates/fastua/src/services/session.rs), [`server.rs`](../../../crates/fastua/src/server.rs), [`diagnostics.rs`](../../../crates/fastua/src/diagnostics.rs). The quotes leave out the condition methods of `call` (`call_condition_method`: step 33) and the audit events of `close_session` (step 30).

## Solution 29.1 — TransferSubscriptions

[`transfer_subscriptions`](../../../crates/fastua/src/services/subscription.rs#L131) · [`take_from_other_session`](../../../crates/fastua/src/services/subscription.rs#L256) · [`write_transferred`](../../../crates/fastua/src/services/subscription.rs#L277) · [`Subscription::resend_initial_values`](../../../crates/fastua/src/subscription/mod.rs#L1094) · [`Subscription::reset_timers`](../../../crates/fastua/src/subscription/mod.rs#L1108)

**Approach, step by step:**

1. Whole-request checks, the caller's identity, one `now` for every subscription moved.
2. For each id, look in three places in turn: the caller's own session, the other live sessions, the orphans.
3. A moved subscription restarts its timers here; the connection drives the session.

```rust
pub(super) fn transfer_subscriptions(ctx: &mut Ctx, h: &RequestHeader, r: &mut Reader, w: &mut Writer) -> SResult {
    let s = session(ctx, h, true)?;
    let ids = read_ids(ctx, r)?;
    let send_initial = r.bool().map_err(decode_err)?;
    let identity = s.identity.lock().unwrap_or_else(|e| e.into_inner()).clone();
    let now = mono_ns();
    begin(w, ids::TRANSFER_SUBSCRIPTIONS_RESPONSE, h);
    w.i32(ids.len() as i32);
    for &id in &ids {
        if let Some(sub) = lock(&s).find(id) {
            // Already ours.
            write_transferred(w, sub);
            continue;
        }
        let found = take_from_other_session(ctx, &s, id, &identity).or_else(|| ctx.server.adopt(id, &identity));
        match found {
            Some(Ok(mut sub)) => {
                if send_initial {
                    sub.resend_initial_values();
                }
                sub.reset_timers(now);
                write_transferred(w, &sub);
                lock(&s).subs.push(sub);
                crate::log!("subscription {id} transferred to session {}", s.id);
            }
            Some(Err(())) => {
                w.u32(status::BAD_USER_ACCESS_DENIED);
                w.empty_array();
            }
            None => {
                w.u32(BAD_SUBSCRIPTION_ID_INVALID);
                w.empty_array();
            }
        }
    }
    w.empty_array(); // diagnosticInfos
    ctx.conn.drive(&s);
    Ok(())
}
```

```rust
fn take_from_other_session(ctx: &Ctx, s: &Arc<Session>, id: u32, identity: &str) -> Option<Result<Subscription, ()>> {
    for other in ctx.server.sessions() {
        if Arc::ptr_eq(&other, s) {
            continue;
        }
        let mut os = lock(&other);
        if !os.subs.iter().any(|x| x.id == id) {
            continue;
        }
        if **other.identity.lock().unwrap_or_else(|e| e.into_inner()) != *identity {
            return Some(Err(()));
        }
        let sub = os.remove(id).unwrap();
        // The old session learns where its subscription went.
        os.status_change(id, sub.sequence(), GOOD_SUBSCRIPTION_TRANSFERRED);
        return Some(Ok(sub));
    }
    None
}
```

**How it works:** the result for each id is written as soon as it is known: status and available sequence numbers (`write_transferred`), or a status and an empty array. `lock(&s).find(id)` is a temporary guard, released at the end of the `if let`: by the time `take_from_other_session` locks another session, the caller's lock is free (§2.1 of the statement). The identity compared is the session's user (`anonymous`, `user:<name>`, `x509:<thumbprint>`, step 26), not its id. `resend_initial_values` (step 27) clears `sampled` on every item and resets the groups' blocks so the next pass samples everything; `reset_timers` restarts the publishing timer from now and clears the lifetime counter.

**Common mistakes:** searching the caller's own session in `take_from_other_session` (it would remove the subscription and push it back, with a status change to itself); writing the result after `lock(&s).subs.push(sub)` while still holding the guard of `find` (a deadlock: the same mutex twice).

## Solution 29.2 — Orphans and CloseSession

[`Server::orphan`](../../../crates/fastua/src/server.rs#L741) · [`Server::adopt`](../../../crates/fastua/src/server.rs#L751) · [`Server::expire_sessions`](../../../crates/fastua/src/server.rs#L660) · [`close_session`](../../../crates/fastua/src/services/session.rs#L589) · [`bind`](../../../crates/fastua/src/services/session.rs#L572)

```rust
pub fn orphan(&self, identity: Arc<str>, subs: Vec<Subscription>) {
    let now = self.uptime_ms();
    let mut orphans = self.orphans.lock().unwrap_or_else(|e| e.into_inner());
    for sub in subs {
        let expires_ms = now + sub.lifetime_ms() as u64;
        orphans.push(Orphan { identity: identity.clone(), expires_ms, sub });
    }
}

pub fn adopt(&self, id: u32, identity: &str) -> Option<Result<Subscription, ()>> {
    let mut orphans = self.orphans.lock().unwrap_or_else(|e| e.into_inner());
    let i = orphans.iter().position(|o| o.sub.id == id)?;
    if &*orphans[i].identity != identity {
        return Some(Err(()));
    }
    Some(Ok(orphans.swap_remove(i).sub))
}
```

`close_session`, now complete but for its audit event (step 30):

```rust
pub(super) fn close_session(ctx: &mut Ctx, h: &RequestHeader, r: &mut Reader, w: &mut Writer) -> SResult {
    let s = session(ctx, h, false)?;
    let delete_subscriptions = r.bool().map_err(decode_err)?;
    if s.channel_id.load(Ordering::Acquire) != ctx.channel_id {
        return Err(status::BAD_SECURE_CHANNEL_ID_INVALID);
    }
    ctx.server.remove_session(&s.token);
    let subs = std::mem::take(&mut s.subs.lock().unwrap_or_else(|e| e.into_inner()).subs);
    if !delete_subscriptions && !subs.is_empty() {
        // Kept for TransferSubscriptions until their lifetime ends (Part 4 §5.6.4).
        let identity = s.identity.lock().unwrap_or_else(|e| e.into_inner()).clone();
        ctx.server.orphan(identity, subs);
    }
    *ctx.session = None;
    begin(w, ids::CLOSE_SESSION_RESPONSE, h);
    Ok(())
}
```

And the end of `bind` (ActivateSession, step 26):

```rust
    s.activated.store(true, Ordering::Release);
    if !s.subs.lock().unwrap_or_else(|e| e.into_inner()).is_idle() {
        // The subscriptions follow the session to this channel.
        ctx.conn.drive(s);
    }
```

**How it works:** `orphan` stamps each subscription with its expiry in the server's uptime milliseconds; `expire_sessions`, run every second by the sweeper thread, ends with `orphans.retain(|o| o.expires_ms > now)`: dropping an expired orphan runs `Subscription`'s `Drop`, which keeps CurrentSubscriptionCount right. With `deleteSubscriptions = true`, `subs` is simply dropped at the end of `close_session`. In `bind`, the session's `channel_id` already names the new channel: the old connection's `run_timers` sees the change at its next pass and stops driving the session (`retain` in step 28), the new one starts with `drive`.

**Common mistakes:** orphaning subscriptions of a session that **timed out** (§5.6.4 keeps them only on an explicit CloseSession without deletion; a timed-out session's subscriptions have already lived past their lifetime, since a session times out only when no request at all arrives); driving the session in `bind` only when it was not active before (a reactivation on a new channel is exactly the case that needs it).

## Solution 29.3 — Cancel

[`cancel`](../../../crates/fastua/src/services/subscription.rs#L650) · [`SessionSubs::cancel`](../../../crates/fastua/src/subscription/publish.rs#L129)

```rust
pub(super) fn cancel(ctx: &mut Ctx, h: &RequestHeader, r: &mut Reader, w: &mut Writer) -> SResult {
    let s = session(ctx, h, true)?;
    let handle = r.u32().map_err(decode_err)?;
    let count = lock(&s).cancel(handle);
    if count > 0 {
        ctx.conn.drive(&s);
    }
    begin(w, ids::CANCEL_RESPONSE, h);
    w.u32(count);
    Ok(())
}
```

**How it works:** step 27's `SessionSubs::cancel` gives each matching request the deadline `CANCELLED` and moves it to the front; `drive` sets `timers_dirty`, so the connection recomputes its deadline, finds 0 (`next_deadline` returns 0 when the front request is answerable now), and `run_timers` answers each cancelled request with its own handle, right after the Cancel response.

**Common mistakes:** cancelling by request id instead of request handle (the handle is the client's own number for the request; the request id belongs to the secure channel layer).

## Solution 29.4 — Call and the Server methods

[`call`](../../../crates/fastua/src/services/subscription.rs#L666) · [`call_method`](../../../crates/fastua/src/services/subscription.rs#L702) · [`check_method_of`](../../../crates/fastua/src/services/subscription.rs#L764) · [`call_server_method`](../../../crates/fastua/src/services/subscription.rs#L777) · [`subscription_argument`](../../../crates/fastua/src/services/subscription.rs#L804) · [`Subscription::handles`](../../../crates/fastua/src/subscription/mod.rs#L330)

```rust
pub(super) fn call(ctx: &mut Ctx, h: &RequestHeader, r: &mut Reader, w: &mut Writer) -> SResult {
    let s = session(ctx, h, true)?;
    let n = r.length(5).map_err(decode_err)?.unwrap_or(0);
    check_count(ctx, n)?;
    let space = ctx.server.store.cached(ctx.space);
    let mut resend = false;
    begin(w, ids::CALL_RESPONSE, h);
    w.i32(n as i32);
    for _ in 0..n {
        let object = r.node_id().map_err(decode_err)?;
        let method = r.node_id().map_err(decode_err)?;
        let args = r.array(1, |r| r.variant()).map_err(decode_err)?;
        match call_method(&s, space, &object, &method, &args, &mut resend) {
            Ok(outputs) => {
                w.u32(status::GOOD);
                w.empty_array(); // inputArgumentResults
                w.empty_array(); // inputArgumentDiagnosticInfos
                w.i32(outputs.len() as i32);
                for v in &outputs {
                    w.variant(v);
                }
            }
            Err((code, arg_results)) => {
                w.u32(code);
                write_codes(w, arg_results.into_iter());
                w.empty_array(); // outputArguments
            }
        }
    }
    w.empty_array(); // diagnosticInfos
    if resend {
        ctx.conn.drive(&s);
    }
    Ok(())
}
```

Without the condition methods (step 33), `call_method` is two lines:

```rust
fn call_method(s: &Session, space: &AddressSpace, object: &NodeId, method: &NodeId, args: &[Variant], resend: &mut bool) -> CallResult {
    check_method_of(space, object, method)?;
    call_server_method(s, method, args, resend)
}
```

```rust
fn check_method_of(space: &AddressSpace, object: &NodeId, method: &NodeId) -> Result<(), (u32, Vec<u32>)> {
    let fail = |code| Err((code, Vec::new()));
    let Some(o) = space.find(object) else { return fail(status::BAD_NODE_ID_UNKNOWN) };
    let Some(m) = space.find(method) else { return fail(BAD_METHOD_INVALID) };
    if !matches!(space.node(m).kind, NodeKind::Method { .. })
        || !space.node(o).refs.iter().any(|r| r.forward && r.type_id == ids::HAS_COMPONENT && r.target == m)
    {
        return fail(BAD_METHOD_INVALID);
    }
    Ok(())
}
```

```rust
fn call_server_method(s: &Session, method: &NodeId, args: &[Variant], resend: &mut bool) -> CallResult {
    let fail = |code| Err((code, Vec::new()));
    match method.as_ns0() {
        Some(ids::SERVER_GET_MONITORED_ITEMS) | Some(ids::SERVER_RESEND_DATA) => {
            let id = subscription_argument(args)?;
            let mut st = lock(s);
            let Some(sub) = st.find(id) else { return fail(BAD_SUBSCRIPTION_ID_INVALID) };
            if method.as_ns0() == Some(ids::SERVER_RESEND_DATA) {
                sub.resend_initial_values();
                *resend = true;
                return Ok(Vec::new());
            }
            let (server, client) = sub.handles();
            let array = |v: Vec<u32>| {
                Variant::Array(Box::new(VariantArray {
                    type_id: builtin::UINT32,
                    items: v.into_iter().map(Variant::UInt32).collect(),
                    dims: None,
                }))
            };
            Ok(vec![array(server), array(client)])
        }
        _ => fail(BAD_METHOD_INVALID),
    }
}
```

**How it works:** `check_method_of` works on node indexes (`space.find`, step 17): the method must be a forward HasComponent target of the object, which is how namespace 0 attaches GetMonitoredItems and ResendData to the Server object. A `CallResult` error carries the status and the per-argument results; success carries the outputs, written as Variants. `resend` is a flag rather than a `drive` inside `call_server_method` because the session's `subs` lock is held there: `call` drives the session after writing the response, with no lock held.

**Common mistakes:** looking the session's subscription up with `find` on a clone of the subscription list (`find` must be on the session's own `SessionSubs`, under its lock, or ResendData would mark a copy); returning outputs for a failed call (the output array must be empty).

## Solution 29.5 — Subscription diagnostics

[`Subscription::track`](../../../crates/fastua/src/subscription/mod.rs#L177) · [`Subscription::write_diagnostics`](../../../crates/fastua/src/subscription/mod.rs#L237)

```rust
pub fn track(&mut self, d: &Arc<crate::diagnostics::Diagnostics>) {
    crate::diagnostics::inc(&d.current_subscriptions);
    crate::diagnostics::inc(&d.cumulated_subscriptions);
    self.diagnostics = Some(d.clone());
}
```

```rust
impl Drop for Subscription {
    fn drop(&mut self) {
        if let Some(d) = &self.diagnostics {
            crate::diagnostics::dec(&d.current_subscriptions);
        }
    }
}
```

```rust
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
```

**How it works:** the counters are `AtomicU32`s with `Relaxed` increments: diagnostics need no ordering with anything else. `dec` never goes below zero (a compare-exchange loop), so a race between a drop and a read can never show 4 294 967 295 subscriptions. In `diagnostics.rs`, `array(SUBSCRIPTIONS_ARRAY)` walks the live sessions, locks each one's `subs` in turn, and encodes one ExtensionObject per subscription (`w.node_id(&s.id)` then `write_diagnostics`). The `PublishingIntervalCount` field of the summary is CurrentSubscriptionCount as well: every subscription has its own publishing interval.

**Common mistakes:** a subscription counted twice after a transfer (calling `track` again on the moved subscription).

## When you are done — the answer

The available sequence numbers are the messages the server still holds, so 7 and 8. The client compares them with what it received: it has 7, so it acknowledges it in its next Publish request, and it asks Republish for 8, which it never received. Its data then has no gap: the values of message 8 arrive, in order, before those of the next new message. If the server dropped the retransmission queue on transfer, the available list would be empty, Republish of 8 would answer Bad_MessageNotAvailable, and the notifications of message 8 (value changes that the item queues no longer hold, since they were moved into that message) would be lost for good. That is why fastua moves the `Subscription` whole, retransmission queue included, and why `write_transferred` lists `available()`.

## Going further

- Main course: [module 9](../../modules/09-subscriptions.md) for the engine, [module 10](../../modules/10-events-and-methods.md) §1.4 for Call, [module 5](../../modules/05-sessions.md) for sessions and channels.
- Kill the TCP connection of a UaExpert client subscribed to your server (for example by restarting the network interface) and watch it reconnect: does it reactivate its session or create a new one and transfer?
- Read fastua's `transfer_to_another_session` and `methods_cancel_index_ranges_and_capabilities` tests in [`tests/subscriptions.rs`](../../../crates/fastua/tests/subscriptions.rs): they run the same scenarios with an event item in the subscription.
