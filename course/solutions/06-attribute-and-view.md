# Solutions — Module 6, Attribute and View services

[Statements](../modules/06-attribute-and-view.md) · `cargo course solution <id>` prints the reference code.

## Solution 6.1

**Attributes of every NodeClass** · [`attribute_value`](../../crates/fastua/src/services/attribute.rs#L275)

The function is one `match` on `(attribute, &node.kind)`:

**Approach, step by step:**

1. `match attribute` on the attribute id.
2. For the common attributes, build the Variant from the node's fields.
3. For class-specific ones, `match` on `node.kind` and return `None` when the class lacks the attribute.
4. Compute UserAccessLevel from AccessLevel and `can_write`; Historizing from `ACCESS_HISTORY_READ`.

```rust
Some(match (attribute, &node.kind) {
    (NODE_ID, _) => Variant::NodeId(Box::new(node.id.clone())),
    (NODE_CLASS, _) => Variant::Int32(node.class() as i32),
    (BROWSE_NAME, _) => Variant::QualifiedName(Box::new(node.browse_name.clone())),
    (DISPLAY_NAME, _) => Variant::LocalizedText(Box::new(node.display_name.clone())),
    (DESCRIPTION, _) => Variant::LocalizedText(Box::new(node.description.clone()?)),
    (WRITE_MASK | USER_WRITE_MASK, _) => Variant::UInt32(0),
    (IS_ABSTRACT, NodeKind::ObjectType { is_abstract })
    | (IS_ABSTRACT, NodeKind::VariableType { is_abstract, .. })
    | (IS_ABSTRACT, NodeKind::DataType { is_abstract, .. })
    | (IS_ABSTRACT, NodeKind::ReferenceType { is_abstract, .. }) => Variant::Boolean(*is_abstract),
    // …
    (USER_ACCESS_LEVEL, NodeKind::Variable { access, .. }) => {
        let mask = ACCESS_WRITE | crate::history::ACCESS_HISTORY_WRITE;
        Variant::Byte(if can_write { *access } else { *access & !mask })
    }
    // …
    _ => return None,
})
```

How it works:

- Matching on the tuple lets one arm cover several classes with an or-pattern that binds the same field (`is_abstract`) in each: the compiler checks that every alternative binds it with the same type.
- `node.description.clone()?` inside `Some(…)`: the `?` on an `Option` returns `None` from the function when there is no description, which becomes `BadAttributeIdInvalid`. Part 3 makes Description optional; a server that has none must say so rather than return an empty text.
- UserAccessLevel depends on the session: a read-only user sees the variable as not writable, which is what clients use to grey out a field. The real check is in `write` (`BadUserAccessDenied`).
- The `NodeClass` enum has the values of the specification (`Object = 1, Variable = 2, Method = 4…`), so `class() as i32` is the wire value.
- `session_read_write_browse` reads DataType (14) and BrowseName (3) of a variable and an attribute that does not exist (99); `methods_cancel_index_ranges_and_capabilities` reads attributes of namespace 0 nodes.

**Common mistakes:**

- NodeClass as a UInt32: it is an Int32 (an enumeration).

## Solution 6.2

**Read** · [`read`](../../crates/fastua/src/services/attribute.rs#L323), [`write_attribute`](../../crates/fastua/src/services/attribute.rs#L122), [`write_cell`](../../crates/fastua/src/services/attribute.rs#L64)

The loop body:

**Approach, step by step:**

1. `write_cell`: try the cell's own encoder into a stack buffer; otherwise build mask and fields from `cell.read()`.
2. `write_attribute`: Value of a variable goes through the `ACCESS_READ` check and `write_value`; other attributes through `attribute_value`.
3. `read`: session, parameters, count; then per item the fast path (`numeric_value_id`) or the generic decode, the node lookup and the attribute, writing each result immediately.

```rust
let (id, attribute, range, enc_name) = match r.numeric_value_id(true) {
    Some((id, attribute)) => (id, attribute, None, None),
    None => {
        let id = r.node_id().map_err(decode_err)?;
        let attribute = r.u32().map_err(decode_err)?;
        let range = r.str().map_err(decode_err)?;
        let (_, enc_name) = r.qualified_name_ref().map_err(decode_err)?;
        (id, attribute, range, enc_name)
    }
};
let Some(node) = space.get(&id) else { write_bad(w, status::BAD_NODE_ID_UNKNOWN); continue; };
if let Some(range) = range.filter(|s| !s.is_empty()) { read_range(w, space, node, attribute, range, ts, can_write); continue; }
if enc_name.is_some_and(|s| !s.is_empty()) { /* BadDataEncodingUnsupported / Invalid */ continue; }
write_attribute(w, space, node, attribute, ts, can_write);
```

How it works:

- `length(16)` before `check_count`: a ReadValueId is at least 16 bytes (NodeId 2, AttributeId 4, IndexRange 4, DataEncoding 6), so a request claiming a million items in 100 bytes fails before the loop.
- `space` comes from `Store::cached`: one atomic load per request (module 4). The session comes from `session_ref`: no reference count change.
- A bad item writes `write_bad` (`mask 0x02` + StatusCode, 5 bytes) and the loop goes on: per-item errors never fail the request.
- `write_cell` is where a Read of a configured Double spends its time: `ValueCell::encode` (seqlock read + `encode_raw`) and a 30-byte copy with `raw_prefix`. For strings, `read()` clones the value under the cell's mutex; it is the slow path by design.
- `TimestampsToReturn` maps to two booleans once per request, not per item.
- `pipelined_requests_and_busy_poll` and `large_response_is_chunked` (3 000 items) exercise the loop at volume.

**Common mistakes:**

- Forgetting the IndexRange path (`read_range`) when the range is not empty.

## Solution 6.3

**Write** · [`write`](../../crates/fastua/src/services/attribute.rs#L378)

The per-item closure:

**Approach, step by step:**

1. Per item: decode the WriteValue, then apply the checks in the given order, writing the first failing code.
2. With a range, delegate to `write_range`; otherwise check the scalar type and write the cell with the given status and source timestamp.
3. If events are active, read the old value before the write and raise the audit event after it.

```rust
let code = (|| {
    let node = space.get(&id).ok_or(status::BAD_NODE_ID_UNKNOWN)?;
    if attribute == 0 || attribute > attr::ACCESS_LEVEL_EX { return Err(status::BAD_ATTRIBUTE_ID_INVALID); }
    let NodeKind::Variable { access, value, .. } = &node.kind else {
        return Err(if attribute == attr::VALUE { status::BAD_ATTRIBUTE_ID_INVALID } else { status::BAD_NOT_WRITABLE });
    };
    if attribute != attr::VALUE { return Err(status::BAD_NOT_WRITABLE); }
    if access & ACCESS_WRITE == 0 { return Err(status::BAD_NOT_WRITABLE); }
    if !can_write { return Err(status::BAD_USER_ACCESS_DENIED); }
    let ValueSource::Cell(cell) = value else { return Err(status::BAD_NOT_WRITABLE); };
    if dv.server_timestamp.is_some() { return Err(status::BAD_WRITE_NOT_SUPPORTED); }
    if audit { old = cell.read().value; }
    if let Some(range) = range.filter(|s| !s.is_empty()) { return write_range(cell, range, &dv, now); }
    let v = dv.value.as_ref().ok_or(status::BAD_TYPE_MISMATCH)?;
    if matches!(v, Variant::Array(_)) || v.type_id() != cell.kind() { return Err(status::BAD_TYPE_MISMATCH); }
    if matches!(v, Variant::String(None) | Variant::ByteString(None)) { return Err(status::BAD_TYPE_MISMATCH); }
    cell.write(v, dv.status.unwrap_or(status::GOOD), dv.source_timestamp.unwrap_or(now), now);
    Ok(())
})();
let code = code.err().unwrap_or(status::GOOD);
```

How it works:

- An immediately called closure is the idiomatic way to use `?` for a per-item result without a separate function and its long parameter list.
- **No conversion** between types: writing a Double to an Int32 variable is `BadTypeMismatch` (the test checks it on `Count`). Part 4 allows a server to refuse; converting silently would hide client bugs and cost a branch per write.
- Why refuse a server timestamp: it is the server's to set. `now` is read once per request with the precise clock (unlike the coarse header clock) because it becomes the value's ServerTimestamp, which clients use.
- The old value is read only when auditing (`audit`), which is decided once per request from `space.events.active()`: one relaxed load when nobody subscribes to events.
- `write_audit_events` subscribes to events, writes good and bad values and checks the `AuditWriteUpdateEventType` events, old value included.

**Common mistakes:**

- Stopping at the first failing item: each item gets its own status, and the others are still written.

## Solution 6.4

**Index ranges** · [`parse_range`](../../crates/fastua/src/services/attribute.rs#L137), [`apply_range`](../../crates/fastua/src/services/attribute.rs#L161), [`splice_range`](../../crates/fastua/src/services/attribute.rs#L198)

**Approach, step by step:**

1. `parse_range`: split on `:`, require digits only on each side, convert, check `i < j`.
2. `apply_range`: clip the end to the length; return the sub-array, substring or sub-bytes; an empty result is `BadIndexRangeNoData`.
3. `splice_range`: check the type, that `hi` is inside and that the new value has exactly `hi - lo + 1` elements; then replace them.

```rust
pub fn parse_range(s: &str) -> Result<(usize, usize), bool> {
    if s.contains(',') {
        let valid = s.split(',').all(|d| parse_range(d).is_ok());
        return Err(!valid);
    }
    let num = |x: &str| -> Result<usize, bool> {
        if x.is_empty() || !x.bytes().all(|b| b.is_ascii_digit()) { return Err(true); }
        x.parse().map_err(|_| true)
    };
    match s.split_once(':') {
        None => num(s).map(|i| (i, i)),
        Some((a, b)) => {
            let (a, b) = (num(a)?, num(b)?);
            if a >= b { return Err(true); }
            Ok((a, b))
        }
    }
}
```

How it works:

- `str::parse::<usize>` alone would accept `+3`: the explicit digit check refuses it, as the NumericRange grammar does.
- The error type `bool` carries the one bit the callers need: `true` → `BadIndexRangeInvalid`, `false` → `BadIndexRangeNoData` (a valid multi-dimensional range on a value that has one dimension).
- `2:1` and `1:1` are invalid (`a >= b`): a one-element range is written `1`.
- In `apply_range`, `lo..hi.min(len - 1) + 1` clips the end and `lo >= len` is `BadIndexRangeNoData`: the test reads `"1:3"` of `"hello"` and gets `"ell"`, and `"0"` of a scalar Double gets `BadIndexRangeNoData` (a scalar has no elements).
- Strings are collected into `Vec<char>`: a range on `"héllo"` counts `é` as one element, as Part 4 requires (it ranges characters, not bytes).
- `splice_range` is generic over the element type (`splice<T: Clone>`), shared by String (`char`) and ByteString (`u8`).
- `index_ranges_on_write_and_monitored_items` writes single characters into a string with ranges and checks that monitored items with a range only report changes inside it (module 9).

**Common mistakes:**

- Using `str::parse::<u32>` alone: it accepts a leading `+`.

## Solution 6.5

**Browse and BrowseNext** · [`BrowseSpec::matches`](../../crates/fastua/src/services/view.rs#L22), [`write_reference`](../../crates/fastua/src/services/view.rs#L34), [`browse_refs`](../../crates/fastua/src/services/view.rs#L65), [`browse_one`](../../crates/fastua/src/services/view.rs#L91), [`browse_next`](../../crates/fastua/src/services/view.rs#L194)

**Approach, step by step:**

1. `matches`: direction, then type with `ref_type_matches`, then the class mask.
2. `write_reference`: every field, value or null by mask bit.
3. `browse_refs`: iterate from `from`, skip non-matching, write up to `max`, return the count and the next matching index if any.
4. `browse_one`: status, continuation point (stored if needed), count, scratch bytes.
5. `browse_next`: `swap_remove` each point, release or continue.

```rust
fn browse_refs(space: &AddressSpace, node: u32, spec: &BrowseSpec, from: usize, max: usize,
               scratch: &mut Vec<u8>) -> (usize, Option<usize>) {
    let refs = &space.node(node).refs;
    let mut w = Writer::new(scratch);
    let mut count = 0;
    for (i, r) in refs.iter().enumerate().skip(from) {
        if !spec.matches(space, r) { continue; }
        if count == max { return (count, Some(i)); }
        write_reference(&mut w, space, r, spec.result_mask);
        count += 1;
    }
    (count, None)
}
```

How it works:

- The resume index is the position of the **next matching** reference, found by continuing the loop one step past the last one written. A continuation point is therefore only created when there really is more: browsing exactly `max` references returns no continuation point.
- References are encoded into `scratch` first because the count comes before them in the BrowseResult and is only known at the end. The alternative (reserve 4 bytes and patch them, as `begin_extension_object` does) would work too; `scratch` also lets `browse_one` write an error instead if no continuation point can be stored.
- `matches` reads `space.node(r.target).class()` only when a NodeClass mask is set: the common Browse (mask 0) never touches the target nodes except to encode them.
- `write_reference` writes `ReferenceTypeId`, `IsForward`, `NodeId`, `BrowseName`, `DisplayName`, `NodeClass`, `TypeDefinition` in that order, with null values for fields not asked for. `IsForward` is `mask & 0x02 != 0 && r.forward`: false when not asked.
- In `browse_next`, the continuation point is removed (`swap_remove`) before being used: a continuation point is valid once, and continuing creates a new one. That also releases the slot it held in the session's limit.
- The continuation point holds an `Arc<AddressSpace>`: the references and `next_ref` index stay valid even if a reload replaced the snapshot in between.
- `session_read_write_browse` browses `Objects` one reference at a time and follows every continuation point until the end, then checks that both the standard `Server` object and the configured folder were listed.

**Common mistakes:**

- Writing references straight into `w` before knowing their count: the count comes first, hence `scratch`.

## Solution 6.6

**TranslateBrowsePaths** · [`translate`](../../crates/fastua/src/services/view.rs#L230), [`PathElement::decode`](../../crates/fastua/src/services/view.rs#L272), [`PathElement::reference`](../../crates/fastua/src/services/view.rs#L277), [`follow_path`](../../crates/fastua/src/services/view.rs#L290)

The walk:

**Approach, step by step:**

1. Decode each path completely (`PathElement::decode`), then, in `follow_path`, check start node, empty path and empty names.
2. Walk the elements with two vectors, `current` and `next`; `PathElement::reference` gives the reference type of each.
3. Write the targets of the final `current`, or the error.

```rust
pub(super) fn translate(ctx: &mut Ctx, h: &RequestHeader, r: &mut Reader, w: &mut Writer) -> SResult {
    session(ctx, h, true)?;
    let n = r.length(6).map_err(decode_err)?.unwrap_or(0);
    check_count(ctx, n)?;
    let space = ctx.server.store.cached(ctx.space);
    begin(w, ids::TRANSLATE_BROWSE_PATHS_RESPONSE, h);
    w.i32(n as i32);
    // The nodes reached so far, and those reached by the next element.
    let mut current: Vec<u32> = Vec::new();
    let mut next: Vec<u32> = Vec::new();
    for _ in 0..n {
        let start = r.node_id().map_err(decode_err)?;
        let path = r.array(10, PathElement::decode).map_err(decode_err)?;
        match follow_path(space, &start, &path, &mut current, &mut next) {
            Ok(()) => {
                w.u32(status::GOOD);
                w.i32(current.len() as i32);
                for &t in &current {
                    w.local_expanded_node_id(&space.node(t).id);
                    w.u32(u32::MAX); // remainingPathIndex: the whole path matched
                }
            }
            Err(code) => {
                w.u32(code);
                w.empty_array();
            }
        }
    }
    w.empty_array();
    Ok(())
}

    fn decode(r: &mut Reader) -> crate::codec::DResult<Self> {
        Ok(PathElement { ref_type: r.node_id()?, inverse: r.bool()?, subtypes: r.bool()?, name: r.qualified_name()? })
    }

    fn reference(&self) -> Result<(u32, bool), u32> {
        if self.ref_type.is_null() {
            return Ok((ids::REFERENCES, true));
        }
        match self.ref_type.as_ns0() {
            Some(t) if is_known_ref_type(t) => Ok((t, self.subtypes)),
            _ => Err(status::BAD_REFERENCE_TYPE_ID_INVALID),
        }
    }

fn follow_path(
    space: &crate::address_space::AddressSpace,
    start: &NodeId,
    path: &[PathElement],
    current: &mut Vec<u32>,
    next: &mut Vec<u32>,
) -> Result<(), u32> {
    let start = space.find(start).ok_or(status::BAD_NODE_ID_UNKNOWN)?;
    if path.is_empty() {
        return Err(status::BAD_NOTHING_TO_DO);
    }
    if path.iter().any(|e| e.name.name.is_empty()) {
        return Err(status::BAD_BROWSE_NAME_INVALID);
    }
    current.clear();
    current.push(start);
    for e in path {
        let (ref_type, subtypes) = e.reference()?;
        next.clear();
        for &c in current.iter() {
            for rf in &space.node(c).refs {
                if rf.forward != e.inverse
                    && ref_type_matches(rf.type_id, ref_type, subtypes)
                    && space.node(rf.target).browse_name == e.name
                    && !next.contains(&rf.target)
                {
                    next.push(rf.target);
                }
            }
        }
        std::mem::swap(current, next);
        if current.is_empty() {
            return Err(status::BAD_NO_MATCH);
        }
    }
    Ok(())
}

Explanation: course/solutions/06-attribute-and-view.md
```

How it works:

- A path may branch (two children with the same BrowseName), so the walk keeps a **set** of current nodes. `next.contains` keeps it duplicate-free; the sets are tiny, so a linear search is faster than hashing.
- `mem::swap` reuses both vectors for every element and every path of the request: no allocation per step.
- BrowseName comparison includes the namespace index: `2:Press` is not `0:Press`. The test uses namespace 0 names for the standard path (`Server/ServerStatus/State`) and namespace 2 names for the configured one (`Press/DATA/Speed`).
- `RemainingPathIndex = u32::MAX` means "fully resolved". A server that federates other servers would return the index where the path leaves it.
- `translate_browse_paths` checks both paths, `BadNoMatch` for a missing name and `BadNodeIdUnknown` for an unknown start node.

**Common mistakes:**

- Adding the same target twice when two nodes of `current` point to it.
