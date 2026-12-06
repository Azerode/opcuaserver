# Step 17 — The indexed address space

Step 16 decoded the 5 477 standard nodes; this step makes them an address space your services can serve: fastua's nodes built first (those with live values), the NodeSet merged in, every reference resolved to the **index** of its target, and a direct lookup table that finds a numeric NodeId with one bounds check and one load. The address space becomes an immutable snapshot: built once, read by every thread without a lock, replaced as a whole when the configuration changes (step 18 adds the configuration, step 36 the hot reload).

| | |
|---|---|
| **Specification** | [Part 3 §4](https://reference.opcfoundation.org/Core/Part3/v105/docs/4) (the address space model), [Part 3 §8.2.2](https://reference.opcfoundation.org/Core/Part3/v105/docs/8.2.2) (namespace index), [Part 5 §8.3.2](https://reference.opcfoundation.org/Core/Part5/v105/docs/8.3.2) (the Server object), [Part 5 §12.10](https://reference.opcfoundation.org/Core/Part5/v105/docs/12.10) (ServerStatusDataType), [Part 5 §12.4](https://reference.opcfoundation.org/Core/Part5/v105/docs/12.4) (BuildInfo), [Part 8 §5.6.2](https://reference.opcfoundation.org/Core/Part8/v105/docs/5.6.2) (EURange, the Range structure) |
| **You write** | the rest of `src/address_space.rs`: `NamespaceRegistry`, `ServerInfo`, `AddressSpace`, `build` and its helpers; a first `src/config.rs` with an empty `NamespaceConfig` (filled at step 18) |
| **Tests** | [`tests/step17.rs`](../tests/step17.rs) · `cargo course scratch check 17` |
| **Benchmark** | [`bench/step17.rs`](../bench/step17.rs) · `cargo course scratch bench 17`; network: `cargo course scratch bench net` |
| **Solution** | [solutions/17-indexed-address-space.md](../solutions/17-indexed-address-space.md) · reference code: fastua's [`address_space.rs`](../../../crates/fastua/src/address_space.rs) |
| **Prerequisite** | step 16 |
| **Main course** | [module 3](../../modules/03-address-space.md) |

## What you build

`build(configs, registry, previous, info, generation)`: the whole of namespace 0, the Server object with its computed values (CurrentTime, ServerStatus) and its NamespaceArray, the node of every namespace 0 id at a known index, references in both directions without duplicates, and `find` backed by dense tables. Your server switches its part 1 address space for this one, keeping its demo nodes until step 18 replaces them with a configuration file.

## Learning goals

- **OPC UA:** what the Server object must expose; namespace indexes that never change while the server runs; one type definition and one supertype per node; how forward and inverse references answer Browse in both directions; the ServerStatus and BuildInfo structures; the EURange of analog items.
- **Rust:** indexes into a `Vec` instead of pointers or `Rc` (no cycles, no `RefCell`); an immutable snapshot shared with `Arc`; a builder struct; a lifetime that ties a result to another argument (`property<'a>(&self, space: &'a AddressSpace) -> Option<&'a Node>`); `Box<[u32]>`; sentinel values; errors as `String` with context.
- **Performance:** direct indexing against hashing (1.2 ns, 2.8 ns, 12 ns); what the lookup table costs in memory and when it is worth it; 12-byte references; inlining is a heuristic (the benchmark shows the same code at two speeds).

## 1. OPC UA: what the address space must say

### 1.1 Namespaces and their indexes

A NodeId's namespace is an index into the Server's **NamespaceArray** ([Part 3 §8.2.2](https://reference.opcfoundation.org/Core/Part3/v105/docs/8.2.2)): index 0 is always `http://opcfoundation.org/UA/`, index 1 the server's own application URI, then one per information model. Clients cache these indexes for the whole session. So a server must never move a URI to another index while it runs, even if the file that declared it disappears and comes back. fastua keeps a **registry** for the life of the process: a URI gets an index the first time it is seen and keeps it.

### 1.2 The Server object

Every server exposes `Objects/Server` ([Part 5 §8.3.2](https://reference.opcfoundation.org/Core/Part5/v105/docs/8.3.2)), of type ServerType, with at least:

| Node | Id | Value |
|---|---|---|
| NamespaceArray | 2255 | the URIs by index (String array) |
| ServerArray | 2254 | the server's own application URI first |
| ServerStatus | 2256 | a ServerStatusDataType structure ([Part 5 §12.10](https://reference.opcfoundation.org/Core/Part5/v105/docs/12.10)): StartTime, CurrentTime, State, BuildInfo, SecondsTillShutdown, ShutdownReason |
| ServerStatus.StartTime, .CurrentTime, .State | 2257, 2258, 2259 | its fields as separate variables |
| ServiceLevel | 2267 | Byte, 255 for a healthy server without redundancy |

CurrentTime changes on every read: it is computed when read, not stored. So is the ServerStatus structure that contains it. fastua marks those variables with `ValueSource::CurrentTime` and `ValueSource::ServerStatus`; the Read service (step 22) computes them.

### 1.3 Rules the merge must keep

The NodeSet and fastua's own nodes both describe namespace 0; merged naïvely they contradict each other. The specification's rules, which the merge enforces:

- a node has at most one **HasTypeDefinition** (its type) and at most one **HasModellingRule**;
- a type has one supertype: at most one inverse **HasSubtype**;
- two nodes linked by a hierarchical reference are not linked again by another hierarchical one (Browse would show the child twice);
- references appear on both nodes: forward on the source, inverse on the target. Browse in the inverse direction ("who organises this node?") reads the inverse ones.

### 1.4 EURange

An AnalogItem variable has an EURange property: a **Range** structure (Low, High: two Doubles), sent as an ExtensionObject with the encoding id 886 ([Part 8 §5.6.2](https://reference.opcfoundation.org/Core/Part8/v105/docs/5.6.2)). Clients use it to scale displays; deadband filters in percent use it too (part 4). Step 18 creates such properties from the configuration; this step provides `range_value` and `Node::eu_range`.

## 2. The Rust you need

### 2.1 Indexes, not pointers

A graph of nodes in Rust is awkward with references (`&Node` inside nodes needs lifetimes that cannot express cycles) and costly with `Rc<RefCell<Node>>` (a counter and a borrow flag per node, a pointer chase per hop). fastua stores all nodes in one `Vec<Node>` and a reference's target as a `u32` index into it. No cycles to worry about, no reference counting, one bounds-checked indexing per hop, and the nodes sit together in memory. The price: the `Vec` must not be reordered once built, which an immutable snapshot guarantees.

### 2.2 An immutable snapshot

`build` returns a new `AddressSpace`; nothing modifies it afterwards. Values change, but they live in `ValueCell`s (step 15) the nodes point to. Threads share the snapshot through an `Arc<AddressSpace>` and read it without locking; a reload builds a new snapshot and swaps the `Arc` (step 36), keeping the cells of the variables that still exist (`previous`), so values survive.

### 2.3 A builder

`build` is long; fastua splits it into a private `Builder` (the `Vec<Node>` and an `FxHashMap<NodeId, u32>`) with small methods: `add` (a node, returns its index, refuses duplicates), `link` (a forward reference on the source and the inverse on the target), and helpers that create a node and link it in one call (`folder`, `subtype`, `property`, `object`, `component_var`). Each section of namespace 0 is then a short function that calls them (`type_hierarchy`, `modelling_rules`, `server_object`, `merge_nodeset`).

### 2.4 A lifetime from another argument

```rust
pub fn property<'a>(&self, space: &'a AddressSpace, name: &str) -> Option<&'a Node>
```

The node returned lives in `space`, not in `self` (which is also in `space`, but the compiler does not know that): the signature says so. Without `'a`, elision would tie the result to `&self`.

### 2.5 `Box<[u32]>` and a sentinel

A lookup table that never grows is a `Box<[u32]>`: a pointer and a length, no capacity. Absent entries hold `u32::MAX`, a value no index can have (an address space of 4 billion nodes would not fit in memory anyway), so one `u32` per slot is enough: `Option<u32>` would take 8 bytes.

## 3. Performance: what costs here

`bench/step17.rs` on a 4-core x86-64 VM:

| | fastua |
|---|---|
| `build()` of namespace 0 | ~2 ms |
| memory of the address space | 2.9 MiB |
| `find()` of a namespace 0 NodeId (dense table) | 1.1-1.2 ns |
| the same through an `FxHashMap<NodeId, u32>` | ~2.8 ns |
| the same through a std `HashMap` (SipHash), as in part 1 | ~12 ns |

**The dense table.** For a namespace whose numeric ids are mostly contiguous, a `Box<[u32]>` indexed by the id gives the node index directly: a bounds check, a load, a comparison with `u32::MAX`. No hashing, no probing, no comparison of `NodeId`s. Namespace 0's ids go up to ~33 000 for 5 477 nodes: a 130 KB table, always built. A configured namespace gets one when its largest id is at most four times its node count (plus 64) and below 2²⁴, so the table costs at most ~16 bytes per node; a sparse namespace (ids like 1, 1 000 000) keeps the hash map.

**References by index.** A `Ref` is 12 bytes. Browse turns each into a ReferenceDescription by indexing the node list: no lookup per reference. Filtering by reference type with subtypes walks `ref_type_parent` (step 16), a few binary searches in an 80-entry table.

**Inlining is a heuristic.** Run `cargo course scratch bench 17` a few times: `find()` may show ~2 ns for one crate and ~1.2 ns for the other, although in fastua's reference run both are the very same source code. The compiler inlined `AddressSpace::find` into the benchmark loop in one copy and called it as a function in the other (look for the symbol with `nm -C` in a build with symbols): `#[inline]` is a hint, and LLVM weighs it against the size of the caller. On a function this small, a call is most of the cost. fastua's services are measured end to end for this reason: the decision depends on the whole caller, not on the function.

## 4. The public items

```rust
pub struct ServerInfo {                     // Clone, Debug, Default (start_time = now)
    pub application_uri: String, pub product_uri: String, pub application_name: String,
    pub manufacturer_name: String, pub product_name: String, pub software_version: String,
    pub build_number: String, pub build_date: i64, pub start_time: i64,
    // fastua also has: limits (step 19), diagnostics (step 19)
}

pub struct AddressSpace {
    pub nodes: Vec<Node>,
    pub namespaces: Vec<Arc<str>>,
    pub generation: u64,
    pub info: Arc<ServerInfo>,
    // private: index (FxHashMap<NodeId, u32>), dense tables
    // fastua also has: events (step 30), alarms (step 33)
}
impl AddressSpace {
    pub fn find(&self, id: &NodeId) -> Option<u32>;
    pub fn node(&self, idx: u32) -> &Node;
    pub fn get(&self, id: &NodeId) -> Option<&Node>;
    pub fn len(&self) -> usize;
    pub fn is_empty(&self) -> bool;
}
impl Node {
    pub fn property<'a>(&self, space: &'a AddressSpace, name: &str) -> Option<&'a Node>;
    pub fn eu_range(&self, space: &AddressSpace) -> Option<(f64, f64)>;
}
pub fn ref_type_parent(t: u32) -> Option<u32>;                // ns0::ref_type_parent
pub fn ref_type_matches(t: u32, base: u32, include_subtypes: bool) -> bool;
pub fn is_known_ref_type(t: u32) -> bool;

pub const NS0_URI: &str = "http://opcfoundation.org/UA/";
pub struct NamespaceRegistry { .. }
impl NamespaceRegistry {
    pub fn new(application_uri: &str) -> Self;                // [NS0_URI, application_uri]
    pub fn index_of(&mut self, uri: &str) -> Result<u16, String>;
    pub fn uris(&self) -> &[Arc<str>];
}

pub fn build(configs: &[NamespaceConfig], registry: &mut NamespaceRegistry, previous: Option<&AddressSpace>,
             info: Arc<ServerInfo>, generation: u64) -> Result<AddressSpace, String>;
pub fn encode_server_status(info: &ServerInfo) -> Variant;    // ExtensionObject 864
pub fn range_value(low: f64, high: f64) -> Variant;           // ExtensionObject 886
```

`NamespaceConfig` is in `src/config.rs`: an empty `pub struct NamespaceConfig {}` is enough for now (the tests pass `&[]`).

## 5. Tasks

### Task 17.1 — The namespace registry ★☆☆

**How to proceed:** a `Vec<Arc<str>>` starting with `[NS0_URI, application_uri]`. `index_of` returns the position of a known URI, or pushes it and returns the new index; more than 65 536 URIs is an error (an index is a `u16`).

**Pitfalls:** never remove an entry, even when a configuration file goes away (§1.1).

### Task 17.2 — The builder ★★☆

**How to proceed:** `struct Builder { nodes: Vec<Node>, index: FxHashMap<NodeId, u32> }` with:

- `add(node) -> Result<u32, String>`: the index is `nodes.len()`; inserting an id that is already in `index` is an error (`duplicate NodeId ...`);
- `link(src, type_id, dst)`: push `Ref { type_id, forward: true, target: dst }` on `src` and `Ref { type_id, forward: false, target: src }` on `dst`;
- `ns0_index(id)`: the index of a namespace 0 node built earlier (`self.index[&NodeId::ns0(id)]`, which panics if you build in the wrong order: a bug, not an input error);
- the helpers `basic` (a node with a name), `ns0`, `folder` (Object + HasTypeDefinition FolderType + Organizes from its parent), `subtype`, `property` (Variable + PropertyType + HasProperty), `object`, `component_var` (Variable + type + HasComponent).

**Pitfalls:** `link` takes indexes, so the target must exist first: build parents and types before their children and instances.

### Task 17.3 — Namespace 0 ★★☆

**Why it matters:** these are the nodes the server serves live values for, or that the rest of the build links to.

**How to proceed:** follow fastua's `build_ns0`, without the parts that belong to later steps (conditions and events: steps 30 and 33; diagnostics and capabilities: step 19; methods: step 29):

1. `type_hierarchy`: Root (84), the base types (BaseObjectType, FolderType, ServerType, BaseVariableType, BaseDataVariableType, PropertyType, ServerStatusType, DataItemType, AnalogItemType...), the folders (Objects 85, Types 86, Views 87 and the four type folders under Types), their HasSubtype links, the data types and reference types from two constant tables (fastua's `DATA_TYPES` and `REF_TYPES`: copy them, they are data).
2. `modelling_rules`: ModellingRuleType, Mandatory (78), Optional (80).
3. `server_object`: Server (event notifier 1) organised by Objects, of type ServerType; NamespaceArray from the registry's URIs, ServerArray, ServiceLevel; ServerStatus (`ValueSource::ServerStatus`) with StartTime (the info's start time), CurrentTime (`ValueSource::CurrentTime`), State (Int32 0, Running).

**Pitfalls:** NamespaceArray must list the URIs **after** the configured namespaces were registered: `build` registers them first (task 17.6).

### Task 17.4 — Merge the NodeSet ★★★

**Why it matters:** this is where the 5 000 other nodes arrive, and where duplicate or contradictory references would appear if the rules of §1.3 were not kept.

**How to proceed:**

1. For each `Ns0Node`: collect its **forward** references as `(source id, type, target id)`. If the node already exists (built in 17.3), only fill in what it lacks: its description, and for a data type its definition; keep its attributes and value. Otherwise push a new `Node` from it, with an empty `refs` (`Vec::with_capacity(n.refs.len())`) and add it to the index.
2. Then for each collected reference, find both indexes (skip it if either is missing) and link them, unless: the source already has a forward reference of the same type to the same target; or the type is HasTypeDefinition or HasModellingRule and the source already has one of that type; or both the new and an existing reference to that target are hierarchical; or the type is HasSubtype and the target already has a supertype.

**Pitfalls:** linking both directions from the file (each reference is listed on both nodes: step 16's question); testing "hierarchical" with `ref_type_matches(t, HIERARCHICAL_REFERENCES, true)`, which needs task 17.6.

### Task 17.5 — Dense tables and `find` ★★☆

**How to proceed:** `dense_tables(&nodes, namespace_count) -> Vec<Box<[u32]>>`: per namespace, count the numeric ids and their maximum; build a table of `max + 1` slots filled with `u32::MAX` when `len <= 4 * count + 64` (always for namespace 0) and `len < 2^24`, else an empty box; then write each numeric node's index into its slot. `find(id)`: for a numeric id whose namespace has a non-empty table, `t.get(v as usize).copied().filter(|&i| i != u32::MAX)`, and that answer is final (absent from the table means absent); every other id goes through the hash map.

**Pitfalls:** `t[v as usize]` panics on an id beyond the table: a client sends any id it likes. Use `get`.

### Task 17.6 — The rest of the public items ★★☆

**How to proceed:**

1. `ref_type_matches(t, base, subtypes)`: true if `t == base` or `base == 0` (no filter); otherwise, with subtypes, walk `ref_type_parent` from `t` up and look for `base`. `is_known_ref_type(t)`: References, or any type with a parent.
2. `Node::property(space, name)`: the target of a forward HasProperty whose browse name is `name` in namespace 0. `Node::eu_range`: the `EURange` property's static ExtensionObject, encoding id 886, binary, 16 bytes: two `f64` little-endian. `range_value(low, high)` builds one.
3. `encode_server_status(info)`: start time, now (`now_ticks`), state 0, BuildInfo (product URI, manufacturer, product name, software version, build number: Strings; build date), seconds till shutdown 0, an empty LocalizedText. As an ExtensionObject with encoding id 864, encoding 1.
4. `ServerInfo` with `Default`: `urn:<hostname>:<your product>` as application URI (`std::env::var("HOSTNAME")`), `env!("CARGO_PKG_VERSION")` as version, `now_ticks()` as start time.
5. `build`: register every config's URI first, then `Builder` with `with_capacity` (6 144 nodes plus the configured ones), namespace 0 (17.3 and 17.4), the configured namespaces (nothing yet), the dense tables, and the `AddressSpace`.

**Pitfalls:** `ref_type_matches` with `base == 0` must be true even without subtypes: a Browse with a null ReferenceTypeId means "all references".

### Task 17.7 — Use it in your server ★★★

**How to proceed:** replace your part 1 address space by `build(&[], ...)` at start-up, shared as an `Arc<AddressSpace>`. Until step 18, add your demo nodes (ns 1, `Demo.*`) inside `build`, after namespace 0, with the builder (a private `demo` function: `folder` under Objects, variables with `ValueSource::Cell`). Then adapt the services: Browse walks `node.refs` and returns `space.node(r.target)`'s attributes; Read matches on `ValueSource` (`CurrentTime` is `now_ticks()`, `ServerStatus` is `encode_server_status(&space.info)`); Write writes the cell. The network tests of steps 7 to 10 must pass again.

**Pitfalls:** a Browse of Server now returns dozens of references (ServerCapabilities, ServerDiagnostics...): if your Browse honours `requestedMaxReferencesPerNode`, its continuation points will be used for real.

### Validate

```sh
cargo course scratch check 17
```

### Measure

`cargo course scratch bench 17`, then `cargo course scratch bench net` with your server in release mode: Read x1 and Browse should be within noise of step 16 or a little faster (the lookup was never the dominant cost on one client); the 64-in-flight rate should rise if your part 1 lookups hashed with SipHash. Connect UaExpert: the Types folder is now complete, and the Server object shows its capabilities and diagnostics nodes (with static values until step 19).

### When you are done

`find` trusts the dense table: an id absent from it is absent, without looking in the hash map. Why is that correct, and what would break if a namespace's table were built before all of its nodes were added? (Answer in the solution.)

## 6. Next

Part 2 continues with step 18: the configuration file, which replaces your demo nodes with the variables of the machines your server describes, and keeps their values across reloads.
