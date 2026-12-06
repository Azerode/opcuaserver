# Step 30 — Events

Until now a client learnt about the server by asking for values. Events are the other half of OPC UA's information model: things that **happen**, a session opened, a value written by someone, a configuration rejected, an alarm raised (step 33). An event is not a node and has no lasting value; it is a set of fields (its id, type, source, time, message, severity, and the fields of its type) delivered to every client that watches the object it is raised on. The client chooses the fields it wants and the events it wants with an **EventFilter**: a select list and a where clause, a small expression language evaluated by the server for every event. This step builds the events of fastua: the event types, the event bus, the filters, the event monitored items, and the audit events of sessions and writes.

| | |
|---|---|
| **Specification** | [Part 3 §6.4](https://reference.opcfoundation.org/Core/Part3/v105/docs/6.4) (events), [Part 5 §6.4](https://reference.opcfoundation.org/Core/Part5/v105/docs/6.4) (standard event types), [Part 4 §7.7](https://reference.opcfoundation.org/Core/Part4/v105/docs/7.7) (ContentFilter, operators and operands), [§7.22.3](https://reference.opcfoundation.org/Core/Part4/v105/docs/7.22.3) (EventFilter), [§5.13.1.5](https://reference.opcfoundation.org/Core/Part4/v105/docs/5.13.1.5) (event queue overflow), [§7.25.3](https://reference.opcfoundation.org/Core/Part4/v105/docs/7.25.3) (EventNotificationList), [Part 4 §6.5](https://reference.opcfoundation.org/Core/Part4/v105/docs/6.5) (auditing) |
| **You write** | `src/events.rs` (the event types but the condition and refresh types of step 33, `Event`, `EventBus` without its history of step 31, `parse_filter`, `EventFilter`, `EventItem`); the event types of namespace 0 in `src/address_space.rs` (`event_types`, `event_field`) and the `events` bus of every snapshot; in `src/subscription/mod.rs`, `create_event_item`, `modify_event_item`, `poll_events`, `write_events`; `Special::Events` and `accept_event_filter` in `src/services/subscription.rs`; `Server::session_event` and `audit_event`; the audit events of `services/session.rs` and `services/attribute.rs`; `Store::raise` |
| **Tests** | [`tests/step30.rs`](../tests/step30.rs) · `cargo course scratch check 30` |
| **Benchmark** | [`bench/step30.rs`](../bench/step30.rs) · `cargo course scratch bench 30` |
| **Solution** | [solutions/30-events.md](../solutions/30-events.md) · reference code: fastua's [`events.rs`](../../../crates/fastua/src/events.rs) |
| **Prerequisite** | step 29 |
| **Main course** | [module 10](../../modules/10-events-and-methods.md) |

## What you build

An `EventBus` per server, shared by every snapshot of the address space: raising an event costs one atomic load when nobody listens, and one lock and one allocation otherwise. Event monitored items on the Server object: each keeps a cursor into the bus and pulls the new events when its subscription is serviced, keeps those its where clause accepts, copies the selected fields into its queue, and reports an EventQueueOverflow event when it has to drop some. The server raises audit events for CreateSession, ActivateSession, CloseSession, session timeouts and every Write, and server events (SystemEventType, BaseModelChangeEventType) for the configuration.

## Learning goals

- **OPC UA:** the event type hierarchy and its field declarations; what a SimpleAttributeOperand names (a type and a browse path) and why an unknown field is null rather than an error; the ContentFilter operators, their operand counts and three-valued logic; OfType and subtypes; the EventFilterResult; event queues and the overflow event; auditing (who did what, from which channel, with which outcome).
- **Rust:** a `static` table of `const` structs with slices (`&'static [EventTypeDef]`) that the address space and the filter share; a recursive evaluator over a vector of elements with indices instead of a tree of `Box`es; `Option<Variant>` as SQL's null; slice-based pattern matching for LIKE; `Arc` for one event read by many items; a closure argument (`extra: impl FnOnce(Event) -> Event`) to let each caller add its fields; `Drop` to keep a subscriber count right.
- **Performance:** nothing is built when nobody listens (`active()` first); one `Arc<Event>` for all readers instead of a copy per item; a ring with a cursor per item instead of a queue per item filled by the emitter; the where clause resolved to field ids once, when the filter is parsed, never by name per event; the cold paths (`poll_events`, `write_events`) out of the sampling loop.

## Before you start

`cargo course scratch check 29` passes. Read Part 3 §6.4.2 (event types and their fields) and Part 4 §7.7.3 (the table of operators: you will implement every row but Cast, InView and RelatedTo).

## 1. OPC UA: the rules

### 1.1 Event types and fields

Every event has a type, a node of namespace 0 that is a subtype of **BaseEventType** (`i=2041`). A type declares fields as properties; a subtype has the fields of its parents plus its own:

| Type | id | Adds |
|---|---|---|
| BaseEventType | 2041 | EventId (ByteString), EventType (NodeId), SourceNode, SourceName, Time, ReceiveTime, Message (LocalizedText), Severity (UInt16, 1-1000) |
| AuditEventType | 2052 | ActionTimeStamp, Status (Boolean), ServerId, ClientAuditEntryId, ClientUserId |
| AuditSecurityEventType | 2058 | — |
| AuditSessionEventType | 2069 | SessionId |
| AuditCreateSessionEventType | 2071 | SecureChannelId, ClientCertificate, ClientCertificateThumbprint, RevisedSessionTimeout |
| AuditActivateSessionEventType | 2075 | SecureChannelId (fastua leaves out the optional ClientSoftwareCertificates and UserIdentityToken) |
| AuditUpdateEventType | 2099 | — |
| AuditWriteUpdateEventType | 2100 | AttributeId, IndexRange, OldValue, NewValue |
| SystemEventType | 2130 | — |
| BaseModelChangeEventType | 2132 | — |
| EventQueueOverflowEventType | 3035 | — |

fastua also has the audit types of HistoryUpdate (step 31) and the condition types (step 33). It keeps them in one table, `EVENT_TYPES`: id, name, parent, abstract, and the fields it adds as (declaration id, browse name, data type, value rank). The address space builds the type nodes and their properties from this table (the NodeSet of step 16 does not have them in the form fastua needs); the filter resolves names against the same table. **An event in memory** is its type and a list of (declaration id, value): a field the event does not set is null.

### 1.2 Select clauses

A select clause is a **SimpleAttributeOperand**: a type definition id, a browse path (`["Severity"]`, `["ActiveState", "Id"]`), an attribute id (Value, or NodeId for the ConditionId of step 33) and an index range. The type is where the path starts; a null type means BaseEventType. A type that is not an event type is Bad_TypeDefinitionInvalid; an empty name in the path Bad_BrowseNameInvalid; another attribute Bad_AttributeIdInvalid. A path that names no field is **valid**: the value is null for every event (§7.22.3). A field declared by a subtype (SessionId selected on BaseEventType) is null for events that are not of that subtype.

### 1.3 Where clauses

A where clause is a **ContentFilter**: a list of elements, each an operator and its operands. Element 0 is the result; an ElementOperand points to another element by index. Operands are literals (a Variant), SimpleAttributeOperands (a field of the event), or elements.

| Operators | Operands | Result |
|---|---|---|
| Equals, GreaterThan, LessThan, GreaterThanOrEqual, LessThanOrEqual, Like | 2 | Boolean |
| IsNull, Not, OfType | 1 | Boolean |
| Between | 3 | Boolean |
| InList | 2 or more | Boolean |
| And, Or | 2 | Boolean |
| BitwiseAnd, BitwiseOr | 2 | an integer |
| Cast, InView, RelatedTo | — | Bad_FilterOperatorUnsupported in fastua |

Values compare with **numeric widening** (a UInt16 Severity equals a Double 300.0); strings, LocalizedTexts and QualifiedNames compare as text. **Null** propagates: a comparison with a null operand is null, Not null is null, And is false if either side is false, Or is true if either is true. Only `true` at element 0 lets the event through. Like uses `%` (any run), `_` (one character), `[a-c]` and `[^a]`. OfType takes a NodeId literal and accepts the type and its subtypes.

Every element gets a status in the **EventFilterResult**, and every operand too: Bad_FilterOperatorInvalid (unknown operator), Bad_FilterOperatorUnsupported, Bad_FilterOperandCountMismatch, Bad_FilterOperandInvalid (an invalid operand, an ElementOperand that does not point **forward**, OfType without a NodeId). fastua accepts only forward references: no cycle is possible and the evaluator's recursion is bounded by the number of elements.

### 1.4 Event monitored items

An event item monitors the **EventNotifier** attribute (12) of an Object whose EventNotifier has bit 0 (SubscribeToEvents): in fastua, the Server object. An event filter on another attribute or on an object that is not a notifier is Bad_FilterNotAllowed; on a variable, Bad_AttributeIdInvalid. A filter with an invalid clause, or with no select clause, is Bad_EventFilterInvalid; the EventFilterResult is returned either way, in the item's filter result. The queue size is revised to at least 2; 0 means the server's default (1 000). The sampling interval does not apply.

**Overflow** (§5.13.1.5): when the queue is full, an event of EventQueueOverflowEventType goes in: at the oldest position when discarding the oldest (it replaces the two oldest, to make room for itself and the new event), replacing the newest otherwise. It is never discarded itself, and there is at most one until the queue is emptied.

Events go to the client in an **EventNotificationList** (encoding `i=916`): per event, the item's client handle and the selected fields in order.

### 1.5 Audit events

An auditing server raises an event for every security-relevant action ([Part 4 §6.5](https://reference.opcfoundation.org/Core/Part4/v105/docs/6.5)). fastua raises, on the Server object:

| Action | Type | SourceName | Extra fields |
|---|---|---|---|
| CreateSession | AuditCreateSessionEventType | `Session/CreateSession` | SessionId, SecureChannelId, ClientCertificate, its thumbprint, RevisedSessionTimeout |
| ActivateSession | AuditActivateSessionEventType | `Session/ActivateSession` | SessionId, SecureChannelId |
| CloseSession, timeout | AuditSessionEventType | `Session/CloseSession`, `Session/Timeout` | SessionId |
| each Write operation | AuditWriteUpdateEventType | the node's browse name (source: the node) | AttributeId, IndexRange, OldValue, NewValue |

Every audit event has ActionTimeStamp, Status (the outcome), ServerId (the application URI), ClientUserId (the session's identity) and a Severity of 100 for a success, 500 for a failure. The configuration store raises a BaseModelChangeEventType (severity 100) after a reload and a SystemEventType (severity 700) when a configuration is rejected; step 36 calls it from the file watcher, this step's tests call `Store::raise` directly.

## 2. The Rust you need

### 2.1 Static tables

```rust
pub struct EventTypeDef {
    pub id: u32, pub name: &'static str, pub parent: u32, pub is_abstract: bool,
    pub fields: &'static [(u32, &'static str, u32, i32)],
}
pub const EVENT_TYPES: &[EventTypeDef] = &[ EventTypeDef { id: BASE_EVENT_TYPE, .. }, .. ];
```

The whole table lives in the binary's read-only data; nothing is built at start-up. `is_subtype` walks `parent` links; `declared` looks a name up on a type and its parents.

### 2.2 A vector of elements, not a tree

```rust
enum Operand { Element(usize), Literal(Variant), Field(Field) }
struct Element { op: u32, operands: Vec<Operand> }
fn eval(&self, i: usize, ev: &Event) -> Option<Variant>
```

The wire format already numbers the elements; keeping them in a `Vec` and evaluating `eval(0)` recursively avoids building `Box<Expr>` trees. `Option<Variant>` is the value or null; `?` makes a comparison with a null operand null in one character.

### 2.3 Resolve once

`Field { type_id, decl }` is a select clause or operand resolved when the filter is parsed: the browse path is gone, only the declaration id remains. Per event, getting a field is a scan of the event's few `(decl, value)` pairs. A filter that kept names would compare strings for every event and every clause.

### 2.4 One event, many readers

```rust
pub struct EventBus { head: AtomicU64, ring: Mutex<VecDeque<Arc<Event>>>, subscribers: AtomicUsize, .. }
```

`emit` pushes one `Arc<Event>` into a ring of the last 4 096 events and increments `head`. Each `EventItem` remembers the `head` it has read up to; `poll` reads the events after its cursor. An item that falls more than 4 096 events behind lost some: it queues an overflow event. `EventItem::new` increments `subscribers` and `Drop` decrements it, so `active()` is exact however an item goes away (deleted, its subscription deleted, its session expired).

## 3. Performance: what to expect

| Measure (`bench/step30.rs`, in process) | fastua, dev VM |
|---|---|
| Raise an event, nobody subscribes | ~0.4 ns |
| Raise an event, 1 event item (build, emit, pull, copy the fields) | ~250 ns |
| Raise an event, 10 event items | ~1.4 µs |
| Pull + where clause, per event | ~70 ns |
| Encode an EventFieldList, per event | ~50 ns |

**Free when nobody listens.** Most servers run without an event subscriber most of the time. `audit_event` and `Store::raise` check `active()` (one relaxed atomic load) before formatting a message or building an `Event`: a Write costs the same as at step 22 when nobody watches.

**What an event costs.** Building one allocates its field vector, its strings and its message: about half of the 250 ns. The ring stores one `Arc`; each item then copies only its selected fields (`Box<[Variant]>`): ten items are ten copies of four fields, not ten copies of the event. The emitter never touches the items: a slow client cannot slow down the thread that raises the event, and an item pulls only when its subscription is serviced.

## 4. The public items

```rust
// src/events.rs
pub mod types { pub const BASE_EVENT_TYPE: u32 = 2041; /* ... */ }
pub struct EventTypeDef { /* §2.1 */ }
pub const EVENT_TYPES: &[EventTypeDef];
pub fn is_subtype(t: u32, of: u32) -> bool;
pub struct Event { pub type_id: u32, pub fields: Vec<(u32, Variant)>, pub target: Option<(u32, u32)> }
impl Event {
    pub fn new(type_id: u32, source: NodeId, source_name: &str, message: &str, severity: u16) -> Event;
    pub fn with(self, decl: u32, v: Variant) -> Event;
    pub fn get(&self, decl: u32) -> Option<&Variant>;
    pub fn event_id(&self) -> &[u8];
}
#[derive(Default)] pub struct EventBus { /* §2.4 */ }
impl EventBus { pub fn active(&self) -> bool; pub fn head(&self) -> u64; pub fn emit(&self, ev: Event); }
pub const EVENT_FILTER_RESULT_ENCODING: u32 = 736;
pub const EVENT_NOTIFICATION_LIST_ENCODING: u32 = 916;
pub fn parse_filter(body: &[u8]) -> DResult<(EventFilter, FilterResult)>;
pub struct FilterResult { pub select: Vec<u32>, pub elements: Vec<(u32, Vec<u32>)> }
impl FilterResult { pub fn is_good(&self) -> bool; pub fn write(&self, w: &mut Writer); }
impl EventFilter {
    pub fn select_len(&self) -> usize;
    pub fn matches(&self, ev: &Event) -> bool;
    pub fn write_fields(&self, ev: &Event, w: &mut Writer);
}
pub struct EventItem { pub id: u32, pub subscription: u32, pub client_handle: u32, pub mode: u32,
                       pub node: NodeId, pub filter: EventFilter, pub queue_size: usize, pub discard_oldest: bool, .. }
impl EventItem {
    pub fn new(id: u32, client_handle: u32, mode: u32, node: NodeId, filter: EventFilter,
               queue_size: usize, discard_oldest: bool, bus: Arc<EventBus>) -> EventItem;
    pub fn poll(&mut self) -> bool;
    pub fn reportable(&self) -> bool;
    pub fn clear(&mut self);
    pub fn resize(&mut self, queue_size: usize, discard_oldest: bool);
    pub fn write(&mut self, w: &mut Writer, max: u32, max_bytes: usize) -> u32;
}
// src/reload.rs
impl Store { pub fn raise(&self, type_id: u32, message: &str, severity: u16); }
```

## 5. Tasks

### Task 30.1 — Event types and events ★☆☆

**How to proceed:** `mod types` with the type and field ids of §1.1; `EVENT_TYPES`; `event_type`, `is_subtype`, `declared`, and `field` (declared on the type or a parent, else declared on a subtype: the value is then null for events of other types). `Event::new`: a 16-byte EventId (a process-wide counter and the time, mixed with a random salt so two runs never repeat an id), the eight BaseEventType fields with Time = ReceiveTime = now. In `address_space.rs`, `event_types` adds an ObjectType node per table entry with its HasSubtype reference and a property per field (HasProperty, HasModellingRule Mandatory); `AddressSpace::events` is an `Arc<EventBus>` that `build` takes from the previous snapshot.

**Pitfalls:** a new bus at each reload (every event item would keep the old one and never hear from the server again); EventIds from a counter alone (a client that keeps ids across a server restart would see the same ids again).

### Task 30.2 — The bus ★★☆

**How to proceed:** `EventBus` (§2.4), `active`, `head` (Acquire), `emit` (return at once without listeners; push the `Arc` into the ring, drop the oldest beyond 4 096, `head` + 1 with Release), `since(cursor, f)`: under the ring's lock, the first event kept is `head - ring.len()`; call `f` for the events after the cursor; return the new cursor and whether `cursor < first` (events lost).

**Pitfalls:** a `Vec` with `remove(0)` instead of a `VecDeque` (O(n) per event once full); `head` incremented before the push (a reader would skip the event).

### Task 30.3 — Filters ★★★

**How to proceed:** `read_simple_operand` (§1.2, unknown names give `decl = 0`, always null), `parse_filter` (select clauses, then elements; a filter with no select clause has no select result), `read_element`, `read_operand` (ExtensionObjects: ElementOperand 594, LiteralOperand 597, AttributeOperand 600 refused, SimpleAttributeOperand 603), `element_status`; then `matches` and `eval` (§1.3), `compare`, `like`, `write_fields`.

**Pitfalls:** an ElementOperand pointing backward or to itself accepted (a client sends a cycle and your server's stack overflows); `parse_filter` returning `Err` for a bad clause (only undecodable bytes are an error: a bad clause is a status in the result, and the item is refused with the result attached); Like on bytes instead of characters (`_` must match one character, not one byte of `é`).

### Task 30.4 — Event items ★★☆

**How to proceed:** `EventItem::new` (subscriber + 1, cursor = `head`), `poll` (nothing if the cursor is the head; keep events for this subscription whose where clause matches when the item is not disabled; overflow when events were lost), `push` and `overflow` (§1.4), `write` (client handle and fields; clear the overflow mark as it leaves), `Drop`. In `subscription/mod.rs`: `create_event_item` (mode, item count, `check_notifier`, `event_queue_size`), `modify_event_item`, `poll_events` (cold, called by `sample_due` when there are event items), `events_ready`, `write_events` (an EventNotificationList after the data changes, in `build_message`), and event items in delete, set mode, `handles`, the counts of the diagnostics. In `services/subscription.rs`: `Special::Events` for the EventFilter encoding (`i=727`), `accept_event_filter`, the EventFilterResult as the item's filter result.

**Pitfalls:** polling the bus on every sampling pass of a subscription without event items (look at `events.is_empty()` first); writing the EventNotificationList when no item is reportable (an empty list is a malformed message for some clients).

### Task 30.5 — Audit and server events ★☆☆

**How to proceed:** `Server::audit_event` (§1.5: return when the bus is not active; the identity of the session; `extra` adds the subtype's fields), `session_event` (the Server object as source, the action as SourceName, a message with the session's name and the outcome, SessionId); calls in `create_session`, `activate_session` (after the inner function, with its outcome), `close_session`, the session timeout of `expire_sessions`, and `audit_write` for each Write operation (old value read only when auditing). `Store::raise` for server events.

**Pitfalls:** reading the old value of every write even when nobody audits (it costs a seqlock read per write); raising the ActivateSession event before the outcome is known.

### Validate

```sh
cargo course scratch check 30
```

### Measure

`cargo course scratch bench 30`. Then remove the `active()` test from your raise path and measure the first line again; then make `poll` clone the whole `Event` into the queue instead of the selected fields and measure the third.

### When you are done

A client selects the path `ActiveState/Id` with BaseEventType as its type definition. What does your server of this step answer in the EventFilterResult, and what values does the client receive? What changes after step 33, when AlarmConditionType declares that field? Why does the specification prefer a null value to an error for a field the server does not know? (Answer in the solution.)

## 6. Next

Step 31: history. The bus keeps a history of events for HistoryRead, variables keep their past values in memory and on disk, and HistoryUpdate edits them, with its own audit events.
