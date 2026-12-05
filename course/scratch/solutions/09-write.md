# Solution — Step 9, Write

[Statement](../steps/09-write.md) · Reference code: [`services/attribute.rs`](../reference/src/services/attribute.rs).

The reference `write_value` also takes the user's access (step 12); the code below is the state after step 9.

## Solution 9.1 — Type check

[`type_matches`](../../../course/scratch/reference/src/services/attribute.rs#L137)

```rust
fn type_matches(value: &Variant, data_type: &NodeId, value_rank: i32) -> bool {
    let rank_ok = match value_rank {
        -1 => !value.is_array(),
        1 => value.is_array(),
        _ => true,
    };
    rank_ok && data_type.as_ns0() == Some(value.type_id() as u32)
}
```

**How it works:** two independent checks, rank then type. Other ValueRanks (0 "one or more dimensions", -2 "any", -3 "scalar or one dimension") are accepted as they come: miniua's variables use only -1 and 1. A DataType outside namespace 0 never matches, which is right for miniua: it has no custom types.

**Common mistakes:** accepting an Int32 for a Double "because it converts": OPC UA does not convert on write; the client must send the right type (UaExpert reads the DataType first for this reason).

## Solution 9.2 — Write one value

[`write_value`](../../../course/scratch/reference/src/services/attribute.rs#L147)

**Approach, step by step:** one `let ... else { return code }` or `if ... { return code }` per check of § 1.2, in the order of the statement; the change at the end.

```rust
fn write_value(space: &mut AddressSpace, node: &NodeId, attribute: u32, range: bool, dv: DataValue) -> u32 {
    let Some(n) = space.get_mut(node) else { return status::BAD_NODE_ID_UNKNOWN };
    let Some(var) = n.variable.as_mut() else { return status::BAD_NOT_WRITABLE };
    if attribute != attr::VALUE || !var.writable {
        return status::BAD_NOT_WRITABLE;
    }
    if range {
        return status::BAD_WRITE_NOT_SUPPORTED;
    }
    let Some(value) = dv.value else { return status::BAD_TYPE_MISMATCH };
    if !type_matches(&value, &var.data_type, var.value_rank) {
        return status::BAD_TYPE_MISMATCH;
    }
    let t = now();
    var.value = DataValue {
        value: Some(value),
        status: dv.status,
        source_timestamp: Some(dv.source_timestamp.unwrap_or(t)),
        server_timestamp: Some(t),
    };
    status::GOOD
}
```

**How it works:**

- The function returns a status code, not a `Result`: every outcome, good or bad, is one entry of the response's array.
- `dv.value` is moved out of the DataValue (no clone): the request owns it and has no other use for it.
- The status of the written DataValue is kept: a client may write a value with an Uncertain status, and readers should see it.

**Common mistakes:** writing `var.value.value = Some(value)` and forgetting the timestamps (the test checks that the source timestamp moves); checking the type before the access rights (the client would learn the type of a variable it may not write; harmless here, but the order of § 1.2 is the order of the specification).

## Solution 9.3 — The service

[`write`](../../../course/scratch/reference/src/services/attribute.rs#L181)

```rust
pub fn write(conn: &mut Connection, _s: usize, r: &mut Reader, hdr: &RequestHeader, w: &mut Writer) -> Result<Reply, u32> {
    let items = r.array(11, |r| {
        let node = r.node_id()?;
        let attribute = r.u32()?;
        let range = r.str()?.is_some_and(|s| !s.is_empty());
        Ok((node, attribute, range, r.data_value()?))
    })?;
    if items.is_empty() {
        return Err(status::BAD_NOTHING_TO_DO);
    }
    if items.len() > MAX_OPERATIONS {
        return Err(status::BAD_TOO_MANY_OPERATIONS);
    }
    begin(w, ids::WRITE_RESPONSE, hdr);
    let mut space = conn.server.space.write().unwrap();
    w.i32(items.len() as i32);
    for (node, attribute, range, dv) in items {
        w.u32(write_value(&mut space, &node, attribute, range, dv));
    }
    w.i32(0); // diagnostic infos
    Ok(Reply::Now)
}
```

**How it works:**

- The whole request is decoded into `items` before the lock is taken: decoding cannot fail half-way through the writes, and the lock is held only for the stores.
- `for ... in items` consumes the vector, so each DataValue moves into `write_value`.
- Every connection thread holds an `Arc<Shared>`, so the `RwLock` is the same for all: once the write guard is dropped (at the end of the function), the next Read of any connection sees the new values.

**Common mistakes:** taking the write lock once per item (correct, but a reader can then see half of a multi-item write); taking `space.read()` and trying to mutate through it (it does not compile, which is the point).
