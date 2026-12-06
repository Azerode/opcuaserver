# Solution — Step 33, alarms and conditions

[Statement](../steps/33-alarms-and-conditions.md) · Reference code: fastua's [`alarms.rs`](../../../crates/fastua/src/alarms.rs), the condition parts of [`address_space.rs`](../../../crates/fastua/src/address_space.rs), [`config.rs`](../../../crates/fastua/src/config.rs), [`value.rs`](../../../crates/fastua/src/value.rs) and [`services/subscription.rs`](../../../crates/fastua/src/services/subscription.rs).

## Solution 33.1 — Types, configuration, nodes

[`parse_alarm`](../../../crates/fastua/src/config.rs#L244) · [`add_condition`](../../../crates/fastua/src/address_space.rs#L1326) · [`condition_methods`](../../../crates/fastua/src/address_space.rs#L716)

**Approach, step by step:**

1. Copy the ids of Part 9 into `alarms::types` (states, transitions, methods) and add the condition event types to `EVENT_TYPES`, each with its parent and its own fields; a state variable is a field `ActiveState` plus fields `ActiveState/Id` and `ActiveState/TransitionTime`.
2. In `event_field`, give a field with children a TwoStateVariableType (or FiniteStateVariableType for `CurrentState`), mark the optional parts of AlarmConditionType with the Optional modelling rule.
3. Parse the `Alarm` and `Dialog` sections into an `AlarmConfig`, refusing what cannot work.
4. In `build`, for each item with an alarm, add the condition object and its ShelvingState, and remember a `PendingAlarm`; `apply_alarms` installs them once the snapshot is complete.

```rust
fn parse_alarm(a: RawAlarm, data_type: u8) -> Result<crate::alarms::AlarmConfig, String> {
    use crate::alarms::{AlarmConfig, AlarmKind};
    let numeric = crate::value::bits_as_f64(data_type, 0).is_some();
    let limits = [a.low_low, a.low, a.high, a.high_high];
    let kind = match (&a.normal, limits.iter().any(Option::is_some)) {
        (Some(_), true) => return Err("Normal and limits are exclusive".into()),
        (None, false) => return Err("no limit and no Normal value".into()),
        (None, true) => {
            if !numeric {
                return Err("limits need a numeric Type".into());
            }
            let set: Vec<f64> = limits.iter().flatten().copied().collect();
            if set.iter().any(|x| !x.is_finite()) || set.windows(2).any(|w| w[0] > w[1]) {
                return Err("limits must be finite and ordered LowLow <= Low <= High <= HighHigh".into());
            }
            AlarmKind::Limit { low_low: a.low_low, low: a.low, high: a.high, high_high: a.high_high }
        }
        (Some(v), false) => {
            let normal = match v {
                serde_json::Value::Bool(b) if data_type == builtin::BOOLEAN => *b as u8 as f64,
                serde_json::Value::Number(n) if numeric => n.as_f64().ok_or("invalid Normal value")?,
                _ => return Err("Normal must be a Boolean or a number of the item's Type".into()),
            };
            AlarmKind::OffNormal { normal }
        }
    };
    if !(a.deadband >= 0.0 && a.deadband.is_finite()) {
        return Err("Deadband must be >= 0".into());
    }
    let severity = a.severity.unwrap_or(500);
    if !(1..=1000).contains(&severity) {
        return Err("Severity must be 1..1000".into());
    }
    if a.max_time_shelved.is_some_and(|m| !(m > 0.0 && m.is_finite())) {
        return Err("MaxTimeShelved must be > 0 (milliseconds)".into());
    }
    Ok(AlarmConfig {
        kind,
        severity,
        message: a.message,
        deadband: a.deadband,
        max_time_shelved_ms: a.max_time_shelved,
        latching: a.latching,
    })
}
```

```rust
fn add_condition(
    b: &mut Builder,
    ns: u16,
    it: &crate::config::ItemConfig,
    a: &crate::alarms::AlarmConfig,
    var: u32,
    id: NodeId,
) -> Result<(), String> {
    let object = |id: NodeId, browse_ns: u16, name: &str| Node {
        id,
        browse_name: QualifiedName { ns: browse_ns, name: name.into() },
        display_name: LocalizedText::new(name),
        description: None,
        refs: Vec::with_capacity(2),
        kind: NodeKind::Object { event_notifier: 0 },
    };
    let name = format!("{}{}", it.name, a.suffix());
    let cond = b.add(object(id, ns, &name))?;
    let td = b.ns0_index(a.type_id());
    b.link(cond, ids::HAS_TYPE_DEFINITION, td);
    b.link(var, ids::HAS_CONDITION, cond);
    if !a.is_dialog() {
        let id = NodeId::String(ns, format!("__alarm/{}{}", it.node_id, crate::alarms::SHELVING_STATE_SUFFIX).into());
        let shelving = b.add(object(id, 0, "ShelvingState"))?;
        let sst = b.ns0_index(crate::alarms::types::SHELVED_STATE_MACHINE_TYPE);
        b.link(cond, ids::HAS_COMPONENT, shelving);
        b.link(shelving, ids::HAS_TYPE_DEFINITION, sst);
    }
    Ok(())
}

fn apply_alarms(conditions: Vec<PendingAlarm>, alarms: &crate::alarms::Alarms, events: &Arc<crate::events::EventBus>) {
    let mut keep = Vec::new();
    for PendingAlarm { cell, cfg, id, source, name } in conditions {
        let Some(cfg) = cfg else {
            cell.set_alarm(None);
            continue;
        };
        let (cond, new) = alarms.upsert(id.clone(), source, &name, cfg, events);
        if new {
            // Evaluate the current value, unless nothing was written yet.
            let s = cell.read();
            if s.status != status::UNCERTAIN_INITIAL_VALUE {
                cond.evaluate(&s.value, s.status, s.source_ts);
            }
        }
        cell.set_alarm(Some(cond));
        keep.push(id);
    }
    alarms.retain(&keep);
}
```

**How it works:** the condition's NodeId is derived from the variable's (`__alarm/i=1`), so a reload finds the same condition in `Alarms` and `upsert` reconfigures it in place (new limits, new severity) instead of creating a fresh, acknowledged one. Only a **new** condition evaluates the current value: a reload must not raise again an alarm the operator already handled. `retain` drops the conditions whose variable left the configuration. A dialog has no ShelvingState: shelving is an alarm feature.

**Common mistakes:** accepting limits out of order (`High` below `Low` makes `level_of` report High for every value); a `Normal` given as a number on a Boolean variable (the JSON `0` would be read as false silently: fastua asks for a Boolean).

## Solution 33.2 — Evaluation and events

[`Condition::evaluate`](../../../crates/fastua/src/alarms.rs#L579) · [`Condition::level_of`](../../../crates/fastua/src/alarms.rs#L543) · [`Condition::alarm_transition`](../../../crates/fastua/src/alarms.rs#L612) · [`Condition::event`](../../../crates/fastua/src/alarms.rs#L486)

**Approach, step by step:**

1. Convert the value to `f64` (Booleans as 0 and 1); give up for types that have no number.
2. Compute the new level from the limits, with the deadband applied only to the level the condition is already in.
3. Return at once when neither the level nor the quality changed.
4. Apply the transition (branch, silence, latch, one-shot shelve, acknowledgement) and emit one event.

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
    if let AlarmKind::Dialog { .. } = &cfg.kind {
        dialog_transition(&mut st, &cfg, level, f);
    } else {
        self.alarm_transition(&mut st, &cfg, level);
    }
    self.emit(&mut st, &cfg);
}
```

```rust
fn alarm_transition(&self, st: &mut State, cfg: &AlarmConfig, level: Level) {
    let was = st.level;
    let now = now_ticks();
    let new_occurrence = is_new_occurrence(was, level);
    if was == Level::Normal && level != Level::Normal && st.enabled && (!st.acked || !st.confirmed) {
        // Active again while the previous occurrence still waits for
        // its operator: that occurrence becomes a branch. (A more
        // severe limit is the same occurrence.)
        self.branch(st, cfg);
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
    st.message = self.alarm_message(cfg, level);
}
```

```rust
fn event(&self, st: &mut State, cfg: &AlarmConfig, keep_id: bool, branch: Option<&NodeId>) -> Event {
    let mut ev = Event::new(cfg.type_id(), self.source.clone(), &self.source_name, &st.message, st.severity);
    if keep_id && !st.event_id.is_empty() {
        for f in &mut ev.fields {
            if f.0 == EVENT_ID {
                f.1 = Variant::ByteString(Some(st.event_id.clone()));
            }
        }
    } else {
        st.event_id = ev.event_id().into();
    }
    let ev = self.condition_fields(ev, st, cfg, branch);
    if let AlarmKind::Dialog { .. } = &cfg.kind {
        return dialog_fields(ev, st, cfg);
    }
    let ev = alarm_state_fields(ev, st, cfg, &self.source);
    let ev = shelving_fields(ev, st, cfg);
    match &cfg.kind {
        AlarmKind::Limit { .. } => limit_fields(ev, st, cfg),
        AlarmKind::OffNormal { .. } => ev.with(NORMAL_STATE, Variant::NodeId(Box::new(self.source.clone()))),
        AlarmKind::Dialog { .. } => ev, // returned above
    }
}
```

**How it works:** `level_of` tests from the most severe level down; `above(l, keep)` is true at or above the limit, or within the deadband below it when `keep` says the condition is already at that level (or a more severe one on the same side). That is all the hysteresis needs. `evaluate` holds the state's lock for the whole transition, so two writers of the same variable produce two consistent events. `event` builds the snapshot: `Event::new` draws a fresh EventId, which the state keeps (`st.event_id`) so that Acknowledge can name it; `keep_id` reuses it for ConditionRefresh. The field builders are free functions taking `Event` by value and returning it (`ev.with(..)`), which reads like the field list of the type.

In the cell, the hook is a bit of `hooks`, tested next to the value's kind:

```rust
pub fn set_alarm(&self, c: Option<std::sync::Arc<crate::alarms::Condition>>) {
    let on = c.is_some();
    if on || self.extras_get().is_some() {
        self.extras().alarm.store(c);
    }
    if on {
        self.hooks.fetch_or(HOOK_ALARM, Ordering::Release);
    } else {
        self.hooks.fetch_and(!HOOK_ALARM, Ordering::Release);
    }
}
```

**Common mistakes:** taking the config's lock while holding the state's in another order elsewhere (fastua always clones the config first, then locks the state); building the event outside the lock (a concurrent Acknowledge could slip in between the state change and its event, and the client would see them out of order).

## Solution 33.3 — Acknowledge, confirm, branches

[`Condition::on_event`](../../../crates/fastua/src/alarms.rs#L702) · [`Condition::branch`](../../../crates/fastua/src/alarms.rs#L662) · [`Condition::acknowledge`](../../../crates/fastua/src/alarms.rs#L884)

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
```

```rust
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
```

**How it works:** the EventId is the handle the operator holds. `on_event` first compares it with the main state's last event, then with each branch's; the change itself is the closure. After the change the state (or the branch) reports itself with a new EventId, so acknowledging twice with the same id fails with Bad_EventIdUnknown from the second call on... unless the client uses the new event, which then gives Bad_ConditionBranchAlreadyAcked. `branch` takes the branches out of the state (`mem::take`) before cloning it, then puts them back: the copy has none, and no `Vec` is cloned. A branch that is acknowledged and confirmed is removed after its last event (Retain false).

**Common mistakes:** answering Good to an Acknowledge on a disabled condition (Bad_ConditionDisabled); comparing EventIds by pointer (`Arc::ptr_eq` on boxes that were cloned).

## Solution 33.4 — Shelving and the other states

[`Condition::shelve`](../../../crates/fastua/src/alarms.rs#L729) · [`Condition::set_state`](../../../crates/fastua/src/alarms.rs#L791) · [`Condition::enable`](../../../crates/fastua/src/alarms.rs#L852)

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
```

```rust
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
```

```rust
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

**How it works:** `shelve` matches on `(current, request)`: the refusals (unshelve what is not shelved, shelve twice the same way) come first, then the time check (positive, finite, at most MaxTimeShelved), then the new state. The deadline is in DateTime ticks; the 1 s sweep of the server calls `Alarms::tick`, which ends expired TimedShelves (so a shelve ends up to a second late, which Part 9 allows). `set_state` picks the field to change with a mutable reference into the state (`slot`), so suppression, service and silence share the rest; Reset is only allowed on a latched alarm whose level is back to normal. `enable(false)` reports the disabling event (Retain false) before clearing the branches.

**Common mistakes:** a TimedShelve stored as a duration instead of a deadline (each tick would need the start time); reporting an event for Suppress on an already suppressed alarm (Part 9: no change, no event).

## Solution 33.5 — Methods and ConditionRefresh

[`call`](../../../crates/fastua/src/alarms.rs#L1054) · [`Alarms::refresh`](../../../crates/fastua/src/alarms.rs#L987) · [`call_condition_method`](../../../crates/fastua/src/services/subscription.rs#L728)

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
    let on_condition = matches!(m, ENABLE | DISABLE | ADD_COMMENT | ACKNOWLEDGE | CONFIRM | RESPOND | RESPOND2)
        || STATE_METHODS.contains(&m);
    if SHELVING_METHODS.contains(&m) {
        return Some(call_shelving(alarms, object, m, args, user));
    }
    if matches!(m, CONDITION_REFRESH | CONDITION_REFRESH2) {
        return Some(call_refresh(alarms, bus, object, m, args, refresh));
    }
    if !on_condition {
        return None;
    }
    let Some(c) = alarms.get(object) else { return Some(Err(unknown_condition(object))) };
    Some(match m {
        RESPOND | RESPOND2 => call_respond(&c, m, args, user, write),
        ENABLE | DISABLE => call_enable(&c, m, args, user, can_write),
        ADD_COMMENT | ACKNOWLEDGE | CONFIRM => call_with_event_id(&c, m, args, user),
        _ => call_set_state(&c, m, args, user, can_write),
    })
}

fn call_with_event_id(c: &Condition, m: u32, args: &[Variant], user: &str) -> MethodResult {
    check_arg_count(args, 2)?;
    let Variant::ByteString(Some(event_id)) = &args[0] else { return Err(type_mismatch(0, 2)) };
    let comment = comment_arg(Some(&args[1])).ok_or_else(|| type_mismatch(1, 2))?;
    done(match m {
        ADD_COMMENT => c.add_comment(event_id, comment, user),
        ACKNOWLEDGE => c.acknowledge(event_id, comment, user),
        _ => c.confirm(event_id, comment, user),
    })
}
```

```rust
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
```

```rust
fn call_condition_method(
    s: &Session,
    space: &AddressSpace,
    object: &NodeId,
    method: &NodeId,
    args: &[Variant],
) -> Option<CallResult> {
    let user = s.identity.lock().unwrap_or_else(|e| e.into_inner()).clone();
    let can_write = s.can_write.load(Ordering::Relaxed);
    // ConditionRefresh: the subscription (and event item) must be ours.
    let mut check = |sub: u32, item: Option<u32>| {
        let mut st = lock(s);
        let Some(sub) = st.find(sub) else { return Err(BAD_SUBSCRIPTION_ID_INVALID) };
        if item.is_some_and(|i| !sub.is_event_item(i)) {
            return Err(BAD_MONITORED_ITEM_ID_INVALID);
        }
        Ok(())
    };
    let mut write = |id: &NodeId, v: Variant| write_source(space, id, v);
    let caller = crate::alarms::Caller { user: &user, can_write, refresh: &mut check, write: &mut write };
    crate::alarms::call(&space.alarms, &space.events, object, method, args, caller)
}
```

**How it works:** `call` returns `None` for a method that is not a condition method, so the Call service goes on with its generic check (step 29). The session-specific parts are callbacks in `Caller`: `refresh` checks that the subscription (and the item for ConditionRefresh2) belongs to the calling session, `write` writes a dialog's answer into its variable, which evaluates the dialog again and closes it. `Alarms::refresh` collects the events under each condition's lock, then emits them after: a long refresh never holds a condition's lock while the bus is busy. The events carry `target = (subscription, item)`; `EventItem::poll` delivers a targeted event only to the items of that subscription (and that item when non-zero), and lets RefreshStart and RefreshEnd through whatever the where clause.

**Common mistakes:** taking the `Alarms` map's lock for the whole refresh (fastua clones the `Arc`s and releases it, so writes of other variables are not blocked); checking `can_write` for Acknowledge (any user who can see the alarm may acknowledge it).

## When you are done — the answer

At 85 the alarm is active (High), unacknowledged. **OneShotShelve:** one event, ActiveState/Id true, ShelvingState OneShotShelved, AckedState/Id false. **79:** within the deadband (80 − 2 = 78 < 79): the level stays High, nothing is reported. **77:** back to normal; a one-shot shelve ends when the alarm returns to normal: one event, ActiveState/Id false, ShelvingState Unshelved, AckedState/Id still false (Retain true: still to acknowledge). **90:** active again while the previous occurrence is unacknowledged: first a **branch** event (a copy of the state at 77: inactive, unacknowledged, with a BranchId), then the main event: ActiveState/Id true, Unshelved, AckedState/Id false (a new occurrence). At the end the condition has **one branch**. The operator acknowledges and confirms the branch with the branch event's EventId, and the main condition with the last one.

## Going further

- Main course: [module 13](../../modules/13-alarms.md), exercises on `level_of`, `shelve` and `call`.
- Read fastua's [`tests/alarms.rs`](../../../crates/fastua/tests/alarms.rs) and [`docs/alarms.md`](../../../docs/alarms.md).
- The hook costs ~40 ns per write when nothing changes, most of it the `AlarmConfig` clone and two mutexes. Keep the limits in the state (copied at `set_config`) so that `evaluate` locks once and clones nothing, and measure the first line of the bench before and after.
