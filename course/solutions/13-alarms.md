# Solutions — Module 13, alarms and conditions

[Statements](../modules/13-alarms.md) · `cargo course solution <id>` prints the reference code.

## Solution 13.1

**Limit levels with a deadband** · [`Condition::level_of`](../../crates/fastua/src/alarms.rs#L484)

**Approach, step by step:**

1. Define `above(limit, keep)`: reached if `f ≥ limit`, or kept if `keep && f > limit - deadband`. `below` mirrors it.
2. For each configured limit from HighHigh to Low, compute `keep` from `cur` and return the level if reached.
3. Off-normal and dialog kinds use their own rule; otherwise return Normal.

```rust
fn level_of(cfg: &AlarmConfig, f: f64, cur: Level) -> Level {
    match &cfg.kind {
        AlarmKind::Dialog { .. } => {
            if f < 0.0 {
                Level::Off
            } else {
                Level::Normal
            }
        }
        AlarmKind::OffNormal { normal } => {
            if f != *normal {
                Level::Off
            } else {
                Level::Normal
            }
        }
        AlarmKind::Limit { low_low, low, high, high_high } => {
            let db = cfg.deadband;
            let above = |l: &Option<f64>, keep: bool| l.is_some_and(|l| f >= l || (keep && f > l - db));
            let below = |l: &Option<f64>, keep: bool| l.is_some_and(|l| f <= l || (keep && f < l + db));
            if above(high_high, cur == Level::HighHigh) {
                Level::HighHigh
            } else if above(high, matches!(cur, Level::High | Level::HighHigh)) {
                Level::High
            } else if below(low_low, cur == Level::LowLow) {
                Level::LowLow
            } else if below(low, matches!(cur, Level::Low | Level::LowLow)) {
                Level::Low
            } else {
                Level::Normal
            }
        }
    }
}
```

How it works:

- **Most severe first.** The `if` chain tests HighHigh before High and LowLow before Low, so a value above both high limits is HighHigh. The limits are `Option`s: an absent limit is never reached (`is_some_and`).
- **Hysteresis.** Entering a level needs the limit itself (`f ≥ l`); staying needs only `f > l - db`. `keep` is true for the level the alarm is in, and for High also when the alarm is in HighHigh: coming down from HighHigh to 92 with High = 80 and a deadband of 2 is High, but at 94 with HighHigh = 95 it stays HighHigh. Without this, a noisy value around a limit would raise and clear the alarm at every sample, each time a new occurrence for the operator.
- `levels_with_deadband` walks through these cases: 79 stays High (inside 80 − 2), 77 is Normal, 5 is Low, −1 LowLow.
- **Off-normal and dialog** have no deadband: their value is usually a Boolean or an enumeration, where "close to normal" has no meaning.
- The function is associated (no `self`): it depends only on the configuration and the current level, which makes it testable alone.

**Common mistakes:**

- Treating a limit that is not configured as 0: skip it.

## Solution 13.2

**Evaluating a value** · [`Condition::evaluate`](../../crates/fastua/src/alarms.rs#L520)

**Approach, step by step:**

1. Read the configuration, then lock the state.
2. Steps 1 to 3: value as f64, quality, new level; return if nothing changed.
3. Step 4: the dialog case.
4. Steps 5 to 7: new occurrence (with a branch if needed), silence, latch, acknowledgement, OneShot shelve.
5. Step 8: message and event.

```rust
pub fn evaluate(&self, value: &Variant, code: u32, source_ts: i64) {
    let f = match value {
        Variant::Boolean(b) => *b as u8 as f64,
        v => match crate::value::variant_as_f64(v) {
            Some(f) => f,
            None => return,
        },
    };
    let cfg = self.config();
    let mut st = self.lock();
    let quality = code & 0xFFFF_0000;
    let quality_changed = quality != st.quality;
    st.quality = quality;
    st.quality_ts = source_ts;
    // A bad value says nothing about the process: keep the state.
    let level = if status::is_good(code) || code & 0xC000_0000 == 0x4000_0000 {
        Self::level_of(&cfg, f, st.level)
    } else {
        st.level
    };
    if level == st.level && !quality_changed {
        return;
    }
    if let AlarmKind::Dialog { prompt, options, .. } = &cfg.kind {
        let was = st.level;
        st.level = level;
        st.severity = cfg.severity;
        if level != was {
            st.active_ts = now_ticks();
        }
        st.message = if level == Level::Off {
            prompt.clone()
        } else {
            // Answered (Respond, or the application wrote the answer).
            st.last_response = f as i32;
            let answer = options.get(f as usize).map_or("", String::as_str);
            format!("{}: {answer}", cfg.message.as_deref().unwrap_or(prompt))
        };
        self.emit(&mut st, &cfg);
        return;
    }
    let was = st.level;
    let now = now_ticks();
    let rank = |l: Level| match l {
        Level::Normal => 0,
        Level::High | Level::Low | Level::Off => 1,
        Level::HighHigh | Level::LowLow => 2,
    };
    let new_occurrence =
        level != was && (rank(level) > rank(was) || (rank(level) > 0 && rank(was) > 0 && rank(level) >= rank(was)));
    if was == Level::Normal && level != Level::Normal && st.enabled && (!st.acked || !st.confirmed) {
        // Active again while the previous occurrence still waits for
        // its operator: that occurrence becomes a branch. (A more
        // severe limit is the same occurrence.)
        self.branch(&mut st, &cfg);
    }
    st.level = level;
    if new_occurrence {
        // A new occurrence sounds again.
        st.silenced = (false, now);
        if cfg.latching && !st.latched.0 {
            st.latched = (true, now);
        }
    }
    if level == Level::Normal && was != Level::Normal && st.shelving == Shelving::OneShot {
        // A one-shot shelve lasts until the alarm returns to normal.
        st.set_shelving(Shelving::Unshelved, now);
    }
    if level != was {
        st.active_ts = now;
        if new_occurrence {
            // Newly active or more severe: to be acknowledged again.
            st.acked = false;
            st.confirmed = false;
            st.acked_ts = now;
            st.confirmed_ts = now;
        }
    }
    st.severity = cfg.severity;
    st.message = match (&cfg.message, level.state(), level) {
        (Some(m), _, Level::Normal) => format!("{m}: back to normal"),
        (Some(m), Some((_, name)), _) => format!("{m}: {name}"),
        (Some(m), None, _) => m.clone(),
        (None, _, Level::Normal) => format!("{} back to normal", self.source_name),
        (None, Some((_, name)), _) => format!("{} {name} limit", self.source_name),
        (None, None, _) => format!("{} off normal", self.source_name),
    };
    self.emit(&mut st, &cfg);
}
```

How it works:

- **Lock order.** The configuration is cloned under its own mutex before the state mutex is taken, so the two are never held in the other order (a reload calls `set_config` without the state lock).
- **Quality.** The quality is updated even when the level does not change, and a quality change alone emits an event: the condition's `Quality` field is part of what the operator sees. A Bad value (neither Good nor Uncertain) keeps the level: a sensor failure must not clear a high alarm.
- **Early return.** The common case, a write that changes neither level nor quality, takes the lock, compares and returns: no event, no allocation.
- **Rank and occurrence.** The rank orders severity regardless of the side. Normal → High, High → HighHigh and High → Low are new occurrences (the operator must look again); HighHigh → High is not (the situation improves, and the event still reports the new level). The test `branches` checks that 90 → 99 (High → HighHigh) does not create a branch, and that Normal → Low while the previous occurrence is still unacknowledged makes that occurrence a branch (the refresh then reports two events).
- **Branch before overwrite.** The branch is made from the state *before* the new level is written, so it keeps the old occurrence (its level, its unacknowledged state, its EventId).
- **Silence and latch.** A new occurrence clears Silence (the horn sounds again) and sets the latch. `active()` includes the latch, so a latched alarm reports Active after its value returns to normal (`suppression_service_silence_latch`).
- **One-shot shelving ends** when the alarm leaves an active level for Normal; the transition id is recorded for the event.
- **Dialog.** A negative value is the question; a non-negative one is the answer, stored as `LastResponse`. The Respond method (13.7) writes the answer into the variable, so the same path closes the dialog whether the operator answers through OPC UA or the application writes the variable itself.

**Common mistakes:**

- Changing the level on a Bad value: a Bad value says nothing about the process, the level is kept.

## Solution 13.3

**Acknowledge, confirm, comment** · [`Condition::on_event`](../../crates/fastua/src/alarms.rs#L651), [`Condition::acknowledge`](../../crates/fastua/src/alarms.rs#L829), [`Condition::confirm`](../../crates/fastua/src/alarms.rs#L844), [`Condition::add_comment`](../../crates/fastua/src/alarms.rs#L821)

**Approach, step by step:**

1. `on_event`: refuse if disabled; find the occurrence (current or branch) by EventId; run `f` on its state; build its event; remove a branch that no longer needs to be retained; emit.
2. `acknowledge`/`confirm`: through `on_event`, check the state, set it, store the comment with the same time.
3. `add_comment`: through `on_event`, store the comment.

```rust
fn on_event(&self, event_id: &[u8], user: &str, f: impl FnOnce(&mut State) -> Result<(), u32>) -> Result<(), u32> {
    let cfg = self.config();
    let mut st = self.lock();
    if !st.enabled {
        return Err(BAD_CONDITION_DISABLED);
    }
    if !st.event_id.is_empty() && *st.event_id == *event_id {
        f(&mut st)?;
        st.user = user.to_string();
        self.emit(&mut st, &cfg);
        return Ok(());
    }
    let i = st.branches.iter().position(|b| *b.st.event_id == *event_id).ok_or(BAD_EVENT_ID_UNKNOWN)?;
    let b = &mut st.branches[i];
    f(&mut b.st)?;
    b.st.user = user.to_string();
    b.st.last_severity = b.st.severity;
    let ev = self.event(&mut b.st, &cfg, false, Some(&b.id));
    if !b.st.retain_branch() {
        st.branches.remove(i);
    }
    self.bus.emit(ev);
    Ok(())
}

pub fn acknowledge(&self, event_id: &[u8], comment: &str, user: &str) -> Result<(), u32> {
    self.on_event(event_id, user, |st| {
        if st.acked {
            return Err(BAD_CONDITION_BRANCH_ALREADY_ACKED);
        }
        st.acked = true;
        st.acked_ts = now_ticks();
        if !comment.is_empty() {
            st.comment = comment.to_string();
            st.comment_ts = st.acked_ts;
        }
        Ok(())
    })
}

pub fn confirm(&self, event_id: &[u8], comment: &str, user: &str) -> Result<(), u32> {
    self.on_event(event_id, user, |st| {
        if st.confirmed {
            return Err(BAD_CONDITION_BRANCH_ALREADY_CONFIRMED);
        }
        st.confirmed = true;
        st.confirmed_ts = now_ticks();
        if !comment.is_empty() {
            st.comment = comment.to_string();
            st.comment_ts = st.confirmed_ts;
        }
        Ok(())
    })
}

pub fn add_comment(&self, event_id: &[u8], comment: &str, user: &str) -> Result<(), u32> {
    self.on_event(event_id, user, |st| {
        st.comment = comment.to_string();
        st.comment_ts = now_ticks();
        Ok(())
    })
}
```

How it works:

- **EventId as a handle.** The operator acts on what they saw. The condition's last EventId names the current occurrence; each branch's last EventId names that branch. Any other id, including an older event of the same occurrence, is `BadEventIdUnknown`: in `limit_alarm_acknowledge_and_refresh`, the event of High is superseded by the event of HighHigh, and acknowledging the old one fails. The empty check avoids matching a condition that never emitted.
- **`f` returns a Result**, so the checks (already acknowledged, already confirmed) happen inside the lock, on the right state, before anything is changed or reported.
- **Branch events.** After the change, the branch reports its new state with its own BranchId and a new EventId (so the operator can confirm with the id of the acknowledgement event, as the integration test does). When it is both acknowledged and confirmed, `retain_branch()` is false: the event says Retain false and the branch is removed. The event is built before the removal (it borrows the branch) and emitted after.
- **Comments.** Acknowledge and Confirm store a comment only when one is given, with the same timestamp as the state change, so `Comment.SourceTimestamp` and `AckedState.TransitionTime` agree. AddComment always sets it.
- The integration test also checks `ClientUserId`: the anonymous session's identity, recorded by `on_event`.

**Common mistakes:**

- Using a fresh timestamp for the comment: it must equal the state change time.

## Solution 13.4

**Shelving** · [`Condition::shelve`](../../crates/fastua/src/alarms.rs#L678), [`Condition::tick`](../../crates/fastua/src/alarms.rs#L787)

**Approach, step by step:**

1. `shelve`: check the request (duration rules for timed), set the shelving state and end time, set the message, emit.
2. `tick(now)`: if timed-shelved and `now` passed the end, unshelve with the expiry message and emit.

```rust
pub fn shelve(&self, req: ShelveRequest, comment: &str, user: &str) -> Result<(), u32> {
    let cfg = self.config();
    let mut st = self.lock();
    if !st.enabled {
        return Err(BAD_CONDITION_DISABLED);
    }
    let now = now_ticks();
    let to = match (st.shelving, req) {
        (Shelving::Unshelved, ShelveRequest::Unshelve) => return Err(BAD_CONDITION_NOT_SHELVED),
        (Shelving::Timed(_), ShelveRequest::Timed(_)) | (Shelving::OneShot, ShelveRequest::OneShot) => {
            return Err(BAD_CONDITION_ALREADY_SHELVED)
        }
        (_, ShelveRequest::Timed(ms)) => {
            if !(ms > 0.0 && ms.is_finite()) || cfg.max_time_shelved_ms.is_some_and(|m| ms > m) {
                return Err(BAD_SHELVING_TIME_OUT_OF_RANGE);
            }
            Shelving::Timed(now.saturating_add((ms * 10_000.0) as i64))
        }
        (_, ShelveRequest::OneShot) => Shelving::OneShot,
        (_, ShelveRequest::Unshelve) => Shelving::Unshelved,
    };
    st.set_shelving(to, now);
    st.user = user.to_string();
    if !comment.is_empty() {
        st.comment = comment.to_string();
        st.comment_ts = now;
    }
    st.message = match to {
        Shelving::Unshelved => format!("{}Alarm unshelved", self.source_name),
        Shelving::OneShot => format!("{}Alarm shelved until it returns to normal", self.source_name),
        Shelving::Timed(_) => format!("{}Alarm shelved", self.source_name),
    };
    self.emit(&mut st, &cfg);
    Ok(())
}

fn tick(&self, now: i64) {
    let cfg = self.config();
    let mut st = self.lock();
    if let Shelving::Timed(until) = st.shelving {
        if until <= now {
            st.set_shelving(Shelving::Unshelved, now);
            st.message = format!("{}Alarm shelving time expired", self.source_name);
            self.emit(&mut st, &cfg);
        }
    }
}
```

How it works:

- **A match on (current, requested)** expresses the state machine: Unshelve when unshelved is `BadConditionNotShelved`; the same shelving again is `BadConditionAlreadyShelved`; every other pair is a valid transition (TimedShelved ↔ OneShotShelved included). `set_shelving` records the transition's id and name from `Shelving::transition`.
- **Duration check.** `!(ms > 0.0 && ms.is_finite())` refuses 0, negatives, NaN (every comparison with NaN is false) and infinity in one expression. `shelving` checks 0 and 120 s against a 60 s maximum.
- **Absolute end.** The shelve stores the time it ends rather than a countdown; `event` reports the remaining time (`UnshelveTime`) from it, and `tick` compares it with the clock. `saturating_add` keeps a huge duration from wrapping into the past.
- **Expiry.** `tick` runs once a second on every condition; an expired timed shelve goes back to Unshelved with its own message. The test calls it with the current time (still shelved) and 2 s later (unshelved, transition TimedShelvedToUnshelved). OneShot ends in `evaluate`, not here.
- Shelving changes what the operator sees (`SuppressedOrShelved`), not the alarm's state: a shelved alarm still evaluates its value and still emits events, and the client decides how to show them.

**Common mistakes:**

- Converting ms to ticks with `× 1 000`: a tick is 100 ns, so ms × 10 000.

## Solution 13.5

**Branches and ConditionRefresh** · [`State::retain`](../../crates/fastua/src/alarms.rs#L264), [`State::retain_branch`](../../crates/fastua/src/alarms.rs#L269), [`Condition::branch`](../../crates/fastua/src/alarms.rs#L611), [`Condition::refresh_events`](../../crates/fastua/src/alarms.rs#L630), [`Alarms::refresh`](../../crates/fastua/src/alarms.rs#L930)

**Approach, step by step:**

1. `retain`: enabled, and active or not acknowledged or not confirmed. `retain_branch`: enabled, and not acknowledged or not confirmed.
2. `branch`: take branches out, clone the state with a new branch id, put branches back with the new one.
3. `refresh_events`: the events of the condition and its branches, targeted.
4. `Alarms::refresh`: collect the conditions, then emit RefreshStart, each condition's events, RefreshEnd.

```rust
fn retain(&self) -> bool {
    self.enabled && (self.active() || !self.acked || !self.confirmed)
}

fn retain_branch(&self) -> bool {
    self.enabled && (!self.acked || !self.confirmed)
}

fn branch(&self, st: &mut State, cfg: &AlarmConfig) {
    let ns = self.id.namespace();
    let id = NodeId::String(
        ns,
        format!("__branch/{}", BRANCH_COUNTER.fetch_add(1, std::sync::atomic::Ordering::Relaxed)).into(),
    );
    let branches = std::mem::take(&mut st.branches);
    let mut b = st.clone();
    st.branches = branches;
    let ev = self.event(&mut b, cfg, false, Some(&id));
    if st.branches.len() >= MAX_BRANCHES {
        st.branches.remove(0);
    }
    st.branches.push(Branch { id, st: b });
    self.bus.emit(ev);
}

fn refresh_events(&self, target: (u32, u32), out: &mut Vec<Event>) {
    let cfg = self.config();
    let mut st = self.lock();
    let st = &mut *st;
    if st.retain() {
        let mut ev = self.event(st, &cfg, true, None);
        ev.target = Some(target);
        out.push(ev);
    }
    for b in &mut st.branches {
        if b.st.retain_branch() {
            let mut ev = self.event(&mut b.st, &cfg, true, Some(&b.id));
            ev.target = Some(target);
            out.push(ev);
        }
    }
}

pub fn refresh(&self, bus: &EventBus, target: (u32, u32)) {
    let server = NodeId::ns0(ids::SERVER);
    let mut start = Event::new(REFRESH_START_EVENT_TYPE, server.clone(), "Server", "", 100);
    start.target = Some(target);
    bus.emit(start);
    let conds: Vec<Arc<Condition>> = self.lock().values().cloned().collect();
    let mut events = Vec::new();
    for c in conds {
        c.refresh_events(target, &mut events);
    }
    for ev in events {
        bus.emit(ev);
    }
    let mut end = Event::new(REFRESH_END_EVENT_TYPE, server, "Server", "", 100);
    end.target = Some(target);
    bus.emit(end);
}
```

How it works:

- **Retention.** The main condition is retained while active or waiting for the operator; a branch is never active (it is a past occurrence), so only the operator's part counts. Both require the condition to be enabled.
- **Copy without the list.** `State` derives `Clone`, but cloning it with its `branches` would nest every older branch inside the new one. `mem::take` leaves an empty vector in the state for the clone, then puts the list back.
- **Identity.** The BranchId is a string NodeId in the condition's namespace, numbered by a global atomic counter, so it is unique across conditions and never reused. The event is built from the branch's copy, which gets its own EventId: the copy's EventId is the one Acknowledge will name.
- **Cap.** Beyond 64 branches, the oldest is dropped: an alarm that toggles while nobody acknowledges must not grow memory without bound.
- **Refresh with `keep_id`.** The refresh reports each retained state with its current EventId, so an operator who acknowledges from the refreshed view names the right occurrence. A new id would invalidate the one other clients hold.
- **Target.** Every refresh event carries `(subscription, item)`; the event items deliver an event with a target only to that subscription, and to that item when it is not 0 (ConditionRefresh2). Other clients are not flooded by one client's refresh.
- **Lock discipline.** `Alarms::refresh` clones the `Arc`s out of the map and releases its lock before taking each condition's lock; `refresh_events` collects into a vector and the events are emitted after, outside the condition's lock. The test `limit_alarm_acknowledge_and_refresh` expects exactly four events: RefreshStart, the two retained conditions, RefreshEnd.

**Common mistakes:**

- Including conditions that are not retained in a refresh.

## Solution 13.6

**State flags and Enable** · [`State::suppressed_or_shelved`](../../crates/fastua/src/alarms.rs#L260), [`Condition::set_state`](../../crates/fastua/src/alarms.rs#L740), [`Condition::enable`](../../crates/fastua/src/alarms.rs#L799)

**Approach, step by step:**

1. `suppressed_or_shelved`: suppressed, or shelving state not Unshelved.
2. `set_state`: map the method to the flag and message, set it, store the comment, emit.
3. `enable`: refuse if already in that state; set the flag, time, user and message; build the event; on Disable clear the branches; emit.

```rust
fn suppressed_or_shelved(&self) -> bool {
    self.shelving != Shelving::Unshelved || self.suppressed.0 || self.out_of_service.0
}

pub fn set_state(&self, method: u32, comment: &str, user: &str) -> Result<(), u32> {
    let cfg = self.config();
    let mut st = self.lock();
    if !st.enabled {
        return Err(BAD_CONDITION_DISABLED);
    }
    let now = now_ticks();
    let name = &self.source_name;
    let (slot, on, message) = match method {
        SUPPRESS | SUPPRESS2 => (&mut st.suppressed, true, format!("{name}Alarm suppressed")),
        UNSUPPRESS | UNSUPPRESS2 => (&mut st.suppressed, false, format!("{name}Alarm unsuppressed")),
        REMOVE_FROM_SERVICE | REMOVE_FROM_SERVICE2 => {
            (&mut st.out_of_service, true, format!("{name}Alarm removed from service"))
        }
        PLACE_IN_SERVICE | PLACE_IN_SERVICE2 => {
            (&mut st.out_of_service, false, format!("{name}Alarm placed in service"))
        }
        SILENCE => (&mut st.silenced, true, format!("{name}Alarm silenced")),
        _ => {
            // Reset: only a latched alarm whose cause has cleared.
            if !st.latched.0 || st.level != Level::Normal {
                return Err(BAD_INVALID_STATE);
            }
            (&mut st.latched, false, format!("{name}Alarm reset"))
        }
    };
    if slot.0 == on {
        return Ok(());
    }
    *slot = (on, now);
    st.message = message;
    st.user = user.to_string();
    if !comment.is_empty() {
        st.comment = comment.to_string();
        st.comment_ts = now;
    }
    self.emit(&mut st, &cfg);
    Ok(())
}

pub fn enable(&self, on: bool, user: &str) -> Result<(), u32> {
    let cfg = self.config();
    let mut st = self.lock();
    if st.enabled == on {
        return Err(if on { BAD_CONDITION_ALREADY_ENABLED } else { BAD_CONDITION_ALREADY_DISABLED });
    }
    st.enabled = on;
    st.enabled_ts = now_ticks();
    st.user = user.to_string();
    st.message = format!("{}Alarm {}", self.source_name, if on { "enabled" } else { "disabled" });
    // The disabling event is reported (with Retain false) before the
    // condition goes quiet.
    st.last_severity = st.severity;
    let ev = self.event(&mut st, &cfg, false, None);
    if !on {
        // A disabled condition has no branches (Part 9 §5.5.4).
        st.branches.clear();
    }
    self.bus.emit(ev);
    Ok(())
}
```

How it works:

- **One shape for four flags.** Each flag is a `(bool, i64)` pair (value and transition time). The `match` picks a mutable reference to the flag, the target value and the message; the rest of the function is common. Silence has no "unsilence" method: it is cleared by a new occurrence (13.2).
- **Idempotent.** Suppressing a suppressed alarm returns Good and reports nothing, which keeps a client that repeats a call from producing events.
- **Reset** applies only to a latched alarm whose level is back to Normal: resetting while the cause is present would hide it, and the spec reserves Reset for latched alarms. `suppression_service_silence_latch` checks both refusals.
- **SuppressedOrShelved** is the summary flag clients filter on to hide alarms from the main list: shelved, suppressed or out of service.
- **Enable / Disable.** The event is built after `enabled` changes, so the disabling event says Disabled with `Retain` false, and it is sent directly on the bus: `emit` would skip it because the condition is now disabled. Disabling drops the branches; `evaluate` keeps updating the state of a disabled condition without reporting it, so enabling reports the current state (`limit_alarm_acknowledge_and_refresh` writes 5 while disabled, enables, and gets an event with the Low state).

**Common mistakes:**

- Keeping the branches of a disabled condition: Part 9 says a disabled condition has none, so clear them after building the disabling event (which is still reported, with Retain false).

## Solution 13.7

**The method dispatch** · [`call`](../../crates/fastua/src/alarms.rs#L969), [`Condition::respond`](../../crates/fastua/src/alarms.rs#L716)

**Approach, step by step:**

1. Write `respond` with its four checks in order.
2. In `call`, find the condition (or the special objects: ShelvingState, ConditionType).
3. `match` on the method family, decode and check the arguments, check rights, call the condition method.
4. Map the errors and return `Some(Ok(Vec::new()))` on success, `None` for a method that is not a condition method.

```rust
pub fn call(
    alarms: &Alarms,
    bus: &EventBus,
    object: &NodeId,
    method: &NodeId,
    args: &[Variant],
    caller: Caller<'_>,
) -> Option<MethodResult> {
    let Caller { user, can_write, refresh, write } = caller;
    let m = method.as_ns0()?;
    let shelving = [
        TIMED_SHELVE,
        ONE_SHOT_SHELVE,
        UNSHELVE,
        TIMED_SHELVE2,
        ONE_SHOT_SHELVE2,
        UNSHELVE2,
        ALARM_TIMED_SHELVE,
        ALARM_ONE_SHOT_SHELVE,
        ALARM_UNSHELVE,
    ];
    let states = [
        SILENCE,
        SUPPRESS,
        SUPPRESS2,
        UNSUPPRESS,
        UNSUPPRESS2,
        REMOVE_FROM_SERVICE,
        REMOVE_FROM_SERVICE2,
        PLACE_IN_SERVICE,
        PLACE_IN_SERVICE2,
        RESET,
        RESET2,
    ];
    if ![ENABLE, DISABLE, ADD_COMMENT, ACKNOWLEDGE, CONFIRM, CONDITION_REFRESH, CONDITION_REFRESH2].contains(&m)
        && !shelving.contains(&m)
        && !states.contains(&m)
        && !matches!(m, RESPOND | RESPOND2)
    {
        return None;
    }
    let fail = |code| Some(Err((code, Vec::new())));
    if shelving.contains(&m) {
        // Called on the condition's ShelvingState object (or the condition).
        let cond = match object {
            NodeId::String(ns, s) => match s.strip_suffix(SHELVING_STATE_SUFFIX) {
                Some(c) => NodeId::String(*ns, c.into()),
                None => object.clone(),
            },
            _ => object.clone(),
        };
        let Some(c) = alarms.get(&cond) else {
            return fail(if object.as_ns0().is_some() { BAD_METHOD_INVALID } else { status::BAD_NODE_ID_UNKNOWN });
        };
        let timed = matches!(m, TIMED_SHELVE | TIMED_SHELVE2 | ALARM_TIMED_SHELVE);
        let with_comment = matches!(m, TIMED_SHELVE2 | ONE_SHOT_SHELVE2 | UNSHELVE2);
        let want = timed as usize + with_comment as usize;
        if args.len() < want {
            return fail(BAD_ARGUMENTS_MISSING);
        }
        if args.len() > want {
            return fail(BAD_TOO_MANY_ARGUMENTS);
        }
        let mut results = vec![status::GOOD; want];
        let ms = if timed {
            match &args[0] {
                Variant::Double(x) => *x,
                _ => {
                    results[0] = status::BAD_TYPE_MISMATCH;
                    return Some(Err((BAD_INVALID_ARGUMENT, results)));
                }
            }
        } else {
            0.0
        };
        let comment = if with_comment {
            match &args[want - 1] {
                Variant::LocalizedText(t) => t.text.as_deref().unwrap_or(""),
                Variant::Empty => "",
                _ => {
                    results[want - 1] = status::BAD_TYPE_MISMATCH;
                    return Some(Err((BAD_INVALID_ARGUMENT, results)));
                }
            }
        } else {
            ""
        };
        let req = match m {
            TIMED_SHELVE | TIMED_SHELVE2 | ALARM_TIMED_SHELVE => ShelveRequest::Timed(ms),
            ONE_SHOT_SHELVE | ONE_SHOT_SHELVE2 | ALARM_ONE_SHOT_SHELVE => ShelveRequest::OneShot,
            _ => ShelveRequest::Unshelve,
        };
        return Some(c.shelve(req, comment, user).map(|_| Vec::new()).map_err(|code| (code, Vec::new())));
    }
    if matches!(m, CONDITION_REFRESH | CONDITION_REFRESH2) {
        if object.as_ns0() != Some(CONDITION_TYPE) {
            return fail(BAD_METHOD_INVALID);
        }
        let want = if m == CONDITION_REFRESH { 1 } else { 2 };
        if args.len() < want {
            return fail(BAD_ARGUMENTS_MISSING);
        }
        if args.len() > want {
            return fail(BAD_TOO_MANY_ARGUMENTS);
        }
        let id = |v: &Variant| match v {
            Variant::UInt32(x) => Ok(*x),
            _ => Err(()),
        };
        let (sub, item) = match (id(&args[0]), args.get(1).map(id)) {
            (Ok(s), None) => (s, None),
            (Ok(s), Some(Ok(i))) => (s, Some(i)),
            (Err(_), _) => return Some(Err((BAD_INVALID_ARGUMENT, vec![status::BAD_TYPE_MISMATCH]))),
            (_, Some(Err(_))) => {
                return Some(Err((BAD_INVALID_ARGUMENT, vec![status::GOOD, status::BAD_TYPE_MISMATCH])))
            }
        };
        if let Err(code) = refresh(sub, item) {
            return fail(code);
        }
        alarms.refresh(bus, (sub, item.unwrap_or(0)));
        return Some(Ok(Vec::new()));
    }
    let Some(c) = alarms.get(object) else {
        return fail(if object.as_ns0().is_some() { BAD_METHOD_INVALID } else { status::BAD_NODE_ID_UNKNOWN });
    };
    if matches!(m, RESPOND | RESPOND2) {
        let want = if m == RESPOND { 1 } else { 2 };
        if args.len() < want {
            return fail(BAD_ARGUMENTS_MISSING);
        }
        if args.len() > want {
            return fail(BAD_TOO_MANY_ARGUMENTS);
        }
        let mut results = vec![status::GOOD; want];
        let Variant::Int32(selected) = args[0] else {
            results[0] = status::BAD_TYPE_MISMATCH;
            return Some(Err((BAD_INVALID_ARGUMENT, results)));
        };
        let comment = match args.get(1) {
            None | Some(Variant::Empty) => "",
            Some(Variant::LocalizedText(t)) => t.text.as_deref().unwrap_or(""),
            Some(_) => {
                results[1] = status::BAD_TYPE_MISMATCH;
                return Some(Err((BAD_INVALID_ARGUMENT, results)));
            }
        };
        if let Err(code) = c.respond(selected, comment, user) {
            return fail(code);
        }
        write(&c.source, Variant::Int32(selected));
        return Some(Ok(Vec::new()));
    }
    if states.contains(&m) {
        let with_comment = matches!(m, SUPPRESS2 | UNSUPPRESS2 | REMOVE_FROM_SERVICE2 | PLACE_IN_SERVICE2 | RESET2);
        let want = with_comment as usize;
        if args.len() < want {
            return fail(BAD_ARGUMENTS_MISSING);
        }
        if args.len() > want {
            return fail(BAD_TOO_MANY_ARGUMENTS);
        }
        let comment = match args.first() {
            None | Some(Variant::Empty) => "",
            Some(Variant::LocalizedText(t)) => t.text.as_deref().unwrap_or(""),
            Some(_) => return Some(Err((BAD_INVALID_ARGUMENT, vec![status::BAD_TYPE_MISMATCH]))),
        };
        // Taking an alarm out of the operator's view needs write rights.
        if !matches!(m, SILENCE | RESET | RESET2) && !can_write {
            return fail(status::BAD_USER_ACCESS_DENIED);
        }
        return Some(c.set_state(m, comment, user).map(|_| Vec::new()).map_err(|code| (code, Vec::new())));
    }
    let result = match m {
        ENABLE | DISABLE => {
            if !args.is_empty() {
                return fail(BAD_TOO_MANY_ARGUMENTS);
            }
            if !can_write {
                return fail(status::BAD_USER_ACCESS_DENIED);
            }
            c.enable(m == ENABLE, user)
        }
        _ => {
            if args.len() < 2 {
                return fail(BAD_ARGUMENTS_MISSING);
            }
            if args.len() > 2 {
                return fail(BAD_TOO_MANY_ARGUMENTS);
            }
            let event_id = match &args[0] {
                Variant::ByteString(Some(b)) => &b[..],
                _ => return Some(Err((BAD_INVALID_ARGUMENT, vec![status::BAD_TYPE_MISMATCH, status::GOOD]))),
            };
            let comment = match &args[1] {
                Variant::LocalizedText(t) => t.text.as_deref().unwrap_or(""),
                Variant::Empty => "",
                _ => return Some(Err((BAD_INVALID_ARGUMENT, vec![status::GOOD, status::BAD_TYPE_MISMATCH]))),
            };
            match m {
                ADD_COMMENT => c.add_comment(event_id, comment, user),
                ACKNOWLEDGE => c.acknowledge(event_id, comment, user),
                _ => c.confirm(event_id, comment, user),
            }
        }
    };
    Some(result.map(|_| Vec::new()).map_err(|code| (code, Vec::new())))
}

pub fn respond(&self, selected: i32, comment: &str, user: &str) -> Result<(), u32> {
    let cfg = self.config();
    let AlarmKind::Dialog { options, .. } = &cfg.kind else { return Err(BAD_METHOD_INVALID) };
    let mut st = self.lock();
    if !st.enabled {
        return Err(BAD_CONDITION_DISABLED);
    }
    if st.level != Level::Off {
        return Err(BAD_DIALOG_NOT_ACTIVE);
    }
    if selected < 0 || selected as usize >= options.len() {
        return Err(BAD_DIALOG_RESPONSE_INVALID);
    }
    st.user = user.to_string();
    if !comment.is_empty() {
        st.comment = comment.to_string();
        st.comment_ts = now_ticks();
    }
    Ok(())
}
```

How it works:

- **`None` first.** The Call service asks every method here first; anything not in the lists returns `None` at once and goes to the normal method handling (module 10). `Some(Err((code, results)))` is a failed call with optional per-argument results.
- **Finding the condition.** Shelving methods are declared on the ShelvingState object, whose NodeId is the condition's plus `/ShelvingState`; stripping the suffix finds the condition. Methods called on an object that is not a condition: a namespace-0 node (the method exists, but not there) is `BadMethodInvalid`, anything else `BadNodeIdUnknown`.
- **Argument checks** follow the same pattern for each family: count first (`BadArgumentsMissing` / `BadTooManyArguments`, no per-argument results), then types, where a wrong type gives `BadInvalidArgument` with `BadTypeMismatch` at the position of the wrong argument and Good elsewhere. The integration test checks `[UInt32, comment]` for Acknowledge: `[BadTypeMismatch, Good]`.
- **Rights.** Enable, Disable, Suppress, Unsuppress, RemoveFromService and PlaceInService take an alarm out of (or back into) the operator's view, so they need write rights. Acknowledging, confirming, commenting, shelving, silencing and resetting are operator actions and do not.
- **ConditionRefresh** is a method of `ConditionType` (the type, not an instance). The ids must belong to the calling session; the `refresh` closure of the `Caller` checks that, so `alarms.rs` knows nothing about sessions. The refresh events then go through the bus with their target.
- **Respond** checks the answer under the condition's lock (`respond`: dialog kind, enabled, a question pending, an index within the options), records the user and comment, and returns. `call` then writes the answer into the variable through `caller.write`, outside the lock; the write's alarm hook calls `evaluate`, which closes the dialog and reports `LastResponse`. `dialog_condition` checks the whole round trip, including the value read back from the variable.

**Common mistakes:**

- Requiring write rights for Silence or Reset: an operator who may only read can still silence a horn.
