# Step 33 — Alarms and conditions

Events (step 30) say "something happened". An operator needs more: "the oven is too hot, **and it still is**, and nobody has looked at it yet". OPC UA Part 9 models this as a **condition**: an object with a state (active, acknowledged, confirmed, enabled, shelved...) that the server keeps, reports with an event at every change, and that clients drive through methods (Acknowledge, Confirm, Shelve...). An **alarm** is a condition raised by the value of a variable. This step builds fastua's conditions: limit alarms, off-normal alarms and dialogs on configured variables, their state machines, the methods of the Call service, ConditionRefresh, and the hook that evaluates them on every write. It closes part 5.

| | |
|---|---|
| **Specification** | [Part 9 §4](https://reference.opcfoundation.org/Core/Part9/v105/docs/4) (concepts), [§4.4](https://reference.opcfoundation.org/Core/Part9/v105/docs/4.4) (branches), [§4.5](https://reference.opcfoundation.org/Core/Part9/v105/docs/4.5) and [§5.5.7](https://reference.opcfoundation.org/Core/Part9/v105/docs/5.5.7) (ConditionRefresh), [§5.5](https://reference.opcfoundation.org/Core/Part9/v105/docs/5.5) (ConditionType), [§5.6](https://reference.opcfoundation.org/Core/Part9/v105/docs/5.6) (dialogs), [§5.7](https://reference.opcfoundation.org/Core/Part9/v105/docs/5.7) (Acknowledge, Confirm), [§5.8](https://reference.opcfoundation.org/Core/Part9/v105/docs/5.8) and [§5.8.2](https://reference.opcfoundation.org/Core/Part9/v105/docs/5.8.2) (AlarmConditionType: suppression, out of service, silence, latch), [§5.8.17](https://reference.opcfoundation.org/Core/Part9/v105/docs/5.8.17) (shelving), [§5.8.18](https://reference.opcfoundation.org/Core/Part9/v105/docs/5.8.18) and [§5.8.19](https://reference.opcfoundation.org/Core/Part9/v105/docs/5.8.19) (limit alarms), [§5.8.24.2](https://reference.opcfoundation.org/Core/Part9/v105/docs/5.8.24.2) (OffNormalAlarmType) |
| **You write** | `src/alarms.rs`; the condition event types in `EVENT_TYPES` of `src/events.rs` and the targeted events (`Event::target`, the framing in `EventItem::poll`); `condition_types`, `condition_methods`, `add_condition` and `apply_alarms` in `src/address_space.rs`; the `Alarm` and `Dialog` sections in `src/config.rs`; `ValueCell::set_alarm` and `HOOK_ALARM` in `src/value.rs`; `call_condition_method` in `src/services/subscription.rs`; `Alarms::tick` in the server's 1 s sweep |
| **Tests** | [`tests/step33.rs`](../tests/step33.rs) · `cargo course scratch check 33` |
| **Benchmark** | [`bench/step33.rs`](../bench/step33.rs) · `cargo course scratch bench 33` |
| **Solution** | [solutions/33-alarms-and-conditions.md](../solutions/33-alarms-and-conditions.md) · reference code: fastua's [`alarms.rs`](../../../crates/fastua/src/alarms.rs) |
| **Prerequisite** | step 32 |
| **Main course** | [module 13](../../modules/13-alarms.md) |

## What you build

A configured item can carry an `Alarm` (limits, or a `Normal` value) or a `Dialog`:

```json
{ "Name": "Temp", "NodeId": "i=1", "Type": "Double", "Writable": true,
  "Alarm": { "LowLow": 0, "Low": 10, "High": 80, "HighHigh": 95, "Severity": 700, "Deadband": 2 } }
```

The address space gets a condition object `TempAlarm` (NodeId `s=__alarm/i=1`, type ExclusiveLimitAlarmType, a HasCondition reference from the variable) and its ShelvingState. Every write of Temp evaluates the condition; a change of state is an event on the bus, received by every event item whose filter accepts it. Clients acknowledge, confirm, comment, shelve, suppress, enable or disable with Call; ConditionRefresh replays the state of every condition that still matters. The state lives in `Alarms`, a map shared by every address-space snapshot, so a reload keeps it.

## Learning goals

- **OPC UA:** a condition is state plus events (the event is a snapshot of the state, with a fresh EventId every time); the condition type hierarchy (ConditionType → AcknowledgeableConditionType → AlarmConditionType → LimitAlarmType → ExclusiveLimitAlarmType, OffNormalAlarmType, DialogConditionType); Retain; acknowledge and confirm by EventId; branches; shelving (timed, one-shot) and its state machine; suppression, out of service, silence, latch; ConditionRefresh framed by RefreshStart and RefreshEnd; dialogs.
- **Rust:** a state machine as an enum with data (`Shelving::Timed(until)`) and transitions as a `match` on `(from, to)` pairs; `Mutex<State>` and a closure that mutates it under the lock (`on_event(event_id, user, |st| ...)`); a builder that consumes and returns `Event` (`ev.with(field, value)`); `arc_swap::ArcSwapOption` to install a condition on a cell that writers read without a lock; trait objects for callbacks into the session (`&mut dyn FnMut`).
- **Performance:** a write of a variable without an alarm must not pay for alarms (a bit in the cell's `hooks` byte, tested on the hot path, the work in an `#[inline(never)]` function); a write that does not change the alarm state must not build an event; building a condition event is the expensive part (about 60 fields, a fresh EventId, formatted strings).

## Before you start

`cargo course scratch check 32` passes. Read Part 9 §4.2 to §4.5 (the overview, with the state diagrams) and §5.8.18 (limits).

## 1. OPC UA: the model

### 1.1 Conditions and their events

A condition is an **instance** (an object in the address space) that keeps a state. Each change of that state is reported by an event of the condition's type, whose fields carry the whole state: ConditionId, ConditionName, BranchId, Retain, EnabledState, Quality, LastSeverity, Comment, ClientUserId, then per subtype AckedState, ConfirmedState, ActiveState, ShelvingState, SuppressedState, LimitState... A two-state variable (`ActiveState`) is a LocalizedText ("Active"/"Inactive") with children `Id` (Boolean), `TransitionTime`; a client selects `ActiveState/Id` with a browse path (step 30's select clauses).

**Retain** says whether the condition still matters to an operator: enabled, and active, or not acknowledged, or not confirmed. A client keeps the conditions with Retain true in its alarm list and drops the others.

### 1.2 Limit alarms and off-normal alarms

An **exclusive limit alarm** has up to four limits; its LimitState is the most severe crossed: HighHigh above `HighHigh`, High above `High`, LowLow and Low below. The **deadband** is hysteresis: a state is left only once the value is `Deadband` back on the normal side (with High 80, deadband 2: active at 80, still active at 78.5, inactive at 77.9). An **off-normal alarm** is active while the value differs from its normal value. A bad value says nothing about the process: it changes the condition's Quality, not its state.

A **new occurrence** (inactive to active, or to a more severe level, or to another level at least as severe) must be acknowledged and confirmed again: AckedState and ConfirmedState go to false.

### 1.3 Acknowledge, confirm, comment

The operator acknowledges (has seen it) and confirms (has dealt with it) a precise **event**: the methods take the EventId of the event the operator looked at. An unknown EventId is Bad_EventIdUnknown; acknowledging twice Bad_ConditionBranchAlreadyAcked. Each call changes the state and so raises a new event (new EventId). AddComment works the same way.

### 1.4 Branches

If the alarm becomes active again while the previous occurrence still waits for its operator (not acknowledged or not confirmed), the previous occurrence is kept as a **branch**: a copy of its state with a BranchId, its own events, acknowledged and confirmed on its own. A branch acknowledged and confirmed is reported once more with Retain false, then deleted. The main condition (BranchId null) always shows the current state.

### 1.5 Shelving, suppression, service, silence, latch

| State | Methods | Meaning |
|---|---|---|
| ShelvingState | TimedShelve(ms), OneShotShelve, Unshelve (and `2` versions with a comment; on the ShelvingState object or on the condition) | hidden by the operator: for a time (at most MaxTimeShelved, else Bad_ShelvingTimeOutOfRange), or until the alarm returns to normal |
| SuppressedState | Suppress, Unsuppress | hidden by the plant state (the line is stopped) |
| OutOfServiceState | RemoveFromService, PlaceInService | the sensor is under maintenance |
| SilenceState | Silence | the horn is off; a new occurrence sounds again |
| LatchedState | Reset | a latching alarm stays active until reset once its cause has cleared (Bad_InvalidState before) |

SuppressedOrShelved summarises the first three. Taking an alarm out of the operator's view (suppress, remove from service, enable, disable) needs write rights (Bad_UserAccessDenied). A disabled condition refuses every method but Enable (Bad_ConditionDisabled), reports one last event with Retain false, and loses its branches.

### 1.6 ConditionRefresh

A client that subscribes late, or reconnects, does not know the current alarms. It calls **ConditionRefresh(SubscriptionId)** on ConditionType (or ConditionRefresh2 with a MonitoredItemId). The server queues, **for that subscription only**, a RefreshStartEvent, one event per retained condition and retained branch (with its last EventId, not a new one), and a RefreshEndEvent. The framing events go through whatever the item's where clause (a client filtering on ConditionType still needs them). Another session's subscription id is Bad_SubscriptionIdInvalid.

### 1.7 Dialogs

A DialogConditionType asks a question (Prompt, ResponseOptionSet, DefaultResponse, OkResponse, CancelResponse). In fastua a dialog is bound to a signed numeric variable: the application writes a negative value to ask, Respond(SelectedResponse) writes the index of the answer into the variable, which closes the dialog. Respond when no question is pending is Bad_DialogNotActive; an index outside the options Bad_DialogResponseInvalid.

## 2. The Rust you need

### 2.1 A state machine with data

```rust
enum Shelving { Unshelved, Timed(i64), OneShot }
fn transition(self, to: Shelving) -> (u32, &'static str) {
    match (self, to) { (Unshelved, Timed(_)) => (UNSHELVED_TO_TIMED_SHELVED, "UnshelvedToTimedShelved"), /* ... */ }
}
```

Matching on the pair makes the compiler check that every combination is handled. The `Timed` variant carries its deadline: there is no "until" field that would be meaningless in the other states.

### 2.2 Mutating under a lock through a closure

```rust
fn on_event(&self, event_id: &[u8], user: &str, f: impl FnOnce(&mut State) -> Result<(), u32>) -> Result<(), u32>
```

Acknowledge, Confirm and AddComment share everything (find the state or branch whose last event is `event_id`, apply, record the user, emit, drop a finished branch) except the change itself. The closure is that change; `impl FnOnce` is a generic, monomorphised per caller, so it costs nothing.

### 2.3 Installing a condition on a cell

The condition of a variable changes at reloads while writers keep writing. fastua stores it in an `ArcSwapOption<Condition>` in the cell's extras (allocated only for variables with history or an alarm) and sets a bit in the cell's `hooks` byte: a write tests the byte (already loaded with the cell's kind) and calls the `#[inline(never)]` hook only when a bit is set.

## 3. Performance: what to expect

| Measure (`bench/step33.rs`, in process) | fastua, dev VM |
|---|---|
| Write of a variable with an alarm, value stays in its band | ~47 ns |
| Write crossing a limit (state change and event), no listener | ~1.3-1.5 µs |
| The same with one event item pulling the event | ~1.8 µs |
| ConditionRefresh, per retained condition | ~2.3 µs |

A plain write is ~8 ns (step 31). The alarm hook adds ~40 ns when nothing changes: the config is cloned under its mutex, the state's mutex is taken, the level is computed and compared. A state change costs a microsecond and more: `Event::new` with its random EventId, ~60 `with` calls each pushing a `Variant` (LocalizedText fields allocate), a formatted message. That is fine: alarms change state rarely, and the bench shows why the hook must return early when the level does not change. ConditionRefresh builds a fresh event per condition (with its old EventId): it is a recovery path, called once per client connection.

## 4. The public items

```rust
// src/alarms.rs
pub mod types { pub const ACKNOWLEDGE: u32 = 9111; /* ... states, transitions and methods of Part 9 */ }
pub enum AlarmKind { Limit { low_low: Option<f64>, low: Option<f64>, high: Option<f64>, high_high: Option<f64> },
                     OffNormal { normal: f64 },
                     Dialog { prompt: String, options: Vec<String>, default: i32, ok: i32, cancel: i32 } }
pub struct AlarmConfig { pub kind: AlarmKind, pub severity: u16, pub message: Option<String>, pub deadband: f64,
                         pub max_time_shelved_ms: Option<f64>, pub latching: bool }
impl AlarmConfig { pub fn type_id(&self) -> u32; pub fn is_dialog(&self) -> bool; pub fn suffix(&self) -> &'static str; }
pub enum ShelveRequest { Timed(f64), OneShot, Unshelve }
pub struct Condition { pub id: NodeId, pub source: NodeId, pub source_name: String, /* private */ }
impl Condition {
    pub fn new(id: NodeId, source: NodeId, source_name: &str, cfg: AlarmConfig, bus: Arc<EventBus>) -> Condition;
    pub fn set_config(&self, cfg: AlarmConfig); pub fn type_id(&self) -> u32;
    pub fn evaluate(&self, value: &Variant, code: u32, source_ts: i64);
    pub fn shelve(&self, req: ShelveRequest, comment: &str, user: &str) -> Result<(), u32>;
    pub fn respond(&self, selected: i32, comment: &str, user: &str) -> Result<(), u32>;
    pub fn set_state(&self, method: u32, comment: &str, user: &str) -> Result<(), u32>;
    pub fn enable(&self, on: bool, user: &str) -> Result<(), u32>;
    pub fn add_comment / acknowledge / confirm(&self, event_id: &[u8], comment: &str, user: &str) -> Result<(), u32>;
    pub fn states(&self) -> (bool, bool, bool, bool);   // suppressed, out of service, silenced, latched
    pub fn summary(&self) -> (bool, bool, bool, bool);  // active, acked, confirmed, enabled
    pub fn branch_count(&self) -> usize; pub fn shelved(&self) -> bool;
}
#[derive(Default)] pub struct Alarms { /* Mutex<FxHashMap<NodeId, Arc<Condition>>> */ }
impl Alarms { pub fn upsert(..) -> (Arc<Condition>, bool); pub fn retain(&self, keep: &[NodeId]);
              pub fn get(&self, id: &NodeId) -> Option<Arc<Condition>>; pub fn tick(&self, now: i64);
              pub fn refresh(&self, bus: &EventBus, target: (u32, u32)); }
pub const SHELVING_STATE_SUFFIX: &str = "/ShelvingState";
pub type MethodResult = Result<Vec<Variant>, (u32, Vec<u32>)>;
pub struct Caller<'a> { pub user: &'a str, pub can_write: bool,
                        pub refresh: &'a mut dyn FnMut(u32, Option<u32>) -> Result<(), u32>,
                        pub write: &'a mut dyn FnMut(&NodeId, Variant) }
pub fn call(alarms: &Alarms, bus: &EventBus, object: &NodeId, method: &NodeId, args: &[Variant], caller: Caller<'_>) -> Option<MethodResult>;
// src/events.rs: pub target: Option<(u32, u32)> on Event; pub subscription: u32 on EventItem
// src/value.rs:  pub const HOOK_ALARM: u8 = 2; pub fn set_alarm(&self, c: Option<Arc<Condition>>)
```

## 5. Tasks

### Task 33.1 — Types, configuration, nodes ★☆☆

**How to proceed:** `mod types`; the condition event types in `EVENT_TYPES` (ConditionType, AcknowledgeableConditionType, AlarmConditionType, LimitAlarmType, ExclusiveLimitAlarmType, OffNormalAlarmType, DialogConditionType, RefreshStart/EndEventType, their fields with `A/B` paths for the state variables); `condition_types` and `condition_methods` in the address space; `RawAlarm`, `RawDialog`, `parse_alarm` and `parse_dialog` in `config.rs` (limits ordered and numeric, `Normal` exclusive with limits, severity 1..1000, Alarm and Dialog exclusive, a dialog on a signed type); `add_condition` (the condition object, HasCondition, the ShelvingState).

**Pitfalls:** an event field declared under the wrong parent (`ActiveState/Id` must be a child of `ActiveState`, or a client's browse path fails to resolve and the select returns null).

### Task 33.2 — Evaluation and events ★★☆

**How to proceed:** `Level`, `State` (§1.1-§1.5 as fields), `Condition::new` (enabled, normal, acknowledged, confirmed), `level_of` (limits with deadband, off-normal, dialog), `evaluate` (§1.2: a bad value keeps the level; nothing to do when neither the level nor the quality changed), `alarm_transition`, `is_new_occurrence`, `alarm_message`, `event` (a fresh EventId stored in the state, or the last one with `keep_id`) and the field builders `condition_fields`, `alarm_state_fields`, `shelving_fields`, `limit_fields`, `dialog_fields`. Then the hook: `HOOK_ALARM`, `set_alarm`, the call in the cell's write, and `apply_alarms` at every build.

**Pitfalls:** emitting an event for every write (the bench's first line would cost a microsecond); evaluating the current value at every reload (only a new condition evaluates it, else a reload re-raises acknowledged alarms).

### Task 33.3 — Acknowledge, confirm, branches ★★★

**How to proceed:** `on_event` (§2.2), `acknowledge`, `confirm`, `add_comment`; `branch` (a clone of the state without its own branches, at most `MAX_BRANCHES`), `retain`, `retain_branch`.

**Pitfalls:** cloning the state with its branches into the new branch (the clone carries the whole history: quadratic memory); keeping a branch after it was acknowledged and confirmed (it must be reported once with Retain false, then removed).

### Task 33.4 — Shelving and the other states ★★☆

**How to proceed:** `Shelving` and its `transition` (§2.1), `shelve`, `tick` (a TimedShelve that expired), `Alarms::tick` in the server's 1 s sweep; `set_state` (suppress, service, silence, reset; setting a state it is already in reports nothing); `enable`.

**Pitfalls:** a one-shot shelve that never ends (it ends when the alarm returns to normal, in `alarm_transition`); a TimedShelve of NaN or infinity accepted.

### Task 33.5 — Methods and ConditionRefresh ★★☆

**How to proceed:** `Caller`, `call` (shelving methods, refresh methods, then the methods of one condition), `call_shelving` (strip `SHELVING_STATE_SUFFIX` to find the condition), `call_refresh`, `call_respond`, `call_set_state`, `call_enable`, `call_with_event_id`, with exact argument checks (Bad_ArgumentsMissing, Bad_TooManyArguments, Bad_InvalidArgument with Bad_TypeMismatch on the faulty argument). `Alarms::refresh` and `refresh_events`; `Event::target` and the targeted delivery in `EventItem::poll`. In `services/subscription.rs`, `call_condition_method` before the generic method check: the session's user, its write rights, a closure that checks the subscription belongs to the session, a closure that writes a dialog's answer.

**Pitfalls:** sending a refresh to every subscription (the other clients would see their alarm list reset); giving refreshed events a new EventId (the client's Acknowledge would then name an event it never received from the live stream... and the old EventId would be unknown).

### Validate

```sh
cargo course scratch check 33
```

### Measure

`cargo course scratch bench 33`. Then remove the early return of `evaluate` (`if level == st.level && !quality_changed`) and measure the first line again.

### When you are done

The oven's Temp alarm (High 80, Deadband 2) is active at 85, unacknowledged. The operator OneShotShelves it. Temp goes to 79, then 77, then 90. Which events does a client receive, with which ActiveState/Id, ShelvingState and AckedState/Id, and how many branches does the condition have at the end? (Answer in the solution.)

## 6. Next

Part 6: JSON and HTTPS. Step 34 adds the JSON encoding of every type and service, step 35 the `opc.https` transport, with the same services reached over HTTP POST.
