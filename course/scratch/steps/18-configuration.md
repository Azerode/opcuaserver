# Step 18 — The configuration directory and the snapshot store

Until now your server described one hard-coded demo machine. A real server describes the machines of a plant, and the list changes: a line is added, a sensor renamed. This step reads that description from a directory of JSON files, one per namespace, checks it, builds its variables into the address space of step 17, and puts the result in a **store**: the current snapshot, which any thread gets in a fraction of a nanosecond, and which a rebuild replaces in one atomic swap without losing a single value.

| | |
|---|---|
| **Specification** | [Part 3 §8.2.2](https://reference.opcfoundation.org/Core/Part3/v105/docs/8.2.2) (namespace index), [Part 3 §5.6.2](https://reference.opcfoundation.org/Core/Part3/v105/docs/5.6.2) (Variable NodeClass: DataType, ValueRank, AccessLevel), [Part 8 §5.3.2](https://reference.opcfoundation.org/Core/Part8/v105/docs/5.3.2) (DataItemType, AnalogItemType and its EURange), [Part 5 §6](https://reference.opcfoundation.org/Core/Part5/v105/docs/6) (FolderType, BaseDataVariableType) |
| **You write** | `src/config.rs` (complete but for alarms and history), the configured part of `build` in `src/address_space.rs`, `src/reload.rs` with a `Store` (without the file watcher: step 36), `Cargo.toml` (`serde`, `serde_json`, `arc-swap`) |
| **Tests** | [`tests/step18.rs`](../tests/step18.rs) · `cargo course scratch check 18` |
| **Benchmark** | [`bench/step18.rs`](../bench/step18.rs) · `cargo course scratch bench 18`; network: `cargo course scratch bench net` |
| **Solution** | [solutions/18-configuration.md](../solutions/18-configuration.md) · reference code: fastua's [`config.rs`](../../../crates/fastua/src/config.rs), [`reload.rs`](../../../crates/fastua/src/reload.rs), [`address_space.rs`](../../../crates/fastua/src/address_space.rs) (`build`, `add_namespace`, `ItemBuilder`) |
| **Prerequisite** | step 17 |
| **Main course** | [module 3](../../modules/03-address-space.md), [module 4](../../modules/04-values-and-reload.md) |

## What you build

A configuration directory: every `*.json` file in it, searched recursively, describes one namespace, its folders ("groups") and its variables. Your server loads it at start-up into a `Store`, builds the address space from it, and serves those variables instead of its demo nodes. `Store::reload()` rebuilds the whole snapshot from the directory and swaps it in; variables that still exist keep their cell, so their values survive. A file that does not parse leaves the current snapshot in place.

## Learning goals

- **OPC UA:** why a server must keep a namespace's index while it runs, even across reloads; Folders, HasComponent and HasTypeDefinition for the nodes you create; AccessLevel; when a variable is an AnalogItem and why clients care about its EURange.
- **Rust:** `serde` derive (`rename`, `alias`, `default`, `untagged` enums); validating input into typed structs ("parse, don't validate"); `?` with `map_err` to add context; collecting an iterator of `Result`s; `Path` and `PathBuf`; `ArcSwap` against `RwLock<Arc<T>>`; a per-thread cache keyed on a generation number with `Acquire`/`Release`.
- **Performance:** building off the request path; what reading a shared pointer costs (13 ns with arc-swap, 0.3 ns with a generation check, 25 ns to over 1 µs with a read lock); reusing cells instead of reallocating them; sizing vectors once.

## Before you start

1. **Copy the course's configuration** into your crate: the directory [`course/scratch/fast/config`](../fast/config/demo.json) becomes `config/` at the root of your crate (the tests find it there through `COURSE_CRATE_DIR`, which the tool sets to your crate's directory). It holds one file, `demo.json`: your part 1 demo variables (Setpoint, Count, Message, SerialNumber) and three more. Its namespace is `urn:miniua:demo`, as in part 1, but it now gets **index 2** (§1.1): `ns=2;s=Demo.Setpoint`. `cargo course scratch bench net` finds the new Setpoint by itself.
2. **The network tests of part 1 retire.** They read and write the demo nodes of namespace 1 with their initial values (Setpoint 20.0, Message "hello"), which a configuration file does not have. `cargo course scratch check 18` no longer runs them: it runs the tests of steps 13 to 18. Network tests come back at step 19, written for the server you will have then. Until then, check your server by hand (§5, task 18.6) and with `cargo course scratch bench net`.
3. Add to `Cargo.toml`: `serde = { version = "1", features = ["derive"] }`, `serde_json = "1"`, `arc-swap = "1"`.

