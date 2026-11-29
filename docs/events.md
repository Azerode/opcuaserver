# Events

## In short

An **event** is a one-off notification, as opposed to a value that evolves: "a user logged in", "variable X was written by operator", "the configuration was reloaded", "the Level alarm went High". Each event has a **type** (BaseEventType and its subtypes) that sets its fields: EventId, EventType, SourceNode, SourceName, Time, Message, Severity, plus the subtype's own fields.

To receive them, a client creates a MonitoredItem on the `EventNotifier` attribute of a notifier object, with an **EventFilter** that says which fields it wants (*select clauses*) and which events interest it (*where clause*). In fastua the notifier is the **Server** object (`i=2253`), which receives every server event.

## What the specification says

| Topic | Specification |
|---|---|
| Event model, BaseEventType | [Part 3 §9 (Standard EventTypes)](https://reference.opcfoundation.org/specs/OPC-10000-3/9) |
| Event types of namespace 0 (audit, system, model change, queue overflow…) | [Part 5 §6.4](https://reference.opcfoundation.org/Core/Part5/v105/docs/6.4) |
| EventFilter | [Part 4 §7.22.3](https://reference.opcfoundation.org/Core/Part4/v105/docs/7.22.3) |
| ContentFilter (where clause, operators) | [Part 4 §7.7](https://reference.opcfoundation.org/Core/Part4/v105/docs/7.7) |
| Auditing | [Part 4 §6.5](https://reference.opcfoundation.org/Core/Part4/v105/docs/6.5) |
| Event queues, EventQueueOverflowEventType | [Part 4 §5.13.1.5](https://reference.opcfoundation.org/Core/Part4/v105/docs/5.13.1.5) |

## Events raised by fastua

| Origin | Type | Content |
|---|---|---|
| Session creation | AuditCreateSessionEventType | SessionId, ClientUserId, certificate, revised timeout; `SourceName` = `Session/CreateSession` |
| Session activation (successful or not) | AuditActivateSessionEventType | user identity; `Status = false` on failure; `Session/ActivateSession` |
| Session close, timeout | AuditSessionEventType | `Session/CloseSession`, `Session/Timeout` |
| Every Write operation | AuditWriteUpdateEventType | AttributeId, IndexRange, OldValue, NewValue, `Status`; the source is the written node |
| HistoryUpdate | AuditHistoryValueUpdateEventType, AuditHistoryRawModifyDeleteEventType, AuditHistoryAtTimeDeleteEventType | UpdatedNode, ParameterDataTypeId, PerformInsertReplace |
| Successful reload | BaseModelChangeEventType | severity 100 |
| Rejected reload | SystemEventType | severity 700, error in `Message` |
| State change of an alarm or dialog | the condition's type | see [Alarms](alarms.md#events) |
| Full item queue | EventQueueOverflowEventType | inserted into the item's queue |

All these types, with their field declarations, are in namespace 0: a client can build its filters by browsing `Types/ObjectTypes/BaseObjectType/BaseEventType`.

### Write auditing

The server announces `Auditing = true`. Every Write operation, successful or not, produces an AuditWriteUpdateEventType with the old and new values, so you can trace who changed what. The event is only built when someone subscribes to events: otherwise a Write pays one relaxed atomic load.

## EventFilter

### Select clauses

Each *select clause* names a field by an event type and a path of BrowseNames (`Message`, `Severity`, `ActiveState/Id`…). fastua supports the fields of BaseEventType and its subtypes. A field the event does not have is a null Variant, like the `ConditionId` of an event that is not a condition (the `ConditionId` of a condition is the NodeId attribute of ConditionType, see [Alarms](alarms.md#events)).

### Where clause

The *where clause* is a ContentFilter: a list of elements, each an operator and operands (literal, event attribute, result of another element).

| Supported operators |
|---|
| `Equals`, `IsNull`, `GreaterThan`, `LessThan`, `GreaterThanOrEqual`, `LessThanOrEqual` |
| `Like` (patterns `%`, `_`, `[...]`) |
| `Not`, `And`, `Or` (SQL three-valued logic) |
| `Between`, `InList` |
| `OfType` (the event's type or a subtype) |
| `BitwiseAnd`, `BitwiseOr` |

`Cast`, `InView` and `RelatedTo` return `BadFilterOperatorUnsupported`. Errors are detailed per element and per operand in the `EventFilterResult`, with `BadEventFilterInvalid` as the item status.

Example: receive alarms of severity ≥ 500 and writes.

```
Select: EventId, EventType, SourceName, Time, Message, Severity
Where:  Or( And( OfType(AlarmConditionType), GreaterThanOrEqual(Severity, 500) ),
            OfType(AuditWriteUpdateEventType) )
```

## Queues

- A requested queue size of 0 gives 1 000 events.
- When a queue overflows, an **EventQueueOverflowEventType** event takes the place of the oldest event (`discardOldest`) or of the newest, so that the client knows it lost events.

## How it works

[`events.rs`](../crates/fastua/src/events.rs):

```mermaid
flowchart LR
    W[Write, session,<br/>reload, alarm] -->|emit: one short lock| R[(EventBus<br/>ring of 4096)]
    R -->|cursor, read when<br/>the subscription is serviced| I1[Event item A]
    R --> I2[Event item B]
    I1 --> F1[EventFilter → EventFieldList]
    I2 --> F2[EventFilter → EventFieldList]
```

- Events go into a **ring of 4 096** shared by all sessions.
- An event item keeps a **cursor** into the ring and reads it only when its subscription is serviced. Subscriptions without event items never look at it.
- Raising an event while nobody subscribes costs **one atomic load**.
- A slow reader that falls more than 4 096 events behind gets an overflow event.
- Measured cost of a server event up to its EventFieldList (where clause, 6 fields): about 340 ns (x86_64).

## Event history

With `--event-history N`, the Server object keeps the last N events for HistoryRead. See [History](history.md#event-history).

## Limits

- Only the Server object is a notifier; the objects of the configured namespaces are not (alarm events have the variable as source and are raised through Server).
- The `OldValues` / `NewValues` fields of the HistoryUpdate audit events are not filled.
- `Cast`, `InView`, `RelatedTo` operators not supported.

## Tests

- [`tests/events.rs`](../crates/fastua/tests/events.rs): types, select and where clauses, overflow, auditing.
- In CI: asyncua (where clauses), node-opcua (audit events), the .NET stack (`OfType` where clause), open62541.
