# Module 10 — Events and methods

Data changes say "this value is now X". Events say "this happened": a session was created, the configuration was reloaded, someone wrote a value. A client subscribes to them with a monitored item on an object's EventNotifier attribute and an **EventFilter** that selects fields and filters events with a small expression language. This module builds the event types, the bus that carries events to subscriptions, the filter parser and evaluator, and the event queues. It ends with the Call service.

| | |
|---|---|
| **Specification** | [Part 4 §7.22.3](https://reference.opcfoundation.org/Core/Part4/v105/docs/7.22.3) (EventFilter), [§7.7](https://reference.opcfoundation.org/Core/Part4/v105/docs/7.7) (ContentFilter: operators and operands), [Part 5 §6.4](https://reference.opcfoundation.org/Core/Part5/v105/docs/6.4) (standard event types), [Part 4 §5.12](https://reference.opcfoundation.org/Core/Part4/v105/docs/5.12) (Method services: Call) |
| **Code** | [`events.rs`](../../crates/fastua/src/events.rs), [`services/subscription.rs`](../../crates/fastua/src/services/subscription.rs) |
| **Documentation** | [Events](../../docs/events.md), [Services: Call](../../docs/services.md) |
| **Exercises** | 10.1 to 10.7 · [solutions](../solutions/10-events-and-methods.md) |
| **Prerequisite** | Module 9 (subscriptions, queues, overflow) |

## Learning goals

- resolve a field by browse name through an event type hierarchy;
- parse an EventFilter and report a status per select clause, per where element and per operand;
- evaluate a where clause with SQL's three-valued logic, including `Like` patterns;
- distribute events to many subscriptions without a lock per subscriber and without work when nobody listens;
- queue events with overflow events, as Part 4 asks;
- dispatch a method call and report argument errors.

## 1. What the specification says

### 1.1 Event types and fields

Every event has a type, a subtype of `BaseEventType` (ns 0, i=2041). The type declares **fields** (properties): `BaseEventType` has `EventId`, `EventType`, `SourceNode`, `SourceName`, `Time`, `ReceiveTime`, `Message`, `Severity`…; `AuditEventType` adds `ActionTimeStamp`, `Status`, `ServerId`, `ClientAuditEntryId`, `ClientUserId`; `AuditSessionEventType` adds `SessionId`; and so on. A subtype has every field of its supertypes. fastua raises audit events for sessions and writes, `SystemEventType` events (for example a rejected configuration) and `BaseModelChangeEventType` events after a reload.

### 1.2 EventFilter

An EventFilter has two parts:

- **select clauses**: a list of `SimpleAttributeOperand`s, each a type definition id, a browse path (field names), an attribute id (Value, or NodeId for the ConditionId) and an index range. Each notification carries the selected fields **in that order**; a field the event does not have is null.
- **where clause**: a `ContentFilter`, a list of elements, each an operator and operands. An operand is a literal, a field (`SimpleAttributeOperand`), or a reference to another element (`ElementOperand`, by index). Element 0 is the root; the event is reported when it evaluates to `true`.

The operators are `Equals`, `IsNull`, `GreaterThan`, `LessThan`, `GreaterThanOrEqual`, `LessThanOrEqual`, `Like`, `Not`, `Between`, `InList`, `And`, `Or`, `Cast`, `InView`, `OfType`, `RelatedTo`, `BitwiseAnd`, `BitwiseOr` (0 to 17). Null propagates as in SQL: `And` is false if either side is false, true if both are true, null otherwise.

The server answers with an **EventFilterResult**: a status per select clause, and per where element a status and a status per operand. A filter with no select clause is `BadEventFilterInvalid`, as is one whose where clause has an invalid element.

### 1.3 Event queues

An event item has a queue (the server picks a default when the client asks for 0). When it overflows, the server inserts an **EventQueueOverflowEventType** event: at the oldest position when discarding the oldest, else in place of the newest. The overflow event itself is never discarded, and there is at most one in the queue.

### 1.4 Call

`Call` invokes methods: for each request, an object id, a method id and input arguments. The method must be a component of the object (`HasComponent`). The result has a status, a status per input argument (when arguments are wrong), and the output arguments. `BadMethodInvalid` for a method that is not a component of the object, `BadArgumentsMissing`, `BadTooManyArguments`, `BadInvalidArgument` with `BadTypeMismatch` on the offending argument.

## 2. How fastua does it

### 2.1 Event types as a table

The event types fastua uses are a static table, [`EVENT_TYPES`](../../crates/fastua/src/events.rs#L166) of [`EventTypeDef`](../../crates/fastua/src/events.rs#L157): id, name, parent, and the fields each type declares, with their declaration ids. [`is_subtype`](../../crates/fastua/src/events.rs#L464) walks the parents; [`declared`](../../crates/fastua/src/events.rs#L489) finds a field on a type or a supertype; [`field`](../../crates/fastua/src/events.rs#L479) also looks in subtypes, like other stacks do when a client selects `SessionId` with `BaseEventType` as type definition: the value is then null for events that do not have it.

### 2.2 Events

An [`Event`](../../crates/fastua/src/events.rs#L505) is a type id and a list of `(declaration id, value)`. [`Event::new`](../../crates/fastua/src/events.rs#L518) fills the BaseEventType fields; the EventId is 16 bytes, a process-wide counter and the time XORed with a random salt (two server runs never produce the same id).

### 2.3 The event bus

[`EventBus`](../../crates/fastua/src/events.rs#L576) is shared by every address space snapshot. [`EventBus::emit`](../../crates/fastua/src/events.rs#L630) returns at once when nobody listens and no event history is kept (`subscribers` and `history_capacity` are atomics). Otherwise it appends the event to a ring of the last 4 096 events and increments `head`, the number of events ever emitted. Event items do not register callbacks: each keeps a **cursor** (the `head` it has seen) and, when its subscription is serviced, [`EventBus::since`](../../crates/fastua/src/events.rs#L658) hands it the events after the cursor and tells it if some were lost (the ring moved past its cursor). An emitter takes one lock; a subscriber takes it only when `head` moved.

### 2.4 Parsing the filter

[`parse_filter`](../../crates/fastua/src/events.rs#L816) decodes the EventFilter body into an [`EventFilter`](../../crates/fastua/src/events.rs#L734) and a [`FilterResult`](../../crates/fastua/src/events.rs#L741). Fields are resolved **once**, here, into a [`Field`](../../crates/fastua/src/events.rs#L704) `{type_id, decl}` by [`read_simple_operand`](../../crates/fastua/src/events.rs#L776): at evaluation time, reading a field is a lookup by declaration id, not by name. Element operands may only point **forward** (`idx > i`): the expression is a tree, with no cycles and a recursion depth bounded by the number of elements. `Cast`, `InView` and `RelatedTo` are reported as unsupported. Only undecodable input is an `Err`; every semantic problem is a status in the result, and `services::subscription` turns a result that is not all Good into `BadEventFilterInvalid` for the item.

### 2.5 Evaluating

[`EventFilter::eval`](../../crates/fastua/src/events.rs#L999) returns `Option<Variant>`, with `None` as null. Comparisons go through [`compare`](../../crates/fastua/src/events.rs#L900), which widens numbers to `f64` (so `Severity >= 500` works with a `UInt16` field and an `Int32` literal), and compares booleans, dates, status codes and strings (including the text of LocalizedText and the name of QualifiedName). [`like`](../../crates/fastua/src/events.rs#L946) implements `%`, `_`, `[set]`, `[^set]` and ranges `[a-c]` recursively on `char` slices.

### 2.6 Event items

An [`EventItem`](../../crates/fastua/src/events.rs#L1080) has a queue of field lists (`Box<[Variant]>`, the selected fields already extracted) and a cursor. [`EventItem::poll`](../../crates/fastua/src/events.rs#L1154), called when its subscription samples (module 9), pulls new events from the bus, keeps those meant for it (a ConditionRefresh targets one subscription, module 13) that pass the where clause, and queues their fields with [`EventItem::push`](../../crates/fastua/src/events.rs#L1183). Events lost on the bus are reported with [`EventItem::overflow`](../../crates/fastua/src/events.rs#L1209). `overflowed` remembers that an overflow event is in the queue.

### 2.7 Call

[`call`](../../crates/fastua/src/services/subscription.rs#L666) decodes each request and asks [`call_method`](../../crates/fastua/src/services/subscription.rs#L702). Condition methods (Acknowledge, Enable, Shelve…) go to `alarms::call` first (module 13). Otherwise the object and the method must exist and be linked by HasComponent; the two server methods implemented are `GetMonitoredItems` (the server and client handles of a subscription's items) and `ResendData` (report every item's current value again). Both take one UInt32 argument, checked by [`subscription_argument`](../../crates/fastua/src/services/subscription.rs#L804).

## 3. Exercises

Start one with `cargo course start <id>`, then check with `cargo course check <id>`.

### Concepts and exercises

Each concept of this module and the exercises where you write its code.

| Concept | Section | Exercises |
|---|---|---|
| Event types and fields | §1.1, §2.1 | 10.1 |
| EventFilter: parsing | §1.2, §2.4 | 10.2 |
| Like | §1.2 | 10.3 |
| Three-valued evaluation | §2.5 | 10.4 |
| The event bus | §2.2, §2.3 | 10.5 |
| Event queues and overflow events | §1.3, §2.6 | 10.6 |
| Call | §1.4, §2.7 | 10.7 |

### Exercise 10.1

**Type hierarchy and field lookup** · ★☆☆ · `events.rs`

Write `is_subtype(t, of)`, `declared(t, name)` and `field(t, name)`, following §2.1, with `event_type(id)`. Stop at `BaseEventType`.

**Why it matters.** A client subscribes to events by naming fields on a type (`BaseEventType/Message`, `AlarmConditionType/ActiveState/Id`). The server must find each field on that type or its supertypes, and decide whether an event is of a given type: everything else in the event engine relies on these three lookups.

**Before you start**, read:

- §1.1 and §2.1 (event types as a table);
- `EVENT_TYPES`, `EventTypeDef` and the helper `event_type(id)` in `events.rs`.

**Pitfalls:**

- Looping forever: stop at `BaseEventType`, which has no parent in the table.
- `declared` only looking at the type itself: a field declared on a supertype belongs to the subtype too.

Validate: `cargo test -p fastua --lib events::tests::select_clauses`

### Exercise 10.2

**Parsing an EventFilter** · ★★★ · `events.rs`

Write `read_simple_operand(r)` and `parse_filter(body)` with its helpers `read_element`, `read_operand` and `element_status`, following §1.2 and §2.4.

- `read_simple_operand`: type definition `i=0` means BaseEventType, an unknown type is `BadTypeDefinitionInvalid`, an empty name in the path is `BadBrowseNameInvalid`; the NodeId attribute with an empty path is the ConditionId (`CONDITION_ID`); the Value attribute with an empty path, or with names outside namespace 0, is an always-null field (`decl` 0); a path of several names is looked up joined with `/` (`ActiveState/Id`); other attributes are `BadAttributeIdInvalid`. Return `Ok(Err(code))` for those, `Err` only when decoding fails.
- `parse_filter`: a select clause that fails is kept as a null field with its code; where operands are decoded from extension objects (`ELEMENT_OPERAND`, `LITERAL_OPERAND`, `SIMPLE_ATTRIBUTE_OPERAND`; `ATTRIBUTE_OPERAND` and others are `BadFilterOperandInvalid`), and a failed operand is kept as a null literal. Element status, in this order: unsupported operator, invalid operator (> 17), wrong operand count (`operand_count_ok`), a failed operand; `OfType` needs a NodeId literal. With no select clause, the select results are empty.

**How to proceed:** write `read_simple_operand` first and run `events::tests::select_clauses`, which parses select clauses only. Then the where clause of `parse_filter`, one element at a time (`read_element`, which reads each operand with `read_operand` and gets the element's code from `element_status`): `where_clauses` checks valid filters, `invalid_where_clauses` each error status in the order of the statement. `--test events invalid_event_items` sends the same errors through CreateMonitoredItems. A failed select clause or operand still takes its slot (a null field, a null literal), so the indexes of the results and of the `ElementOperand`s stay right.

**Why it matters.** An EventFilter is a small program sent by the client: which fields to return, and a where clause to evaluate on each event. Parsing it once, at item creation, into indexes and a compact tree is what makes evaluating thousands of events cheap. The error codes per clause tell the client exactly which part is wrong.

**Before you start**, read:

- §1.2 (EventFilter: select clauses, where clause, operators, operands) and §2.4;
- your `field` and `declared` (10.1), the `ids` of the operand types, and `operand_count_ok`;
- the How to proceed block above.

**Pitfalls:**

- Dropping a failed select clause: keep it as a null field with its code, so the indexes still line up.
- Returning `Err` for a semantic error: `Err` is only for undecodable bytes; a wrong field is `Ok(Err(code))`.
- Checking operand count before the operator: the statement fixes the order of element errors.

Validate: `cargo test -p fastua --lib events::tests::select_clauses`, `events::tests::where_clauses`, `events::tests::invalid_where_clauses` and `cargo test -p fastua --test events invalid_event_items`

### Exercise 10.3

**Like** · ★★☆ · `events.rs`

Write `like(s, p)` on `char` slices, following §2.5. An unclosed `[` matches a literal `[`.

**Why it matters.** `Like` is the text matching operator of OPC UA filters (`Message Like 'Pump%'`). Its wildcards follow SQL with character sets; a recursive matcher on `char` slices is short and handles multi-byte characters correctly.

**Before you start**, read:

- §2.5 and Part 4 Table 123 (Like wildcards): `%` any sequence, `_` one character, `[abc]` a set, `[^abc]` not in the set, `[a-c]` a range;
- the test `like_patterns` for edge cases.

**Pitfalls:**

- Working on bytes: `_` must match one character, which may be several bytes.
- Failing on an unclosed `[`: it matches a literal `[`.
- Treating `-` as a range at the start or end of a set: `[a-]` is the two characters `a` and `-`; a range needs a character on both sides.

Validate: `cargo test -p fastua --lib events::tests::like_patterns` and `events::tests::where_clauses`

### Exercise 10.4

**Three-valued evaluation** · ★★★ · `events.rs`

Write `compare(a, b)` and `EventFilter::eval(i, ev)`, following §1.2 and §2.5. `compare` tries numbers first (`as_number`, which excludes booleans), then booleans, dates, status codes, strings (`as_str`), and finally equality. In `eval`, a missing operand value (null) makes comparisons null; `IsNull` is never null; `And`/`Or` follow SQL; `InList` is true if any listed value equals the first; `OfType` is true if the event's type is the literal type or a subtype; `BitwiseAnd`/`BitwiseOr` work on integers and return an `Int64`.

**Every operator, precisely.** `arg(k)` is the value of operand `k` (`self.operand(…)`, already `None` for a missing field or an empty literal); "null" is `None`. `compare` returns `Option<Ordering>` (`Cmp` is an alias of `std::cmp::Ordering`): numbers through `as_number` (DateTime counts as a number there), then two Booleans, two DateTimes, two StatusCodes, two strings (`as_str`), and otherwise `Some(Equal)` if the values are equal, `None` if not (not comparable).

| Operator | Result |
|---|---|
| `IsNull` | true when `arg(0)` is null, else false; never null |
| `Not` | the negation of a Boolean; null for null or a non-Boolean |
| `And`, `Or` | SQL rules on Booleans (anything that is not a Boolean counts as null): `And` is false if either is false, true if both true, else null; `Or` is true if either is true, false if both false, else null |
| `Equals`, `GreaterThan`, `LessThan`, `GreaterThanOrEqual`, `LessThanOrEqual` | null if either operand is null; otherwise true when `compare` gives the matching ordering, **false** when it gives another one or `None` |
| `Between` | null if any operand is null; true when `arg(0) ≥ arg(1)` and `arg(0) ≤ arg(2)` |
| `InList` | null if `arg(0)` is null; true when any other operand compares `Equal` to it |
| `Like` | null if an operand is null or not a string (`as_str`); else `like` on the two strings turned into `Vec<char>` (exercise 10.3) |
| `OfType` | operand 0 must be a literal NodeId of namespace 0 (else null): true when the event's type is that type or a subtype (`is_subtype`), false for a NodeId of another namespace |
| `BitwiseAnd`, `BitwiseOr` | null if an operand is null or not an integer (`as_integer`); else an `Int64` |
| any other | null |

**Why it matters.** The where clause decides which events reach the client. It uses three-valued logic: a missing field is null, and `null AND false` is false while `null AND true` is null. Getting this wrong either floods the client or hides events it asked for.

**Before you start**, read:

- §1.2 (operators) and §2.5;
- `as_number`, `as_integer`, `as_str`, `like`, `is_subtype`, the `op` constants, and the parsed filter structure (10.2).

**Pitfalls:**

- Comparing numbers of different types as unequal: widen to `f64` first.
- Making `IsNull` return null for a null operand: it returns true.
- `Or(true, null)` is true, `Or(false, null)` is null, as in SQL.

Validate: `cargo test -p fastua --lib events::tests::where_clauses` and `cargo test -p fastua --test events session_and_reload_events`

### Exercise 10.5

**The event bus** · ★★☆ · `events.rs`

Write `EventBus::emit(ev)` and `EventBus::since(cursor, f)`, following §2.3. `emit` records the event in the history (when its capacity is not 0 and the event has no `target`), then in the ring (when someone listens), and only then increments `head` with Release. `since` returns the new cursor and whether the reader lost events.

**Why it matters.** Many subscriptions may watch the same events. The bus stores each event once in a ring; each subscriber keeps a cursor and reads what it has not seen. Emitting costs one lock, and a subscriber with nothing new costs one atomic load.

**Before you start**, read:

- §2.3 (the event bus);
- the `EventBus` fields (`ring`, `head`, `subscribers`, `history_capacity`, the history) and the `Event` type.

**Pitfalls:**

- Incrementing `head` before the event is in the ring: a reader could see the new head and miss the event.
- Recording targeted events (refresh answers for one client) in the history.

Validate: `cargo test -p fastua --lib events::tests::bus_and_overflow`, `events::tests::event_history_keeps_the_newest` and `cargo test -p fastua --test events session_and_reload_events`

### Exercise 10.6

**Event queues with overflow events** · ★★★ · `events.rs`

Write `EventItem::poll`, `EventItem::push` and `EventItem::overflow`, following §1.3 and §2.6.

- `poll`: nothing to do if the bus head equals the cursor; otherwise take the events from `since`, keep those whose `target` is `None` or this subscription (and this item, or item 0), and queue the fields of those that match the filter; the RefreshStart and RefreshEnd events of a targeted refresh are queued whatever the where clause; a disabled item queues nothing; if events were lost, call `overflow`.
- `push` with a full queue, discarding the oldest: if no overflow event is queued, remove the two oldest entries, put an overflow event at the front, and append; if one is queued (at the front), remove the entry after it and append. Discarding the newest: replace the newest with an overflow event, once; later events are dropped while it is there.
- `overflow`: at most one overflow event, at the front or the back according to the policy, making room if the queue is full.

**Why it matters.** An event item queues the events that passed its filter until the next Publish. When the queue overflows, the client must be told with a special EventQueueOverflowEventType event, placed where the policy says, and only once, so the client knows events were lost without being flooded.

**Before you start**, read:

- §1.3 (event queues) and §2.6;
- your `since` (10.5) and `eval` (10.4), and the `EventItem` fields.

**Pitfalls:**

- Queuing more than one overflow event.
- Applying the where clause to RefreshStart/RefreshEnd of a targeted refresh: they are always queued.
- Queuing for a disabled item.

Validate: `cargo test -p fastua --lib events::tests::bus_and_overflow` and `cargo test -p fastua --test events session_and_reload_events`

### Exercise 10.7

**Call** · ★★☆ · `services/subscription.rs`

Write `call_method(s, space, object, method, args, resend)`, its helpers `call_condition_method`, `write_source`, `check_method_of` and `call_server_method`, and `subscription_argument(args)`, following §1.4 and §2.7. In `call_condition_method`, build an `alarms::Caller` (the session's user and rights, a `refresh` closure that checks a subscription and an event item id of the session, and a `write` closure that calls `write_source`, which writes a number to a variable's cell) and delegate to `alarms::call`. In `call_method`, when that returns `Some`, it is the result, except that `BadNodeIdUnknown` becomes `BadMethodInvalid` if the object exists, and a success sets `*resend`. Otherwise `check_method_of` checks that the object has the method as a component, and `call_server_method` runs the Server methods: `GetMonitoredItems` returns two UInt32 arrays (`Subscription::handles`); `ResendData` calls `resend_initial_values` and sets `*resend` so the connection services the subscription at once.

**Why it matters.** Call runs methods: the standard ones fastua implements (GetMonitoredItems, ResendData, the alarm methods) and the condition methods. The error mapping matters because clients use it to tell an unknown method from a refused one.

**Before you start**, read:

- §1.4 and §2.7 (Call);
- `alarms::call` and `alarms::Caller` (module 13), `Subscription::handles`, `resend_initial_values`.

**Pitfalls:**

- Returning `BadNodeIdUnknown` for an existing object with an unknown method: it becomes `BadMethodInvalid`.
- Forgetting `*resend = true`: the connection would wait for the next timer to send the refreshed values.

Validate: `cargo test -p fastua --test subscriptions methods_cancel_index_ranges_and_capabilities` and `cargo test -p fastua --test alarms`

## Going further

- The ring keeps 4 096 events. What does a subscriber see when the server emits 10 000 events between two of its samples, and why is that acceptable?
- Why are fields resolved to declaration ids at parse time? Estimate the cost of resolving `Severity` by name for every event and every item.
- `EventItem::write` resets `overflowed` when it sends the front entry with discardOldest, and only when the queue empties with discardNewest. Why the difference?
- Element operands may only point forward. Which valid filters does that rule out, and how would a client rewrite them?
