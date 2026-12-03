# Module 13 — Alarms and conditions

An alarm tells an operator that something left its normal range. Part 9 gives it a state (active, acknowledged, confirmed, shelved, suppressed…), reports every change of that state as an event, and lets the operator act on it through methods. This module builds a condition: the evaluation of a value against limits with hysteresis, the state machine and its events, acknowledgement and confirmation by EventId, shelving, branches for earlier occurrences, ConditionRefresh, the AlarmConditionType state flags, and the method dispatch of the Call service.

| | |
|---|---|
| **Specification** | [Part 9 §4](https://reference.opcfoundation.org/Core/Part9/v105/docs/4) (concepts), [§4.4](https://reference.opcfoundation.org/Core/Part9/v105/docs/4.4) (branches), [§5.5](https://reference.opcfoundation.org/Core/Part9/v105/docs/5.5) (ConditionType), [§5.5.7](https://reference.opcfoundation.org/Core/Part9/v105/docs/5.5.7) (ConditionRefresh), [§5.6](https://reference.opcfoundation.org/Core/Part9/v105/docs/5.6) (dialogs), [§5.7](https://reference.opcfoundation.org/Core/Part9/v105/docs/5.7) (acknowledgement), [§5.8](https://reference.opcfoundation.org/Core/Part9/v105/docs/5.8) (alarms), [§5.8.17](https://reference.opcfoundation.org/Core/Part9/v105/docs/5.8.17) (shelving), [§5.8.18](https://reference.opcfoundation.org/Core/Part9/v105/docs/5.8.18) (limit alarms) |
| **Code** | [`alarms.rs`](../../crates/fastua/src/alarms.rs) |
| **Documentation** | [Alarms and conditions](../../docs/alarms.md) |
| **Exercises** | 13.1 to 13.7 · [solutions](../solutions/13-alarms.md) |
| **Prerequisite** | Module 10 (events, EventBus, Call) |

## Learning goals

- compute an alarm level from a value with limits and a deadband;
- update a condition's state on each value and decide when it is a new occurrence;
- identify which occurrence an operator acts on with EventIds;
- implement the shelving state machine and its expiry;
- keep earlier occurrences as branches and report them in ConditionRefresh;
- handle the suppression, out-of-service, silence and latch flags;
- check the arguments of the condition methods and route them.

## 1. What the specification says

### 1.1 Conditions and their events

A **condition** is an object (ConditionType or a subtype) attached to a source node. Its state is a set of variables: `EnabledState`, `ActiveState`, `AckedState`, `ConfirmedState`, `Retain`, `Severity`, `Message`, `Comment`, `ClientUserId`… A client rarely reads them: every change of state is reported as an **event** of the condition's type carrying all of them, with a fresh `EventId`.

`Retain` tells whether the condition is "interesting": true while it is active or waits for an operator (not acknowledged, not confirmed). **ConditionRefresh** (on `ConditionType`, with a subscription id) asks the server to send, to that subscription only, a `RefreshStartEvent`, the current state of every retained condition, and a `RefreshEndEvent`. **ConditionRefresh2** does the same for one monitored item.

A disabled condition sends one last event (Retain false) and then nothing; its methods return `BadConditionDisabled`.

### 1.2 Acknowledge and confirm

Acknowledge and Confirm take an **EventId** and a comment. The EventId names the state the operator saw: if it is not the condition's last event (or one of its branches'), the call returns `BadEventIdUnknown`. Acknowledging twice is `BadConditionBranchAlreadyAcked`, confirming twice `BadConditionBranchAlreadyConfirmed`. AddComment also takes an EventId and changes only the comment.

### 1.3 Limit and off-normal alarms

An **ExclusiveLimitAlarm** has up to four limits: HighHigh, High, Low, LowLow. Its `LimitState` is the most severe limit exceeded; it is active while any is. An **OffNormalAlarm** is active while the value differs from its normal value. A new occurrence (normal to active, or to a more severe limit) has to be acknowledged and confirmed again.