## 1. OPC UA: what the configuration describes

### 1.1 Namespaces from files

Each file declares a namespace URI. The server gives it an index in its NamespaceArray ([Part 3 §8.2.2](https://reference.opcfoundation.org/Core/Part3/v105/docs/8.2.2)): 0 is the standard namespace, 1 the server's own application URI, so configured namespaces start at **2**. The NodeIds in the file are written with an `ns=` part (`ns=5;i=1000`) because the files come from other tools; the server ignores it and uses the index it assigned. That index must not move while the server runs: a client that browsed `ns=3;i=7` keeps sending it. Step 17's `NamespaceRegistry` gives that guarantee if you keep the same registry across rebuilds.

### 1.2 The nodes of a file

```
Objects (i=85)
└── Press               Object, FolderType          (one per file, its "Name")
    ├── DATA            Object, FolderType          (one per group)
    │   ├── Speed       Variable, AnalogItemType    (HasComponent)
    │   │   └── EURange Variable, PropertyType      (HasProperty), Range {0, 120}
    │   └── Count       Variable, BaseDataVariableType
    └── STATE ...
```

- Folders are organised (**Organizes**) by their parent and have the type definition **FolderType** ([Part 5 §6](https://reference.opcfoundation.org/Core/Part5/v105/docs/6)). Their NodeIds are the server's choice; fastua uses strings that cannot collide with configured ones: `__folder/Press`, `__folder/Press/DATA`.
- A variable is a **HasComponent** of its group. Its DataType is the NodeId of its built-in type (`i=11` for Double), its ValueRank −1 (a scalar), its AccessLevel `CurrentRead`, plus `CurrentWrite` unless the file says `"Writable": false` ([Part 3 §5.6.2](https://reference.opcfoundation.org/Core/Part3/v105/docs/5.6.2)).
- With an EURange, the variable is an **AnalogItemType** ([Part 8 §5.3.2](https://reference.opcfoundation.org/Core/Part8/v105/docs/5.3.2)) and has an `EURange` property (browse name in namespace 0: it is a standard property) holding a Range. Clients scale gauges with it, and percent deadbands (part 4) need it. Without one, it is a **BaseDataVariableType**.

### 1.3 The file format

```json
{
  "Name": "Press",
  "Namespace": "urn:press",
  "Subscriptions": [
    { "Name": "DATA", "Items": [
      { "Name": "Speed", "NodeId": "ns=7;i=1", "Type": "System.Double", "EURange": { "Low": 0, "High": 120 } },
      { "Name": "Locked", "NodeId": "s=Locked", "Type": "Boolean", "Writable": false } ] } ]
}
```

| Key | Required | Meaning |
|---|---|---|
| `Namespace` | yes | the namespace URI (trimmed; not empty) |
| `Name` | no | the folder's name; the URI if absent |
| `Subscriptions` (or `Groups`) | no | the groups; none if absent |
| `Items[].Name`, `NodeId`, `Type` | yes | browse name, NodeId in text form (step 13), type name |
| `Writable` | no | default `true` |
| `EURange` | no | `{"Low": a, "High": b}` or `[a, b]`; finite, `a <= b`, numeric types only |

Type names follow .NET's and OPC UA's, with or without `System.`, any case: `Boolean`/`bool`, `SByte`/`int8`, `Byte`/`uint8`, `Int16`/`short`, `UInt16`/`ushort`, `Int32`/`int`, `UInt32`/`uint`, `Int64`/`long`, `UInt64`/`ulong`, `Float`/`Single`, `Double`, `String`, `DateTime`, `Guid`, `ByteString`/`byte[]`. Unknown keys are ignored: fastua's files also carry `Url`, and keys for history (step 31) and alarms (step 33) that your step-18 parser skips.

### 1.4 All or nothing

A configuration is read when the server starts and again when it changes (step 36 watches the directory). Half-written files are common: an editor saves in two steps, `cp` copies a large file in chunks. If one file fails to parse, the whole load fails and the server keeps the snapshot it has. Otherwise a typo in one file would make every node of that machine disappear for its clients, who would get Bad_NodeIdUnknown on their subscriptions.

## 2. The Rust you need

### 2.1 serde

`#[derive(Deserialize)]` writes the parser of a struct for you. The attributes this file format needs:

```rust
#[derive(Deserialize)]
struct RawFile {
    #[serde(rename = "Namespace")]
    namespace: String,                       // required: missing is an error
    #[serde(rename = "Name")]
    name: Option<String>,                    // Option: may be absent
    #[serde(rename = "Subscriptions", alias = "Groups", default)]
    groups: Vec<RawGroup>,                   // default: empty if absent
}

#[derive(Deserialize)]
#[serde(untagged)]                           // try each variant in turn
enum RawRange {
    Object { #[serde(rename = "Low", alias = "low")] low: f64, #[serde(rename = "High", alias = "high")] high: f64 },
    Pair(f64, f64),                          // [low, high]
}
```

`#[serde(default = "default_true")]` takes a function for a default other than `Default::default()`. Unknown keys are ignored unless you add `deny_unknown_fields`.

### 2.2 Raw structs, then checked ones

Parse into private `Raw*` structs that mirror the file, then **convert** them into the public `NamespaceConfig`, `GroupConfig`, `ItemConfig`, which only hold checked values: a `NodeId`, not its text; a built-in type id, not a type name; an `Option<(f64, f64)>` range that is known to be finite and ordered. The rest of the server never sees an invalid configuration, because none can be built.

### 2.3 Errors with context

An error must say which file and which item: "plant/press.json: item 'Speed': invalid EURange [5, 1]". Each level adds its part with `map_err`:

```rust
let raw: RawFile = serde_json::from_str(text).map_err(|e| format!("{}: {e}", path.display()))?;
...
.map(|it| { let name = it.name.clone(); parse_item(it).map_err(|e| format!("{}: item '{name}': {e}", path.display())) })
.collect::<Result<Vec<_>, _>>()?;      // the first Err stops the collection
```

### 2.4 Sharing a snapshot that changes

The address space is immutable (step 17); "changing" it means building a new one and replacing the pointer that every thread reads. Three ways to hold that pointer:

| | Read | Replace | Readers on several cores |
|---|---|---|---|
| `RwLock<Arc<AddressSpace>>` | lock, clone the `Arc`, unlock | write lock | every read writes the lock's counter: the cache line bounces between cores |
| `ArcSwap<AddressSpace>` ([arc-swap](https://docs.rs/arc-swap)) | `load()`: a few atomics, no lock | `store()` | readers do not write a shared counter in the common case |
| arc-swap + a per-connection cache | one `Acquire` load of a generation number | `store()`, then `Release` store of the new generation | nothing shared is written |

fastua uses the third: each connection keeps an `Option<Arc<AddressSpace>>` and checks it against the store's generation number (`Store::cached`). The ordering matters: `reload` stores the new snapshot **before** publishing its generation with `Release`; a reader that sees the new number with `Acquire` is then guaranteed to load the new snapshot, not the old one with the new number.

## 3. Performance: what costs here

`bench/step18.rs` on a 4-core x86-64 VM, with a file of 10 000 Double variables:

| | fastua |
|---|---|
| parse the file (serde_json, then checks) | 2.7 ms |
| `build()` with namespace 0, first time | ~10 ms |
| `build()` again, keeping the 10 000 cells | ~10 ms |
| `Store::load()` (arc-swap) | 13 ns |
| `Store::cached()` | 0.3 ns |
| for comparison: `RwLock<Arc<_>>` read + clone, alone / with 3 other threads reading | 25 ns / ~1 200 ns |

**Building is not on the request path.** 10 ms for 15 000 nodes is fine at start-up and at a reload: requests keep using the old snapshot meanwhile. What must be cheap is getting the snapshot on every request: that is why the cache exists. A read lock looks cheap alone (25 ns) but each reader **writes** the lock's reader count; with four cores reading, that cache line travels from core to core and each read waits for it, more than a microsecond. The generation check only reads a line that changes on a reload.

**Keep the cells.** A rebuild reuses the `Arc<ValueCell>` of every variable that still exists with the same type (`previous`): no value is lost, no allocation for those cells, and a client subscribed to a variable keeps seeing its value. New cells take their change stamp in blocks of 64 (step 15), as at start-up.

**Size once.** `node_capacity(configs)` counts the nodes before building (namespace 0's ~6 100, then per file one folder, per group one folder, per item one node and one for its EURange): the node `Vec` and the index map are allocated once, never regrown.

## 4. The public items

```rust
// src/config.rs
#[derive(Debug, Clone, PartialEq)]
pub struct NamespaceConfig { pub source: PathBuf, pub uri: String, pub name: String, pub groups: Vec<GroupConfig> }
#[derive(Debug, Clone, PartialEq)]
pub struct GroupConfig { pub name: String, pub items: Vec<ItemConfig> }
#[derive(Debug, Clone, PartialEq)]
pub struct ItemConfig {
    pub name: String,
    pub node_id: NodeId,               // namespace index 0: the server sets the real one
    pub data_type: u8,                 // built-in type id
    pub writable: bool,
    pub eu_range: Option<(f64, f64)>,
    // fastua also has: history (step 31), alarm (step 33)
}
pub fn parse_type(name: &str) -> Option<u8>;
pub fn parse_file(path: &Path, text: &str) -> Result<NamespaceConfig, String>;
pub fn list_files(dir: &Path) -> std::io::Result<Vec<PathBuf>>;   // sorted
pub fn load_dir(dir: &Path) -> Result<Vec<NamespaceConfig>, String>;

// src/reload.rs
pub struct Store { .. }
impl Store {
    pub fn open(dir: &Path, info: ServerInfo) -> Result<Arc<Store>, String>;   // generation 1
    pub fn load(&self) -> arc_swap::Guard<Arc<AddressSpace>>;
    pub fn cached<'c>(&self, cache: &'c mut Option<Arc<AddressSpace>>) -> &'c AddressSpace;
    pub fn load_full(&self) -> Arc<AddressSpace>;
    pub fn info(&self) -> &Arc<ServerInfo>;
    pub fn reload(&self) -> Result<u64, String>;                               // the new generation
    // fastua also has: watch (step 36), raise (step 30)
}
```

`build` keeps its step 17 signature; it now uses `configs`.

## 5. Tasks

### Task 18.1 — Types and raw structs ★☆☆

**How to proceed:** `parse_type`: trim, strip a `System.` prefix, lowercase, then a `match` on the names of §1.3, returning the `builtin` constants of step 13. Then the private `RawFile`, `RawGroup`, `RawItem` (`Name`, `NodeId`, `Type`, `Writable` with `default = "default_true"`, `EURange` with `default`) and the `untagged` `RawRange` (§2.1).

**Pitfalls:** `"Writable"` absent must mean writable: `bool`'s `Default` is `false`.

### Task 18.2 — Checked configuration ★★☆

**Why it matters:** this is the only place where the file's text becomes values the server trusts.

**How to proceed:** `parse_file(path, text)`: deserialize, refuse an empty (after trimming) Namespace, convert each group's items with `parse_item` (errors: `"{path}: item '{name}': {e}"`), the name defaults to the URI. `parse_item`: `NodeId::parse(&text)?.with_namespace(0)`, the type through `parse_type` (`unsupported type '{t}'`), the EURange through `parse_eu_range`: both bounds finite, `low <= high`, and the type numeric (`value::bits_as_f64(data_type, 0).is_some()`, step 15, which is `None` for Boolean, String, DateTime, Guid, ByteString).

**Pitfalls:** `low.is_finite() && high.is_finite() && low <= high` written as `!(low > high)` lets NaN through; an EURange on a Boolean.

### Task 18.3 — The directory ★☆☆

**How to proceed:** `list_files(dir)`: walk the directory with an explicit stack of directories (`read_dir`, `file_type()?.is_dir()`), keep the files whose extension is `json` in any case, **sort** the result. `load_dir(dir)`: read and parse each file; a URI already seen is an error naming both files (`namespace '{uri}' defined twice ({a} and {b})`); any error stops the whole load.

**Pitfalls:** not sorting: `read_dir` returns files in whatever order the file system keeps them, so the namespace indexes assigned at first start would differ from machine to machine.

### Task 18.4 — The configured nodes in `build` ★★★

**How to proceed:**

1. `build` already registers the URIs first (step 17): keep the index assigned to each config.
2. `node_capacity(configs)`: §3.
3. `add_namespace(b, items, config, ns)`: a folder (`__folder/{name}`, browse name in `ns`) organised by Objects, type FolderType; for each group a folder `__folder/{name}/{group}` organised by it; for each item, `items.add(...)`. Errors from `Builder::add` (a duplicate NodeId) get the file and the item name.
4. `ItemBuilder { previous, types, created, fresh, stamp }`: `types` holds the indexes of Objects, FolderType, BaseDataVariableType, AnalogItemType and PropertyType, looked up once. `cell(id, data_type)`: the previous snapshot's cell of `id` if its `kind()` is `data_type`, else a new one (`new_cell`: `ValueCell::with_stamp`, a new stamp every 64 cells). `add`: the variable node (§1.2) linked by HasComponent from its group, then either HasTypeDefinition BaseDataVariableType, or AnalogItemType plus an `EURange` property node (`__prop/{node_id}/EURange`, browse name in namespace 0, `ValueSource::Static(range_value(low, high))`, linked by HasProperty, type PropertyType).
5. A private `AddressSpace::cell(id) -> Option<&Arc<ValueCell>>` for the lookup in `previous`.
6. Delete your demo nodes from `build`.

**Pitfalls:** building the variable's NodeId from the file without `with_namespace(ns)`; looking up namespace 0 type nodes per item (do it once); reusing a cell whose type changed (an Int16 cell cannot hold a Double).

### Task 18.5 — The store ★★☆

**How to proceed:** `Store { space: ArcSwap<AddressSpace>, registry: Mutex<NamespaceRegistry>, info: Arc<ServerInfo>, generation: AtomicU64, dir: PathBuf }`. `open`: registry with the info's application URI, `load_dir`, `build(..., None, info, 1)`. `load`: `self.space.load()`. `load_full`: `self.space.load_full()`. `cached`: if the cache is empty or its snapshot's generation differs from `generation.load(Acquire)`, refill it with `load_full()`; return a reference into it. `reload`: `load_dir`, lock the registry, `build` with the current snapshot as `previous` and generation + 1, `space.store(...)`, **then** `generation.store(new, Release)`.

**Pitfalls:** publishing the generation before the snapshot (§2.4); building a new `NamespaceRegistry` in `reload` (indexes would move); holding `load()`'s guard across a long operation (arc-swap keeps a few slots per thread: prefer `load_full()` for anything that lasts).

### Task 18.6 — Your server reads the directory ★★☆

**How to proceed:** give your server's configuration a `config_dir: PathBuf` (default `config`) and your `main` a `--config DIR` option. At start-up, `Store::open(&config.config_dir, info)`; on error, print it and exit. Each connection keeps an `Option<Arc<AddressSpace>>` cache and calls `store.cached(&mut cache)` once per request, where it used the shared `Arc<AddressSpace>`.

**Pitfalls:** loading the snapshot once per connection and never again: a reload would not be seen until the client reconnects.

### Validate

```sh
cargo course scratch check 18
```

Then by hand: `cargo run --release`, and with UaExpert (or `cargo course scratch bench net`), browse Objects: a `Demo` folder with `Process` and `Line`; Setpoint is an AnalogItem with an EURange of 0 to 100; writing SerialNumber fails with Bad_NotWritable.

### Measure

`cargo course scratch bench 18`; then `cargo course scratch bench net` with your server in release mode. The Read and Browse lines should not move: the snapshot cache costs well under a nanosecond per request. The Write line now writes `ns=2;s=Demo.Setpoint`.

### When you are done

Two threads call `Store::reload()` at the same moment. What protects the result, and why is the generation number still increasing by exactly one per reload? (Answer in the solution.)

## 6. Next

Step 19 gives your server fastua's own shape: `Server::new(store, config, pki, users)`, a session table with timeouts, endpoints encoded once, and the diagnostics nodes that count sessions. The network tests come back with it.
