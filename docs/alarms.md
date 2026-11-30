# Alarms and conditions

## In short

An **alarm** tells an operator that a quantity left its normal range: level too high, door open. It has a **state** that evolves (active or not, acknowledged or not, confirmed or not, shelved…) and every state change is sent to clients as an **event**. The operator acts on the alarm through **methods**: acknowledge, confirm, comment, shelve.

With fastua, you add an alarm to a variable with one line of configuration; the server evaluates it on every write of the variable.

| Configuration | OPC UA type created | Use case |
|---|---|---|
| `"Alarm": {"High": 170, "HighHigh": 190, …}` | ExclusiveLimitAlarmType | Analog quantity with limits (level, temperature) |
| `"Alarm": {"Normal": false}` | OffNormalAlarmType | State that must stay at one value (door closed, no fault) |
| `"Dialog": {"Prompt": …, "Options": […]}` | DialogConditionType | Question asked to the operator (confirm a restart) |

## What the specification says

| Topic | Specification |
|---|---|
| Concepts (conditions, acknowledgement, branches, synchronisation) | [Part 9 §4](https://reference.opcfoundation.org/Core/Part9/v105/docs/4) |
| Previous states and condition branches | [Part 9 §4.4](https://reference.opcfoundation.org/Core/Part9/v105/docs/4.4) |
| State synchronisation, ConditionRefresh | [Part 9 §4.5](https://reference.opcfoundation.org/Core/Part9/v105/docs/4.5), [§5.5.7](https://reference.opcfoundation.org/Core/Part9/v105/docs/5.5.7) |
| Condition model (ConditionType, Enable, Disable, AddComment) | [Part 9 §5.5](https://reference.opcfoundation.org/Core/Part9/v105/docs/5.5) |
| Dialogs | [Part 9 §5.6](https://reference.opcfoundation.org/Core/Part9/v105/docs/5.6) |
| Acknowledgement and confirmation | [Part 9 §5.7](https://reference.opcfoundation.org/Core/Part9/v105/docs/5.7) |
| Alarm model (AlarmConditionType, suppression, out of service, silence, latching) | [Part 9 §5.8](https://reference.opcfoundation.org/Core/Part9/v105/docs/5.8), [§5.8.2](https://reference.opcfoundation.org/Core/Part9/v105/docs/5.8.2), [§5.8.12](https://reference.opcfoundation.org/Core/Part9/v105/docs/5.8.12) |
| Shelving (ShelvedStateMachineType) | [Part 9 §5.8.17](https://reference.opcfoundation.org/Core/Part9/v105/docs/5.8.17) |
| Limit alarms | [Part 9 §5.8.18](https://reference.opcfoundation.org/Core/Part9/v105/docs/5.8.18), [§5.8.19](https://reference.opcfoundation.org/Core/Part9/v105/docs/5.8.19) |
| Discrete alarms, OffNormalAlarmType | [Part 9 §5.8.24](https://reference.opcfoundation.org/Core/Part9/v105/docs/5.8.24), [§5.8.24.2](https://reference.opcfoundation.org/Core/Part9/v105/docs/5.8.24.2) |

## Usage

```json
{ "Name": "Level", "NodeId": "s=Level", "Type": "Double",
  "Alarm": { "HighHigh": 190, "High": 170, "Low": 20, "LowLow": 5,
             "Deadband": 2, "Severity": 700, "Message": "Tank 1 level",
             "MaxTimeShelved": 3600000, "Latching": false } }
```

Full field reference: [Configuration](configuration.md#alarm-field).

The alarm becomes an object `<Name>Alarm` (`ns=<ns>;s=__alarm/<NodeId>`), linked from the variable by a `HasCondition` reference. Its ConditionClass is `ProcessConditionClassType`. Events are raised on the Server object: a client subscribes to the events of `Server` ([Events](events.md)) with an `OfType(AlarmConditionType)` filter.

## Life cycle of an alarm

```mermaid
stateDiagram-v2
    direction LR
    state "Normal" as N
    state "Active, unacknowledged" as AU
    state "Active, acknowledged" as AA
    state "Inactive, unacknowledged" as IU
    state "Inactive, to confirm" as IC
    [*] --> N
    N --> AU: value beyond a limit
    AU --> AA: Acknowledge
    AU --> IU: back to normal
    AA --> IC: back to normal
    IU --> IC: Acknowledge
    IC --> N: Confirm
    AA --> AU: more severe limit
```

- `Retain` is true while the alarm is active or waits for an acknowledgement or a confirmation: that is what makes it appear in a client's alarm list.
- An alarm that becomes active again while its previous occurrence is not acknowledged and confirmed creates a **branch** (see below).

## Evaluation

- **Trigger**: every write of the variable evaluates the condition. Variables without an alarm pay one bit test in their cell's padding.
- **Limit alarm**: the most severe limit crossed wins (HighHigh before High, LowLow before Low). A limit state is left only once the value is `Deadband` back on the normal side (hysteresis), which avoids chattering around a limit.
- **Off-normal alarm**: active as soon as the value differs from `Normal`.
- **Quality**: a Bad value keeps the state and only updates the `Quality` field.
- **New severity**: a new state, or a more severe one, needs a new acknowledgement and a new confirmation.

## Events

Every state change raises an event of the alarm's type, with every field of the type:

| Group | Fields |
|---|---|
| BaseEventType | EventId, EventType, SourceNode (the variable), SourceName, Time, ReceiveTime, Message, Severity |
| ConditionType | ConditionId (NodeId attribute of ConditionType), ConditionName, ConditionClassId, BranchId, Retain, EnabledState (and Id), Quality, LastSeverity, Comment, ClientUserId |
| AcknowledgeableConditionType | AckedState, ConfirmedState (and Id, TransitionTime) |
| AlarmConditionType | ActiveState (Id, EffectiveDisplayName, TransitionTime), SuppressedState, OutOfServiceState, SilenceState, LatchedState, ShelvingState (CurrentState, LastTransition, UnshelveTime), SuppressedOrShelved, MaxTimeShelved |
| LimitAlarmType and ExclusiveLimitAlarmType | HighHighLimit, HighLimit, LowLimit, LowLowLimit, LimitState/CurrentState |

Select clauses use BrowseName paths such as `ActiveState/Id` or `LimitState/CurrentState`.

## Methods

All are called with the Call service on the condition, with the method of its type ([Services](services.md#method-call--part-4-5122)).

| Method | Effect | Errors |
|---|---|---|
| `Acknowledge(EventId, Comment)` | The operator saw the alarm | `BadEventIdUnknown` (EventId that is not the last one of the condition or of one of its branches), `BadConditionBranchAlreadyAcked` |
| `Confirm(EventId, Comment)` | The corrective action is done | `BadConditionBranchAlreadyConfirmed` |
| `AddComment(EventId, Comment)` | Adds a comment | `BadEventIdUnknown` |
| `Enable()`, `Disable()` | Turns monitoring on or off (write rights) | `BadConditionAlreadyEnabled`, `BadConditionAlreadyDisabled`; the other methods return `BadConditionDisabled` on a disabled condition |

### ConditionRefresh

`ConditionRefresh(SubscriptionId)` and `ConditionRefresh2(SubscriptionId, MonitoredItemId)` (on ConditionType) let a client that just connected learn the current state of every alarm: the server sends `RefreshStartEvent`, every retained condition (and its branches), then `RefreshEndEvent`, to that subscription (or that item) only. RefreshStart and RefreshEnd go through whatever the where clause is, so a client filtering on its alarm types still sees them.

## Shelving

An operator can **shelve** a nuisance alarm (sensor under maintenance) for a while. Each condition has a `ShelvingState` object (`ns=<ns>;s=__alarm/<NodeId>/ShelvingState`, ShelvedStateMachineType), on which (or on the condition) you call:

| Method | Effect |
|---|---|
| `TimedShelve(ShelvingTime)` / `TimedShelve2(ShelvingTime, Comment)` | Shelved for `ShelvingTime` ms; ends by itself (checked every second) |
| `OneShotShelve()` / `OneShotShelve2(Comment)` | Shelved until the alarm returns to normal |
| `Unshelve()` / `Unshelve2(Comment)` | Ends the shelving |

Errors: `BadConditionAlreadyShelved`, `BadConditionNotShelved`, `BadShelvingTimeOutOfRange` (not positive, or above `MaxTimeShelved`). Events carry `ShelvingState/CurrentState` (and Id), `LastTransition` (Id, TransitionTime), `UnshelveTime` (ms left), `SuppressedOrShelved` and `MaxTimeShelved`. A shelved alarm **still raises its events**: clients hide it based on `SuppressedOrShelved`, as the specification intends.

## Suppression, out of service, silence, latching

| Method | Effect | State |
|---|---|---|
| `Suppress` / `Unsuppress` (write rights) | Suppression by logic (alarm not relevant in the plant's current state) | SuppressedState |
| `RemoveFromService` / `PlaceInService` (write rights) | Alarm out of service (equipment removed) | OutOfServiceState |
| `Silence` | Silences the audible alarm until the next occurrence | SilenceState |
| `Reset` | With `"Latching": true`, the alarm stays active until this `Reset`, which needs the value back to normal (`BadInvalidState` otherwise) | LatchedState |

Each has a 1.05 variant (`Suppress2`, …, `Reset2`) taking a comment. A call that changes nothing raises nothing. `SuppressedOrShelved` is true when the alarm is shelved, suppressed or out of service; the events go out anyway.

## Dialogs

A **dialog** (DialogConditionType, [Part 9 §5.6](https://reference.opcfoundation.org/Core/Part9/v105/docs/5.6)) asks the operator a question and waits for the answer.

```json
{ "Name": "Restart", "NodeId": "s=Restart", "Type": "Int32",
  "Dialog": { "Prompt": "Restart the line?", "Options": ["Yes", "No"], "Default": 1, "Ok": 0, "Cancel": 1 } }
```

```mermaid
sequenceDiagram
    participant App as Application (PLC, script)
    participant S as fastua
    participant Op as Operator client
    App->>S: Write Restart = -1 (question pending)
    S-->>Op: DialogConditionType event (DialogState active, Prompt, options)
    Op->>S: Call Respond(0) on RestartDialog
    S->>S: writes 0 into Restart, closes the dialog
    S-->>Op: event (dialog inactive, LastResponse = 0)
    App->>S: Read Restart = 0 (answer "Yes")
```

- The variable must be signed numeric. A negative value opens the dialog; any value ≥ 0 closes it (the application got its answer or withdraws the question).
- `Respond(SelectedResponse)` (or `Respond2` with a comment) checks the index (`BadDialogNotActive`, `BadDialogResponseInvalid`) and writes it into the variable.
- Events carry DialogState, Prompt, ResponseOptionSet, DefaultResponse, OkResponse, CancelResponse and LastResponse.

## Branches

An alarm that becomes active again while its previous occurrence is not yet acknowledged and confirmed **keeps that occurrence as a branch** ([Part 9 §4.4](https://reference.opcfoundation.org/Core/Part9/v105/docs/4.4)); a more severe limit is still the same occurrence.

- The branch is reported at once with its `BranchId`, keeps its state and its own EventIds: Acknowledge, Confirm and AddComment with a branch's EventId act on it only.
- Once acknowledged and confirmed, it is reported with `Retain = false` and deleted.
- ConditionRefresh reports retained branches after their condition; disabling the condition drops them; at most 64 per condition.

## How it works

[`alarms.rs`](../crates/fastua/src/alarms.rs):

- The condition is attached to the variable's cell (side structure); the cell's `HOOK_ALARM` bit triggers its evaluation on write.
- The state (active, acknowledged, confirmed, level, shelving, branches…) is protected by the condition's own mutex, taken only on a write of the variable or a method call.
- Events go through the common EventBus ([Events](events.md#how-it-works)).
- The `fastua-sessions` thread ends timed shelving every second.
- **Reloads**: states survive; new limits or a new severity apply at the next evaluation; a removed alarm disappears.

## Limits

- The condition's state variables (ActiveState, AckedState…) are not browsable nodes: their values travel in the events. A client that reads those nodes instead of subscribing will not find them.
- No other alarm types (NonExclusiveLimitAlarm, rate of change, deviation, discrete alarms other than OffNormal).
- No condition-specific audit events (AuditConditionEventType).

## Tests

- [`tests/alarms.rs`](../crates/fastua/tests/alarms.rs): evaluation, methods, ConditionRefresh, shelving, suppression, latching, dialogs, branches, reloads.
- In CI: asyncua (alarms and ConditionRefresh), node-opcua (alarm and Acknowledge), the .NET stack (Acknowledge through Call).
