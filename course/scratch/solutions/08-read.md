# Solution — Step 8, Read

[Statement](../steps/08-read.md) · Reference code: [`services/attribute.rs`](../reference/src/services/attribute.rs), [`address_space.rs`](../reference/src/address_space.rs).

The reference `read_attribute` also takes the user's access (step 12, for UserAccessLevel); the code below is the state after step 8.

## Solution 8.1 — Dynamic values

[`AddressSpace::value`](../../../course/scratch/reference/src/address_space.rs#L124) · [`AddressSpace::server_status`](../../../course/scratch/reference/src/address_space.rs#L140)

**Approach, step by step:** one function every reader of a value goes through (Read now, the subscriptions of step 10 later). It returns the stored value, except for the two ids it computes.

```rust
pub fn value(&self, id: &NodeId) -> Option<DataValue> {
    let v = self.get(id)?.variable.as_ref()?;
    let t = now();
    match id.as_ns0() {
        Some(ids::SERVER_SERVER_STATUS_CURRENT_TIME) => {
            Some(DataValue { value: Some(Variant::DateTime(t)), source_timestamp: Some(t), ..Default::default() })
        }
        Some(ids::SERVER_SERVER_STATUS) => {
            let value = Variant::ExtensionObject(Box::new(self.server_status(t)));
            Some(DataValue { value: Some(value), source_timestamp: Some(t), ..Default::default() })
        }
        _ => Some(v.value.clone()),
    }
}

fn server_status(&self, now: i64) -> ExtensionObject {
    let mut body = Vec::new();
    let mut w = crate::codec::Writer::new(&mut body);
    w.i64(self.start_time);
    w.i64(now);
    w.i32(0); // ServerState Running

    // BuildInfo.
    w.string("urn:miniua");
    w.string("fastua course");
    w.string("miniua");
    w.string(env!("CARGO_PKG_VERSION"));
    w.string("0");
    w.i64(self.start_time);
    w.u32(0); // seconds till shutdown
    w.localized_text(&LocalizedText::default());
    ExtensionObject { type_id: NodeId::ns0(864), body }
}
```

**How it works:**

- `?` on `Option` twice: an unknown node and a node that is not a variable both give `None`, which the caller turns into a bad status.
- A structure in an ExtensionObject is just its fields, encoded one after the other; the `type_id` (the id of its *binary encoding*, 864, not of the data type, 862) tells the client how to decode them. Your `Writer` already encodes the length prefix of the body (step 2).
- `env!("CARGO_PKG_VERSION")` is filled in at compile time from `Cargo.toml`.

**Common mistakes:** storing CurrentTime and forgetting to update it (the test reads it twice, 20 ms apart); sending the structure with type id 862.

## Solution 8.2 — One attribute

[`read_attribute`](../../../course/scratch/reference/src/services/attribute.rs#L54) · [`attr`](../../../course/scratch/reference/src/services/attribute.rs#L14)

```rust
fn read_attribute(space: &AddressSpace, id: &ReadValueId) -> Result<DataValue, u32> {
    use attr::*;
    let node = space.get(&id.node).ok_or(status::BAD_NODE_ID_UNKNOWN)?;
    if id.index_range.is_some() {
        return Err(status::BAD_INDEX_RANGE_INVALID);
    }
    let var = node.variable.as_ref();
    let value = match (id.attribute, var) {
        (NODE_ID, _) => Variant::NodeId(Box::new(node.id.clone())),
        (NODE_CLASS, _) => Variant::Int32(node.class as i32),
        (BROWSE_NAME, _) => Variant::QualifiedName(Box::new(node.browse_name.clone())),
        (DISPLAY_NAME, _) => Variant::LocalizedText(Box::new(node.display_name.clone())),
        (DESCRIPTION, _) => Variant::LocalizedText(Box::default()),
        (WRITE_MASK | USER_WRITE_MASK, _) => Variant::UInt32(0),
        (EVENT_NOTIFIER, None) if node.class == NodeClass::Object => Variant::Byte(0),
        (VALUE, Some(_)) => return space.value(&id.node).ok_or(status::BAD_NOT_READABLE),
        (DATA_TYPE, Some(v)) => Variant::NodeId(Box::new(v.data_type.clone())),
        (VALUE_RANK, Some(v)) => Variant::Int32(v.value_rank),
        (ARRAY_DIMENSIONS, Some(v)) if v.value_rank == 1 => Variant::Array(7, vec![Variant::UInt32(0)]),
        (ARRAY_DIMENSIONS, Some(_)) => Variant::Empty,
        (ACCESS_LEVEL | USER_ACCESS_LEVEL, Some(v)) => Variant::Byte(if v.writable { READ | WRITE } else { READ }),
        (MINIMUM_SAMPLING_INTERVAL, Some(_)) => Variant::Double(0.0),
        (HISTORIZING, Some(_)) => Variant::Boolean(false),
        _ => return Err(status::BAD_ATTRIBUTE_ID_INVALID),
    };
    Ok(DataValue::value(value))
}
```

**How it works:**

- Matching on the pair `(attribute, variable)` puts the node-class rule in the pattern: `Some(v)` arms only match variables, and give the variable's fields at the same time. The catch-all covers both unknown ids and attributes of the wrong class.
- The index range is read in `read_value_id` with `.filter(|s| !s.is_empty())`: some clients send an empty string instead of a null one, and both mean "no range".
- An array Variant carries its element type (`Variant::Array(7, ...)`: UInt32 elements), since an empty array would otherwise have none.

**Common mistakes:** returning Bad_NotReadable for a DataType asked of an object (it is Bad_AttributeIdInvalid); answering ArrayDimensions of a scalar with an error (an empty value is right).

## Solution 8.3 — The service

[`read`](../../../course/scratch/reference/src/services/attribute.rs#L95) · [`apply_timestamps`](../../../course/scratch/reference/src/services/attribute.rs#L87)

**Approach, step by step:** request-level checks first (they become a ServiceFault), then one DataValue per item, errors included.

```rust
pub fn apply_timestamps(dv: &mut DataValue, to_return: u32, t: i64) {
    dv.server_timestamp = matches!(to_return, 1 | 2).then_some(t);
    if !matches!(to_return, 0 | 2) {
        dv.source_timestamp = None;
    }
}

pub fn read(conn: &mut Connection, _s: usize, r: &mut Reader, hdr: &RequestHeader, w: &mut Writer) -> Result<Reply, u32> {
    let _max_age = r.f64()?;
    let to_return = r.u32()?;
    let items = r.array(14, read_value_id)?;
    if to_return > 3 {
        return Err(status::BAD_TIMESTAMPS_TO_RETURN_INVALID);
    }
    if items.is_empty() {
        return Err(status::BAD_NOTHING_TO_DO);
    }
    if items.len() > MAX_OPERATIONS {
        return Err(status::BAD_TOO_MANY_OPERATIONS);
    }
    let t = now();
    begin(w, ids::READ_RESPONSE, hdr);
    let space = conn.server.space.read().unwrap();
    w.i32(items.len() as i32);
    for item in &items {
        let dv = match read_attribute(&space, item) {
            Ok(mut dv) if item.attribute == attr::VALUE => {
                apply_timestamps(&mut dv, to_return, t);
                dv
            }
            Ok(dv) => dv,
            Err(code) => DataValue::status(code),
        };
        w.data_value(&dv);
    }
    w.i32(0); // diagnostic infos
    Ok(Reply::Now)
}
```

**How it works:**

- One `now()` for the whole request: every value read together has the same server timestamp, which is what a client expects of "the time of the read".
- `apply_timestamps` is `pub` because step 10 applies the same rule to notifications.
- `.unwrap()` on the lock: a lock is "poisoned" only if a thread panicked while holding it, which in miniua would already be a bug.

**Common mistakes:** clearing the timestamps of the *stored* value instead of a copy (the next read with Both would miss them); checking TimestampsToReturn after writing the response header.