### 1.4 Shelving

An operator **shelves** a nuisance alarm: **TimedShelve** (for a duration, at most `MaxTimeShelved`), **OneShotShelve** (until the alarm returns to normal) or **Unshelve**. The methods sit on the condition's `ShelvingState` object. The ShelvedStateMachineType names the states (Unshelved, TimedShelved, OneShotShelved) and the transitions between them; a timed shelve ends by itself. The 1.05 variants (`TimedShelve2`…) take a comment. Errors: `BadConditionAlreadyShelved`, `BadConditionNotShelved`, `BadShelvingTimeOutOfRange`.

### 1.5 Suppression, out of service, silence, latch

AlarmConditionType adds four flags with their methods: **SuppressedState** (Suppress / Unsuppress, the process makes the alarm irrelevant), **OutOfServiceState** (RemoveFromService / PlaceInService, maintenance), **SilenceState** (Silence: stop the horn; a new occurrence sounds again), **LatchedState** (a latching alarm stays active after its cause clears, until **Reset**, which is only valid once the cause has cleared). `SuppressedOrShelved` summarises shelving, suppression and out of service.

### 1.6 Branches

When an alarm becomes active again while the operator has not dealt with the previous occurrence, that occurrence is not lost: it becomes a **branch**, with its own `BranchId` (the main condition has a null BranchId), its own state and EventIds. Acknowledge and Confirm with a branch's EventId act on that branch. A branch acknowledged and confirmed is reported a last time with `Retain = false` and deleted.

### 1.7 Dialogs

A **DialogCondition** asks the operator a question (`Prompt`, `ResponseOptionSet`); `Respond(selectedResponse)` answers it (`BadDialogNotActive` when no question is pending, `BadDialogResponseInvalid` for an index out of range).

## 2. How fastua does it

### 2.1 The condition

