# Solution — Step 10, subscriptions

[Statement](../steps/10-subscriptions.md) · Reference code: [`subscription.rs`](../reference/src/subscription.rs), [`services/subscription.rs`](../reference/src/services/subscription.rs), [`connection.rs`](../reference/src/connection.rs).

The reference is the state after step 10 (step 12 changes nothing here).

## Solution 10.1 — Later replies

[`Reply`](../../../course/scratch/reference/src/services/mod.rs#L70) · [`handle`](../../../course/scratch/reference/src/services/mod.rs#L79) · [`PendingPublish`](../../../course/scratch/reference/src/subscription.rs#L18)

```rust
pub enum Reply {
    /// The response is in the writer.
    Now,
    /// No response yet: the service kept the request (Publish).
    Later,
}

// in handle:
match dispatch(conn, type_id.as_ns0().unwrap_or(0), &mut r, &hdr, request_id, &mut w) {
    Ok(Reply::Now) => Some(out),
    Ok(Reply::Later) => None,
    Err(code) => Some(service_fault(hdr.handle, code)),
}
```

**How it works:** the request id (from the chunk) and the request handle (from the header) are the two numbers the client matches a response with; a `PendingPublish` keeps both, so `send_response` can answer it from anywhere in the connection, at any time.

## Solution 10.2 — The services

[`create_subscription`](../../../course/scratch/reference/src/services/subscription.rs#L18) · [`delete_subscriptions`](../../../course/scratch/reference/src/services/subscription.rs#L51) · [`create_monitored_items`](../../../course/scratch/reference/src/services/subscription.rs#L79) · [`delete_monitored_items`](../../../course/scratch/reference/src/services/subscription.rs#L149) · [`publish`](../../../course/scratch/reference/src/services/subscription.rs#L183)

**Approach, step by step:** the four create/delete services are the same shape as Write: decode, check the request, then one result per element. Publish is the odd one: it writes nothing.

```rust
pub fn create_subscription(conn: &mut Connection, s: usize, r: &mut Reader, hdr: &RequestHeader, w: &mut Writer) -> Result<Reply, u32> {
    let interval = r.f64()?;
    let lifetime = r.u32()?;
    let keep_alive = r.u32()?;
    let _max_notifications = r.u32()?;
    let _publishing_enabled = r.bool()?;
    let _priority = r.u8()?;

    // NaN fails both comparisons of clamp: map it to the minimum first.
    let interval = if interval.is_nan() { MIN_INTERVAL } else { interval.clamp(MIN_INTERVAL, MAX_INTERVAL) };
    let keep_alive = if keep_alive == 0 { 10 } else { keep_alive.min(1000) };
    // Part 4 §5.13.2.2: the lifetime is at least three keep-alive periods.
    let lifetime = lifetime.max(3 * keep_alive);

    let id = conn.server.next_subscription_id.fetch_add(1, Ordering::Relaxed);
    let sub = Subscription::new(id, Duration::from_secs_f64(interval / 1000.0), keep_alive, lifetime);
    conn.sessions[s].subscriptions.push(sub);

    begin(w, ids::CREATE_SUBSCRIPTION_RESPONSE, hdr);
    w.u32(id);
    w.f64(interval);
    w.u32(lifetime);
    w.u32(keep_alive);
    Ok(Reply::Now)
}

pub fn publish(conn: &mut Connection, s: usize, r: &mut Reader, hdr: &RequestHeader, request_id: u32, _w: &mut Writer) -> Result<Reply, u32> {
    let acks = r.array(8, |r| Ok((r.u32()?, r.u32()?)))?;
    let session = &mut conn.sessions[s];
    if session.subscriptions.is_empty() {
        return Err(status::BAD_NO_SUBSCRIPTION);
    }
    if session.publish_queue.len() >= MAX_PUBLISH_REQUESTS {
        return Err(status::BAD_TOO_MANY_PUBLISH_REQUESTS);
    }
    let ack_results = acks
        .iter()
        .map(|&(sub_id, seq)| match session.subscriptions.iter_mut().find(|x| x.id == sub_id) {
            Some(sub) => sub.acknowledge(seq),
            None => status::BAD_SUBSCRIPTION_ID_INVALID,
        })
        .collect();
    session.publish_queue.push_back(PendingPublish { request_id, handle: hdr.handle, ack_results });
    Ok(Reply::Later)
}
```

**How it works:**

- `f64::clamp` returns NaN for NaN: a client sending NaN would get a subscription that never publishes (`Duration::from_secs_f64` would even panic). Hence the explicit test.
- `keep_alive.min(1000)` also keeps `3 * keep_alive` from overflowing a `u32`.
- In `create_monitored_items`, the read lock of the address space and the mutable borrow of the session's subscription are taken together: they borrow different fields of `conn` (`conn.server` and `conn.sessions`), which Rust allows.
- An item in mode Sampling (1) samples but reports nothing: `reporting: mode == 2`.

**Common mistakes:** sending the revised interval as the *requested* one; answering a Publish at once with a keep-alive (it must wait for the cycle); reporting acknowledgement results in the next response of *another* Publish (each request carries its own results).

## Solution 10.3 — Subscriptions and items

[`MonitoredItem::sample`](../../../course/scratch/reference/src/subscription.rs#L42) · [`Subscription::new`](../../../course/scratch/reference/src/subscription.rs#L81) · [`Subscription::acknowledge`](../../../course/scratch/reference/src/subscription.rs#L101) · [`Subscription::write_publish`](../../../course/scratch/reference/src/subscription.rs#L114)

```rust
fn sample(&mut self, space: &AddressSpace) {
    let Some(dv) = space.value(&self.node) else { return };
    let changed = match &self.last {
        None => true,
        Some(last) => last.value != dv.value || last.status != dv.status,
    };
    if changed {
        if self.reporting {
            self.pending = Some(dv.clone());
        }
        self.last = Some(dv);
    }
}

fn write_publish(&mut self, w: &mut Writer, ack_results: &[u32]) {
    let notifications: Vec<(u32, DataValue)> = self
        .items
        .iter_mut()
        .filter_map(|it| {
            let mut dv = it.pending.take()?;
            apply_timestamps(&mut dv, it.timestamps, now());
            Some((it.client_handle, dv))
        })
        .collect();
    // A keep-alive carries the next sequence number without using it.
    let seq = self.seq;
    if !notifications.is_empty() {
        self.seq = self.seq.wrapping_add(1).max(1);
        self.unacked.push(seq);
        if self.unacked.len() > MAX_RETRANSMISSION {
            self.unacked.remove(0);
        }
    }
    w.u32(self.id);
    w.array(&self.unacked, |w, s| w.u32(*s));
    w.bool(false); // more notifications
    w.u32(seq);
    w.i64(now());
    if notifications.is_empty() {
        w.i32(0);
    } else {
        w.i32(1);
        let at = w.begin_extension_object(ids::DATA_CHANGE_NOTIFICATION_ENCODING);
        w.array(&notifications, |w, (handle, dv)| {
            w.u32(*handle);
            w.data_value(dv);
        });
        w.i32(0); // diagnostic infos
        w.end_extension_object(at);
    }
    w.array(ack_results, |w, c| w.u32(*c));
    w.i32(0); // diagnostic infos
}
```

**How it works:**

- Changes are detected on value and status, not on timestamps: CurrentTime changes on every sample (its value is the time), a stored value only when written.
- `pending.take()` empties the queue of one as it is sent: the next message only carries newer changes.
- `wrapping_add(1).max(1)`: sequence numbers skip 0 after wrapping ([§7.25](https://reference.opcfoundation.org/Core/Part4/v105/docs/7.25)).
- `begin_extension_object` / `end_extension_object` (step 2) write the length of the body after the fact, so the notification is written in place without a temporary buffer.

**Common mistakes:** sampling with the `last` value only when reporting (switching an item to Reporting would then report a stale change); incrementing the sequence number on keep-alives; listing acknowledged numbers in AvailableSequenceNumbers.

## Solution 10.4 — The timer

[`Connection::serve`](../../../course/scratch/reference/src/connection.rs#L47) · [`Connection::wait_for_data`](../../../course/scratch/reference/src/connection.rs#L77) · [`Connection::next_publish_in`](../../../course/scratch/reference/src/subscription.rs#L158) · [`Connection::publish_due`](../../../course/scratch/reference/src/subscription.rs#L170)

**Approach, step by step:** make the loop "wait for a request *or* the next cycle, then do whichever came", and keep the publishing logic out of the loop, in `publish_due`.

```rust
fn serve(&mut self) -> Result<(), Fatal> {
    self.handshake()?;
    loop {
        if self.wait_for_data()? {
            let frame = read_frame(&mut self.stream, self.limits.receive_buffer)?;
            match &frame.kind {
                b"OPN" => self.open_channel(&frame)?,
                b"MSG" => self.message(&frame)?,
                b"CLO" => return Ok(()),
                _ => return Err(Fatal::Protocol(status::BAD_TCP_MESSAGE_TYPE_INVALID, "unexpected message type")),
            }
        }
        self.publish_due()?;
    }
}

fn wait_for_data(&mut self) -> io::Result<bool> {
    let Some(wait) = self.next_publish_in() else { return Ok(true) };
    if wait.is_zero() {
        return Ok(false);
    }
    self.stream.set_read_timeout(Some(wait.max(Duration::from_millis(1))))?;
    let mut b = [0u8; 1];
    let r = self.stream.peek(&mut b);
    self.stream.set_read_timeout(None)?;
    match r {
        // 0 bytes: the client closed; read_frame reports it.
        Ok(_) => Ok(true),
        Err(e) if matches!(e.kind(), io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut) => Ok(false),
        Err(e) => Err(e),
    }
}
```

**How it works:**

- Without subscriptions, `wait_for_data` returns at once and `read_frame` blocks as before: steps 3 to 9 behave exactly as they did.
- Unix reports a read timeout as `WouldBlock`, Windows as `TimedOut`: matching both keeps miniua portable.
- `publish_due` walks the subscriptions with indexes rather than iterators, because a subscription may be removed (lifetime expired) and because sending a response needs `&mut self` (the channel's sequence number) while a subscription of `self.sessions` is borrowed: it encodes the response into `out` first, then calls `send_response` once the subscription is no longer used.
- A Publish request parked when its session's last subscription is deleted (DeleteSubscriptions, lifetime) gets Bad_NoSubscription at the end of the next `publish_due`, so a client never waits forever.

**Common mistakes:**

- sleeping (`thread::sleep`) until the next cycle: requests then wait up to one interval;
- leaving the read timeout set: `read_frame` fails with a timeout in the middle of a large frame;
- sampling only when a Publish request is waiting: a change that comes and goes between two Publish requests is lost; the reference samples every cycle and keeps the newest change pending;
- counting a late cycle when there is nothing to send: the lifetime counts cycles where the *client* failed to provide a Publish request, so an idle subscription with no request would otherwise die even though nothing was due.
