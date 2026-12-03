# Solutions — Module 3, configuration and address space

[Statements](../modules/03-address-space.md) · `cargo course solution <id>` prints the reference code.

## Solution 3.1

**Type names** · [`parse_type`](../../crates/fastua/src/config.rs#L164)

**Approach, step by step:**

1. Trim and lower-case the name once.
2. Remove an optional `system.` prefix.
3. `match` on the result, listing each type name and its aliases in one arm with `|`, returning `Some(builtin::…)`; `_ => None`.

```rust
pub fn parse_type(name: &str) -> Option<u8> {
    use builtin::*;
    let n = name.trim();
    let n = n.strip_prefix("System.").unwrap_or(n);
    Some(match n.to_ascii_lowercase().as_str() {
        "boolean" | "bool" => BOOLEAN,
        "sbyte" | "int8" => SBYTE,
        "byte" | "uint8" => BYTE,
        "int16" | "short" => INT16,
        "uint16" | "ushort" => UINT16,
        "int32" | "int" => INT32,
        "uint32" | "uint" => UINT32,
        "int64" | "long" => INT64,
        "uint64" | "ulong" => UINT64,
        "float" | "single" => FLOAT,
        "double" => DOUBLE,
        "string" => STRING,
        "datetime" => DATETIME,
        "guid" => GUID,
        "bytestring" | "byte[]" => BYTESTRING,
        _ => return None,
    })
}
```

How it works:

- The `System.` prefix comes from the configuration files of the original C prototype of this repository, which used .NET type names (`System.Int16`). Keeping them accepted means old files still load.
- `strip_prefix` is case-sensitive, and runs before lowercasing: `system.int16` is therefore not accepted. That is deliberate; only the .NET spelling exists in the wild.
- The returned id is the built-in type id, which is also the numeric NodeId of the DataType in namespace 0 (Int16 is `i=4`). The address space builder uses it directly: `data_type: NodeId::ns0(it.data_type as u32)`.

**Common mistakes:**

- `byte[]` mapped to Byte: it is ByteString.

## Solution 3.2

**Validating a namespace file** · [`parse_file`](../../crates/fastua/src/config.rs#L190)

**Approach, step by step:**

1. Deserialize with `serde_json::from_str::<RawFile>`; map the error with the path.
2. Check the namespace URI; default the name to the URI.
3. For each group, map each item through `parse_item` and prefix its error with the path and the item name; stop at the first failure.
4. `parse_item`: parse the NodeId, the type, the EURange (`parse_eu_range`), the history and the alarm or dialog.
5. Build and return the `NamespaceConfig`.

How it works:

`parse_file` loops over the groups; `parse_item` converts one `RawItem` into an `ItemConfig`, with an early `return Err(..)` at each failed check. The item's errors name only the problem: the caller adds the path and the item name in one place.

```rust
let items = g
    .items
    .into_iter()
    .map(|it| {
        let name = it.name.clone();
        parse_item(it).map_err(|e| format!("{}: item '{name}': {e}", path.display()))
    })
    .collect::<Result<_, _>>()?;
```

- Collecting an iterator of `Result` into `Result<Vec<_>, _>` stops at the first `Err`.

```rust
let node_id = NodeId::parse(&it.node_id)?.with_namespace(0);
```

- `with_namespace(0)`: `ItemConfig::node_id` is documented as "namespace index 0; the real index is set by the server". The builder calls `with_namespace(ns)` with the assigned index.

```rust
let eu_range = match it.eu_range {
    None => None,
    Some(RawRange::Object { low, high } | RawRange::Pair(low, high)) => Some(parse_eu_range(low, high, data_type)?),
};
// parse_eu_range:
if !(low.is_finite() && high.is_finite() && low <= high) { return Err(/* invalid EURange */) }
if crate::value::bits_as_f64(data_type, 0).is_none() { return Err(/* EURange needs a numeric Type */) }
Ok((low, high))
```

- `RawRange` is an `#[serde(untagged)]` enum: serde tries `{"Low", "High"}` then `[low, high]`. The or-pattern binds both forms at once.
- `!(a && b && c)` rather than `!a || !b || …`: with NaN, `low <= high` is false, so NaN is refused without a separate test.
- `bits_as_f64(kind, 0)` is the function the subscription engine uses to turn a raw value into a number (module 4); reusing it here means "numeric for the EURange" and "numeric for the deadband" can never disagree.

```rust
let history = match (it.historizing, it.history_capacity) {
    (false, _) => None,
    (true, Some(0)) => return Err(/* HistoryCapacity must be > 0 */),
    (true, cap) => Some(cap.map_or(crate::history::DEFAULT_CAPACITY, |c| c as usize)),
};
let alarm = match (it.alarm, it.dialog) {
    (None, None) => None,
    (Some(_), Some(_)) => return Err(/* exclusive */),
    (Some(a), None) => Some(parse_alarm(a, data_type).map_err(|e| format!("Alarm: {e}"))?),
    (None, Some(d)) => Some(parse_dialog(d, data_type).map_err(|e| format!("Dialog: {e}"))?),
};
```

- Matching on tuples turns the combinations into a table that the compiler checks for exhaustiveness.
- A `HistoryCapacity` without `Historizing` is ignored, not an error: switching history off is then a one-word change.

Error messages carry the file path and the item name because they are shown to an operator in the log and in the configuration error event (module 4), with nothing else to locate the problem.

**Common mistakes:**

- Collecting all errors and reporting them together: nicer, but the tests expect the first error; the reference stops at the first one.

## Solution 3.3

**Loading a directory** · [`list_files`](../../crates/fastua/src/config.rs#L335), [`load_dir`](../../crates/fastua/src/config.rs#L356)

**Approach, step by step:**

1. `list_files`: walk the directory recursively (a stack or a recursive function), keep files whose extension equals `json` ignoring case, sort.
2. `load_dir`: read and parse each file; keep a map from URI to path; on a duplicate, return an error naming both paths.

```rust
pub fn list_files(dir: &Path) -> std::io::Result<Vec<PathBuf>> {
    let mut out = Vec::new();
    let mut stack = vec![dir.to_path_buf()];
    while let Some(d) = stack.pop() {
        for entry in std::fs::read_dir(&d)? {
            let entry = entry?;
            let path = entry.path();
            if entry.file_type()?.is_dir() {
                stack.push(path);
            } else if path.extension().is_some_and(|e| e.eq_ignore_ascii_case("json")) {
                out.push(path);
            }
        }
    }
    out.sort();
    Ok(out)
}
```

How it works:

- An explicit stack instead of recursion: no depth limit to worry about, and the order of traversal does not matter since the result is sorted.
- `entry.file_type()` does not follow symbolic links, so a link loop cannot make the walk endless.
- The sort makes namespace indexes deterministic on a first start: the first file in path order gets index 2, and so on. After that, the registry keeps them stable whatever the order (exercise 3.4).
- Temporary files written by editors and by the "write then rename" pattern (`.m.json.tmp`) do not end in `.json` and are ignored.

`load_dir` parses each file and refuses a duplicate URI with `out.iter().find(|n| n.uri == ns.uri)`: a linear search, fine for tens of files, and it gives both paths in the message. Any error returns immediately: the caller (the reload thread) keeps the previous snapshot.

**Common mistakes:**

- Comparing `ext == "json"` on an `OsStr` without converting: use `eq_ignore_ascii_case` on `to_str()`.

## Solution 3.4

**Stable namespace indexes** · [`NamespaceRegistry::index_of`](../../crates/fastua/src/address_space.rs#L285)

**Approach, step by step:**

1. Search the URI with `iter().position`; if found, return its index.
2. Otherwise refuse if the registry already holds 65 536 URIs, else push and return the new index.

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

How it works:

- The registry only grows. In the test, namespace `A` disappears in the second build: `B` keeps index 3 and the new `C` gets 4, not 2. `NamespaceArray` therefore keeps `A` at index 2 even when no node uses it, which is allowed and is what makes cached indexes safe.
- The `Arc<str>` entries are shared with every snapshot (`registry.uris().to_vec()` clones pointers, not strings).
- The registry is built with `NS0_URI` at 0 and the application URI at 1, as Part 5 requires for the NamespaceArray.

**Common mistakes:**

- A `HashMap` from URI to index: correct and faster for many namespaces, but the registry is small and the `Vec` order is the index itself.

## Solution 3.5

**Direct lookup tables** · [`AddressSpace::find`](../../crates/fastua/src/address_space.rs#L198), [`dense_tables`](../../crates/fastua/src/address_space.rs#L1384)

**Approach, step by step:**

1. First pass over `nodes`: per namespace, count numeric nodes and track the largest id.
2. Decide per namespace with the rule; allocate `max + 1` entries of `u32::MAX` for the chosen ones.
3. Second pass: write each numeric node's position into its namespace's table.
4. `find`: for a numeric id whose namespace has a table, read the entry (with `get`, since the id may be out of range) and map `u32::MAX` to `None`; otherwise use the hash index.

```rust
pub fn find(&self, id: &NodeId) -> Option<u32> {
    if let NodeId::Numeric(ns, v) = *id {
        if let Some(t) = self.dense.get(ns as usize).filter(|t| !t.is_empty()) {
            return t.get(v as usize).copied().filter(|&i| i != u32::MAX);
        }
    }
    self.index.get(id).copied()
}
```

`dense_tables` makes two passes over the nodes:

```rust
let mut stats = vec![(0usize, 0u32); namespaces];        // (count, max) per namespace
for n in nodes { if let NodeId::Numeric(ns, v) = n.id { /* count, max */ } }
let mut tables: Vec<Box<[u32]>> = stats.iter().enumerate().map(|(ns, &(count, max))| {
    let len = max as usize + 1;
    if count > 0 && (len <= 4 * count + 64 || ns == 0) && len < 1 << 24 {
        vec![u32::MAX; len].into_boxed_slice()
    } else { Box::default() }
}).collect();
for (i, n) in nodes.iter().enumerate() {
    if let NodeId::Numeric(ns, v) = n.id {
        if let Some(t) = tables.get_mut(ns as usize).filter(|t| !t.is_empty()) { t[v as usize] = i as u32; }
    }
}
```

How it works:

- The density rule bounds memory: with `len <= 4 × count + 64` and 4 bytes per entry, a table costs at most 16 bytes per numeric node (plus 256 bytes). A namespace with ids 5 and 1 000 000 would need 4 MB for 2 nodes: it keeps the hash table. That is the `S` namespace of the test.
- `u32::MAX` marks "no node": positions are below the node count, which never reaches 2³².
- A non-empty table is **authoritative** for numeric ids of its namespace: `find` returns its answer, hit or miss, without falling back to the hash table. A numeric id outside the table (`v` above `max`) is a miss too, which `t.get(v)` returns as `None`.
- `Box<[u32]>` rather than `Vec<u32>`: no capacity field, and the table never grows.
- The test compares `find` with the hash index for every id from 0 to 120 in five namespaces, plus large ids; both must always agree.

**Common mistakes:**

- Indexing the table with `table[id]`: an id beyond the table panics; use `table.get(id)`.

## Solution 3.6

**Reference type hierarchy** · [`ref_type_parent`](../../crates/fastua/src/ns0.rs#L97), [`ref_type_matches`](../../crates/fastua/src/address_space.rs#L247)

**Approach, step by step:**

1. `ref_type_parent`: binary search the child in the table by its first element and return the second.
2. `ref_type_matches`: true if `t == base` or `base == 0`; otherwise, with subtypes, walk up from `t` with `ref_type_parent` until reaching `base` (true) or the top (false).

```rust
pub fn ref_type_parent(t: u32) -> Option<u32> {
    REF_TYPE_PARENT.binary_search_by_key(&t, |&(c, _)| c).ok().map(|i| REF_TYPE_PARENT[i].1)
}

pub fn ref_type_matches(t: u32, base: u32, include_subtypes: bool) -> bool {
    if t == base || base == 0 { return true; }
    if !include_subtypes { return false; }
    let mut cur = t;
    while let Some(p) = ref_type_parent(cur) {
        if p == base { return true; }
        cur = p;
    }
    false
}
```

How it works:

- `REF_TYPE_PARENT` is generated by `gen_ns0.py`, sorted by child id; the test checks it is sorted (`windows(2)`), since a binary search on unsorted data silently gives wrong answers.
- The walk goes **up** from `t`: a reference type has one parent, so the cost is the depth of the tree (at most 5 or 6 levels: `HasComponent → Aggregates → HasChild → HierarchicalReferences → References`). Walking down from `base` would visit every subtype.
- `References` (31) has no parent: `ref_type_parent(31)` is `None`, which ends the loop.
- A `base` of 0 is the null NodeId: in a Browse, "no reference type filter" (Part 4 §5.9.2).

**Common mistakes:**

- A linear search in the table: correct but runs on every reference of every Browse.

## Solution 3.7

**Decoding the compiled nodeset** · [`node`](../../crates/fastua/src/ns0.rs#L33)

**Approach, step by step:**

1. Read the layout from the generator and list the fields in order: id, node class, BrowseName, DisplayName, optional Description, then fields that depend on the class, then the references.
2. Decode the common fields with the matching `Reader` methods.
3. `match` on the node class (1 Object, 2 Variable, 4 Method, 8 ObjectType, 16 VariableType, 32 ReferenceType, 64 DataType) and read that class's fields; any other class is a decoding error.
4. Apply the two overrides: `ACCESS_READ` for variables (the access byte is read and dropped), non-executable for methods.
5. Read the reference count, then each reference as (type, forward flag, target).

```rust
fn node(r: &mut Reader) -> DResult<Ns0Node> {
    let id = r.u32()?;
    let class = r.u8()?;
    let browse_name = r.qualified_name()?;
    let display_name = r.localized_text()?;
    let description = opt_text(r)?;
    let kind = match class {
        1 => NodeKind::Object { event_notifier: r.u8()? },
        2 => {
            let data_type = NodeId::ns0(r.u32()?);
            let value_rank = r.i32()?;
            let _access = r.u8()?;
            let value = if r.u8()? != 0 { r.variant()? } else { Variant::Empty };
            NodeKind::Variable { data_type, value_rank, access: ACCESS_READ, value: ValueSource::Static(value) }
        }
        4 => NodeKind::Method { executable: false },
        8 => NodeKind::ObjectType { is_abstract: r.u8()? != 0 },
        16 => { /* is_abstract, data type, value rank */ }
        32 => { /* is_abstract, symmetric, optional inverse name */ }
        64 => { /* is_abstract, optional DataTypeDefinition Variant */ }
        _ => return Err(DecodeError),
    };
    let n = r.u32()? as usize;
    let mut refs = Vec::with_capacity(n);
    for _ in 0..n { refs.push((r.u32()?, r.u8()? != 0, r.u32()?)); }
    Ok(Ns0Node { id, browse_name, display_name, description, kind, refs })
}
```

How it works:

- The file reuses the UA Binary encoders of module 1 for strings, LocalizedText and Variant (`gen_ns0.py` writes them in that encoding): no second format to maintain.
- The access level byte is read and dropped: namespace 0 variables are served read-only by fastua, because their values are static copies from the nodeset (the live ones, such as ServerStatus, are built by `build_ns0` and take precedence in `merge_nodeset`).
- `r.u32()? as usize` with `Vec::with_capacity(n)` is safe here even though it skips `length()`: the data is compiled into the binary, not received from a client. `nodes()` panics with a clear message if the file is corrupted, which CI would have caught.
- Careful with argument evaluation order in the reference tuple: Rust evaluates tuple fields left to right, so `(r.u32()?, r.u8()? != 0, r.u32()?)` reads type, direction, target in that order; the reference code spells it out with named locals, which is clearer.

**Common mistakes:**

- Skipping the access byte of a variable instead of reading it: every following field is then shifted by one byte.

## Solution 3.8

**Merging namespace 0** · [`merge_nodeset`](../../crates/fastua/src/address_space.rs#L834)

**Approach, step by step:**

1. Nodes: for each nodeset node, if the builder has it, copy the missing Description and DataTypeDefinition; otherwise add it.
2. References: for each forward reference whose two ends exist, check the four rules against the source's existing references; add it if none applies.
3. Use `ref_type_matches` (3.6) to recognise hierarchical references.

```rust
let nodes = crate::ns0::nodes();
let mut refs = Vec::with_capacity(nodes.iter().map(|n| n.refs.len()).sum::<usize>() / 2);
for n in nodes {
    refs.extend(n.refs.iter().filter(|r| r.1).map(|&(t, _, d)| (n.id, t, d)));
    let id = NodeId::ns0(n.id);
    if let Some(&i) = b.index.get(&id) {
        let node = &mut b.nodes[i as usize];
        if node.description.is_none() { node.description = n.description; }
        if let (NodeKind::DataType { definition, .. }, NodeKind::DataType { definition: d, .. }) = (&mut node.kind, n.kind) {
            *definition = d;
        }
        continue;
    }
    b.nodes.push(Node { id: id.clone(), browse_name: n.browse_name, display_name: n.display_name,
                        description: n.description, refs: Vec::with_capacity(n.refs.len()), kind: n.kind });
    b.index.insert(id, b.nodes.len() as u32 - 1);
}
let hierarchical = |t| ref_type_matches(t, ids::HIERARCHICAL_REFERENCES, true);
for (s, t, d) in refs {
    let (Some(&si), Some(&di)) = (b.index.get(&NodeId::ns0(s)), b.index.get(&NodeId::ns0(d))) else { continue };
    let single = t == ids::HAS_TYPE_DEFINITION || t == ids::HAS_MODELLING_RULE;
    let linked = b.nodes[si as usize].refs.iter().any(|r| {
        r.forward && (r.type_id == t && (single || r.target == di)
            || r.target == di && hierarchical(t) && hierarchical(r.type_id))
    });
    let second_parent = t == ids::HAS_SUBTYPE
        && b.nodes[di as usize].refs.iter().any(|r| !r.forward && r.type_id == ids::HAS_SUBTYPE);
    if !linked && !second_parent { b.link(si, t, di); }
}
```

How it works:

- Two passes: all nodes first, then all references, because a reference may point to a node that comes later in the file.
- Keeping only forward references (`r.1`) and linking with `b.link`, which adds both sides, gives exactly one copy of each reference.
- A node built live keeps its kind (its value source is a live cell or a dynamic value); the nodeset only contributes what the hand-built node lacks.
- The duplicate rules are what the consistency test checks: one type definition per instance, one supertype per type, no twin hierarchical references. The hierarchical rule is the subtle one: `build_ns0` may link `Server` to `ServerStatus` with `HasComponent`, and the nodeset links them with `HasComponent` too, but for other pairs a hand-built `HasProperty` and a nodeset `HasComponent` would give the same child two parents for a Browse with subtypes.
- This runs at every (re)load, not on the request path. It costs a few milliseconds for 5 477 nodes; the snapshot is then immutable.

**Common mistakes:**

- Testing "already has a parent" with `HasComponent` only: `Organizes` and `HasProperty` are hierarchical too.
