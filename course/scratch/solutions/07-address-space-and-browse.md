# Solution — Step 7, the address space and Browse

[Statement](../steps/07-address-space-and-browse.md) · Reference code: [`address_space.rs`](../reference/src/address_space.rs), [`services/view.rs`](../reference/src/services/view.rs).

The reference `AddressSpace` also computes the dynamic values of ServerStatus (step 8, `value`); the rest is as below.

## Solution 7.1 — Nodes and references

[`NodeClass`](../../../course/scratch/reference/src/address_space.rs#L14) · [`Reference`](../../../course/scratch/reference/src/address_space.rs#L26) · [`Node`](../../../course/scratch/reference/src/address_space.rs#L45) · [`AddressSpace::add`](../../../course/scratch/reference/src/address_space.rs#L80) · [`AddressSpace::add_reference`](../../../course/scratch/reference/src/address_space.rs#L97)

**Approach, step by step:** the questions Browse asks decide the model. "What are the references of node X, in both directions?" → each node holds its references, forward and inverse. "What is node Y?" (for the target's names and class) → a map from NodeId to node.

```rust
pub fn add_reference(&mut self, source: &NodeId, type_id: u32, target: &NodeId) {
    let s = self.nodes.get_mut(source).expect("source node");
    s.references.push(Reference { type_id, target: target.clone(), forward: true });
    let t = self.nodes.get_mut(target).expect("target node");
    t.references.push(Reference { type_id, target: source.clone(), forward: false });
}
```

**How it works:**

- Two `get_mut` calls one after the other, not at the same time: the borrow checker would refuse two live mutable borrows of the map.
- `expect`: the address space is built by our own code at start-up, so a missing node is a bug to catch at once, not an error to report to a client.
- `NodeClass` has explicit discriminants: `class as u32` gives the wire value and the mask bit at once.

**Common mistakes:** storing references only forward, then scanning every node of the space to answer an inverse Browse; forgetting the inverse references of HasTypeDefinition (Browse with direction Both on a type would miss its instances, which is correct OPC UA behaviour only if you store them).

## Solution 7.2 — Subtypes

[`AddressSpace::is_subtype`](../../../course/scratch/reference/src/address_space.rs#L106)

```rust
pub fn is_subtype(&self, ty: &NodeId, base: &NodeId) -> bool {
    let mut current = ty.clone();
    loop {
        if &current == base {
            return true;
        }
        let parent = self.get(&current).and_then(|n| {
            n.references.iter().find(|r| !r.forward && r.type_id == ids::HAS_SUBTYPE).map(|r| r.target.clone())
        });
        match parent {
            Some(p) => current = p,
            None => return false,
        }
    }
}
```

**How it works:** a type has one supertype (one inverse HasSubtype), so going up is a simple walk, at most the depth of the tree (4 for HasComponent). Going *down* from `base` would visit the whole subtree instead.

## Solution 7.3 — Build the demo

[`AddressSpace::demo`](../../../course/scratch/reference/src/address_space.rs#L160) · [`AddressSpace::build_types`](../../../course/scratch/reference/src/address_space.rs#L203) · [`AddressSpace::build_server`](../../../course/scratch/reference/src/address_space.rs#L262) · [`AddressSpace::build_demo`](../../../course/scratch/reference/src/address_space.rs#L300)

**Approach, step by step:** helpers first (`object`, `variable`, `subtype`), each adding a node and its two references (to its parent, to its type definition). Then build in dependency order: types (a reference needs its type node to exist for Browse's check), then Server, then Demo.

```rust
fn variable(&mut self, id: NodeId, name: &str, parent: &NodeId, ref_type: u32, value: Variant, data_type: u32, writable: bool) {
    let value_rank = if value.is_array() { 1 } else { -1 };
    let type_def = if ref_type == ids::HAS_PROPERTY { ids::PROPERTY_TYPE } else { ids::BASE_DATA_VARIABLE_TYPE };
    let value = DataValue { value: Some(value), source_timestamp: Some(self.start_time), ..Default::default() };
    let var = Variable { value, data_type: NodeId::ns0(data_type), value_rank, writable };
    self.add(id.clone(), NodeClass::Variable, name, Some(var));
    self.add_reference(parent, ref_type, &id);
    self.add_reference(&id, ids::HAS_TYPE_DEFINITION, &NodeId::ns0(type_def));
}

fn build_demo(&mut self) {
    let demo = NodeId::string(1, "Demo");
    self.object(demo.clone(), "Demo", &NodeId::ns0(ids::OBJECTS_FOLDER), ids::ORGANIZES, ids::FOLDER_TYPE);
    let temperatures = Variant::Array(11, vec![Variant::Double(20.5), Variant::Double(21.0), Variant::Double(19.8)]);
    let vars = [
        ("Setpoint", Variant::Double(20.0), ids::DOUBLE, true),
        ("Count", Variant::Int32(0), ids::INT32, true),
        ("Message", Variant::String("hello".into()), ids::STRING, true),
        ("Temperatures", temperatures, ids::DOUBLE, true),
        ("SerialNumber", Variant::String("MINI-0001".into()), ids::STRING, false),
    ];
    for (name, value, data_type, writable) in vars {
        let id = NodeId::string(1, &format!("Demo.{name}"));
        self.variable(id, name, &demo, ids::HAS_COMPONENT, value, data_type, writable);
    }
}
```

**How it works:** the types part is mostly a table of (id, name, supertype) fed to `subtype`. The value of ServerStatus itself (a structure) is computed when it is read (step 8): only its children hold stored values.

**Common mistakes:** forgetting that the reference type nodes are needed at all (Browse with a ReferenceTypeId then answers Bad_ReferenceTypeIdInvalid); a Temperatures array whose element type does not match its DataType (step 9 checks writes against it).

## Solution 7.4 — Browse

[`browse_node`](../../../course/scratch/reference/src/services/view.rs#L55) · [`describe`](../../../course/scratch/reference/src/services/view.rs#L89) · [`write_result`](../../../course/scratch/reference/src/services/view.rs#L106) · [`browse`](../../../course/scratch/reference/src/services/view.rs#L140)

**Approach, step by step:** separate *finding* the references (under the lock, no I/O) from *writing* them (after the lock). Filters are three independent booleans: write each as a `let` with a name.

```rust
fn browse_node(space: &AddressSpace, d: &BrowseDescription) -> Result<Vec<RefDesc>, u32> {
    let node = space.get(&d.node).ok_or(status::BAD_NODE_ID_UNKNOWN)?;
    if d.direction > 2 {
        return Err(status::BAD_BROWSE_DIRECTION_INVALID);
    }
    let any_type = d.reference_type == NodeId::NULL;
    if !any_type && space.get(&d.reference_type).is_none() {
        return Err(status::BAD_REFERENCE_TYPE_ID_INVALID);
    }
    let mut out = Vec::new();
    for r in &node.references {
        let direction_ok = match d.direction {
            0 => r.forward,
            1 => !r.forward,
            _ => true,
        };
        let ty = NodeId::ns0(r.type_id);
        let type_ok = any_type || ty == d.reference_type || (d.include_subtypes && space.is_subtype(&ty, &d.reference_type));
        if !direction_ok || !type_ok {
            continue;
        }
        let Some(target) = space.get(&r.target) else { continue };
        if d.class_mask != 0 && d.class_mask & target.class as u32 == 0 {
            continue;
        }
        out.push(describe(ty, r.forward, target, d.result_mask));
    }
    Ok(out)
}
```

**How it works:**

- In `browse`, the lock is taken in a block that collects every result into a `Vec`, then dropped before writing and before `page` (which needs `&mut conn`): a read lock held across the whole service would be harmless here, but a borrow of `conn.server` held while mutating `conn.sessions` would not compile.
- `describe` copies the target's names into a `RefDesc` (cleared where the mask says so): the continuation point stores these, so a later BrowseNext needs neither the lock nor the target.

**Common mistakes:** answering a bad node with a ServiceFault (it is a per-node status: the other nodes of the request still get their results); testing the class mask against the browsed node; sending the type definition of a target that has none as anything but a null ExpandedNodeId.

## Solution 7.5 — Continuation points

[`ContinuationPoint`](../../../course/scratch/reference/src/services/view.rs#L37) · [`page`](../../../course/scratch/reference/src/services/view.rs#L123) · [`browse_next`](../../../course/scratch/reference/src/services/view.rs#L179)

```rust
fn page(conn: &mut Connection, s: usize, mut refs: Vec<RefDesc>, max: usize) -> (u32, Option<Vec<u8>>, Vec<RefDesc>) {
    if max == 0 || refs.len() <= max {
        return (status::GOOD, None, refs);
    }
    let session = &mut conn.sessions[s];
    if session.continuation_points.len() >= MAX_CONTINUATION_POINTS {
        return (status::BAD_NO_CONTINUATION_POINTS, None, Vec::new());
    }
    let rest = refs.split_off(max);
    let mut id = vec![0u8; 8];
    crate::crypto::random_bytes(&mut id);
    session.continuation_points.push(ContinuationPoint { id: id.clone(), max, rest });
    (status::GOOD, Some(id), refs)
}
```

**How it works:**

- `split_off(max)` keeps the first `max` in `refs` and moves the rest out, without copying the kept part.
- BrowseNext removes the point before paging its rest, so the slot is free for the new point `page` may create: a client paging through a long list never runs out.
- Random ids: a client cannot guess another session's points (they are per session anyway) and a stale id from an earlier point is never reused by accident.

**Common mistakes:** keeping the point after BrowseNext (the test reuses one and expects Bad_ContinuationPointInvalid); forgetting `max` in the point, so BrowseNext returns everything at once; returning a point when the references fit exactly (`<=`, not `<`).
