# Solution — Step 18, the configuration directory and the snapshot store

[Statement](../steps/18-configuration.md) · Reference code: fastua's [`config.rs`](../../../crates/fastua/src/config.rs), [`reload.rs`](../../../crates/fastua/src/reload.rs) and the configured part of [`address_space.rs`](../../../crates/fastua/src/address_space.rs). fastua's versions also parse and build alarms (step 33) and history (step 31), and its `Store` has a file watcher (step 36) and raises events (step 30): the code below leaves those lines out, and says where.

## Solution 18.1 — Types and raw structs

[`parse_type`](../../../crates/fastua/src/config.rs#L164) · [`RawFile`](../../../crates/fastua/src/config.rs#L25) · [`RawRange`](../../../crates/fastua/src/config.rs#L117)

**Approach, step by step:**

1. Normalise the name once (trim, strip `System.`, lowercase), then one `match`.
2. Mirror the file in private structs; let serde handle missing keys, aliases and the two forms of EURange.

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

#[derive(Deserialize, Debug)]
struct RawItem {
    #[serde(rename = "Name")]
    name: String,
    #[serde(rename = "NodeId")]
    node_id: String,
    #[serde(rename = "Type")]
    data_type: String,
    #[serde(rename = "Writable", default = "default_true")]
    writable: bool,
    #[serde(rename = "EURange", default)]
    eu_range: Option<RawRange>,
    // fastua also has: Historizing, HistoryCapacity (step 31), Alarm, Dialog (step 33)
}

/// `{"Low": 0, "High": 100}` or `[0, 100]`.
#[derive(Deserialize, Debug)]
#[serde(untagged)]
enum RawRange {
    Object {
        #[serde(rename = "Low", alias = "low")]
        low: f64,
        #[serde(rename = "High", alias = "high")]
        high: f64,
    },
    Pair(f64, f64),
}
```

**How it works:** `to_ascii_lowercase` allocates a small `String`, once per item at load time: irrelevant. `strip_prefix` is case-sensitive, so `system.int16` is not accepted; the files written by the tools that produce them always say `System.`. With `untagged`, serde tries `Object` on the value, then `Pair`: a JSON object matches the first, an array of two numbers the second, anything else fails with "data did not match any variant".

**Common mistakes:** `#[serde(default)]` on `writable` (false when absent); a `HashMap<String, Value>` for the file instead of structs, which moves every check by hand into the conversion.

## Solution 18.2 — Checked configuration

[`parse_file`](../../../crates/fastua/src/config.rs#L190) · [`parse_item`](../../../crates/fastua/src/config.rs#L212) · [`parse_eu_range`](../../../crates/fastua/src/config.rs#L234)

**Approach, step by step:**

1. Deserialize; map serde's error to one that starts with the path.
2. Convert group by group, item by item; each error gets the path and the item's name.
3. The checks themselves live in small functions that return only the problem ("invalid EURange [5, 1]"): the caller adds where.

```rust
pub fn parse_file(path: &Path, text: &str) -> Result<NamespaceConfig, String> {
    let raw: RawFile = serde_json::from_str(text).map_err(|e| format!("{}: {e}", path.display()))?;
    if raw.namespace.trim().is_empty() {
        return Err(format!("{}: empty Namespace", path.display()));
    }
    let mut groups = Vec::with_capacity(raw.groups.len());
    for g in raw.groups {
        let items = g
            .items
            .into_iter()
            .map(|it| {
                let name = it.name.clone();
                parse_item(it).map_err(|e| format!("{}: item '{name}': {e}", path.display()))
            })
            .collect::<Result<_, _>>()?;
        groups.push(GroupConfig { name: g.name, items });
    }
    let uri = raw.namespace.trim().to_string();
    Ok(NamespaceConfig { source: path.to_path_buf(), name: raw.name.unwrap_or_else(|| uri.clone()), uri, groups })
}

fn parse_item(it: RawItem) -> Result<ItemConfig, String> {
    let node_id = NodeId::parse(&it.node_id)?.with_namespace(0);
    let data_type = parse_type(&it.data_type).ok_or_else(|| format!("unsupported type '{}'", it.data_type))?;
    let eu_range = match it.eu_range {
        None => None,
        Some(RawRange::Object { low, high } | RawRange::Pair(low, high)) => Some(parse_eu_range(low, high, data_type)?),
    };
    // fastua also checks here: history (step 31), alarm and dialog (step 33)
    Ok(ItemConfig { name: it.name, node_id, data_type, writable: it.writable, eu_range })
}

fn parse_eu_range(low: f64, high: f64, data_type: u8) -> Result<(f64, f64), String> {
    if !(low.is_finite() && high.is_finite() && low <= high) {
        return Err(format!("invalid EURange [{low}, {high}]"));
    }
    if crate::value::bits_as_f64(data_type, 0).is_none() {
        return Err("EURange needs a numeric Type".into());
    }
    Ok((low, high))
}
```

**How it works:**

- `it.name.clone()` before `parse_item(it)`: `parse_item` takes the item by value (it moves the strings into the result instead of copying them), so the name for the error message must be taken first.
- `Some(RawRange::Object { low, high } | RawRange::Pair(low, high))` is an or-pattern: both variants bind the same names, one arm handles both forms.
- `collect::<Result<_, _>>()` turns an iterator of `Result<ItemConfig, String>` into `Result<Vec<ItemConfig>, String>`, stopping at the first error.
- `bits_as_f64(t, 0)` is the function the subscription deadbands use to read a cell's raw bits as a number (step 15); `None` means the type is not numeric. Reusing it keeps "numeric" defined in one place.

**Common mistakes:** checking `low <= high` alone: `NaN <= x` is false, so `!(low > high)` would accept NaN, and `low <= high` accepts infinities; trimming the URI for the check but storing it untrimmed.

## Solution 18.3 — The directory

[`list_files`](../../../crates/fastua/src/config.rs#L335) · [`load_dir`](../../../crates/fastua/src/config.rs#L356)

```rust
pub fn list_files(dir: &Path) -> std::io::Result<Vec<PathBuf>> {
    let mut out = Vec::new();
    let mut stack = vec![dir.to_path_buf()];
    while let Some(d) = stack.pop() {
        for entry in std::fs::read_dir(&d)? {
            let entry = entry?;
            let path = entry.path();
            let ft = entry.file_type()?;
            if ft.is_dir() {
                stack.push(path);
            } else if path.extension().is_some_and(|e| e.eq_ignore_ascii_case("json")) {
                out.push(path);
            }
        }
    }
    out.sort();
    Ok(out)
}

pub fn load_dir(dir: &Path) -> Result<Vec<NamespaceConfig>, String> {
    let files = list_files(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    let mut out: Vec<NamespaceConfig> = Vec::with_capacity(files.len());
    for f in files {
        let text = std::fs::read_to_string(&f).map_err(|e| format!("{}: {e}", f.display()))?;
        let ns = parse_file(&f, &text)?;
        if let Some(prev) = out.iter().find(|n| n.uri == ns.uri) {
            return Err(format!(
                "namespace '{}' defined twice ({} and {})",
                ns.uri,
                prev.source.display(),
                f.display()
            ));
        }
        out.push(ns);
    }
    Ok(out)
}
```

**How it works:** an explicit stack instead of recursion: no limit on depth, and no recursive function signature to write. `entry.file_type()` does not follow symbolic links, so a link to a parent directory cannot loop. `PathBuf`'s `Ord` compares component by component, so `b/c/k.json` sorts before `b/m.json` on every OS. The duplicate check is a linear search: a handful of files.

**Common mistakes:** `path.extension() == Some("json".as_ref())`, which misses `A.JSON`; reading the files in parallel threads and losing the order.

## Solution 18.4 — The configured nodes in `build`

[`build`](../../../crates/fastua/src/address_space.rs#L1121) · [`node_capacity`](../../../crates/fastua/src/address_space.rs#L1162) · [`add_namespace`](../../../crates/fastua/src/address_space.rs#L1184) · [`ItemBuilder`](../../../crates/fastua/src/address_space.rs#L1215) · [`ItemBuilder::add`](../../../crates/fastua/src/address_space.rs#L1265)

**Approach, step by step:**

1. In `build`, after namespace 0: an `ItemBuilder` over `previous`, then `add_namespace` for each config with its assigned index.
2. `add_namespace` creates the two levels of folders and hands each item to the `ItemBuilder`.
3. The `ItemBuilder` decides the cell (reused or new), creates the variable and, for an analog item, its property.

```rust
    let capacity = node_capacity(configs);
    let mut b = Builder {
        nodes: Vec::with_capacity(capacity),
        index: FxHashMap::with_capacity_and_hasher(capacity, Default::default()),
    };
    build_ns0(&mut b, &namespaces, &info);
    let mut items = ItemBuilder::new(&b, previous);
    for (c, &ns) in configs.iter().zip(&assigned) {
        add_namespace(&mut b, &mut items, c, ns)?;
    }
    // fastua also applies history capacities and alarms to the cells here,
    // once the whole build succeeded (steps 31 and 33)
    let dense = dense_tables(&b.nodes, namespaces.len());
```

```rust
fn node_capacity(configs: &[NamespaceConfig]) -> usize {
    let item_nodes = |it: &crate::config::ItemConfig| 1 + it.eu_range.is_some() as usize;
    6144 + configs
        .iter()
        .map(|c| 1 + c.groups.iter().map(|g| 1 + g.items.iter().map(item_nodes).sum::<usize>()).sum::<usize>())
        .sum::<usize>()
}

fn add_namespace(b: &mut Builder, items: &mut ItemBuilder, c: &NamespaceConfig, ns: u16) -> Result<(), String> {
    let folder_id = |path: &str| NodeId::String(ns, format!("__folder/{path}").into());
    let (objects, folder_type) = (items.types.objects, items.types.folder);
    let root =
        b.add(folder_node(folder_id(&c.name), ns, &c.name)).map_err(|e| format!("{}: {e}", c.source.display()))?;
    b.link(objects, ids::ORGANIZES, root);
    b.link(root, ids::HAS_TYPE_DEFINITION, folder_type);

    for g in &c.groups {
        let gid = folder_id(&format!("{}/{}", c.name, g.name));
        let group = b.add(folder_node(gid, ns, &g.name)).map_err(|e| format!("{}: {e}", c.source.display()))?;
        b.link(root, ids::ORGANIZES, group);
        b.link(group, ids::HAS_TYPE_DEFINITION, folder_type);
        for it in &g.items {
            items.add(b, ns, group, it).map_err(|e| format!("{}: item '{}': {e}", c.source.display(), it.name))?;
        }
    }
    Ok(())
}
```

The `ItemBuilder`, without its history and alarm lines:

```rust
impl<'p> ItemBuilder<'p> {
    fn cell(&mut self, id: &NodeId, data_type: u8) -> Arc<ValueCell> {
        match self.previous.and_then(|p| p.cell(id)).filter(|c| c.kind() == data_type) {
            Some(cell) => cell.clone(),
            None => self.new_cell(data_type),
        }
    }

    fn new_cell(&mut self, data_type: u8) -> Arc<ValueCell> {
        let lane = (self.fresh % crate::value::BLOCK) as u32;
        if lane == 0 {
            self.stamp = Some(crate::value::new_stamp());
        }
        self.fresh += 1;
        Arc::new(ValueCell::with_stamp(data_type, self.created, self.stamp.unwrap(), lane))
    }

    fn add(&mut self, b: &mut Builder, ns: u16, group: u32, it: &crate::config::ItemConfig) -> Result<(), String> {
        let id = it.node_id.clone().with_namespace(ns);
        let cell = self.cell(&id, it.data_type);
        let access = if it.writable { ACCESS_READ | ACCESS_WRITE } else { ACCESS_READ };
        let var = b.add(Node {
            id,
            browse_name: QualifiedName { ns, name: it.name.as_str().into() },
            display_name: LocalizedText::new(&it.name),
            description: None,
            refs: Vec::with_capacity(2),
            kind: NodeKind::Variable {
                data_type: NodeId::ns0(it.data_type as u32),
                value_rank: -1,
                access,
                value: ValueSource::Cell(cell),
            },
        })?;
        b.link(group, ids::HAS_COMPONENT, var);
        match it.eu_range {
            None => b.link(var, ids::HAS_TYPE_DEFINITION, self.types.base_data_variable),
            Some((low, high)) => {
                b.link(var, ids::HAS_TYPE_DEFINITION, self.types.analog_item);
                let prop = b.add(Node {
                    id: NodeId::String(ns, format!("__prop/{}/EURange", it.node_id).into()),
                    browse_name: QualifiedName { ns: 0, name: "EURange".into() },
                    display_name: LocalizedText::new("EURange"),
                    description: None,
                    refs: Vec::with_capacity(2),
                    kind: NodeKind::Variable {
                        data_type: NodeId::ns0(ids::RANGE),
                        value_rank: -1,
                        access: ACCESS_READ,
                        value: ValueSource::Static(range_value(low, high)),
                    },
                })?;
                b.link(var, ids::HAS_PROPERTY, prop);
                b.link(prop, ids::HAS_TYPE_DEFINITION, self.types.property);
            }
        }
        Ok(())
    }
}
```

**How it works:**

- `ItemBuilder<'p>` borrows the previous snapshot for the duration of the build: the lifetime says it cannot outlive it. `filter(|c| c.kind() == data_type)` turns "found, but of another type" into `None`: a new cell.
- `refs: Vec::with_capacity(2)`: a variable gets exactly two references here (its group's HasComponent arrives as an inverse, and its type definition), three with an EURange: no regrowth in the common case.
- `__folder/...` and `__prop/...` ids are strings no configuration tool writes, so they never collide with a configured NodeId, and they are stable across reloads: a client that browsed the folder keeps a valid NodeId.
- The `?` on `b.add` returns `duplicate NodeId ns=2;i=5`; `add_namespace` adds the file and the item name.

**Common mistakes:** forgetting `with_namespace(ns)` (every variable lands in namespace 0, colliding with standard nodes or failing with "duplicate"); creating the EURange property's browse name in `ns` (clients look for `0:EURange`); computing `NodeId::ns0(ids::OBJECTS_FOLDER)` lookups per item.

## Solution 18.5 — The store

[`Store`](../../../crates/fastua/src/reload.rs#L23) · [`Store::open`](../../../crates/fastua/src/reload.rs#L33) · [`Store::cached`](../../../crates/fastua/src/reload.rs#L57) · [`Store::reload`](../../../crates/fastua/src/reload.rs#L77)

```rust
pub struct Store {
    space: ArcSwap<AddressSpace>,
    registry: Mutex<NamespaceRegistry>,
    info: Arc<ServerInfo>,
    generation: AtomicU64,
    dir: PathBuf,
}

impl Store {
    pub fn open(dir: &Path, info: ServerInfo) -> Result<Arc<Store>, String> {
        let info = Arc::new(info);
        let mut registry = NamespaceRegistry::new(&info.application_uri);
        let configs = config::load_dir(dir)?;
        let space = address_space::build(&configs, &mut registry, None, info.clone(), 1)?;
        Ok(Arc::new(Store {
            space: ArcSwap::from_pointee(space),
            registry: Mutex::new(registry),
            info,
            generation: AtomicU64::new(1),
            dir: dir.to_path_buf(),
        }))
    }

    #[inline(always)]
    pub fn load(&self) -> arc_swap::Guard<Arc<AddressSpace>> {
        self.space.load()
    }

    #[inline(always)]
    pub fn cached<'c>(&self, cache: &'c mut Option<Arc<AddressSpace>>) -> &'c AddressSpace {
        let generation = self.generation.load(Ordering::Acquire);
        if !cache.as_ref().is_some_and(|s| s.generation == generation) {
            *cache = Some(self.space.load_full());
        }
        cache.as_ref().unwrap()
    }

    pub fn reload(&self) -> Result<u64, String> {
        let configs = config::load_dir(&self.dir)?;
        let mut registry = self.registry.lock().unwrap_or_else(|e| e.into_inner());
        let previous = self.space.load_full();
        let generation = self.generation.load(Ordering::Relaxed) + 1;
        let space = address_space::build(&configs, &mut registry, Some(&previous), self.info.clone(), generation)?;
        self.space.store(Arc::new(space));
        // Published after the snapshot: a reader that sees the new number loads the new snapshot.
        self.generation.store(generation, Ordering::Release);
        Ok(generation)
    }
}
```

**How it works:**

- `cached` reads one `AtomicU64` per request and compares it to the generation stored in the cached snapshot itself. The `Acquire` pairs with `reload`'s `Release`: everything `reload` did before its `Release` store, including `space.store`, is visible to a thread that read the new number. So the `load_full()` that follows returns the new snapshot (or a newer one).
- The return type `&'c AddressSpace` borrows from the caller's cache, not from the store: the connection uses the snapshot for the whole request while another thread may replace the store's pointer; the cache's `Arc` keeps the old snapshot alive until the next request.
- `unwrap_or_else(|e| e.into_inner())` on the registry lock: if a thread panicked while holding it, the registry is still valid (`index_of` only pushes), so fastua keeps going instead of propagating the poison.
- `load_dir` runs before the lock: reading files is the slow part and needs no lock.

**Common mistakes:** `Ordering::Relaxed` on both sides of the generation, which lets a reader on a weakly ordered CPU (ARM) see generation 2 and still load snapshot 1, and keep it until the next reload; incrementing the generation with `fetch_add` before the build (a failed build would leave a generation with no snapshot).

## Solution 18.6 — Your server reads the directory

Your part 1 server keeps its structure until step 19; what changes is where the address space comes from. In fastua the same lines are in [`main.rs`](../../../crates/fastua/src/main.rs) (the `Store::open` call and the exit on error) and every service calls `ctx.server.store.cached(ctx.space)` (step 22).

**Common mistakes:** printing the error and continuing with an empty address space: a server that starts with no nodes looks healthy to a supervisor and is not.

## When you are done — the answer

`reload` takes the registry's mutex before reading the generation and holds it until after `generation.store`: two reloads cannot interleave, so each one reads the generation the previous one published and adds one. The files are read before the lock, so the second reload may build from slightly newer files than the first: harmless, since it publishes last. Readers never take that lock.

## Going further

- [Exercise 4.6](../../modules/04-values-and-reload.md) of the main course (reload and the per-connection cache), and its §2.5 on the file watcher of step 36.
- In `bench/step18.rs`, make the three background threads call `store.reload()` in a loop instead of reading: how often does `cached()` miss, and what does a miss cost?
