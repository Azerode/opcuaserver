# Solution — Step 30, events

[Statement](../steps/30-events.md) · Reference code: fastua's [`events.rs`](../../../crates/fastua/src/events.rs), with the event items of [`subscription/mod.rs`](../../../crates/fastua/src/subscription/mod.rs), the audit events of [`server.rs`](../../../crates/fastua/src/server.rs). The quotes keep the parts of later steps where they are one line: the event history of `emit` (step 31), the `target` of ConditionRefresh events and the RefreshStart / RefreshEnd framing of `poll` (step 33).

## Solution 30.1 — Event types and events

[`is_subtype`](../../../crates/fastua/src/events.rs#L464) · [`field`](../../../crates/fastua/src/events.rs#L479) · [`declared`](../../../crates/fastua/src/events.rs#L489) · [`Event::new`](../../../crates/fastua/src/events.rs#L518) · [`event_types`](../../../crates/fastua/src/address_space.rs#L646)

**Approach, step by step:**

1. The table: one `EventTypeDef` per type, its fields as (declaration id, browse name, data type, value rank).
2. Walking the table: up through `parent` for subtypes and declarations; across every subtype for a name only a subtype declares.
3. An event: the BaseEventType fields in a `Vec`, extended with `with` by whoever raises it.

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

fn field(t: u32, name: &str) -> Option<u32> {
    declared(t, name).or_else(|| {
        EVENT_TYPES
            .iter()
            .filter(|d| is_subtype(d.id, t))
            .find_map(|d| d.fields.iter().find(|f| f.1 == name).map(|f| f.0))
    })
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
```

```rust
pub fn new(type_id: u32, source: NodeId, source_name: &str, message: &str, severity: u16) -> Event {
    let n = EVENT_COUNTER.fetch_add(1, Ordering::Relaxed);
    let now = now_ticks();
    let mut id = [0u8; 16];
    id[..8].copy_from_slice(&n.to_le_bytes());
    id[8..].copy_from_slice(&(now as u64 ^ salt()).to_le_bytes());
    Event {
        type_id,
        fields: vec![
            (EVENT_ID, Variant::ByteString(Some(id.into()))),
            (EVENT_TYPE, Variant::NodeId(Box::new(NodeId::ns0(type_id)))),
            (SOURCE_NODE, Variant::NodeId(Box::new(source))),
            (SOURCE_NAME, Variant::string(source_name)),
            (TIME, Variant::DateTime(now)),
            (RECEIVE_TIME, Variant::DateTime(now)),
            (MESSAGE, Variant::LocalizedText(Box::new(LocalizedText::new(message)))),
            (SEVERITY, Variant::UInt16(severity)),
        ],
        target: None,
    }
}
```

```rust
fn event_types(b: &mut Builder) {
    let mandatory = b.ns0_index(ids::MODELLING_RULE_MANDATORY);
    for t in crate::events::EVENT_TYPES {
        b.ns0(t.id, t.name, NodeKind::ObjectType { is_abstract: t.is_abstract });
        b.subtype(t.parent, t.id);
        for &field in t.fields {
            event_field(b, t, field, mandatory);
        }
    }
}
```

**How it works:** `is_subtype` stops at BaseEventType, whose parent is BaseObjectType (not in the table): a type that is not an event type is never a subtype. `field` is what a SimpleAttributeOperand resolves to; its second half makes `SessionId` selected on BaseEventType valid (the field of AuditSessionEventType), null for other events because `Field::value` checks the event's type against the field's. The EventId is 8 bytes of a process-wide counter (unique within the run) and 8 bytes of the time XOR a random salt drawn once (unique across runs). `event_field` (next to `event_types`) builds a property per field; a field named `A/B` is a child of field `A`: the condition types of step 33 need it, this step's types have none.

**Common mistakes:** looking fields up by browse name in the event (`fields: HashMap<String, Variant>`): every event would allocate its names; declaring the fields of a type on its parent (SessionId on BaseEventType would then be non-null for every event).

## Solution 30.2 — The bus

[`EventBus`](../../../crates/fastua/src/events.rs#L576) · [`EventBus::emit`](../../../crates/fastua/src/events.rs#L630) · [`EventBus::since`](../../../crates/fastua/src/events.rs#L658)

```rust
pub struct EventBus {
    /// Number of events ever emitted.
    head: AtomicU64,
    ring: Mutex<VecDeque<Arc<Event>>>,
    subscribers: AtomicUsize,
    /// Event history (HistoryRead with ReadEventDetails): the last
    /// `history_capacity` events with a sequence number (0 = off).
    history: Mutex<EventHistory>,
    history_capacity: AtomicUsize,
}
```

```rust
pub fn emit(&self, ev: Event) {
    let listeners = self.subscribers.load(Ordering::Relaxed) > 0;
    let capacity = self.history_capacity.load(Ordering::Relaxed);
    if !listeners && capacity == 0 {
        return;
    }
    let ev = Arc::new(ev);
    // ConditionRefresh replays are for one subscription, not history.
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

**How it works:** `emit` reads two relaxed atomics and returns when nobody listens and nothing is recorded: the caller should have checked `active()` before building the event, but a late check is cheap too. The `Arc` is made once; the history branch (step 31) and the ring share it. `head` is incremented with Release **after** the push, under the ring's lock: an item that loads `head` with Acquire and finds it moved will find the event in the ring. `since` takes the lock for the whole read, so the ring cannot move under it; `first` is the sequence number of the oldest event kept, and `cursor.saturating_sub(first)` skips what the item already read.

**Common mistakes:** handing out `&Event` from the ring after releasing its lock (the borrow checker refuses it: that is why `since` takes a closure); an item cursor set to 0 at creation (a new item would receive the last 4 096 events of the server's past).

## Solution 30.3 — Filters

[`read_simple_operand`](../../../crates/fastua/src/events.rs#L776) · [`parse_filter`](../../../crates/fastua/src/events.rs#L816) · [`read_operand`](../../../crates/fastua/src/events.rs#L862) · [`element_status`](../../../crates/fastua/src/events.rs#L885) · [`EventFilter::eval`](../../../crates/fastua/src/events.rs#L999) · [`like`](../../../crates/fastua/src/events.rs#L946)

**Approach, step by step:**

1. Each select clause becomes a `Field`; a bad one gets its status and a `Field` that is always null, so the positions of the others do not move.
2. Each element: its operands (a bad one becomes a null literal with its status), then the element's status from the operator, the count and the operands.
3. Evaluation from element 0, with `None` as null.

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
        // The NodeId of the event (ConditionId): null for plain events.
        (crate::services::attr::NODE_ID, []) => CONDITION_ID,
        (crate::services::attr::VALUE, []) => 0,
        (crate::services::attr::VALUE, [q]) if q.ns == 0 => field(type_id, &q.name).unwrap_or(0),
        // Nested fields ("ActiveState/Id"), all in namespace 0.
        (crate::services::attr::VALUE, p) if p.iter().all(|q| q.ns == 0) => {
            let name: Vec<&str> = p.iter().map(|q| &*q.name).collect();
            field(type_id, &name.join("/")).unwrap_or(0)
        }
        // Unknown fields are reported as null values (Part 4 §7.22.3).
        (crate::services::attr::VALUE, _) => 0,
        _ => return Ok(Err(status::BAD_ATTRIBUTE_ID_INVALID)),
    };
    Ok(Ok(Field { type_id, decl }))
}
```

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
```

```rust
fn eval(&self, i: usize, ev: &Event) -> Option<Variant> {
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
            Operand::Literal(Variant::NodeId(t)) => {
                b(matches!(**t, NodeId::Numeric(0, t) if is_subtype(ev.type_id, t)))
            }
            _ => None,
        },
        op::BITWISE_AND | op::BITWISE_OR => {
            let (x, y) = (as_integer(&arg(0)?)?, as_integer(&arg(1)?)?);
            Some(Variant::Int64(if e.op == op::BITWISE_AND { x & y } else { x | y }))
        }
        _ => None,
    }
}
```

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

**How it works:** the reader is positioned inside the ExtensionObject of each operand (`extension_object_raw` gives its type id and body): an operand of an unknown type is skipped by its length, never mis-parsed. The forward-only rule (`idx > i && idx < count`) is checked when parsing, so `eval` can recurse without a depth counter. In `eval`, `arg(0)?` returns null as soon as an operand is null: that is SQL's rule for comparisons in one character; And and Or look at both sides first, because `false AND null` is false. `compare` widens every number to `f64` (`variant_as_f64` of step 15), compares text of any of the three text types, and falls back to equality. `like` works on `char` slices: `%` tries every split, `[...]` reads a set with ranges and `^`.

**Common mistakes:** treating `Variant::Boolean` as a number in `compare` (true would equal 1.0); short-circuiting Or on the first operand only (`null OR true` must be true, not null); refusing an unknown field name (it is a null value, §1.2).

## Solution 30.4 — Event items

[`EventItem::poll`](../../../crates/fastua/src/events.rs#L1154) · [`EventItem::push`](../../../crates/fastua/src/events.rs#L1183) · [`EventItem::overflow`](../../../crates/fastua/src/events.rs#L1209) · [`Subscription::create_event_item`](../../../crates/fastua/src/subscription/mod.rs#L278) · [`Subscription::write_events`](../../../crates/fastua/src/subscription/mod.rs#L1001) · [`accept_event_filter`](../../../crates/fastua/src/services/subscription.rs#L488)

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
        // RefreshStart / RefreshEnd frame a ConditionRefresh whatever the
        // where clause (a client filtering on ConditionType needs them).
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
            // Room for the overflow event and the new one.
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

```rust
pub fn create_event_item(
    &mut self,
    l: &Limits,
    space: &AddressSpace,
    node: NodeId,
    mode: u32,
    p: &ItemParams,
    filter: EventFilter,
) -> Result<(u32, u32), u32> {
    if mode > MODE_REPORTING {
        return Err(BAD_MONITORING_MODE_INVALID);
    }
    if self.item_count() >= l.max_monitored_items_per_subscription {
        return Err(BAD_TOO_MANY_MONITORED_ITEMS);
    }
    check_notifier(space, &node)?;
    let queue_size = event_queue_size(l, p.queue_size);
    let id = self.next_item_id;
    self.next_item_id = self.next_item_id.checked_add(1).unwrap_or(1);
    let bus = space.events.clone();
    let mut item = EventItem::new(id, p.client_handle, mode, node, filter, queue_size, p.discard_oldest, bus);
    item.subscription = self.id;
    self.events.push(item);
    Ok((id, queue_size as u32))
}

fn write_events(&mut self, w: &mut Writer, max: u32, max_bytes: usize) -> u32 {
    let at = w.begin_extension_object(crate::events::EVENT_NOTIFICATION_LIST_ENCODING);
    let count_at = w.len();
    w.i32(0);
    let mut n = 0;
    for e in &mut self.events {
        if e.mode == MODE_REPORTING {
            n += e.write(w, max - n, max_bytes);
        }
    }
    w.patch_u32(count_at, n);
    w.end_extension_object(at);
    n
}
```

```rust
fn accept_event_filter(filter: EventFilter, fr: FilterResult, extra: &mut FilterOutcome) -> Result<EventFilter, u32> {
    let good = fr.is_good() && filter.select_len() > 0;
    *extra = FilterOutcome::Event(fr);
    if good {
        Ok(filter)
    } else {
        Err(BAD_EVENT_FILTER_INVALID)
    }
}
```

**How it works:** `poll` compares its cursor with `head` (one atomic load) before taking the ring's lock: a subscription whose items are up to date pays nothing more. It clones the `Arc<EventBus>` so that the closure can borrow `self` mutably while `bus.since` holds the ring. A disabled item still advances its cursor: when it is enabled again, it reports events raised from then on, not those of the time it was off. `push` keeps the queue's invariant: with discard-oldest, the overflow event is always at the front, so `write` clears the mark as soon as the first entry leaves. `write_events` (cold) writes the count after the entries (`patch_u32`), because the items decide how many fit in the message. `accept_event_filter` stores the EventFilterResult whatever the outcome: the client needs it most when the item is refused.

**Common mistakes:** queueing the `Arc<Event>` instead of the selected fields (the item would keep every field of every event, and a filter modified later would change events already queued); taking the subscription's lock inside `poll` (it is already held by the connection thread that services the subscription).

## Solution 30.5 — Audit and server events

[`Server::session_event`](../../../crates/fastua/src/server.rs#L691) · [`Server::audit_event`](../../../crates/fastua/src/server.rs#L701) · [`audit_write`](../../../crates/fastua/src/services/attribute.rs#L452) · [`audit_create_session`](../../../crates/fastua/src/services/session.rs#L300) · [`Store::raise`](../../../crates/fastua/src/reload.rs#L90)

```rust
pub fn session_event(&self, type_id: u32, s: &Session, action: &str, ok: bool, extra: impl FnOnce(Event) -> Event) {
    let outcome = if ok { "succeeded" } else { "failed" };
    let message = format!("{action} of session '{}' {outcome}", s.name);
    self.audit_event(type_id, s, (NodeId::ns0(ids::SERVER), action), &message, ok, |e| {
        extra(e.with(crate::events::types::SESSION_ID, Variant::NodeId(Box::new(s.id.clone()))))
    });
}

pub fn audit_event(
    &self,
    type_id: u32,
    s: &Session,
    source: (NodeId, &str),
    message: &str,
    ok: bool,
    extra: impl FnOnce(Event) -> Event,
) {
    use crate::events::types::*;
    let space = self.store.load();
    if !space.events.active() {
        return;
    }
    let user = s.identity.lock().unwrap_or_else(|e| e.into_inner()).clone();
    let ev = Event::new(type_id, source.0, source.1, message, if ok { 100 } else { 500 })
        .with(ACTION_TIME_STAMP, Variant::DateTime(now_ticks()))
        .with(STATUS, Variant::Boolean(ok))
        .with(SERVER_ID, Variant::string(&self.store.info().application_uri))
        .with(CLIENT_AUDIT_ENTRY_ID, Variant::String(None))
        .with(CLIENT_USER_ID, Variant::string(&user));
    space.events.emit(extra(ev));
}
```

```rust
fn audit_write(
    server: &crate::server::Server,
    s: &crate::server::Session,
    space: &AddressSpace,
    id: &NodeId,
    attribute: u32,
    range: Option<&str>,
    old: Variant,
    new: Variant,
    code: u32,
) {
    use crate::events::types::*;
    let ok = status::is_good(code);
    let name = space.get(id).map_or_else(|| id.to_string(), |n| n.browse_name.name.to_string());
    let message = if ok { format!("Write of {name}") } else { format!("Write of {name} failed (0x{code:08X})") };
    server.audit_event(AUDIT_WRITE_UPDATE_EVENT_TYPE, s, (id.clone(), &name), &message, ok, |e| {
        e.with(WRITE_ATTRIBUTE_ID, Variant::UInt32(attribute))
            .with(WRITE_INDEX_RANGE, range.map_or(Variant::String(None), Variant::string))
            .with(WRITE_OLD_VALUE, old)
            .with(WRITE_NEW_VALUE, new)
    });
}
```

```rust
fn audit_create_session(ctx: &Ctx, session: &Arc<Session>, client_cert: Option<&[u8]>, timeout: f64) {
    let thumbprint = client_cert.map(|c| crate::pki::hex(&crypto::thumbprint(c)));
    let channel = ctx.channel_id;
    ctx.server.session_event(
        crate::events::types::AUDIT_CREATE_SESSION_EVENT_TYPE,
        session,
        "Session/CreateSession",
        true,
        |e| {
            use crate::events::types::*;
            e.with(CREATE_SECURE_CHANNEL_ID, Variant::string(&channel.to_string()))
                .with(CLIENT_CERTIFICATE, Variant::ByteString(client_cert.map(Into::into)))
                .with(CLIENT_CERTIFICATE_THUMBPRINT, Variant::String(thumbprint.map(Into::into)))
                .with(REVISED_SESSION_TIMEOUT, Variant::Double(timeout))
        },
    );
}
```

```rust
pub fn raise(&self, type_id: u32, message: &str, severity: u16) {
    let s = self.load();
    if s.events.active() {
        let server = crate::types::NodeId::ns0(crate::types::ids::SERVER);
        s.events.emit(crate::events::Event::new(type_id, server, "Server", message, severity));
    }
}
```

**How it works:** `audit_event` loads the current snapshot (the bus is the same in every snapshot) and returns before anything is formatted when nobody listens. `extra` is a closure so that each caller adds the fields of its subtype without `audit_event` knowing them: `session_event` adds SessionId and then the caller's own closure. In `write` (step 22), the write loop decides once per request whether it audits (`auditor` is the session when the bus is active) and only then reads the old value; `audit_write` is `#[cold]`. ActivateSession is audited by a wrapper around `activate_session_inner`, so a failure at any of its steps (step 26) is audited with Status false and severity 500.

**Common mistakes:** looking the session's identity up by its token after CloseSession removed it (use the `Arc<Session>` you hold); auditing a Write with the user's requested value as OldValue.

## When you are done — the answer

In this step no event type declares `ActiveState/Id`: `field` finds nothing, the select clause resolves to `decl = 0`, its status in the EventFilterResult is **Good**, and every event carries a null in that position. After step 33, AlarmConditionType declares `ActiveState/Id`; `field` finds it on a subtype of BaseEventType, so the clause resolves to that declaration: alarms carry their Boolean, every other event a null. The specification asks for nulls (Part 4 §7.22.3) because one filter serves many event types and many servers: a client selects the union of the fields it is interested in, and a server that lacks an optional field, a vendor type or a newer version of a type must still deliver the rest. An error would refuse the whole item for the sake of one column.

## Going further

- Main course: [module 10](../../modules/10-events-and-methods.md), exercises on `parse_filter`, `eval` and `EventItem::push`.
- Read fastua's [`tests/events.rs`](../../../crates/fastua/tests/events.rs): the same scenarios with the file watcher of step 36 raising the reload events.
- The ring is one `Mutex`. With many event items on many connections, each `poll` takes it once per subscription pass. Measure ten subscriptions on ten connections pulling the same burst of events; would an `ArcSwap` of an immutable chunk list, or a per-reader cursor in a lock-free ring, pay for its complexity at the event rates of a real plant (tens per second)?
