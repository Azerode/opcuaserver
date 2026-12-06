# Step 16 — Namespace 0 from the compiled NodeSet

Your part 1 server built by hand the few standard nodes it needed: Root, Objects, Server, a handful of types. A real client expects the whole standard address space: the complete type hierarchy (to know that an AnalogItemType is a DataItemType is a BaseDataVariableType), every reference type (to browse "HierarchicalReferences and subtypes"), every data type with its definition (to decode structures it has never seen), and the Server object with all its mandatory children. The specification publishes all of it as one XML file of 5 477 nodes. fastua compiles that file once, at development time, into a 1.2 MB binary table embedded in the server, and decodes it at start-up in about a millisecond. In this step you write the node model and that decoder.

| | |
|---|---|
| **Specification** | [Part 3 §5](https://reference.opcfoundation.org/Core/Part3/v105/docs/5) (node classes and their attributes), [Part 3 §7](https://reference.opcfoundation.org/Core/Part3/v105/docs/7) (the standard reference types), [Part 3 §8.29](https://reference.opcfoundation.org/Core/Part3/v105/docs/8.29) (NodeClass), [Part 5](https://reference.opcfoundation.org/Core/Part5/v105/docs/) (the standard information model), [Part 6 Annex F](https://reference.opcfoundation.org/Core/Part6/v105/docs/F) (the UANodeSet XML schema), [Opc.Ua.NodeSet2.xml](https://github.com/OPCFoundation/UA-Nodeset/blob/latest/Schema/Opc.Ua.NodeSet2.xml) |
| **You write** | the node model in `src/address_space.rs` (`NodeClass`, `Ref`, `ValueSource`, `NodeKind`, `Node`), `src/ns0.rs`; you copy `data/ns0.bin` and `src/ns0_ref_types.rs` |
| **Tests** | [`tests/step16.rs`](../tests/step16.rs) · `cargo course scratch check 16` |
| **Benchmark** | [`bench/step16.rs`](../bench/step16.rs) · `cargo course scratch bench 16` |
| **Solution** | [solutions/16-namespace-zero.md](../solutions/16-namespace-zero.md) · reference code: fastua's [`ns0.rs`](../../../crates/fastua/src/ns0.rs), the first part of [`address_space.rs`](../../../crates/fastua/src/address_space.rs), the generator [`tools/gen_ns0.py`](../../../crates/fastua/tools/gen_ns0.py) |
| **Prerequisite** | step 15 |
| **Main course** | [module 3](../../modules/03-address-space.md) |

## What you build

The types that describe a node in fastua, for every node class; and `ns0::nodes()`, which decodes the embedded table into 5 477 nodes with their attributes, static values and 26 258 references, plus `ref_type_parent`, the reference type hierarchy as a sorted constant table. Step 17 builds the indexed address space from them.

## Learning goals

- **OPC UA:** the eight node classes and the attributes each one has; the reference type hierarchy and why subtypes matter; what namespace 0 contains and why a client needs it; the DataTypeDefinition attribute; NodeSet files.
- **Rust:** `include_bytes!` and `include!`; enums with struct variants; `#[repr(u8)]` and explicit discriminants; a sorted `const` table and `binary_search_by_key`; when `expect` is the right error handling.
- **Performance:** generate at build time what never changes; a compact binary format against XML; start-up time and memory measured; the size of a node.

## Before you start: copy the generated files

The table is generated from the official XML by a maintainer's script (fastua's `tools/gen_ns0.py`, run once per release of the specification); you do not need to run it. Copy its two outputs into your crate (adjust the path to the fastua repository):

```sh
mkdir -p data
cp ../fastua/crates/fastua/data/ns0.bin data/
cp ../fastua/crates/fastua/src/ns0_ref_types.rs src/
```

`ns0.bin` is the table; `ns0_ref_types.rs` is Rust source: the constant `REF_TYPE_PARENT`, one `(reference type, parent)` pair per standard reference type, sorted. Read the header comment of [`gen_ns0.py`](../../../crates/fastua/tools/gen_ns0.py): it documents the binary format you are about to decode.

## 1. OPC UA: what namespace 0 holds

### 1.1 Node classes

