# Solution — Step 17, the indexed address space

[Statement](../steps/17-indexed-address-space.md) · Reference code: fastua's [`address_space.rs`](../../../crates/fastua/src/address_space.rs). fastua's `build_ns0` also builds the event and condition types (steps 30 and 33), the server capabilities and diagnostics (step 19) and the Server methods (step 29, with the Call service); your step-17 build leaves them to the NodeSet merge, which adds them with static values.

## Solution 17.1 — The namespace registry

[`NamespaceRegistry`](../../../crates/fastua/src/address_space.rs#L272) · [`NamespaceRegistry::index_of`](../../../crates/fastua/src/address_space.rs#L285)

```rust
pub fn index_of(&mut self, uri: &str) -> Result<u16, String> {
    if let Some(i) = self.uris.iter().position(|u| &**u == uri) {
        return Ok(i as u16);
    }
    if self.uris.len() > u16::MAX as usize {
        return Err("too many namespaces".into());
    }
    self.uris.push(uri.into());
    Ok((self.uris.len() - 1) as u16)
}
```

**How it works:** a linear search: a server has a handful of namespaces, and `index_of` only runs when a configuration is loaded. `Arc<str>` lets every snapshot share the URIs without copying them.

**Common mistakes:** rebuilding the registry on each reload (indexes move when a file is removed: clients' cached NodeIds then point to the wrong namespace).

## Solution 17.2 — The builder

[`Builder`](../../../crates/fastua/src/address_space.rs#L302) · [`Builder::add`](../../../crates/fastua/src/address_space.rs#L308) · [`Builder::link`](../../../crates/fastua/src/address_space.rs#L317) · [`Builder::folder`](../../../crates/fastua/src/address_space.rs#L341) · [`Builder::property`](../../../crates/fastua/src/address_space.rs#L355)

```rust
fn add(&mut self, node: Node) -> Result<u32, String> {
    let idx = self.nodes.len() as u32;
    if self.index.insert(node.id.clone(), idx).is_some() {
        return Err(format!("duplicate NodeId {}", node.id));
    }
    self.nodes.push(node);
    Ok(idx)
}

fn link(&mut self, src: u32, type_id: u32, dst: u32) {
    self.nodes[src as usize].refs.push(Ref { type_id, forward: true, target: dst });
    self.nodes[dst as usize].refs.push(Ref { type_id, forward: false, target: src });
}

fn folder(&mut self, id: u32, name: &str, parent: u32) -> u32 {
    let n = self.ns0(id, name, NodeKind::Object { event_notifier: 0 });
    let ft = self.ns0_index(ids::FOLDER_TYPE);
    self.link(n, ids::HAS_TYPE_DEFINITION, ft);
    let p = self.ns0_index(parent);
    self.link(p, ids::ORGANIZES, n);
    n
}
```

**How it works:**

- `insert` returns the previous value: one hash lookup both checks for a duplicate and records the new id.
- `link` writes both directions at once, so the invariant "every reference has its inverse" holds by construction.
- The helpers take namespace 0 **ids** (constants of `types::ids`) and look up their indexes: the code reads like the specification (`b.folder(ids::TYPES_FOLDER, "Types", ids::ROOT_FOLDER)`).

**Common mistakes:** pushing the node before checking the duplicate (the `Vec` and the map then disagree).

## Solution 17.3 — Namespace 0

[`type_hierarchy`](../../../crates/fastua/src/address_space.rs#L516) · [`modelling_rules`](../../../crates/fastua/src/address_space.rs#L603) · [`server_object`](../../../crates/fastua/src/address_space.rs#L739) · [`DATA_TYPES`](../../../crates/fastua/src/address_space.rs#L433) · [`REF_TYPES`](../../../crates/fastua/src/address_space.rs#L476)

```rust
fn server_object(b: &mut Builder, namespaces: &[Arc<str>], info: &ServerInfo) {
    // SubscribeToEvents, plus HistoryRead when events are recorded.
    let notifier = if info.limits.event_history > 0 { 1 | 4 } else { 1 };
    let server = b.ns0(ids::SERVER, "Server", NodeKind::Object { event_notifier: notifier });
    let (objects, st) = (b.ns0_index(ids::OBJECTS_FOLDER), b.ns0_index(ids::SERVER_TYPE));
    b.link(objects, ids::ORGANIZES, server);
    b.link(server, ids::HAS_TYPE_DEFINITION, st);
    let ns_items: Vec<Variant> = namespaces.iter().map(|u| Variant::string(u)).collect();
    b.property(ids::SERVER_NAMESPACE_ARRAY, "NamespaceArray", ids::SERVER, 12, 1,
        ValueSource::Static(Variant::Array(Box::new(VariantArray {
            type_id: builtin::STRING, items: ns_items, dims: None,
        }))));
    // ServerArray, ServiceLevel...
    b.component_var(ids::SERVER_SERVER_STATUS, "ServerStatus", ids::SERVER,
        ids::SERVER_STATUS_DATA_TYPE, ids::SERVER_STATUS_TYPE, ValueSource::ServerStatus);
    b.component_var(ids::SERVER_SERVER_STATUS_CURRENT_TIME, "CurrentTime", ids::SERVER_SERVER_STATUS,
        ids::UTC_TIME, ids::BASE_DATA_VARIABLE_TYPE, ValueSource::CurrentTime);
    // StartTime, State...
}
```

**How it works:**

- The tables `DATA_TYPES` (id, name, parent, abstract) and `REF_TYPES` (id, name, inverse name, abstract, symmetric) are `const` slices: a loop creates the nodes and their HasSubtype links. They cover what the server itself refers to; the merge adds the rest.
- The event notifier of Server is 1 (SubscribeToEvents), plus 4 (HistoryRead) when event history is on (`info.limits` arrives at step 19: write 1 for now).
- `ValueSource::CurrentTime` and `ServerStatus` carry no data: the Read service computes them (step 22). ServerStatus's children StartTime and State are static: they do not change while the server runs.

**Common mistakes:** building the ServerStatus structure here, once (CurrentTime inside it would then never move).

## Solution 17.4 — Merge the NodeSet

[`merge_nodeset`](../../../crates/fastua/src/address_space.rs#L834)

```rust
fn merge_nodeset(b: &mut Builder) {
    let nodes = crate::ns0::nodes();
    // Every reference appears on both of its nodes: keep the forward side.
    let mut refs = Vec::with_capacity(nodes.iter().map(|n| n.refs.len()).sum::<usize>() / 2);
    for n in nodes {
        refs.extend(n.refs.iter().filter(|r| r.1).map(|&(t, _, d)| (n.id, t, d)));
        let id = NodeId::ns0(n.id);
        if let Some(&i) = b.index.get(&id) {
            let node = &mut b.nodes[i as usize];
            if node.description.is_none() {
                node.description = n.description;
            }
            if let (NodeKind::DataType { definition, .. }, NodeKind::DataType { definition: d, .. }) =
                (&mut node.kind, n.kind)
            {
                *definition = d;
            }
            continue;
        }
        b.nodes.push(Node {
            id: id.clone(),
            browse_name: n.browse_name,
            display_name: n.display_name,
            description: n.description,
            refs: Vec::with_capacity(n.refs.len()),
            kind: n.kind,
        });
        b.index.insert(id, b.nodes.len() as u32 - 1);
    }
    let hierarchical = |t| ref_type_matches(t, ids::HIERARCHICAL_REFERENCES, true);
    for (s, t, d) in refs {
        let (Some(&si), Some(&di)) = (b.index.get(&NodeId::ns0(s)), b.index.get(&NodeId::ns0(d))) else {
            continue;
        };
        let single = t == ids::HAS_TYPE_DEFINITION || t == ids::HAS_MODELLING_RULE;
        let linked = b.nodes[si as usize].refs.iter().any(|r| {
            r.forward
                && (r.type_id == t && (single || r.target == di)
                    || r.target == di && hierarchical(t) && hierarchical(r.type_id))
        });
        // A type has one supertype.
        let second_parent = t == ids::HAS_SUBTYPE
            && b.nodes[di as usize].refs.iter().any(|r| !r.forward && r.type_id == ids::HAS_SUBTYPE);
        if !linked && !second_parent {
            b.link(si, t, di);
        }
    }
}
```

**How it works:**

- Two passes: all nodes first (so every target exists), then the references.
- `for n in nodes` consumes the decoded nodes: their names, values and definitions **move** into the address space, no clone.
- `if let (A { definition, .. }, A { definition: d, .. }) = (&mut node.kind, n.kind)` matches two enums at once and binds a mutable reference into one and a value out of the other: the definition is moved in place.
- `linked` scans the source's existing references: at most a few dozen per node, and this runs once per build.

**Common mistakes:** a node that keeps both fastua's ServerType link and the NodeSet's (two HasTypeDefinition: UaExpert then shows the wrong type); merging before building fastua's nodes (they would then be duplicates and `add` would fail).

## Solution 17.5 — Dense tables and `find`

[`dense_tables`](../../../crates/fastua/src/address_space.rs#L1384) · [`AddressSpace::find`](../../../crates/fastua/src/address_space.rs#L198)

```rust
#[inline]
pub fn find(&self, id: &NodeId) -> Option<u32> {
    if let NodeId::Numeric(ns, v) = *id {
        if let Some(t) = self.dense.get(ns as usize).filter(|t| !t.is_empty()) {
            // The table holds every numeric id of the namespace.
            return t.get(v as usize).copied().filter(|&i| i != u32::MAX);
        }
    }
    self.index.get(id).copied()
}
```

**How it works:**

- `*id` copies the two numbers out of a numeric id (both are `Copy`); other kinds skip to the hash map.
- `self.dense.get(ns)`: a namespace beyond the table list (a client's invented ns=9) falls through to the hash map, which does not have it either.
- The table is built once per snapshot from all of its nodes (see the answer below), in `dense_tables`: two passes over the nodes, one to size the tables, one to fill them.

**Common mistakes:** a table for every namespace (a namespace with ids 1 and 4 000 000 000 would need 16 GB); indexing without `get`.

## Solution 17.6 — The rest

[`ref_type_matches`](../../../crates/fastua/src/address_space.rs#L247) · [`Node::property`](../../../crates/fastua/src/address_space.rs#L111) · [`Node::eu_range`](../../../crates/fastua/src/address_space.rs#L120) · [`encode_server_status`](../../../crates/fastua/src/address_space.rs#L1418) · [`range_value`](../../../crates/fastua/src/address_space.rs#L1099) · [`ServerInfo`](../../../crates/fastua/src/address_space.rs#L142) · [`build`](../../../crates/fastua/src/address_space.rs#L1121)

```rust
#[inline]
pub fn ref_type_matches(t: u32, base: u32, include_subtypes: bool) -> bool {
    if t == base || base == 0 {
        return true;
    }
    if !include_subtypes {
        return false;
    }
    let mut cur = t;
    while let Some(p) = ref_type_parent(cur) {
        if p == base {
            return true;
        }
        cur = p;
    }
    false
}

pub fn encode_server_status(info: &ServerInfo) -> Variant {
    use crate::codec::Writer;
    let mut body = Vec::with_capacity(160);
    let mut w = Writer::new(&mut body);
    w.i64(info.start_time);
    w.i64(now_ticks());
    w.i32(0); // Running
    w.string(&info.product_uri);
    w.string(&info.manufacturer_name);
    w.string(&info.product_name);
    w.string(&info.software_version);
    w.string(&info.build_number);
    w.i64(info.build_date);
    w.u32(0); // SecondsTillShutdown
    w.u8(0); // ShutdownReason: empty LocalizedText
    Variant::ExtensionObject(Box::new(ExtensionObject {
        type_id: NodeId::ns0(ids::SERVER_STATUS_DATA_TYPE_ENCODING),
        encoding: 1,
        body: body.into(),
    }))
}
```

**How it works:**

- `ref_type_matches` walks up at most the depth of the hierarchy (5 levels from HasComponent to References).
- `encode_server_status` writes BuildInfo inline: a structure inside a structure is just its fields, in order, without an ExtensionObject header of its own. `with_capacity(160)`: the usual size, one allocation.
- `ServerInfo::default()` takes the host name from the `HOSTNAME` variable for the application URI and the version from `Cargo.toml` at compile time.
- `build` registers the configured URIs before building namespace 0, so NamespaceArray is complete; it sizes the builder for 6 144 namespace 0 nodes plus the configured ones; it checks everything **before** touching any live cell (a failed reload must leave the running server as it was: steps 18 and 36).

**Common mistakes:** a ShutdownReason written as a null ExtensionObject (it is a LocalizedText: one mask byte 0).

## Solution 17.7 — Use it

No fastua code to quote: fastua never had demo nodes. Its Browse ([`services/view.rs`](../../../crates/fastua/src/services/view.rs)) and Read ([`services/attribute.rs`](../../../crates/fastua/src/services/attribute.rs)) are rewritten in step 22; for now your part 1 services adapted to `Node`, `NodeKind` and `ValueSource` are enough.

## When you are done: the answer

`dense_tables` runs once, at the end of `build`, over the complete list of nodes; a table exists for a namespace only if that namespace's numeric ids qualify, and then it holds **every** numeric id of that namespace. So a slot with `u32::MAX` means no numeric node of that namespace has this id, and the hash map cannot have one either. If a table were built and nodes added afterwards (a later configuration file adding to the same namespace, say), `find` would answer "absent" for those nodes without ever consulting the map: Read would return Bad_NodeIdUnknown for nodes that exist. This is one reason the address space is an immutable snapshot: the tables and the nodes are built together and never change apart.
