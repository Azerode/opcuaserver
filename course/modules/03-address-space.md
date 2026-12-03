# Module 3 — Configuration and address space

An OPC UA server exposes an **address space**: a graph of nodes (objects, variables, types…) linked by typed references. fastua builds it from two sources: the standard namespace 0 of the specification (5 477 nodes compiled into the binary) and a directory of JSON files, one per namespace, that describe the user's variables. This module builds both and the structure that serves them.

| | |
|---|---|
| **Specification** | [Part 3](https://reference.opcfoundation.org/Core/Part3/v105/docs/) (address space model), [Part 5](https://reference.opcfoundation.org/Core/Part5/v105/docs/) (namespace 0), [Part 8 §5.3.2](https://reference.opcfoundation.org/Core/Part8/v105/docs/5.3.2) (AnalogItemType) |
| **Code** | [`config.rs`](../../crates/fastua/src/config.rs), [`address_space.rs`](../../crates/fastua/src/address_space.rs), [`ns0.rs`](../../crates/fastua/src/ns0.rs), [`tools/gen_ns0.py`](../../crates/fastua/tools/gen_ns0.py) |
| **Documentation** | [Configuration](../../docs/configuration.md), [Address space](../../docs/address-space.md), [Architecture](../../docs/architecture.md#address-space-and-snapshots) |
| **Exercises** | 3.1 to 3.8 · [solutions](../solutions/03-address-space.md) |
| **Prerequisite** | Module 1 |

## Learning goals

- read and validate a namespace file, and say why a single bad file must not change anything;
- explain NodeClasses, attributes and references, and the role of reference type hierarchies;
- build an immutable snapshot where every reference is an integer index;
- choose between a hash table and a direct table for NodeId lookups, and measure the memory cost;
- merge a generated standard nodeset with hand-built nodes without duplicates.

## 1. What the specification says

### 1.1 Nodes, attributes, references

Every node has a **NodeClass** ([Part 3 §5](https://reference.opcfoundation.org/Core/Part3/v105/docs/5)): Object, Variable, Method, ObjectType, VariableType, ReferenceType, DataType or View. All nodes share the attributes NodeId, NodeClass, BrowseName (a QualifiedName), DisplayName, Description…; each class adds its own (a Variable has Value, DataType, ValueRank, AccessLevel…).

Nodes are linked by **references**, each with a type that is itself a node (a ReferenceType). Reference types form a tree rooted at `References` (i=31): `HierarchicalReferences` (i=33) → `HasChild` → `Aggregates` → `HasComponent` / `HasProperty`, `Organizes` (i=35), and so on. A Browse can ask for a type "and its subtypes", so the server must know this hierarchy. Every reference has a direction: forward from the source, inverse from the target; a server shows both.

### 1.2 Namespaces

A NodeId's namespace index refers to the server's **NamespaceArray** (`Server/NamespaceArray`, i=2255): index 0 is always `http://opcfoundation.org/UA/`, index 1 the server's own application URI. A client may cache the index of a URI, so a server should keep indexes stable.

### 1.3 Namespace 0 and AnalogItemType

[Part 5](https://reference.opcfoundation.org/Core/Part5/v105/docs/) defines namespace 0: the folders `Root`, `Objects`, `Types`, `Views`, the `Server` object with its status and capabilities, every standard type. The OPC Foundation publishes it as `Opc.Ua.NodeSet2.xml`.

A variable with an engineering range is an **AnalogItemType** ([Part 8 §5.3.2](https://reference.opcfoundation.org/Core/Part8/v105/docs/5.3.2)) with an `EURange` property of type `Range {Low, High}`. That range is what percent deadbands are computed from (module 9).

## 2. How fastua does it

### 2.1 Namespace files

A file of the configuration directory looks like this ([Configuration](../../docs/configuration.md)):

```json
{ "Name": "Machine1", "Namespace": "urn:example:machine1",
  "Subscriptions": [
    { "Name": "Process", "Items": [
      { "Name": "Level", "NodeId": "s=Level", "Type": "Double", "EURange": [0, 200],
        "Historizing": true, "Alarm": { "High": 170, "HighHigh": 190 } } ] } ] }
```

[`config.rs`](../../crates/fastua/src/config.rs) parses it with serde into private `Raw*` structs that mirror the JSON exactly (with aliases: `Groups` for `Subscriptions`, `{"Low","High"}` or `[low, high]` for a range), then **validates** and converts into public `NamespaceConfig` / `GroupConfig` / `ItemConfig`:

- the `ns=` part of a NodeId is dropped (`with_namespace(0)`): the server assigns indexes itself;
- the type name goes through `parse_type` (`System.Int16`, `Int16`, `short`… all mean built-in type 4);
- an EURange must be finite, ordered and on a numeric type; `Historizing` gives a capacity (default `history::DEFAULT_CAPACITY`); `Alarm` and `Dialog` are validated by `parse_alarm` / `parse_dialog` (module 13).

`load_dir` lists every `*.json` file recursively **in sorted order** (so the indexes assigned on a first start do not depend on the file system's order), parses them all and refuses a namespace URI defined twice. **Any error fails the whole load**: the previous address space stays live (module 4). A half-saved file never makes nodes disappear.

### 2.2 The snapshot

[`AddressSpace`](../../crates/fastua/src/address_space.rs#L179) is built once per (re)load and then only read:

```rust
pub struct AddressSpace {
    pub nodes: Vec<Node>,                 // every node, in one vector
    index: FxHashMap<NodeId, u32>,        // NodeId -> position in `nodes`
    dense: Vec<Box<[u32]>>,               // per namespace: numeric id -> position (or empty)
    pub namespaces: Vec<Arc<str>>,        // the NamespaceArray
    …
}
pub struct Ref { pub type_id: u32, pub forward: bool, pub target: u32 }
```

A reference stores the **position** of its target, not its NodeId. Browsing from a node is a walk over integers: nothing is hashed after the starting node. Every reference is stored on both nodes (forward on the source, inverse on the target) by `Builder::link`.

Each configured file becomes, under `Objects`: a folder for the file (`Name`), a folder per group, and a variable per item (`HasComponent`), with `HasTypeDefinition` to `BaseDataVariableType`, or `AnalogItemType` plus an `EURange` property when there is a range. Folder and property NodeIds are synthetic strings (`__folder/Machine1/Process`, `__prop/s=Level/EURange`) in the file's namespace: they cannot collide with the user's NodeIds.

### 2.3 Lookup: hash or direct table

`find(&NodeId)` is on the path of every Read. Hashing a numeric NodeId with FxHash is cheap, but a direct table is cheaper still: one bounds check and one load. `dense_tables` gives a namespace a table `numeric id → position` when its largest numeric id is at most 4 × its count of numeric nodes (+ 64) and below 2²⁴, i.e. at most 16 bytes per node. Namespace 0 always gets one (about 130 KB for ids up to ~33 000). Other ids (strings, Guids, sparse numerics) use the hash table.

### 2.4 Namespace registry

`NamespaceRegistry` lives as long as the process. `index_of(uri)` returns the existing index of a URI or appends it. A URI that disappears from the configuration keeps its index, so it comes back at the same index; this is what lets clients cache indexes safely.

### 2.5 Namespace 0, generated

`tools/gen_ns0.py` compiles the official `Opc.Ua.NodeSet2.xml` (tag `UA-1.05.07-2026-07-30`) into `data/ns0.bin`, a compact binary format described at the top of the script, and into `ns0_ref_types.rs`, a sorted table `(reference type, parent)`. CI regenerates both and fails if they differ from the checked-in files.

At build time, `build_ns0` first creates the nodes fastua serves **live** values for (Server, ServerStatus, NamespaceArray, diagnostics…), then `merge_nodeset` adds everything else from `ns0.bin`: missing nodes are added with their static values, missing references are added, never duplicated. The test `namespace_zero_is_complete_and_consistent` checks the result against the nodeset: every node present with the right BrowseName and NodeClass, one type definition per instance, one supertype per type, every reference with its inverse, everything reachable.

## 3. Exercises

### Concepts and exercises

Each concept of this module and the exercises where you write its code.

| Concept | Section | Exercises |
|---|---|---|
| Nodes, attributes, references | §1.1 | 3.2, 3.6 |
| Namespaces | §1.2, §2.4 | 3.4 |
| Namespace 0 and AnalogItemType | §1.3, §2.5 | 3.7, 3.8 |
| Namespace files: types and validation | §2.1 | 3.1, 3.2 |
| Loading a directory | §2.1 | 3.3 |
| The snapshot | §2.2 | 3.3, 4.6 |
| Lookup: hash or direct table | §2.3 | 3.5 |
| Reference type hierarchy | §1.1 | 3.6 |

### Exercise 3.1

**Type names** · ★☆☆ · `config.rs`

Write `parse_type(name) -> Option<u8>`. Accept, case-insensitively and with an optional `System.` prefix and surrounding spaces, the names of the 15 scalar types a configuration can use (Boolean, SByte, Byte, Int16, UInt16, Int32, UInt32, Int64, UInt64, Float, Double, String, DateTime, Guid, ByteString) and the aliases `bool`, `int8`, `uint8`, `short`, `ushort`, `int`, `uint`, `long`, `ulong`, `single`, `byte[]`. Return the built-in type id of `types::builtin`.

**Why it matters.** The `Type` field of a configuration item decides how its value is stored, encoded and compared. Users write types by hand, in several styles (`Double`, `double`, `System.Double`, short aliases such as `int` or `bool`); accepting the common spellings and refusing the rest avoids both frustration and silent mistakes.

**Before you start**, read:

- §2.1 (namespace files) and an example file in `config/`;
- the constants of `types::builtin` in `types.rs`.

**Pitfalls:**

- Lower-casing before stripping `System.`: strip case-insensitively, or lower-case first and strip `system.`.
- Mapping `float` and `single` differently: both are the 32-bit Float; `Double` is 64-bit.
- Accepting `Variant` or `DataValue`: only the 15 scalar types listed can be used in a configuration.

Validate: `cargo test -p fastua --lib config::tests::parses_existing_format` and `config::tests::loads_repository_configs`

### Exercise 3.2

**Validating a namespace file** · ★★☆ · `config.rs`

Write `parse_file(path, text) -> Result<NamespaceConfig, String>`: deserialize into `RawFile`, then build the `NamespaceConfig` (the reference checks one item in `parse_item` and the range in `parse_eu_range`; you may keep everything in `parse_file`). Refuse an empty `Namespace`; parse each NodeId (and drop its namespace); refuse an unsupported type (message containing `unsupported type`); validate the EURange (finite, `low <= high`: message containing `EURange`; numeric type only: message containing `numeric`, tip: `value::bits_as_f64(data_type, 0)` is `None` for non-numeric types); turn `Historizing` / `HistoryCapacity` into `history` (capacity 0 is an error); `Alarm` and `Dialog` are exclusive and go through `parse_alarm` / `parse_dialog`. Every error message starts with the file path, and names the item when it concerns one. The `Name` defaults to the URI.

**Why it matters.** A configuration file is written by a person. Every check done here is an error the operator sees at load time with a precise message, instead of a strange behaviour at run time (a deadband on a string, a history of capacity 0).

**Before you start**, read:

- §2.1 and the `RawFile` / `RawItem` structs at the top of `config.rs` (the JSON as written) and `NamespaceConfig` / `ItemConfig` (the checked result);
- your `parse_type` (3.1) and `NodeId::parse` (1.1); `parse_alarm` and `parse_dialog` already exist;
- the test `rejects_bad_files`, which lists the error messages expected.

**Pitfalls:**

- Keeping the namespace of the parsed NodeId: the file's nodes are moved into the namespace the server assigns later, so store them with namespace 0.
- Accepting `low > high` or a NaN bound in the EURange.
- Error messages without the file path: the operator then cannot tell which of twenty files is wrong.

Validate: `cargo test -p fastua --lib config::tests::parses_existing_format` and `config::tests::rejects_bad_files`

### Exercise 3.3

**Loading a directory** · ★☆☆ · `config.rs`

Write `list_files(dir)` (every `.json` file, any case, in every subdirectory, sorted) and `load_dir(dir)` (parse every file; refuse a namespace URI defined in two files, naming both).

**Why it matters.** The server serves a whole directory of namespace files, one namespace each, and reloads it when it changes (module 4). Two files claiming the same namespace URI would make node identities ambiguous, so the loader refuses that, naming both files.

**Before you start**, read:

- §2.1; `std::fs::read_dir`, `Path::extension`;
- your `parse_file` (3.2).

**Pitfalls:**

- Matching only `.json`: the statement says any case (`.JSON` too).
- Not sorting the list: the order of `read_dir` is not defined, and namespace numbering must not depend on the file system.
- Forgetting subdirectories.

Validate: `cargo test -p fastua --lib config::tests::loads_repository_configs` and `reload::tests::hot_reload_follows_the_directory`

### Exercise 3.4

**Stable namespace indexes** · ★☆☆ · `address_space.rs`

Write `NamespaceRegistry::index_of(uri)`: the position of the URI if it is known, otherwise append it and return its new position. There can be at most 65 536 namespaces.

**Why it matters.** Clients cache namespace indexes. If a reload renumbered the namespaces, every NodeId a client holds would suddenly point at another node. The registry therefore only ever appends: a URI keeps its index for the life of the server.

**Before you start**, read:

- §1.2 and §2.4 (namespaces and the registry);
- the `NamespaceRegistry` struct (a `Vec` of URIs).

**Pitfalls:**

- Removing URIs of files that disappeared: their index must stay reserved.
- Checking the limit after pushing: index 65 535 is the last valid `u16`; refuse before adding a 65 537th URI.

Validate: `cargo test -p fastua --lib address_space::tests::namespaces_are_stable_and_values_survive`

### Exercise 3.5

**Direct lookup tables** · ★★☆ · `address_space.rs`

Write `AddressSpace::find(id)` and `dense_tables(nodes, namespaces)`.

- `dense_tables(nodes, namespaces)` returns one `Box<[u32]>` per namespace (`namespaces` is their count; ignore a node whose namespace index is beyond it). It counts, per namespace, the numeric nodes (`NodeId::Numeric(ns, v)`, read from `node.id`) and the largest numeric id `max`. A namespace with at least one numeric node gets a table of `max + 1` entries when `max + 1 ≤ 4 × count + 64` (namespace 0: always) and `max + 1 < 2²⁴`; the others get an empty table. Fill each table with `u32::MAX` (absent), then write the position of every numeric node at index `v`.
- `find` uses the table of the NodeId's namespace when it has one (a non-empty table holds **every** numeric id of its namespace, so a miss there is final), and the hash index otherwise.

**Why it matters.** `find` runs for every node of every Read, Write and Browse. For the common case (numeric NodeIds in a compact range) a direct table turns a hash lookup into one array access. The rule in §2.3 keeps the table small enough that it is never a waste of memory.

**Before you start**, read:

- §2.3 (the rule: largest id ≤ 4 × count + 64, and below 2²⁴; namespace 0 always);
- the `AddressSpace` fields `nodes`, `index` (hash) and `dense` (one table per namespace, empty when unused).

**Pitfalls:**

- Falling back to the hash index after a miss in a non-empty table: the table holds every numeric id of its namespace, so the miss is final.
- Using 0 as "absent": position 0 is a real node; use `u32::MAX`.
- Indexing `table[v]` in `find`: a client can send any id, larger than the table; use `table.get(v)` (the test asks for `i=1000000`).

Validate: `cargo test -p fastua --lib address_space::tests::dense_and_hash_lookups_agree` and `address_space::tests::namespace_zero_is_complete_and_consistent`

### Exercise 3.6

**Reference type hierarchy** · ★☆☆ · `address_space.rs`, `ns0.rs`

Write `ns0::ref_type_parent(t)` (binary search in the sorted table `REF_TYPE_PARENT` of `(child, parent)` pairs) and `ref_type_matches(t, base, include_subtypes)`: true when `t == base`, when `base` is 0 (no filter), or, with `include_subtypes`, when `base` is an ancestor of `t`.

**Why it matters.** Browse and event filters ask for "references of type X and its subtypes": `HierarchicalReferences` must include `HasComponent`, `Organizes` and the others. The hierarchy of reference types is fixed by namespace 0, so it is compiled into a sorted table.

**Before you start**, read:

- §1.1 (reference types and subtypes);
- `REF_TYPE_PARENT` in `ns0.rs` and `slice::binary_search_by_key`.

**Pitfalls:**

- Looping forever if a type has no parent: stop when `ref_type_parent` returns `None`.
- Forgetting that `base == 0` means no filter: every reference matches.

Validate: `cargo test -p fastua --lib address_space::tests::subtype_matching` and `ns0::tests::decodes_the_whole_nodeset`

### Exercise 3.7

**Decoding the compiled nodeset** · ★★☆ · `ns0.rs`

Write `ns0::node(r)`, which decodes one node of `data/ns0.bin` following the layout documented at the top of [`tools/gen_ns0.py`](../../crates/fastua/tools/gen_ns0.py). Standard variables are read-only in fastua whatever the nodeset says (`ACCESS_READ`), and standard methods are created non-executable (fastua enables the ones it implements elsewhere).

**Why it matters.** Namespace 0 has several thousand standard nodes. fastua compiles them once into a compact binary file at build time and decodes it at startup, which is faster than parsing the XML nodeset and keeps the server free of an XML dependency.

**Before you start**, read:

- the comment at the top of `tools/gen_ns0.py`, which documents the binary layout field by field;
- the `Ns0Node` struct and `NodeKind` enum it fills, the helper `opt_text`, and the constant `ACCESS_READ`.

**Pitfalls:**

- Reading fields in a different order from the generator: the file has no field names, only order.
- Taking the nodeset's access level for variables: fastua forces read-only, as the statement says.

Validate: `cargo test -p fastua --lib ns0::tests::decodes_the_whole_nodeset` and `address_space::tests::namespace_zero_is_complete_and_consistent`

### Exercise 3.8

**Merging namespace 0** · ★★★ · `address_space.rs`

Write `merge_nodeset(b)`. For each nodeset node: if the builder already has it (built live by `build_ns0`), only fill in its missing Description and its DataTypeDefinition; otherwise add it. Then add the nodeset's references, taking each one from its forward side only (each appears on both nodes), skipping references whose ends are missing, and without creating:

- a second reference of the same type to the same target;
- a second `HasTypeDefinition` or `HasModellingRule` (only one is allowed, whatever the target);
- a second hierarchical reference between the same two nodes (if `build_ns0` linked them with `HasComponent`, the nodeset's `HasProperty` must not add another parent link);
- a second supertype (`HasSubtype` towards a node that already has one).

**Why it matters.** Part of namespace 0 is built by hand in `build_ns0` (the nodes fastua gives live values: Server, ServerStatus…), the rest comes from the standard nodeset. Merging the two without duplicates is what makes Browse show exactly one parent, one type and one supertype per node, as clients expect.

**Before you start**, read:

- §2.5 (namespace 0, generated);
- the builder type `b` and its methods (`link`, the node index) in `address_space.rs`;
- the four rules in the statement, which are the whole difficulty.

**Pitfalls:**

- Adding each reference twice: the nodeset lists it on both ends; take only the forward side.
- Overwriting a node built by `build_ns0` with the nodeset's version: only fill in what it lacks.
- Checking duplicates by (type, target) only: `HasTypeDefinition`, `HasModellingRule`, hierarchical references and `HasSubtype` have their own uniqueness rules.

Validate: `cargo test -p fastua --lib address_space::tests::namespace_zero_is_complete_and_consistent`

## Going further

- Why does `build` take the `Arc<ValueCell>` of the previous snapshot instead of copying the value? (Module 4 answers.)
- What would break if `list_files` did not sort?
- Measure: how much memory does the namespace 0 table take, and how many hash lookups per second does it save on a Read-heavy load?