Every node has a **NodeClass** ([Part 3 §5](https://reference.opcfoundation.org/Core/Part3/v105/docs/5)), sent as a power of two so that a client can filter several at once with a mask (Browse's NodeClassMask): Object 1, Variable 2, Method 4, ObjectType 8, VariableType 16, ReferenceType 32, DataType 64, View 128. All nodes share NodeId, BrowseName, DisplayName and Description; each class adds its own attributes:

| Class | Its own attributes (those fastua serves) |
|---|---|
| Object | EventNotifier (bit 0: subscribe to its events) |
| Variable | Value, DataType, ValueRank, AccessLevel (and the user's), MinimumSamplingInterval, Historizing |
| Method | Executable (and the user's) |
| ObjectType, VariableType, DataType | IsAbstract; a VariableType also has DataType and ValueRank; a DataType its DataTypeDefinition |
| ReferenceType | IsAbstract, Symmetric, InverseName |

### 1.2 Reference types and subtypes

References are typed by ReferenceType nodes ([Part 3 §7](https://reference.opcfoundation.org/Core/Part3/v105/docs/7)), arranged in a hierarchy: `References` > `HierarchicalReferences` > `HasChild` > `Aggregates` > `HasComponent`; `NonHierarchicalReferences` > `HasTypeDefinition`... A client browsing with "HierarchicalReferences, include subtypes" must get Organizes, HasComponent, HasProperty and every other descendant: the server needs the parent of each reference type. Abstract types (References, HierarchicalReferences, HasChild, Aggregates) never appear on a real reference; they exist to be filtered on. A symmetric reference type (References, NonHierarchicalReferences) has no inverse name.

### 1.3 What a client uses namespace 0 for

- **Types.** A client that finds a variable with a HasTypeDefinition to AnalogItemType walks the HasSubtype references up to learn what it is, and shows its EURange property.
- **Data types.** A structure the client does not know comes with its DataTypeDefinition attribute ([Part 3 §5.8.3](https://reference.opcfoundation.org/Core/Part3/v105/docs/5.8.3)): a StructureDefinition (fields, their types) or an EnumDefinition (names and values). With it, a generic client decodes any structure.
- **The Server object** ([Part 5 §8.3.2](https://reference.opcfoundation.org/Core/Part5/v105/docs/8.3.2)): ServerStatus, NamespaceArray, ServerCapabilities (the limits a client must respect), ServerDiagnostics. Several are mandatory for every server profile.

### 1.4 NodeSet files

Information models are published as UANodeSet XML ([Part 6 Annex F](https://reference.opcfoundation.org/Core/Part6/v105/docs/F)): one element per node (`<UAObject>`, `<UAVariable>`...) with its attributes, its references and, for variables, a value in an XML encoding. `Opc.Ua.NodeSet2.xml` is namespace 0; companion specifications (PackML, Machinery...) ship their own. A server can parse them at start-up (slow, and an XML parser in the server) or compile them in: fastua compiles namespace 0.

## 2. The Rust you need

### 2.1 Embedding files

`include_bytes!("../data/ns0.bin")` reads the file **at compile time** and gives a `&'static [u8; N]`: the bytes are part of the executable, no file needs to be deployed, nothing can be missing at run time. The path is relative to the source file that contains the macro. `include!("ns0_ref_types.rs")` pastes a file's text in place, as if you had written it there: the generated table becomes part of the module. Cargo rebuilds when an included file changes.

The alternative is a `build.rs` that generates the files during `cargo build`. fastua does not: its generator is a Python script that needs the XML (a 4 MB download), and a release of the specification is rare. The generated files are committed instead, and a maintainer regenerates them.

### 2.2 Enums with struct variants

```rust
pub enum NodeKind {
    Object { event_notifier: u8 },
    Variable { data_type: NodeId, value_rank: i32, access: u8, value: ValueSource },
    ObjectType { is_abstract: bool },
    // ...
}
```

Each node class carries exactly its attributes: a Variable cannot be asked for its `is_abstract`, an Object has no `data_type`. Match with field patterns: `NodeKind::Variable { data_type, .. } => ...`. Compare with part 1, where a node had an `Option<Variable>`: impossible states (an object with a data type) are now unrepresentable.

### 2.3 Explicit discriminants

```rust
#[repr(u8)]
pub enum NodeClass { Object = 1, Variable = 2, Method = 4, /* ... */ View = 128 }
```

`#[repr(u8)]` makes the enum one byte with exactly these values, so `class as u8` is the value the protocol sends (a Browse result encodes it as an Int32: `class as u8 as i32`).

### 2.4 Sorted constant tables

`REF_TYPE_PARENT: &[(u32, u32)]` is sorted by its first element: `binary_search_by_key(&t, |&(c, _)| c)` finds a reference type among 80 in 7 comparisons, without a hash map to build. A `const` slice lives in the executable's read-only data: no allocation, no initialisation at start-up.

### 2.5 `expect` on data you built

`nodes()` decodes bytes that were checked when the server was compiled. If they fail to decode, the build is broken, not the input: `.expect("data/ns0.bin is generated by tools/gen_ns0.py")` panics at start-up with a message that says where to look. Keep `Result` and `?` inside the decoder (the format can still be read wrongly while you write the code), and turn the result into a panic only at the top.

## 3. Performance: what costs here

`bench/step16.rs` on a 4-core x86-64 VM:

| | fastua |
|---|---|
| decode the 5 477 nodes and 26 258 references | 1.2 ms |
| memory of the decoded nodes | 2.2 MiB, in 22 000 allocations |
| size of the table in the executable | 1.2 MB |
| `size_of::<Node>()` | 200 bytes |

**Compile what never changes.** Parsing the 4 MB XML with a DOM parser takes tens of milliseconds and pulls an XML library into the server; the binary table is decoded by the codec you already have, at the speed of memory, once.

**Start-up, not the request path.** 1.2 ms once per start (and once per configuration reload, step 17) is invisible. What matters on the request path is how the nodes are found (step 17: a lookup table instead of hashing) and how big they are: 200 bytes × 5 500 nodes is 1.1 MB of nodes, plus their names and references. Browse walks references, which are 12 bytes each (`type_id: u32`, `forward: bool`, `target: u32`): a node index instead of a `NodeId` (24 bytes, and a hash lookup per hop).

**Allocations.** 22 000 allocations are names (`Box<str>`), display names, reference vectors and values. Allocated once, freed only when a reload replaces the address space.

## 4. The public items

In `src/address_space.rs` (the rest of the module comes with step 17):

```rust
#[repr(u8)]
pub enum NodeClass { Object = 1, Variable = 2, Method = 4, ObjectType = 8, VariableType = 16,
                     ReferenceType = 32, DataType = 64, View = 128 }   // Clone, Copy, PartialEq, Eq, Debug

pub struct Ref { pub type_id: u32, pub forward: bool, pub target: u32 }  // Clone, Copy, Debug, PartialEq, Eq
pub enum ValueSource {
    Static(Variant),
    Cell(Arc<ValueCell>),
    CurrentTime,        // computed when read (step 17)
    ServerStatus,       // computed when read (step 17)
    Diagnostics(u8),    // step 19
}
pub const ACCESS_READ: u8 = 0x01;
pub const ACCESS_WRITE: u8 = 0x02;
pub enum NodeKind {
    Object { event_notifier: u8 },
    Variable { data_type: NodeId, value_rank: i32, access: u8, value: ValueSource },
    ObjectType { is_abstract: bool },
    VariableType { is_abstract: bool, data_type: NodeId, value_rank: i32 },
    ReferenceType { is_abstract: bool, symmetric: bool, inverse_name: Option<LocalizedText> },
    DataType { is_abstract: bool, definition: Option<Box<Variant>> },
    Method { executable: bool },
}
pub struct Node {
    pub id: NodeId, pub browse_name: QualifiedName, pub display_name: LocalizedText,
    pub description: Option<LocalizedText>, pub refs: Vec<Ref>, pub kind: NodeKind,
}
impl Node {
    pub fn class(&self) -> NodeClass;
    pub fn type_definition(&self) -> Option<u32>;   // target of the forward HasTypeDefinition
}
```

In `src/ns0.rs`:

```rust
include!("ns0_ref_types.rs");                       // pub const REF_TYPE_PARENT: &[(u32, u32)]
pub struct Ns0Node {
    pub id: u32, pub browse_name: QualifiedName, pub display_name: LocalizedText,
    pub description: Option<LocalizedText>, pub kind: NodeKind,
    pub refs: Vec<(u32, bool, u32)>,                // (reference type, forward, target id)
}
pub fn nodes() -> Vec<Ns0Node>;
pub fn ref_type_parent(t: u32) -> Option<u32>;
```

Add the ids the tests use to `types::ids` if you do not have them yet: SERVER_TYPE (2004), BASE_DATA_TYPE (24), AGGREGATES (44), HAS_CHILD (34), NON_HIERARCHICAL_REFERENCES (32).

## 5. Tasks

### Task 16.1 — The node model ★★☆

**Why it matters:** every service of part 2 and beyond matches on these types.

**How to proceed:** write the items of §4 in `address_space.rs`. `Node::class` is a `match` on `kind` (`NodeKind::Object { .. } => NodeClass::Object`...); `type_definition` finds the first forward reference of type HasTypeDefinition and returns its target. `View` exists in `NodeClass` (clients may filter on it) but no `NodeKind` has it: fastua has no views.

**Pitfalls:** `Ref::target` is a `u32` **index** into the address space's node list (step 17), not a NodeId. In this step nothing creates `Ref`s from the nodeset yet: `Ns0Node::refs` holds namespace 0 ids, which step 17 turns into indexes.

### Task 16.2 — Decode one node ★★☆

**How to proceed:** follow the format in the header of `gen_ns0.py`:

1. `id` (UInt32), the class (Byte), BrowseName (a QualifiedName), DisplayName (a LocalizedText), then a Byte that says whether a Description (LocalizedText) follows.
2. The class attributes, per class: Object 1: the event notifier byte; Variable 2: data type (UInt32, a namespace 0 id), value rank (Int32), access level (Byte, read and dropped), a Byte then a Variant if it has a value; Method 4: nothing; ObjectType 8: is_abstract; VariableType 16: is_abstract, data type, value rank; ReferenceType 32: is_abstract, symmetric, an optional inverse name; DataType 64: is_abstract, an optional Variant (the definition). Anything else is a `DecodeError`.
3. The references: a UInt32 count, then for each a UInt32 type, a Byte forward, a UInt32 target.

Build `NodeKind` as you go: `ValueSource::Static(value)` (or `Variant::Empty`) for variables, with `access: ACCESS_READ` whatever the file says (no standard variable is writable in fastua), `executable: false` for methods (fastua enables the ones it implements in step 17), `data_type: NodeId::ns0(id)`.

**Pitfalls:** an optional field is a presence byte **then** the field, not a null encoding of the field; a boolean is one byte, any non-zero value is true (`r.u8()? != 0`).

### Task 16.3 — The whole table ★☆☆

**How to proceed:** `static NODESET: &[u8] = include_bytes!("../data/ns0.bin");`. `nodes()`: a `Reader` on it, the 4 magic bytes `FUA0` (refuse anything else), the node count, then a `Vec::with_capacity(count)` filled with task 16.2's decoder. Write the decoding as a closure or function returning `DResult<Vec<Ns0Node>>`, and `expect` on it.

**Pitfalls:** the path in `include_bytes!` is relative to `src/ns0.rs`: `../data/ns0.bin`. A wrong path is a compile error, which is what you want.

### Task 16.4 — The reference type hierarchy ★☆☆

**How to proceed:** `include!("ns0_ref_types.rs");` at the top of `ns0.rs`, then `ref_type_parent(t)`: `REF_TYPE_PARENT.binary_search_by_key(&t, |&(c, _)| c).ok().map(|i| REF_TYPE_PARENT[i].1)`.

**Pitfalls:** References (31) is the root: it has no parent and no entry in the table.

### Validate

```sh
cargo course scratch check 16
```

The network tests of part 1 still pass: nothing in your server uses the new code yet. Step 17 builds the address space from it.

### Measure

`cargo course scratch bench 16`: the decoding time and the memory should match fastua's (same table, same model). Then look at the size of your release executable before and after this step (`ls -l target/release/`): about 1.2 MB more, the table.

### When you are done

`Ns0Node::refs` lists every reference twice, once on each of its nodes (the test `references_appear_on_both_ends` checks it). Why does the nodeset store both directions, and which one will step 17 keep when it links the nodes? (Answer in the solution.)

## 6. Next

[Step 17](17-indexed-address-space.md) builds fastua's address space: the nodes fastua serves live values for, merged with this table, linked by index, with a direct lookup table for numeric NodeIds.