[`Condition`](../../crates/fastua/src/alarms.rs#L284) holds its configuration ([`AlarmConfig`](../../crates/fastua/src/alarms.rs#L104): kind, severity, message, deadband, max shelving time, latching) and its [`State`](../../crates/fastua/src/alarms.rs#L222), each under a mutex, plus the EventBus. The condition is attached to the variable's cell: a write of a variable with the `HOOK_ALARM` bit calls [`Condition::evaluate`](../../crates/fastua/src/alarms.rs#L579) with the new value; variables without an alarm never take that path. [`Alarms`](../../crates/fastua/src/alarms.rs#L935) maps ConditionIds to conditions and is shared by every address space snapshot, so the states survive configuration reloads.

`Level` is the alarm's position: Normal, High, HighHigh, Low, LowLow, or Off (off-normal, or a pending dialog). The state is active when the level is not Normal, or when latched.

[`Condition::event`](../../crates/fastua/src/alarms.rs#L486) turns the state into an event with every field a client may select (by type: limit fields, NormalState, dialog fields, LatchedState only for latching alarms). It gives the event a new EventId and stores it in the state, unless `keep_id` (ConditionRefresh reports the current state without inventing a new occurrence of it). `emit` sets `LastSeverity` and sends the event if the condition is enabled.

### 2.2 Levels with hysteresis

[`Condition::level_of`](../../crates/fastua/src/alarms.rs#L543)`(cfg, f, cur)` checks the limits from the most severe: HighHigh, High, LowLow, Low. A limit is reached when `f ≥ limit` (above) or `f ≤ limit` (below). To avoid an alarm that flickers around a limit, the **deadband** applies on the way back: a level already reached (or a more severe one on the same side) is kept while `f > limit - deadband` (above) or `f < limit + deadband` (below). Off-normal: `Off` when `f ≠ normal`. Dialog: `Off` (question pending) while the value is negative.

### 2.3 Evaluation

`evaluate(value, code, source_ts)`:

1. Read the value as f64 (Booleans as 0 / 1); other types are ignored.
2. Record the quality (status without info bits). A Bad value says nothing about the process: the level is kept. Good and Uncertain values give a new level.
3. Nothing changed (same level, same quality): return without an event.
4. Dialog: the level is set; going back to non-negative means answered (`LastResponse`, a message with the chosen option). Emit and return.
5. A **new occurrence** is a change to a more severe rank (Normal 0, High / Low / Off 1, HighHigh / LowLow 2), or a change between two active levels of equal or higher rank (High to Low). From Normal to active while the previous occurrence is not acknowledged or not confirmed: that occurrence becomes a **branch** first.
6. A new occurrence clears Silence, sets the latch (if latching), and resets Acked and Confirmed to false.
7. Back to Normal ends a OneShot shelve.
8. Set the message (configured or built from the source name and level) and emit.

### 2.4 Operator actions

[`Condition::on_event`](../../crates/fastua/src/alarms.rs#L702)`(event_id, user, f)` finds the state the EventId belongs to: the condition's last event, or a branch's. It applies `f`, records the user and reports the new state. For a branch, the event carries the branch's id; a branch no longer to be retained is removed after its last event. [`Condition::acknowledge`](../../crates/fastua/src/alarms.rs#L884), [`Condition::confirm`](../../crates/fastua/src/alarms.rs#L900) and [`Condition::add_comment`](../../crates/fastua/src/alarms.rs#L875) are small closures passed to it.

### 2.5 Shelving

`Shelving` is `Unshelved`, `Timed(until)` or `OneShot`; `transition(to)` gives the id and name of the ShelvedStateMachineType transition, which `State::set_shelving` records. [`Condition::shelve`](../../crates/fastua/src/alarms.rs#L729) checks the request against the current state, sets the new one, the user, the comment and a message, and emits. [`Condition::tick`](../../crates/fastua/src/alarms.rs#L838) ends an expired timed shelve; `Alarms::tick` calls it on every condition once a second from the session thread.

### 2.6 Branches and refresh

[`Condition::branch`](../../crates/fastua/src/alarms.rs#L662) copies the state (without the branch list itself) under a new BranchId `__branch/N` in the condition's namespace, reports it, and keeps at most 64 branches (the oldest goes). [`Condition::refresh_events`](../../crates/fastua/src/alarms.rs#L681) collects the events of the condition and its branches that are retained, with their current EventId (`keep_id`) and the target subscription. [`Alarms::refresh`](../../crates/fastua/src/alarms.rs#L987) frames them with RefreshStart and RefreshEnd. Events with a `target` are delivered only to that subscription (and item) by the EventBus.

Retention: the condition while enabled and active, unacknowledged or unconfirmed ([`State::retain`](../../crates/fastua/src/alarms.rs#L267)); a branch while enabled and unacknowledged or unconfirmed ([`State::retain_branch`](../../crates/fastua/src/alarms.rs#L272)).

### 2.7 Flags and enable

[`Condition::set_state`](../../crates/fastua/src/alarms.rs#L791)`(method, comment, user)` maps each method id to a flag (`suppressed`, `out_of_service`, `silenced`, `latched`) and the value to set; each flag stores its value and transition time. Setting a flag to the value it already has does nothing. Reset is refused (`BadInvalidState`) unless the alarm is latched and its level is Normal. [`Condition::enable`](../../crates/fastua/src/alarms.rs#L852) reports the disabling event before the condition goes quiet, and drops the branches.

### 2.8 The method dispatch

[`call`](../../crates/fastua/src/alarms.rs#L1054) is called by the Call service (module 10) for every method; it returns `None` for methods that are not condition methods. It finds the condition (shelving methods may be called on `…/ShelvingState`), checks the argument count (`BadArgumentsMissing`, `BadTooManyArguments`) and types (`BadInvalidArgument` with a `BadTypeMismatch` in the per-argument results), checks rights through the [`Caller`](../../crates/fastua/src/alarms.rs#L1013) (Enable, Disable, Suppress, RemoveFromService… need write rights), and calls the condition. ConditionRefresh is called on `ConditionType` itself and checks through the caller that the subscription (and item) belongs to the session. Respond checks the answer, then writes it into the source variable through the caller: the write runs `evaluate`, which closes the dialog and reports it.

## 3. Exercises

Start an exercise with `cargo course start <id>`; it replaces the listed functions with `todo!()`.

### Concepts and exercises

Each concept of this module and the exercises where you write its code.

| Concept | Section | Exercises |
|---|---|---|
| Conditions and their events | §1.1, §2.1 | 13.3 |
| The table of conditions | §2.1 | R.9 |
| Acknowledge, confirm, comment | §1.2, §2.4 | 13.3 |
| Limit levels with hysteresis | §1.3, §2.2 | 13.1 |
| Evaluating a value | §1.3, §2.3 | 13.2 |
| Shelving | §1.4, §2.5 | 13.4 |
| Suppression, out of service, silence, latch, Enable | §1.5, §2.7 | 13.6 |
| Branches and ConditionRefresh | §1.6, §2.6 | 13.5 |
| Dialogs and the method dispatch | §1.7, §2.8 | 13.7 |

### Exercise 13.1

**Limit levels with a deadband** · ★☆☆ · `alarms.rs`

Write `Condition::level_of(cfg, f, cur)`, following §2.2. It handles the three kinds of `cfg.kind`: limit alarms (the four optional limits, `Option<f64>`: a missing limit is never reached), off-normal (`Off` when `f ≠ normal`, else `Normal`) and dialog (`Off` while `f < 0`, else `Normal`). For limits, two closures `above(limit, keep)` and `below(limit, keep)` make it short; `keep` is true when the current level is that level or a more severe one on the same side: for High, `keep` is `cur` being High or HighHigh; for HighHigh, only HighHigh. The deadband is `cfg.deadband`.

**Why it matters.** A limit alarm decides whether a value is High, HighHigh, Low or LowLow. Without hysteresis, a value that hovers around a limit would raise and clear the alarm many times a second, flooding operators with events. The deadband keeps a level until the value has really moved away.

**Before you start**, read:

- §1.3 (limit alarms) and §2.2 (levels with hysteresis);
- the `Level` enum and the limit fields of `AlarmConfig`.

**Pitfalls:**

- Applying the deadband on the way in: a limit is reached at `f ≥ limit`; the deadband only applies to leaving a level.
- Checking High before HighHigh: check from the most severe.
- Keeping High while the current level is LowLow: `keep` only holds for the same side.

Validate: `cargo test -p fastua --lib alarms::tests::levels_with_deadband`

### Exercise 13.2

**Evaluating a value** · ★★★ · `alarms.rs`

Write `Condition::evaluate(value, code, source_ts)`, following §2.3, with its helpers: `Condition::alarm_transition` (steps 5 to 8 for an alarm), `Condition::alarm_message`, `dialog_transition` (step 4) and `is_new_occurrence`. Take the configuration first (`self.config()`), then the state lock. The messages: with a configured message `m`, `"{m}: back to normal"`, `"{m}: {level}"` or `m` (off-normal); without, `"{source} back to normal"`, `"{source} {level} limit"` or `"{source} off normal"`. For a dialog, the answered message is `"{message or prompt}: {option}"`.

**Helpers that already exist:** `value::variant_as_f64`, `Condition::level_of(cfg, f, current)` (the level with hysteresis, exercise 13.1), `Condition::branch` (copies the current occurrence into a branch, exercise 13.5), `Condition::emit` (raises the event), `State::set_shelving`, `Level::state()` (the name of an active level, `None` for Normal and Off), `now_ticks`.

**How to proceed:** follow the eight steps of §2.3 in order, and run `cargo test -p fastua --lib alarms::tests::levels_with_deadband` after steps 1 to 3 and 8 (a limit alarm going through its levels), then `acknowledge_flow` (step 6), `branches` (step 5), `shelving` (step 7) and `suppression_service_silence_latch` (step 6, silence and latch). Write the dialog case (step 4) last; `cargo test -p fastua --test alarms dialog_condition` checks it.

Hint: in `is_new_occurrence`, compute the "rank" of a level (Normal 0, High / Low / Off 1, HighHigh / LowLow 2) with a small closure; the rule for a new occurrence is then one line.

**Why it matters.** `evaluate` runs on every write of an alarmed variable: it is the alarm engine. Each step of §2.3 is a rule of Part 9 (bad quality keeps the level, a new occurrence resets acknowledgement, an unacknowledged occurrence survives as a branch), and the tests check each of them.

**Pitfalls:**

- Taking the state lock before reading the configuration: `self.config()` takes the configuration's own lock briefly and returns a copy; taking it first means the state lock is never held while waiting for another lock.
- Emitting an event when nothing changed: step 3 returns early.
- Treating High → HighHigh as the same occurrence: a more severe rank is a new occurrence.

Validate: `cargo test -p fastua --lib alarms::tests` and `cargo test -p fastua --test alarms`

### Exercise 13.3

**Acknowledge, confirm, comment** · ★★☆ · `alarms.rs`

Write `Condition::on_event(event_id, user, f)`, `Condition::acknowledge`, `Condition::confirm` and `Condition::add_comment`, following §1.2 and §2.4. A disabled condition refuses everything. For a branch, set `last_severity` and build the event with `self.event(&mut b.st, &cfg, false, Some(&b.id))`; remove the branch when `retain_branch()` is false, and emit after the removal. Acknowledge and Confirm store a non-empty comment with the same timestamp as the state change.

**Why it matters.** Acknowledge and Confirm are the operator's answer to an alarm, and the audit trail of who did what. The EventId names exactly which occurrence the operator saw: acknowledging a newer occurrence by mistake must fail.

**Before you start**, read:

- §1.2 (acknowledge and confirm) and §2.4;
- `Condition::event`, `State::retain_branch`, the `branches` of the state.

**Pitfalls:**

- Accepting an EventId of an older occurrence: it must match the current one or a branch.
- Emitting the branch's event before removing it: the statement says emit after the removal.
- Acknowledging twice without an error: an already acknowledged occurrence is refused.

Validate: `cargo test -p fastua --lib alarms::tests::acknowledge_flow`, `alarms::tests::branches` and `cargo test -p fastua --test alarms limit_alarm_acknowledge_and_refresh`

### Exercise 13.4

**Shelving** · ★★☆ · `alarms.rs`

Write `Condition::shelve(req, comment, user)` and `Condition::tick(now)`, following §1.4 and §2.5. A timed shelve needs a positive finite duration, at most `max_time_shelved_ms` when configured; its end is `now + ms × 10 000` (saturating). The messages are `"{source}Alarm unshelved"`, `"{source}Alarm shelved until it returns to normal"`, `"{source}Alarm shelved"` and, on expiry, `"{source}Alarm shelving time expired"`.

**Why it matters.** Shelving lets an operator silence a nuisance alarm temporarily (for an hour, or until it returns to normal) without disabling it. The server must enforce the maximum shelving time and unshelve automatically when the time runs out.

**Before you start**, read:

- §1.4 (shelving) and §2.5;
- the `ShelveRequest` enum and `State::set_shelving`.

**Pitfalls:**

- Accepting a NaN, infinite or negative duration.
- Overflowing the end time: use saturating arithmetic.
- Forgetting to emit an event on expiry in `tick`.

Validate: `cargo test -p fastua --lib alarms::tests::shelving` and `cargo test -p fastua --test alarms shelving_and_branches`

### Exercise 13.5

**Branches and ConditionRefresh** · ★★☆ · `alarms.rs`

Write `State::retain`, `State::retain_branch`, `Condition::branch(st, cfg)`, `Condition::refresh_events(target, out)` and `Alarms::refresh(bus, target)`, following §1.6 and §2.6. In `branch`, take the branch list out of the state before cloning it (`std::mem::take`) so that branches do not contain branches. In `Alarms::refresh`, collect the conditions before calling them, so the map's lock is not held while each condition takes its own.

**Why it matters.** When an alarm clears before the operator acknowledged it, the unacknowledged occurrence must not disappear: it becomes a branch, still visible and acknowledgeable. ConditionRefresh replays the current state of all conditions to a client that just subscribed.

**Before you start**, read:

- §1.6 (branches) and §2.6;
- the `State` struct, the branch list, `RefreshStart`/`RefreshEnd` event types, and the bus `target`.

**Pitfalls:**

- Cloning the branch list into the branch: take it out first (`mem::take`) and put it back.
- Holding the alarms map lock while each condition builds its events.
- Sending refresh events to every subscriber: they are targeted to the requesting subscription.

Validate: `cargo test -p fastua --lib alarms::tests::branches`, `alarms::tests::acknowledge_flow` and `cargo test -p fastua --test alarms limit_alarm_acknowledge_and_refresh` and `shelving_and_branches`

### Exercise 13.6

**State flags and Enable** · ★☆☆ · `alarms.rs`

Write `State::suppressed_or_shelved`, `Condition::set_state(method, comment, user)` and `Condition::enable(on, user)`, following §1.5 and §2.7. Messages: `"{source}Alarm suppressed"`, `… unsuppressed`, `… removed from service`, `… placed in service`, `… silenced`, `… reset`, `… enabled`, `… disabled`. Enabling an enabled condition is `BadConditionAlreadyEnabled`, disabling a disabled one `BadConditionAlreadyDisabled`.

**Why it matters.** Suppression, out-of-service, silence and latch are the extra states of Part 9 that let operators manage alarms without deleting them. Each has a method, a message, and an effect on whether the alarm is shown.

**Before you start**, read:

- §1.5 and §2.7;
- the state flags of `State` and the method constants.

**Pitfalls:**

- Enabling an enabled condition silently: it is `BadConditionAlreadyEnabled`.
- Forgetting that shelved and suppressed alarms are hidden in the same way (`suppressed_or_shelved`).

Validate: `cargo test -p fastua --lib alarms::tests::suppression_service_silence_latch`, `alarms::tests::acknowledge_flow` and `cargo test -p fastua --test alarms suppression_and_out_of_service`

### Exercise 13.7

**The method dispatch** · ★★☆ · `alarms.rs`

Write `call(alarms, bus, object, method, args, caller)`, its per-family helpers (`call_shelving`, `call_refresh`, `call_respond`, `call_set_state`, `call_enable`, `call_with_event_id`) and `Condition::respond(selected, comment, user)`, following §1.7 and §2.8. The small argument helpers are given: `check_arg_count`, `comment_arg`, `type_mismatch`, `unknown_condition` and `done`. An object that is a namespace-0 node but not a condition gives `BadMethodInvalid`; an unknown node `BadNodeIdUnknown`. A comment is a LocalizedText or Empty; an EventId a non-null ByteString; a duration a Double; ConditionRefresh ids are UInt32. Silence and Reset need no write rights.

**The methods, by family.** `method.as_ns0()` gives the method's id; the constants are at the top of `alarms.rs`.

| Family | Methods | Called on | Arguments | Then |
|---|---|---|---|---|
| Shelving | `TimedShelve`, `OneShotShelve`, `Unshelve`, their "2" variants and the `ALARM_…` variants | the condition, or its `…/ShelvingState` object (strip `SHELVING_STATE_SUFFIX` from a string NodeId) | Timed: a Double (ms); the "2" variants add a comment last; the `ALARM_…` variants take no comment | `Condition::shelve` with a `ShelveRequest` |
| Refresh | `ConditionRefresh`, `ConditionRefresh2` | `ConditionType` itself (else `BadMethodInvalid`) | a UInt32 subscription id; Refresh2 adds a UInt32 monitored item id | `(caller.refresh)(sub, item)` checks ownership, then `alarms.refresh(bus, (sub, item))`, with item 0 (the whole subscription) for ConditionRefresh |
| Dialog | `Respond`, `Respond2` | the dialog | an Int32 option; Respond2 adds a comment | `Condition::respond`, then `caller.write(&c.source, Int32(selected))` |
| States | `Silence`, `Suppress`, `Unsuppress`, `RemoveFromService`, `PlaceInService`, `Reset`, and the "2" variants | the condition | the "2" variants take a comment | write rights (`can_write`, else `BadUserAccessDenied`), except Silence and Reset; then `Condition::set_state` |
| Enable | `Enable`, `Disable` | the condition | none | write rights (else `BadUserAccessDenied`); `Condition::enable` |
| Operator | `Acknowledge`, `Confirm`, `AddComment` | the condition | an EventId (non-null ByteString) and a comment | `acknowledge`, `confirm` or `add_comment` |

Any other method, including any method outside namespace 0: return `None` (not a condition method; the Call service looks elsewhere). A method that succeeds returns `Some(Ok(Vec::new()))`: none has output arguments. "A namespace-0 node" is a test on the NodeId (`object.as_ns0().is_some()`), not a lookup. `CONDITION_TYPE` is in `crate::events::types`.

**Argument errors**, the same for every family: too few is `BadArgumentsMissing`, too many `BadTooManyArguments`, both with no per-argument results. A wrong type is `BadInvalidArgument` with one result per expected argument: `BadTypeMismatch` for the wrong one, Good for the others. A condition that is not found: `BadMethodInvalid` if the object is a namespace-0 node, `BadNodeIdUnknown` otherwise.

**How to proceed:** write `Condition::respond` first. Its checks, in order: a condition that is not a dialog is `BadMethodInvalid`; disabled, `BadConditionDisabled`; no question pending (the dialog's level is not `Level::Off`), `BadDialogNotActive`; an option outside `0..options.len()`, `BadDialogResponseInvalid`. Then record the user and, if not empty, the comment. Do not emit an event: `call` then writes the answer into the source variable, and that write runs `evaluate`, which closes the dialog and emits. Then write, and the Respond branch of `call`; run `cargo test -p fastua --test alarms dialog_condition`. Then the states and Enable (`suppression_and_out_of_service`), shelving (`shelving_and_branches`), and the operator methods with ConditionRefresh (`limit_alarm_acknowledge_and_refresh`, which also checks the error codes above).

Hint: `call` itself stays short. It sends a method of `SHELVING_METHODS` to `call_shelving` and the two refresh methods to `call_refresh`, then finds the condition and sends the rest to the helper of its family (`STATE_METHODS` go to `call_set_state`).

**Why it matters.** All condition methods arrive through one Call. The dispatcher decodes the arguments, checks rights, and maps errors exactly as the specification says: clients rely on `BadInvalidArgument` with per-argument results to tell the operator which input is wrong.

Validate: `cargo test -p fastua --test alarms`

## Going further

- `evaluate` takes the condition's mutex on every write of an alarmed variable. What is the cost when nothing changes, and why is the early return placed after the quality update?
- A new EventId is made for every event, so an operator who acknowledges an event that was superseded a millisecond earlier gets `BadEventIdUnknown`. Is that what the specification wants? What should a client do?
- Branches are capped at 64 and the oldest is dropped silently. What would a client see, and what could the server report instead?
- A Bad value keeps the level. Should a long period of Bad quality raise anything itself?
