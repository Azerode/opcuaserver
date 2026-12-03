# Solutions — Module R, Rust for this course

[Statements](../modules/R-rust.md) · `cargo course solution <id>` prints the reference code.

## Solution R.1

**Enums and match: what a NodeId is** · [`NodeId::namespace`](../../crates/fastua/src/types.rs#L50), [`NodeId::is_null`](../../crates/fastua/src/types.rs#L68), [`NodeId::as_ns0`](../../crates/fastua/src/types.rs#L80)

**Approach, step by step:**

1. Write `namespace` first: one arm with four alternatives joined by `|`, each binding `ns`, returning `*ns`.
2. Write `as_ns0`: one arm with the literal `0` in the namespace position, one `_` arm returning `None`.
3. Write `is_null`: one arm per kind with the literal namespace 0, then test the identifier; a last `_` arm returns `false`.
4. Run the two tests: `parse_node_ids` checks the parser that uses these methods, `session_read_write_browse` runs a whole session, which uses `as_ns0` on every request.

```rust
pub fn namespace(&self) -> u16 {
    match self {
        NodeId::Numeric(ns, _) | NodeId::String(ns, _) | NodeId::Guid(ns, _) | NodeId::Opaque(ns, _) => *ns,
    }
}

pub fn is_null(&self) -> bool {
    match self {
        NodeId::Numeric(0, 0) => true,
        NodeId::String(0, s) => s.is_empty(),
        NodeId::Guid(0, g) => g == &[0u8; 16],
        NodeId::Opaque(0, b) => b.is_empty(),
        _ => false,
    }
}

pub fn as_ns0(&self) -> Option<u32> {
    match self {
        NodeId::Numeric(0, v) => Some(*v),
        _ => None,
    }
}
```

How it works:

- **One arm for four variants.** `A(ns, _) | B(ns, _) | …` is a single pattern: it matches any of the alternatives, and is allowed because every alternative binds `ns` with the same type. `_` ignores a field. Since there are no other variants, the `match` is exhaustive without a `_ =>` arm, and if someone adds a fifth kind of NodeId, the compiler will point at this function.
- **References in patterns.** `self` is a `&NodeId`. Matching a reference against `NodeId::…` patterns makes the bindings references too ("default binding modes"): `ns` is a `&u16`, so the arm returns `*ns`, a copy of the number. The same goes for `*v` in `as_ns0`.
- **Literals in patterns.** `NodeId::Numeric(0, 0)` matches only that exact value; `NodeId::String(0, s)` matches a string in namespace 0 and binds the string, which the arm then tests. Arms are tried in order, so the final `_ => false` catches every other namespace and every non-empty identifier.
- **Comparing arrays.** `g` is a `&[u8; 16]`; `g == &[0u8; 16]` compares two references to arrays, which compares the arrays element by element.
- **Why these exist.** `as_ns0` is on the hot path of every service: method ids, type ids and reference types are numeric nodes of namespace 0, and `if let Some(id) = node.as_ns0()` is a single comparison. `#[inline(always)]` above it asks the compiler to paste the body at each call. `is_null` follows Part 3's definition of a null NodeId for each identifier type.

**Common mistakes:**

- `NodeId::Numeric(_, 0) => true` in `is_null`: makes `ns=2;i=0` null.
- `_ => 0` in `namespace`: compiles, silently wrong for any future variant.

## Solution R.2

**Moving a value: with_namespace** · [`NodeId::with_namespace`](../../crates/fastua/src/types.rs#L57)

**Approach, step by step:**

1. `match self` (not `&self`): you now own the pieces.
2. In each arm, ignore the old namespace with `_`, bind the identifier as `v`.
3. Build the same variant with `ns` and `v`.

```rust
pub fn with_namespace(self, ns: u16) -> NodeId {
    match self {
        NodeId::Numeric(_, v) => NodeId::Numeric(ns, v),
        NodeId::String(_, v) => NodeId::String(ns, v),
        NodeId::Guid(_, v) => NodeId::Guid(ns, v),
        NodeId::Opaque(_, v) => NodeId::Opaque(ns, v),
    }
}
```

How it works:

- **Moving out of `self`.** Because the method owns `self`, `match self` takes it apart by value: in the `String` arm, `v` is the `Box<str>` itself, moved out of the old NodeId and into the new one. No byte of the string is copied, and no memory is allocated or freed; only the pointer and the length (16 bytes) move.
- **With `&self`** the arm would only get a `&Box<str>`, and building a new NodeId would need `v.clone()`: a new allocation and a copy of the string, for every node of every configuration file loaded.
- **The caller decides.** The loader writes `it.node_id.clone().with_namespace(ns)` where it must keep the original, and the clone is then visible in the code. That is the general Rust style: an API that consumes its argument lets the caller choose between giving it away and paying for a copy.
- **The test.** `namespaces_are_stable_and_values_survive` builds an address space from two configuration files, then rebuilds it with one file removed and one added, and checks that each file's nodes are found in the namespace assigned to it, and that a file that stays keeps its namespace and its values.

**Common mistakes:**

- `NodeId::String(_, v) => NodeId::String(ns, v.clone())`: compiles, allocates for nothing.

## Solution R.3

**Option and string matching: security modes and policies** · [`Mode::from_u32`](../../crates/fastua/src/crypto.rs#L54), [`Policy::from_uri`](../../crates/fastua/src/crypto.rs#L81), [`Policy::uri`](../../crates/fastua/src/crypto.rs#L105)

**Approach, step by step:**

1. `Mode::from_u32`: a `match` on the number, three arms and `_ => None`.
2. `Policy::from_uri`: a `match` on the string with the four constants; for anything else, ask `Suite::from_uri` and wrap its result.
3. `Policy::uri`: the reverse `match`, with `Policy::Ecc(s) => s.uri()`.

```rust
pub fn from_u32(v: u32) -> Option<Mode> {
    match v {
        1 => Some(Mode::None),
        2 => Some(Mode::Sign),
        3 => Some(Mode::SignAndEncrypt),
        _ => None,
    }
}

pub fn from_uri(uri: &str) -> Option<Policy> {
    Some(match uri {
        URI_NONE => Policy::None,
        URI_BASIC256SHA256 => Policy::Basic256Sha256,
        URI_AES128_SHA256_RSAOAEP => Policy::Aes128Sha256RsaOaep,
        URI_AES256_SHA256_RSAPSS => Policy::Aes256Sha256RsaPss,
        _ => return crate::ecc::Suite::from_uri(uri).map(Policy::Ecc),
    })
}

pub fn uri(self) -> &'static str {
    match self {
        Policy::None => URI_NONE,
        Policy::Basic256Sha256 => URI_BASIC256SHA256,
        Policy::Aes128Sha256RsaOaep => URI_AES128_SHA256_RSAOAEP,
        Policy::Aes256Sha256RsaPss => URI_AES256_SHA256_RSAPSS,
        Policy::Ecc(s) => s.uri(),
    }
}
```

How it works:

- **Constants as patterns.** `URI_NONE` and the others are `const` items of type `&str`; a `match` on a string compares it with each of them in turn. A `let` variable could not be used this way: a name in a pattern that is not a constant would *bind* the value instead of comparing with it.
- **`Some(match …)` with an early `return`.** The four known policies all give `Some(policy)`, so the whole `match` is wrapped in one `Some`. The last arm does not produce a value: it returns from the function with whatever the ECC table says. A `return` inside an expression has type `!` ("never"), which fits wherever a `Policy` is expected.
- **`map(Policy::Ecc)`.** A tuple-like enum variant is also a function: `Policy::Ecc` has type `fn(Suite) -> Policy`. `Option<Suite>::map(Policy::Ecc)` gives `Some(Policy::Ecc(suite))` or `None`, the same as `.map(|s| Policy::Ecc(s))`.
- **`self` by value.** `Policy` is `Copy` (two words at most), so `uri(self)` costs nothing and the caller keeps its value. The result is `&'static str` because every URI is a constant compiled into the program: there is nothing to own or free.
- **Why `Option`.** Both conversions read values sent by a client (the SecurityPolicyUri of an OpenSecureChannel, the MessageSecurityMode of a request). An unknown value is not a bug of the server but an input to refuse, and `None` forces the caller to answer it with a proper status code.

**Common mistakes:**

- Mapping 0 to `Mode::None`.
- Comparing URIs case-insensitively: OPC UA URIs are compared exactly.

## Solution R.4

**Result and the ? operator** · [`Config::decode`](../../crates/fastua/src/aggregates.rs#L168), [`Config::encode`](../../crates/fastua/src/aggregates.rs#L179)

**Approach, step by step:**

1. Write `Ok(Config { … })` with the five fields in wire order, each value being a read followed by `?`.
2. Write `encode` as five writes in the same order.
3. Run the test: the server decodes the filter and writes it back, so a mismatch between the two functions shows up.

```rust
pub fn decode(r: &mut crate::codec::Reader) -> crate::codec::DResult<Config> {
    Ok(Config {
        use_server_defaults: r.bool()?,
        treat_uncertain_as_bad: r.bool()?,
        percent_bad: r.u8()?,
        percent_good: r.u8()?,
        sloped_extrapolation: r.bool()?,
    })
}

pub fn encode(&self, w: &mut crate::codec::Writer) {
    w.bool(self.use_server_defaults);
    w.bool(self.treat_uncertain_as_bad);
    w.u8(self.percent_bad);
    w.u8(self.percent_good);
    w.bool(self.sloped_extrapolation);
}
```

How it works:

- **Field order is evaluation order.** The fields of a struct expression are evaluated in the order they are written, so the five reads happen in wire order. Writing the fields in another order would read the wrong bytes into them: the compiler cannot catch that, the round trip of the test can.
- **`?` inside an expression.** Each `r.bool()?` either gives a `bool` or returns `Err(DecodeError)` from `decode` at once, leaving the struct unbuilt. There is no partially filled `Config` to clean up.
- **`&mut Reader`.** Decoding advances the reader's position, so it needs exclusive access; the caller keeps the reader and continues with the next field of the message after this call.
- **The test.** `aggregate_filter_on_monitored_items` creates monitored items with an AggregateFilter. The server decodes the filter's configuration here and writes it back with `encode` in the filter result of the response (`services/subscription.rs`); the test client encodes its own with the same function.

**Common mistakes:**

- Reading into local variables in a different order from the struct, then building the struct: correct only if the reads are in wire order.

## Solution R.5

**Implementing a trait: Display for NodeId** · [`NodeId::fmt`](../../crates/fastua/src/types.rs#L124)

**Approach, step by step:**

1. Compute `ns` with `self.namespace()` and write the prefix if it is not 0, with `?`.
2. `match self` and write the identifier part; the `match` is the last expression, so its value is returned.
3. Run `parse_node_ids`: it formats parsed ids and compares with the input text.

```rust
fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
    let ns = self.namespace();
    if ns != 0 {
        write!(f, "ns={ns};")?;
    }
    match self {
        NodeId::Numeric(_, v) => write!(f, "i={v}"),
        NodeId::String(_, v) => write!(f, "s={v}"),
        NodeId::Guid(_, g) => write!(f, "g={}", format_guid(g)),
        NodeId::Opaque(_, b) => write!(f, "b={}", b.len()),
    }
}
```

How it works:

- **The trait's contract.** `Display::fmt` receives a `Formatter`, a destination for text, and returns `fmt::Result`, which is `Result<(), fmt::Error>`. Every `write!` returns one; the `?` after the prefix stops at the first failure, and the `match` returns the result of the last `write!` as the function's result (no `;`, so it is the value of the block).
- **What implementing it gives.** `to_string()`, `format!("{id}")`, `println!` and the log lines all go through this one function. `to_string` comes for free because the standard library implements `ToString` for every type that implements `Display`.
- **Inline arguments.** `"ns={ns};"` prints the variable `ns`; this works for plain variable names. A call such as `format_guid(g)` must be passed as an argument to `{}`.
- **Opaque identifiers.** They print as `b=` and the length, not as base64: the output is for logs, and the opaque NodeIds a client could send are arbitrary bytes that would only make log lines long. (The JSON encoding, which must round-trip, writes them in base64 with its own function.)
- **The test.** `parse_node_ids` parses `ns=1;g=…` and checks that `to_string()` gives back the same text, which needs the prefix, the separator and the GUID formatting to be right.

**Common mistakes:**

- `write!(f, "ns={};", ns);` with a `;` and no `?`: the error is ignored, and clippy warns about an unused `Result`.

## Solution R.6

**Generics and closures: decoding an array** · [`Reader::array`](../../crates/fastua/src/codec.rs#L442)

**Approach, step by step:**

1. Read the count: `self.length(min_size)?` gives `Option<usize>`; `unwrap_or(0)` turns a null array into 0 elements.
2. Allocate once with `Vec::with_capacity(n)`.
3. Loop `n` times, call `f(self)?`, push the result.
4. Return `Ok(v)`.

```rust
pub fn array<T>(&mut self, min_size: usize, mut f: impl FnMut(&mut Self) -> DResult<T>) -> DResult<Vec<T>> {
    let n = self.length(min_size)?.unwrap_or(0);
    let mut v = Vec::with_capacity(n);
    for _ in 0..n {
        v.push(f(self)?);
    }
    Ok(v)
}
```

How it works:

- **Generic over the element.** `T` is whatever `f` decodes: a `u32` for a list of ids (`r.array(4, |r| r.u32())`), a tuple for the elements of a TranslateBrowsePaths path. The compiler makes one copy of `array` per closure, with the closure's body inlined into the loop, so a generic helper costs the same as writing the loop at each call site.
- **`FnMut` and `mut f`.** `FnMut` is the trait of closures that may modify what they captured (for example a counter); calling one needs mutable access to it, so the parameter is declared `mut`. A caller can still pass a closure that changes nothing. (`Fn` would forbid modification; `FnOnce` would allow only one call.)
- **Passing `self` to the closure.** Inside the method, `self` is a `&mut Reader`. Passing it to `f(self)` lends it to the closure for the duration of that call only ("reborrowing"); when the call returns, the method can use `self` again for the next element.
- **One allocation, bounded.** `length(min_size)` has already refused a count that cannot fit in the remaining bytes (module 1), so `with_capacity(n)` cannot be turned into a huge allocation by a hostile count, and the vector never grows inside the loop. A null array (`None`) and an empty one both give an empty vector, which is what every caller wants.
- **Error propagation.** The `?` after `f(self)` stops at the first element that fails to decode; the partly filled vector is dropped (freed) automatically.

**Common mistakes:**

- Declaring `f` without `mut`: calling an `FnMut` needs mutable access, so the compiler refuses.

## Solution R.7

**Iterators and lifetimes: finding a property** · [`Node::property`](../../crates/fastua/src/address_space.rs#L111)

**Approach, step by step:**

1. Start from `self.refs.iter()`.
2. `filter` on `r.forward && r.type_id == ids::HAS_PROPERTY`.
3. `map` each reference to `space.node(r.target)`.
4. `find` the node whose BrowseName is `(0, name)`.

```rust
pub fn property<'a>(&self, space: &'a AddressSpace, name: &str) -> Option<&'a Node> {
    self.refs
        .iter()
        .filter(|r| r.forward && r.type_id == ids::HAS_PROPERTY)
        .map(|r| space.node(r.target))
        .find(|n| n.browse_name.ns == 0 && &*n.browse_name.name == name)
}
```

How it works:

- **Lazy chain.** `iter()` yields `&Ref`; `filter` keeps the forward HasProperty references; `map` turns each into the target `&Node`; `find` pulls items until one matches and returns it in `Some`, or `None` at the end. Nothing is collected: no vector, no allocation, and the iteration stops at the first match.
- **`&*` on a `Box<str>`.** `n.browse_name.name` is a `Box<str>`. `*` gives the `str` inside and `&` borrows it, giving a `&str` that can be compared with `name`. (`n.browse_name.name.as_ref() == name` would do the same.)
- **The lifetime.** Without annotations, the compiler would assume the result borrows from `self` (the rule for methods). The signature says instead that it borrows from `space`: the nodes live in the address space, `self` is only where the search starts. The caller can therefore keep the property after it stops using the node it started from, as long as the address space is alive.
- **Where it is used.** `Node::eu_range` calls `self.property(space, "EURange")?` to find the engineering range of a variable; the `?` works on `Option` and returns `None` when there is no such property. The percent deadband of a monitored item converts a percentage into an absolute change with that range, which is what `percent_deadband_uses_eu_range` checks.

**Common mistakes:**

- Comparing only the name, not the namespace: a property `2:EURange` from a user file would be taken for the standard one.

## Solution R.8

**Sharing between threads: a Mutex that survives a panic** · [`History::lock`](../../crates/fastua/src/history.rs#L388)

**Approach, step by step:**

1. Lock, with `unwrap_or_else(|e| e.into_inner())` to survive poisoning; keep the guard in a `mut` variable.
2. Call `self.drain(&mut st)`: `&mut st` gives `&mut Store` through the guard.
3. Return the guard.

```rust
fn lock(&self) -> std::sync::MutexGuard<'_, Store> {
    let mut st = self.store.lock().unwrap_or_else(|e| e.into_inner());
    self.drain(&mut st);
    st
}
```

How it works:

- **The guard.** `Mutex::lock` returns a `LockResult<MutexGuard<Store>>`. The guard dereferences to the `Store` and unlocks the mutex in its `Drop`, when the caller is done with it. The function returns the guard itself, so the lock is held exactly as long as the caller keeps it, and cannot be forgotten.
- **Poisoning.** `lock()` returns `Err(PoisonError)` if another thread panicked while it held the lock. `PoisonError::into_inner()` gives the guard anyway. `unwrap_or_else(|e| e.into_inner())` therefore never panics: a panic in one request (a bug) does not turn into a panic in every later request that reads this variable's history.
- **`'_` in the return type.** The guard borrows the mutex, which lives in `self`; `'_` tells the compiler to tie the guard's lifetime to `&self`, so the `History` cannot be dropped while the guard is alive.
- **Draining under the lock.** Values written since the last read are still in the staging area. Moving them into the store before handing the guard out means every reader sees all the values written before it took the lock, while writers, in the common case, do not wait for readers.

**Common mistakes:**

- `self.store.lock().unwrap()`: works in the tests, panics forever after the first panic in production.

## Solution R.9

**Collections and Arc: the table of conditions** · [`Alarms::upsert`](../../crates/fastua/src/alarms.rs#L946), [`Alarms::retain`](../../crates/fastua/src/alarms.rs#L967), [`Alarms::get`](../../crates/fastua/src/alarms.rs#L973)

**Approach, step by step:**

1. `upsert`: lock once; look the id up; if the kind and source match, update and return it with `false`; otherwise build, insert and return with `true`.
2. `retain`: collect `keep` into a `HashSet` of references, then `retain` on the map.
3. `get`: lock, `get`, `cloned`.

```rust
pub fn upsert(
    &self,
    id: NodeId,
    source: NodeId,
    source_name: &str,
    cfg: AlarmConfig,
    bus: &Arc<EventBus>,
) -> (Arc<Condition>, bool) {
    let mut map = self.lock();
    if let Some(c) = map.get(&id) {
        if c.type_id() == cfg.type_id() && c.source == source {
            c.set_config(cfg);
            return (c.clone(), false);
        }
    }
    let c = Arc::new(Condition::new(id.clone(), source, source_name, cfg, bus.clone()));
    map.insert(id, c.clone());
    (c, true)
}

pub fn retain(&self, keep: &[NodeId]) {
    let keep: std::collections::HashSet<&NodeId, FxBuild> = keep.iter().collect();
    self.lock().retain(|id, _| keep.contains(id));
}

pub fn get(&self, id: &NodeId) -> Option<Arc<Condition>> {
    self.lock().get(id).cloned()
}
```

How it works:

- **One lock for the whole upsert.** `let mut map = self.lock();` keeps the guard in a variable, so the lookup and the insert happen under the same lock. Calling `self.lock()` twice (once to look, once to insert) would let another thread change the map in between.
- **`if let Some(c) = map.get(&id)`.** `get` borrows the key (`&id`), so `id` is still ours afterwards and can be moved into `insert`. `c` is a `&Arc<Condition>` borrowed from the map.
- **Update in place.** `set_config` takes `&self`: the condition changes its own configuration behind its internal lock (interior mutability). This is why a reload keeps the alarm's state (active, acknowledged, comments) and everyone holding the `Arc` sees the new limits.
- **`c.clone()` is `Arc::clone`.** It increments the reference count and returns a second pointer to the same condition; nothing is copied. The tuple `(Arc<Condition>, bool)` is owned, so it can leave the function while the guard is dropped.
- **Replace when the kind changed.** If the type (for example limit alarm → off-normal alarm) or the source changed, the old state means nothing for the new alarm: a new `Condition` is built and `insert` replaces the old entry. The old `Arc` is dropped from the map; the condition itself is freed when the last holder lets go of it.
- **`retain` with a set.** `keep.iter().collect()` into `HashSet<&NodeId, FxBuild>` makes each membership test O(1), so `retain` is linear in the size of the map. The set holds references, so no NodeId is cloned; it lives only during the call. `self.lock().retain(…)` takes the guard as a temporary: it is dropped at the end of the statement.
- **`get` returns an owned `Arc`.** `Option<&Arc<Condition>>` cannot leave the function, because the reference points into the map, which is only reachable through the guard. `.cloned()` clones the `Arc` inside the `Option`. The caller can then use the condition without holding the map's lock, so an Acknowledge never blocks a reload for long.
- **The test.** `limit_alarm_acknowledge_and_refresh` loads a configuration with a limit alarm (`upsert` with `true`), triggers it, acknowledges it through the Acknowledge method (which finds it with `get`), and asks for a ConditionRefresh.

## Solution R.10

**Atomics: ids and counters without a lock** · [`Server::next_channel_id`](../../crates/fastua/src/server.rs#L597), [`Server::next_subscription_id`](../../crates/fastua/src/server.rs#L731), [`count_request`](../../crates/fastua/src/services/mod.rs#L231)

**Approach, step by step:**

1. Write `next_channel_id` as a `loop` around `fetch_add(1, Relaxed)` that returns the first non-zero value.
2. Copy it for subscriptions.
3. For `count_request`, find the session with `let … else`, take the counters array, increment the totals, then the per-service pair if the type has a slot.

```rust
pub fn next_channel_id(&self) -> u32 {
    loop {
        let id = self.next_channel.fetch_add(1, Ordering::Relaxed);
        if id != 0 {
            return id;
        }
    }
}

pub fn next_subscription_id(&self) -> u32 {
    loop {
        let id = self.next_subscription.fetch_add(1, Ordering::Relaxed);
        if id != 0 {
            return id;
        }
    }
}

fn count_request(ctx: &Ctx, header: &RequestHeader, type_id: &NodeId, result: SResult) {
    let Some(s) = ctx.session.as_ref().filter(|s| s.token == header.auth_token) else { return };
    let c = &s.diag.counters;
    let bad = result.is_err();
    let total = crate::diagnostics::TOTAL_REQUESTS;
    c[total].fetch_add(1, Ordering::Relaxed);
    if bad {
        c[total + 1].fetch_add(1, Ordering::Relaxed);
    }
    if result == Err(status::BAD_USER_ACCESS_DENIED) {
        c[crate::diagnostics::UNAUTHORIZED_REQUESTS].fetch_add(1, Ordering::Relaxed);
    }
    if let Some(i) = type_id.as_ns0().and_then(crate::diagnostics::service_slot) {
        c[2 * i].fetch_add(1, Ordering::Relaxed);
        if bad {
            c[2 * i + 1].fetch_add(1, Ordering::Relaxed);
        }
    }
}
```

How it works:

- **`fetch_add` returns the old value.** The counter starts at 1, so the first caller gets 1 and leaves 2. The read and the write are one indivisible operation: two threads that call it together get two different values, without a lock and without waiting.
- **The loop skips 0.** After 2³² ids the counter wraps to 0; 0 means "no channel" or "no subscription" in OPC UA. The loop simply takes the next value; it runs a second time once every four billion ids.
- **`Relaxed` is enough.** No other data is published through the id: the channel or subscription is built by the thread that got the id, and shared later through other synchronisation (a `Mutex`, an `Arc`). Only the uniqueness of the value matters, which every ordering guarantees.
- **`let … else`.** `let Some(s) = … else { return };` binds `s` when the pattern matches and leaves the function otherwise. `Option::filter` keeps the session only if its token matches the request's, so a request without a session (or for another session) is not counted.
- **An array of atomics.** `[AtomicU32; COUNTERS]` was built with `std::array::from_fn(|_| AtomicU32::new(0))`, since atomics are not `Copy`. Indexing gives a `&AtomicU32`, and `fetch_add` works through that shared reference: interior mutability, the same as R.9's `set_config`, but per counter instead of behind a lock.
- **The layout.** For service slot `i`, `2 * i` counts the requests and `2 * i + 1` the errors, which is the order of the `ServiceCounterDataType` pairs (totalCount, errorCount) in SessionDiagnosticsDataType; the totals come after. Writing the diagnostics later is then a loop over the array.
- **`and_then`.** `type_id.as_ns0()` gives `Option<u32>`; `and_then(service_slot)` applies a function that itself returns an `Option`, and gives `None` if either step does. A service that is not in the list (GetEndpoints or CreateSession, for example) only updates the totals.
- **Comparing a `Result`.** `result == Err(status::BAD_USER_ACCESS_DENIED)` works because `Result<(), StatusCode>` implements `PartialEq`: it compares the variant and the code in one expression.
- **`#[cold]` and `#[inline(never)]`.** These attributes tell the compiler that the function is rarely called (it runs only with `--session-diagnostics`), so it stays out of the hot path of `dispatch` and does not make it larger.
- **The tests.** `session_diagnostics_arrays` enables the counters, makes requests, and reads the SessionDiagnostics array (totals, per-service counts, an unauthorized request); `data_changes_keep_alive_ack_and_republish` creates subscriptions, whose ids must be unique and non-zero, and channel ids are needed by every test.

**Common mistakes:**

- Forgetting the error counters (`2 * i + 1`, `TOTAL_REQUESTS + 1`): `session_diagnostics_arrays` checks them.

## Solution R.11

**Writing a test** · [`tests::count_and_transitions_on_strings`](../../crates/fastua/src/aggregates.rs#L894)

**Approach, step by step:**

1. Write the `st` closure and the five samples with `let`.
2. Build the `Window` and a `run` closure around `compute`.
3. Write the two `assert_eq!`.
4. Break the code, watch the test fail, undo.

```rust
fn count_and_transitions_on_strings() {
    let st = |t: i64, v: &str| Sample {
        value: Variant::string(v),
        status: status::GOOD,
        source_ts: t * S,
        server_ts: t * S,
    };
    let values = [st(1, "on"), st(2, "on"), st(3, "off"), st(4, "on")];
    let before = st(0, "off");
    let w = Window { before: Some(&before), values: &values, after: None };
    let run = |agg| compute(agg, builtin::STRING, true, &Config::default(), 0, 10 * S, false, 0, &w);
    assert_eq!(run(2352).value, Variant::Int32(4));
    // off -> on, on -> off, off -> on.
    assert_eq!(run(2355).value, Variant::Int32(3));
}
```

How it works:

- **`#[test]` and `#[cfg(test)]`.** The test lives in `mod tests` of `aggregates.rs`, compiled only by `cargo test`. `use super::*` brings in the items of the file, private ones included: `Sample`, `Window`, `compute`, `Config`. That is the advantage of a unit test over an integration test, which can only use the public API.
- **A closure as a factory.** `st` captures nothing; it only avoids repeating the five fields of `Sample` four times. The constant `S` (one second in 100 ns ticks) keeps the times readable.
- **`Window` borrows.** `Window { before: Some(&before), values: &values, after: None }` holds references to the local array and value; they must be declared before the window and outlive it, which they do, being in the same scope. `run` is a closure that captures `w` by reference.
- **The arguments of `compute`.** The aggregate id, the variable's data type (`builtin::STRING`), `stepped` (`true`: a string cannot be interpolated between two samples anyway), the configuration, the interval `[0, 10 s)` as `start` and `end`, `partial` (`false`: the interval is complete) and the timestamp to put on the result (`0`, not checked here).
- **What is checked.** `Count` counts the four good values, whatever their type; `NumberOfTransitions` starts from the value before the interval (`"off"`) and counts the changes: off → on, on → off, off → on, so 3. Comparing whole `Variant`s with `assert_eq!` checks the type too: an `Int32(3)` is not a `UInt32(3)`.
- **A test must be able to fail.** With the old code, which counted `good_values()` (the values convertible to a number), both aggregates returned 0 on strings and this test fails with `left: Int32(0), right: Int32(4)`. Breaking the code on purpose and watching the test fail is the only way to know it tests something; a test that passes on wrong code is worse than none, because it gives confidence it has not earned.

**Common mistakes:**

- Writing a test that would also pass on the old code (for example with Double values): it would not protect against the bug it is meant to guard.
