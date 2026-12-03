# Solutions — Module 10, events and methods

[Statements](../modules/10-events-and-methods.md) · `cargo course solution <id>` prints the reference code.

## Solution 10.1

**Type hierarchy and field lookup** · [`is_subtype`](../../crates/fastua/src/events.rs#L464), [`declared`](../../crates/fastua/src/events.rs#L489), [`field`](../../crates/fastua/src/events.rs#L479)

**Approach, step by step:**

1. `is_subtype`: walk `parent` from `t` until you meet `of` (true) or pass BaseEventType (false).
2. `declared`: walk up from `t`, searching each type's fields for `name`; return its declaration id.
3. `field`: try `declared`; if absent, search the subtypes of `t` in the table (a null field for events that lack it).

```rust
pub fn is_subtype(mut t: u32, of: u32) -> bool {
    loop {
        if t == of {
            return true;
        }
        match event_type(t) {
            Some(d) if d.id != BASE_EVENT_TYPE => t = d.parent,
            _ => return false,
        }
    }
}

fn declared(mut t: u32, name: &str) -> Option<u32> {
    loop {
        let d = event_type(t)?;
        if let Some(f) = d.fields.iter().find(|f| f.1 == name) {
            return Some(f.0);
        }
        if d.id == BASE_EVENT_TYPE {
            return None;
        }
        t = d.parent;
    }
}

fn field(t: u32, name: &str) -> Option<u32> {
    declared(t, name).or_else(|| {
        EVENT_TYPES
            .iter()
            .filter(|d| is_subtype(d.id, t))
            .find_map(|d| d.fields.iter().find(|f| f.1 == name).map(|f| f.0))
    })
}
```

How it works:

- The hierarchy is a tree rooted at `BaseEventType`, whose `parent` is not an event type: both walks stop there explicitly instead of relying on `def` failing, and an unknown type stops them too.
- A field is identified by the id of its **declaration**: `SessionId` is declared once, on `AuditSessionEventType`, and every subtype (`AuditCreateSessionEventType`, `AuditActivateSessionEventType`) inherits that same id. Events store their fields under declaration ids, so selecting `SessionId` with any of those type definitions finds the same value.
- `field` looks **down** as a fallback. A client that selects `SessionId` with type definition `BaseEventType` (common: clients often use BaseEventType for every clause) gets the field of the subtype that declares it, and `Field::value` returns null for events that are not of that subtype. A strict reading of the specification would refuse the clause; following other stacks makes more clients work.
- `select_clauses` checks the inherited lookup (`EventId` on `AuditCreateSessionEventType`), the downward one (`SessionId` on `BaseEventType`) and both directions of `is_subtype`.
- The table is small (a few dozen types), so linear search is fine: these functions run when a filter is parsed and when an item is checked, not per event (except `is_subtype` in `Field::value`, a walk of two or three parents).

**Common mistakes:**

- Returning a field declared on a sibling type in `declared`: only `t` and its ancestors count.

## Solution 10.2

**Parsing an EventFilter** · [`read_simple_operand`](../../crates/fastua/src/events.rs#L776), [`parse_filter`](../../crates/fastua/src/events.rs#L816), [`read_element`](../../crates/fastua/src/events.rs#L844), [`read_operand`](../../crates/fastua/src/events.rs#L862), [`element_status`](../../crates/fastua/src/events.rs#L885)

**Approach, step by step:**

1. `read_simple_operand`: decode type, path, attribute and range; map the cases of the statement to a field id or an error code.
2. `parse_filter`: decode select clauses, each through `read_simple_operand`; then the where elements with `read_element`: operator, operands (`read_operand`, by their ExtensionObject type), then the element status in the given order (`element_status`).

```rust
fn read_simple_operand(r: &mut Reader) -> DResult<Result<Field, u32>> {
    let type_def = r.node_id()?;
    let path = r.array(3, |r| r.qualified_name())?;
    let attribute = r.u32()?;
    let _index_range = r.str()?;
    let type_id = match type_def {
        NodeId::Numeric(0, 0) => BASE_EVENT_TYPE,
        NodeId::Numeric(0, t) if event_type(t).is_some() => t,
        _ => return Ok(Err(BAD_TYPE_DEFINITION_INVALID)),
    };
    if path.iter().any(|q| q.name.is_empty()) {
        return Ok(Err(status::BAD_BROWSE_NAME_INVALID));
    }
    let decl = match (attribute, &path[..]) {
        (crate::services::attr::NODE_ID, []) => CONDITION_ID,
        (crate::services::attr::VALUE, []) => 0,
        (crate::services::attr::VALUE, [q]) if q.ns == 0 => field(type_id, &q.name).unwrap_or(0),
        (crate::services::attr::VALUE, p) if p.iter().all(|q| q.ns == 0) => {
            let name: Vec<&str> = p.iter().map(|q| &*q.name).collect();
            field(type_id, &name.join("/")).unwrap_or(0)
        }
        (crate::services::attr::VALUE, _) => 0,
        _ => return Ok(Err(status::BAD_ATTRIBUTE_ID_INVALID)),
    };
    Ok(Ok(Field { type_id, decl }))
}
```

`parse_filter`, select part and where part:

```rust
pub fn parse_filter(body: &[u8]) -> DResult<(EventFilter, FilterResult)> {
    let mut r = Reader::new(body);
    let mut filter = EventFilter::default();
    let mut result = FilterResult::default();
    let n = r.length(13)?.unwrap_or(0);
    for _ in 0..n {
        let (field, code) = match read_simple_operand(&mut r)? {
            Ok(f) => (f, status::GOOD),
            Err(code) => (Field { type_id: BASE_EVENT_TYPE, decl: 0 }, code),
        };
        filter.select.push(field);
        result.select.push(code);
    }
    let count = r.length(8)?.unwrap_or(0);
    for i in 0..count {
        let (element, codes) = read_element(&mut r, i, count)?;
        filter.where_.push(element);
        result.elements.push(codes);
    }
    if filter.select.is_empty() {
        // Nothing to report: the filter is useless (Part 4 §7.22.3).
        result.select.clear();
    }
    Ok((filter, result))
}

fn read_element(r: &mut Reader, i: usize, count: usize) -> DResult<(Element, (u32, Vec<u32>))> {
    let op = r.u32()?;
    let nops = r.length(3)?.unwrap_or(0);
    let mut operands = Vec::with_capacity(nops);
    let mut op_codes = Vec::with_capacity(nops);
    for _ in 0..nops {
        let (operand, code) = match read_operand(r, i, count)? {
            Ok(o) => (o, status::GOOD),
            Err(c) => (Operand::Literal(Variant::Empty), c),
        };
        operands.push(operand);
        op_codes.push(code);
    }
    let code = element_status(op, &operands, &op_codes);
    Ok((Element { op, operands }, (code, op_codes)))
}

fn read_operand(r: &mut Reader, i: usize, count: usize) -> DResult<Result<Operand, u32>> {
    let (type_id, enc, ob) = r.extension_object_raw()?;
    let mut b = Reader::new(ob);
    Ok(match (type_id.as_ns0(), enc) {
        (Some(ELEMENT_OPERAND), 1) => {
            let idx = b.u32()? as usize;
            // Only forward references: no cycles, bounded recursion.
            if idx > i && idx < count {
                Ok(Operand::Element(idx))
            } else {
                Err(BAD_FILTER_OPERAND_INVALID)
            }
        }
        (Some(LITERAL_OPERAND), 1) => Ok(Operand::Literal(b.variant()?)),
        (Some(SIMPLE_ATTRIBUTE_OPERAND), 1) => read_simple_operand(&mut b)?.map(Operand::Field),
        // AttributeOperand (browse paths through views) is not supported.
        (Some(ATTRIBUTE_OPERAND), 1) => Err(BAD_FILTER_OPERAND_INVALID),
        _ => Err(BAD_FILTER_OPERAND_INVALID),
    })
}

fn element_status(op: u32, operands: &[Operand], op_codes: &[u32]) -> u32 {
    let code = match op {
        op::CAST | op::IN_VIEW | op::RELATED_TO => BAD_FILTER_OPERATOR_UNSUPPORTED,
        o if o > op::BITWISE_OR => BAD_FILTER_OPERATOR_INVALID,
        o if !operand_count_ok(o, operands.len()) => BAD_FILTER_OPERAND_COUNT_MISMATCH,
        _ if op_codes.iter().any(|&c| c != status::GOOD) => BAD_FILTER_OPERAND_INVALID,
        _ => status::GOOD,
    };
    if code == status::GOOD && op == op::OF_TYPE && !matches!(&operands[0], Operand::Literal(Variant::NodeId(_))) {
        return BAD_FILTER_OPERAND_INVALID;
    }
    code
}

Explanation: course/solutions/10-events-and-methods.md
```

How it works:

- **Two kinds of failure.** `DResult` (the outer `Result`) is for bytes that cannot be decoded: the request is malformed and the item fails with `BadEventFilterInvalid`. The inner `Result<Field, u32>` is a semantic problem with one clause: the clause gets its own status in the EventFilterResult, so the client can tell which of its clauses is wrong. The filter is still built (with a null field or a null literal in place) so that the indices of the other clauses and operands stay right.
- **Resolved once.** A select clause becomes `Field { type_id, decl }`; at evaluation, `Field::value` is a subtype check and a search by id in the event's few fields. No string comparison per event.
- **Unknown fields are null, not errors.** A field name the type does not know resolves to `decl` 0, which `Field::value` always reports as null: the specification treats a field missing from an event as null, and this keeps a filter written for a richer server usable.
- **Nested names.** `ActiveState/Id` is a path of two names; the table stores such fields under the joined name, so the lookup is the same.
- **Forward references only.** `idx > i` rejects an element that refers to itself or to an earlier one; `idx < count` rejects one past the end. With that rule, `eval` recurses at most `count` deep and can never loop.
- **Order of element checks.** The operator first (an unsupported or invalid operator makes the operand count meaningless), then the count, then the operands, then the `OfType` literal. `invalid_where_clauses` builds one element of each kind and checks the codes; the last one (`Not` of element 0, a backward reference) is `BadFilterOperandInvalid`.
- **No select clause.** The results array stays empty; `services::subscription` refuses a filter whose `select_len()` is 0 or whose result is not all Good (`invalid_event_items`).

**Common mistakes:**

- Joining a multi-name path with `.` instead of `/`.

## Solution 10.3

**Like** · [`like`](../../crates/fastua/src/events.rs#L946)

**Approach, step by step:**

1. Empty pattern: match only an empty string.
2. `%`: try the rest of the pattern at every position of the string.
3. `_`: consume one character.
4. `[`: parse the set up to `]` (negation, ranges), test the current character; unclosed means a literal.
5. Any other character: must equal the current one.

```rust
fn like(s: &[char], p: &[char]) -> bool {
    match p.first() {
        None => s.is_empty(),
        Some('%') => (0..=s.len()).any(|i| like(&s[i..], &p[1..])),
        Some('_') => !s.is_empty() && like(&s[1..], &p[1..]),
        Some('[') => {
            let Some(end) = p.iter().position(|&c| c == ']') else {
                return !s.is_empty() && s[0] == '[' && like(&s[1..], &p[1..]);
            };
            let Some(&c) = s.first() else { return false };
            let (neg, set) = match p[1..end].split_first() {
                Some(('^', rest)) => (true, rest),
                _ => (false, &p[1..end]),
            };
            let mut hit = false;
            let mut i = 0;
            while i < set.len() {
                if i + 2 < set.len() && set[i + 1] == '-' {
                    hit |= set[i] <= c && c <= set[i + 2];
                    i += 3;
                } else {
                    hit |= set[i] == c;
                    i += 1;
                }
            }
            hit != neg && like(&s[1..], &p[end + 1..])
        }
        Some(&c) => s.first() == Some(&c) && like(&s[1..], &p[1..]),
    }
}
```

How it works:

- The function matches the first pattern element and recurses on the rest. An empty pattern matches only an empty string.
- `%` tries every split: zero characters, one, …, all of them. That is exponential in the worst case (`%a%a%a%…`), but patterns come from a client's filter and strings from event fields of a few dozen characters; a dynamic-programming version would be needed for untrusted long inputs.
- `_` consumes exactly one character.
- `[…]` is a set of characters and ranges `a-c`, negated with a leading `^`; it consumes one character. `hit != neg` is "in the set" for a normal set and "not in the set" for a negated one.
- **`char`, not bytes.** Patterns and strings are matched as Unicode scalar values, so `_` matches one character even when it is several bytes in UTF-8. The caller collects both into `Vec<char>` once.
- `where_clauses` filters on `SourceName Like "Ser_e%"` (matching "Server"); `like_patterns` covers `%` at the end, `_`, a range, a negated set, and a pattern shorter than the string.

**Common mistakes:**

- Treating `[^…]` as a literal `^`.

## Solution 10.4

**Three-valued evaluation** · [`compare`](../../crates/fastua/src/events.rs#L900), [`EventFilter::eval`](../../crates/fastua/src/events.rs#L999)

**Approach, step by step:**

1. `compare`: try numbers (both convertible), then booleans, dates, status codes, strings, else equality; return an `Ordering` or `None`.
2. `eval(i)`: evaluate element `i` by operator, recursing into element operands; map each operator to its rule from the statement.

```rust
fn compare(a: &Variant, b: &Variant) -> Option<Cmp> {
    if let (Some(x), Some(y)) = (as_number(a), as_number(b)) {
        return x.partial_cmp(&y);
    }
    match (a, b) {
        (Variant::Boolean(x), Variant::Boolean(y)) => Some(x.cmp(y)),
        (Variant::DateTime(x), Variant::DateTime(y)) => Some(x.cmp(y)),
        (Variant::StatusCode(x), Variant::StatusCode(y)) => Some(x.cmp(y)),
        _ => match (as_str(a), as_str(b)) {
            (Some(x), Some(y)) => Some(x.cmp(y)),
            _ => (a == b).then_some(Cmp::Equal),
        },
    }
}
```

`eval`:

```rust
let e = self.where_.get(i)?;
let arg = |k: usize| self.operand(&e.operands[k], ev);
let b = |x: bool| Some(Variant::Boolean(x));
let truth = |v: Option<Variant>| match v {
    Some(Variant::Boolean(x)) => Some(x),
    _ => None,
};
match e.op {
    op::IS_NULL => b(arg(0).is_none()),
    op::NOT => truth(arg(0)).map(|x| Variant::Boolean(!x)),
    op::AND => match (truth(arg(0)), truth(arg(1))) {
        (Some(false), _) | (_, Some(false)) => b(false),
        (Some(true), Some(true)) => b(true),
        _ => None,
    },
    op::OR => match (truth(arg(0)), truth(arg(1))) {
        (Some(true), _) | (_, Some(true)) => b(true),
        (Some(false), Some(false)) => b(false),
        _ => None,
    },
    op::EQUALS | op::GREATER_THAN | op::LESS_THAN | op::GREATER_THAN_OR_EQUAL | op::LESS_THAN_OR_EQUAL => {
        let c = compare(&arg(0)?, &arg(1)?);
        b(match e.op {
            op::EQUALS => c == Some(Cmp::Equal),
            op::GREATER_THAN => c == Some(Cmp::Greater),
            op::LESS_THAN => c == Some(Cmp::Less),
            op::GREATER_THAN_OR_EQUAL => matches!(c, Some(Cmp::Greater | Cmp::Equal)),
            _ => matches!(c, Some(Cmp::Less | Cmp::Equal)),
        })
    }
    op::BETWEEN => {
        let v = arg(0)?;
        b(matches!(compare(&v, &arg(1)?), Some(Cmp::Greater | Cmp::Equal))
            && matches!(compare(&v, &arg(2)?), Some(Cmp::Less | Cmp::Equal)))
    }
    op::IN_LIST => {
        let v = arg(0)?;
        b((1..e.operands.len()).any(|k| arg(k).is_some_and(|x| compare(&v, &x) == Some(Cmp::Equal))))
    }
    op::LIKE => {
        let (v, p) = (arg(0)?, arg(1)?);
        let (s, p) = (as_str(&v)?, as_str(&p)?);
        b(like(&s.chars().collect::<Vec<_>>(), &p.chars().collect::<Vec<_>>()))
    }
    op::OF_TYPE => match &e.operands[0] {
        Operand::Literal(Variant::NodeId(t)) => b(matches!(**t, NodeId::Numeric(0, t) if is_subtype(ev.type_id, t))),
        _ => None,
    },
    op::BITWISE_AND | op::BITWISE_OR => {
        let (x, y) = (as_integer(&arg(0)?)?, as_integer(&arg(1)?)?);
        Some(Variant::Int64(if e.op == op::BITWISE_AND { x & y } else { x | y }))
    }
    _ => None,
}
```

How it works:

- **Null as `None`.** A field the event does not have, a null literal and the result of a comparison with null are all `None`. The `?` operator propagates null through comparisons for free: `Severity > 500` on an event without a severity is null, not false.
- **SQL logic.** `And` is false as soon as one side is false (even if the other is null), `Or` true as soon as one is true; otherwise null wins. `Not null` is null. Only a final `Some(Boolean(true))` reports the event (`matches`), so null and false both filter it out at the top.
- **Implicit conversions.** A client writes `Severity >= 500` with an `Int32` or `UInt32` literal; the field is a `UInt16`. Widening both to `f64` compares them by value. Booleans are excluded from that widening so that `true` is not `1.0`; strings compare with the text of a LocalizedText (`Message`) or the name of a QualifiedName.
- **InList** compares the first operand with each of the others; a null item in the list is skipped. `where_clauses` lists a `UInt32` and a `Double` and matches a `UInt16` severity of 7.
- **OfType** compares the event's own type with the literal, including subtypes: `OfType(AuditEventType)` passes every audit event. `session_and_reload_events` uses it to keep only `AuditCreateSessionEventType` events on one item, and `Severity >= 500` on another.
- **Element operands** recurse through `operand`, which calls `eval` on a later element; the parse-time rule guarantees termination.
- Operators that are not evaluated (`Cast`, `InView`, `RelatedTo`) cannot reach `eval` in a filter that was accepted; the `_ => None` arm is for safety.

**Common mistakes:**

- Short-circuiting `And` on a null left operand: the right one may be false, which makes the result false.

## Solution 10.5

**The event bus** · [`EventBus::emit`](../../crates/fastua/src/events.rs#L630), [`EventBus::since`](../../crates/fastua/src/events.rs#L658)

**Approach, step by step:**

1. `emit`: return if nobody listens and no history is kept; lock; record in the history if allowed; push into the ring (overwriting the oldest); increment `head` (Release).
2. `since`: load `head` (Acquire); if equal to the cursor return; lock; compute how many events are still in the ring; call `f` on each after the cursor; return the new cursor and whether some were lost.

```rust
pub fn emit(&self, ev: Event) {
    let listeners = self.subscribers.load(Ordering::Relaxed) > 0;
    let capacity = self.history_capacity.load(Ordering::Relaxed);
    if !listeners && capacity == 0 {
        return;
    }
    let ev = Arc::new(ev);
    if capacity > 0 && ev.target.is_none() {
        let mut h = self.history.lock().unwrap_or_else(|e| e.into_inner());
        if h.events.len() >= capacity {
            h.events.pop_front();
        }
        h.events.push_back(ev.clone());
        h.next += 1;
    }
    if listeners {
        let mut ring = self.ring.lock().unwrap_or_else(|e| e.into_inner());
        if ring.len() == RING {
            ring.pop_front();
        }
        ring.push_back(ev);
        self.head.fetch_add(1, Ordering::Release);
    }
}

fn since(&self, cursor: u64, mut f: impl FnMut(&Event)) -> (u64, bool) {
    let ring = self.ring.lock().unwrap_or_else(|e| e.into_inner());
    let head = self.head.load(Ordering::Relaxed);
    let first = head - ring.len() as u64;
    for ev in ring.iter().skip(cursor.saturating_sub(first) as usize) {
        f(ev);
    }
    (head, cursor < first)
}
```

How it works:

- **Free when unused.** Two relaxed loads and a return: a server without event subscribers and without event history pays nothing for raising events. Callers also check `active()` before building an event at all (building one allocates its field list).
- **One copy for everyone.** The event is put in an `Arc` once; the ring and the history share it, and each subscriber extracts only the fields it selected.
- **Positions.** `head` counts events ever pushed to the ring, so the ring holds events `head − len .. head`. A cursor is a position in that numbering. `skip(cursor − first)` starts after what the reader has seen; if the cursor is before `first`, the reader lost the events in between (`lost` is true) and reads from the oldest one still there.
- **head and the lock.** `head` is incremented under the ring lock, so `since` (also under the lock) sees a consistent `head` and ring. It is also read **without** the lock by `EventItem::poll`, as a fast "anything new?" check: the Release increment, paired with the Acquire load in `head()`, makes that check safe, and a stale read only delays the events to the next pass.
- **History.** HistoryRead on events (module 11) reads the last `history_capacity` events, with their own sequence numbers (`next`). A ConditionRefresh replays condition states to one subscription (`target` is set): those are not new events and stay out of the history.
- `event_history_keeps_the_newest` emits three events with a capacity of 2 and no listener: the history has the last two and the ring stays empty.

**Common mistakes:**

- Reporting lost events when the cursor is exactly at the ring's oldest event: compare carefully with the ring size.

## Solution 10.6

**Event queues with overflow events** · [`EventItem::poll`](../../crates/fastua/src/events.rs#L1154), [`EventItem::push`](../../crates/fastua/src/events.rs#L1183), [`EventItem::overflow`](../../crates/fastua/src/events.rs#L1209)

**Approach, step by step:**

1. `poll`: compare cursor and head; take the new events; keep those for everyone or for this subscription/item; queue those that pass the filter (refresh markers always); call `overflow` if events were lost.
2. `push`: implement the two policies as described, keeping at most one overflow event.
3. `overflow`: add the single overflow event at the policy's end, making room if needed.

```rust
pub fn poll(&mut self) -> bool {
    if self.bus.head() == self.cursor {
        return false;
    }
    let bus = self.bus.clone();
    let mut queued = false;
    let enabled = self.mode != crate::subscription::MODE_DISABLED;
    let (cursor, lost) = bus.since(self.cursor, |ev| {
        let for_me = ev.target.is_none_or(|(s, i)| s == self.subscription && (i == 0 || i == self.id));
        let framing = ev.target.is_some()
            && matches!(ev.type_id, types::REFRESH_START_EVENT_TYPE | types::REFRESH_END_EVENT_TYPE);
        if enabled && for_me && (framing || self.filter.matches(ev)) {
            let f = self.filter.fields(ev);
            self.push(f);
            queued = true;
        }
    });
    self.cursor = cursor;
    if lost && enabled {
        self.overflow();
    }
    queued
}

fn push(&mut self, fields: Box<[Variant]>) {
    if self.queue.len() < self.queue_size {
        self.queue.push_back(fields);
        return;
    }
    if self.discard_oldest {
        if self.overflowed {
            self.queue.remove(1);
        } else {
            self.queue.pop_front();
            self.queue.pop_front();
            self.overflowed = true;
            let f = self.overflow_fields();
            self.queue.push_front(f);
        }
        self.queue.push_back(fields);
    } else if !self.overflowed {
        self.queue.pop_back();
        self.overflowed = true;
        let f = self.overflow_fields();
        self.queue.push_back(f);
    }
}

fn overflow(&mut self) {
    if self.overflowed {
        return;
    }
    self.overflowed = true;
    let f = self.overflow_fields();
    let full = self.queue.len() >= self.queue_size;
    if self.discard_oldest {
        if full {
            self.queue.pop_front();
        }
        self.queue.push_front(f);
    } else {
        if full {
            self.queue.pop_back();
        }
        self.queue.push_back(f);
    }
}
```

How it works:

- **The fast check.** Most passes find `head == cursor` with one atomic load and return. The bus is cloned (an `Arc`) so that the closure can borrow `self` mutably while the bus is borrowed.
- **Disabled items** still move their cursor: when re-enabled, they report new events, not a backlog. Lost events are not reported for them either.
- **Targeted events.** A ConditionRefresh (module 13) emits the current state of every condition for one subscription, optionally one item; other items skip them. The RefreshStart and RefreshEnd events that frame the refresh are queued even if the where clause would reject them: a client filtering on `OfType(ConditionType)` must still see where the refresh starts and ends.
- **Fields extracted at once.** The queue holds `Box<[Variant]>` of the selected fields, not the event: an item that selects three fields keeps three values per event, and publishing (`write`) just encodes them.
- **discardOldest.** On the first overflow, the two oldest entries go: one to make room for the overflow event at the front, one for the new event at the back. Later overflows remove the entry **after** the overflow event (index 1), the oldest real event, and the overflow event stays at the front. The queue size is at least 2 (`event_queue_size`), so there is always room for both.
- **discardNewest.** The newest entry is replaced by the overflow event, once; while it is there, new events are dropped. The client sees the events up to the overflow, then the overflow event, then nothing until the queue drains.
- **Events lost on the bus** (the ring moved past the cursor) are an overflow too, reported the same way without dropping a real event unless the queue is full.
- `bus_and_overflow` emits three events into a queue of 2 with discardOldest and finds the overflow event (its `EventType` field) first, followed by the third event. It also checks that dropping the item unregisters it from the bus (`active()` becomes false).

**Common mistakes:**

- Placing the overflow event at the back with discardOldest: it goes to the front.

## Solution 10.7

**Call** · [`call_method`](../../crates/fastua/src/services/subscription.rs#L702), [`call_condition_method`](../../crates/fastua/src/services/subscription.rs#L728), [`write_source`](../../crates/fastua/src/services/subscription.rs#L752), [`check_method_of`](../../crates/fastua/src/services/subscription.rs#L764), [`call_server_method`](../../crates/fastua/src/services/subscription.rs#L777), [`subscription_argument`](../../crates/fastua/src/services/subscription.rs#L804)

**Approach, step by step:**

1. `call_condition_method`: build the `Caller` with the session's identity, rights and the two closures (`write` calls `write_source`), and call `alarms::call`.
2. `call_method`: map its result as described.
3. Otherwise `check_method_of`, then `call_server_method` handles GetMonitoredItems and ResendData with `subscription_argument`.
4. `subscription_argument`: a slice pattern on the arguments: none is `BadArgumentsMissing`, one UInt32 gives its value, one of another type is `BadInvalidArgument` with `BadTypeMismatch` for that argument, more is `BadTooManyArguments`.

```rust
fn call_method(
    s: &Session,
    space: &AddressSpace,
    object: &NodeId,
    method: &NodeId,
    args: &[Variant],
    resend: &mut bool,
) -> CallResult {
    if let Some(r) = call_condition_method(s, space, object, method, args) {
        if r.is_ok() {
            *resend = true;
        }
        return match r {
            Err((status::BAD_NODE_ID_UNKNOWN, _)) if space.find(object).is_some() => {
                Err((BAD_METHOD_INVALID, Vec::new()))
            }
            r => r,
        };
    }
    check_method_of(space, object, method)?;
    call_server_method(s, method, args, resend)
}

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

fn write_source(space: &AddressSpace, id: &NodeId, v: Variant) {
    let Some(node) = space.get(id) else { return };
    if let NodeKind::Variable { value: crate::address_space::ValueSource::Cell(cell), .. } = &node.kind {
        let f = crate::value::variant_as_f64(&v).unwrap_or(0.0);
        if let Some(v) = crate::value::variant_from_f64(cell.kind(), f) {
            let now = now_ticks();
            cell.write(&v, status::GOOD, now, now);
        }
    }
}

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

fn subscription_argument(args: &[Variant]) -> Result<u32, (u32, Vec<u32>)> {
    match args {
        [] => Err((BAD_ARGUMENTS_MISSING, Vec::new())),
        [Variant::UInt32(id)] => Ok(*id),
        [_] => Err((BAD_INVALID_ARGUMENT, vec![status::BAD_TYPE_MISMATCH])),
        _ => Err((BAD_TOO_MANY_ARGUMENTS, Vec::new())),
    }
}

Explanation: course/solutions/10-events-and-methods.md
```

How it works:

- **The caller interface.** `alarms` (module 13) knows nothing about sessions or subscriptions. The closures give it exactly what condition methods need: who is calling and whether they may write, a way to check that a subscription and event item of this session exist (ConditionRefresh, ConditionRefresh2), and a way to write a value into a variable (the answer of a dialog condition, Respond). That keeps the dependency one-way.
- **Delegation first.** Condition methods are called on a condition instance with the method of its **type** (for example `AcknowledgeableConditionType.Acknowledge`), which is not a HasComponent of the instance; the generic check below would refuse them. `alarms::call` returns `None` when the call is not for it.
- **`BadNodeIdUnknown` vs `BadMethodInvalid`.** If the alarms code did not find the condition but the object exists, the method is the problem, not the object.
- **resend.** A successful condition method may emit events (an acknowledgement changes the condition's state), and ResendData queues data: the session's connection is told to service its subscriptions right away rather than at the next timer.
- **Argument errors** come back with one code per argument when the argument itself is wrong: one `UInt32` was expected, an `Int32` gives `BadInvalidArgument` with `[BadTypeMismatch]`. `methods_cancel_index_ranges_and_capabilities` checks each case, a call on an object that does not have the method (`BadMethodInvalid`, `0x80750000`), and that ResendData makes the current value appear again.
- **Outputs** are UInt32 arrays with a type id, so that an empty subscription still returns typed (empty) arrays.

**Common mistakes:**

- Looking up the subscription of another session: only the caller's subscriptions are visible.
