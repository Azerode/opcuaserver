# Solutions — Module R, Rust for this course

[Statements](../modules/R-rust.md) · The reference solution is the crate [`course/standalone/R/reference`](../standalone/R/reference/src/lib.rs), the crate you build in your own directory: every function is marked with the exercise it belongs to.

## Solution R.1

**Enums and match: what a NodeId is** · [`NodeId::namespace`](../../course/standalone/R/reference/src/node_id.rs#L17), [`NodeId::is_null`](../../course/standalone/R/reference/src/node_id.rs#L24), [`NodeId::as_ns0`](../../course/standalone/R/reference/src/node_id.rs#L35)

**Approach, step by step:**

1. Write `namespace` first: one arm with four alternatives joined by `|`, each binding `ns`, returning `*ns`.
2. Write `as_ns0`: one arm with the literal `0` in the namespace position, one `_` arm returning `None`.
3. Write `is_null`: one arm per kind with the literal namespace 0, then test the identifier; a last `_` arm returns `false`.
4. Run `cargo course check R.1`: the tests try every kind of NodeId in namespace 0 and in other namespaces.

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
- **Why these exist.** In a server, `as_ns0` is on the hot path of every service: method ids, type ids and reference types are numeric nodes of namespace 0, and `if let Some(id) = node.as_ns0()` is a single comparison. fastua's [`NodeId::as_ns0`](../../crates/fastua/src/types.rs#L80) has `#[inline(always)]` above it, which asks the compiler to paste the body at each call. `is_null` follows Part 3's definition of a null NodeId for each identifier type.

**Common mistakes:**

- `NodeId::Numeric(_, 0) => true` in `is_null`: makes `ns=2;i=0` null.
- `_ => 0` in `namespace`: compiles, silently wrong for any future variant.

## Solution R.2

**Moving a value: with_namespace** · [`NodeId::with_namespace`](../../course/standalone/R/reference/src/node_id.rs#L43)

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
- **The caller decides.** A caller that must keep the original writes `id.clone().with_namespace(ns)` (fastua's configuration loader does, in one place), and the clone is then visible in the code. That is the general Rust style: an API that consumes its argument lets the caller choose between giving it away and paying for a copy.
- **The test.** `the_string_is_moved_not_copied` compares the address of the string's bytes before and after the call: a moved `Box<str>` keeps its heap allocation, a cloned one gets a new one.

**Common mistakes:**

- `NodeId::String(_, v) => NodeId::String(ns, v.clone())`: compiles, allocates for nothing.

## Solution R.3

**Option and string matching: security modes and policies** · [`Mode::from_u32`](../../course/standalone/R/reference/src/security.rs#L55), [`Policy::from_uri`](../../course/standalone/R/reference/src/security.rs#L67), [`Policy::uri`](../../course/standalone/R/reference/src/security.rs#L78)

**Approach, step by step:**

1. `Mode::from_u32`: a `match` on the number, three arms and `_ => None`.
2. `Policy::from_uri`: a `match` on the string with the four constants; for anything else, ask `Curve::from_uri` and wrap its result.
3. `Policy::uri`: the reverse `match`, with `Policy::Ecc(c) => c.uri()`.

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
    match uri {
        URI_NONE => Some(Policy::None),
        URI_BASIC256SHA256 => Some(Policy::Basic256Sha256),
        URI_AES128_SHA256_RSAOAEP => Some(Policy::Aes128Sha256RsaOaep),
        URI_AES256_SHA256_RSAPSS => Some(Policy::Aes256Sha256RsaPss),
        _ => Curve::from_uri(uri).map(Policy::Ecc),
    }
}

pub fn uri(self) -> &'static str {
    match self {
        Policy::None => URI_NONE,
        Policy::Basic256Sha256 => URI_BASIC256SHA256,
        Policy::Aes128Sha256RsaOaep => URI_AES128_SHA256_RSAOAEP,
        Policy::Aes256Sha256RsaPss => URI_AES256_SHA256_RSAPSS,
        Policy::Ecc(c) => c.uri(),
    }
}
```

How it works:

- **Constants as patterns.** `URI_NONE` and the others are `const` items of type `&str`; a `match` on a string compares it with each of them in turn. A `let` variable could not be used this way: a name in a pattern that is not a constant would *bind* the value instead of comparing with it.
- **Every arm is an `Option<Policy>`.** The four known policies give `Some(policy)`; the last arm gives whatever the curve table says. (fastua's [`Policy::from_uri`](../../crates/fastua/src/crypto.rs#L81) writes it as `Some(match … { …, _ => return Suite::from_uri(uri).map(Policy::Ecc) })`: a `return` inside an expression has type `!`, "never", which fits wherever a `Policy` is expected.)
- **`map(Policy::Ecc)`.** A tuple-like enum variant is also a function: `Policy::Ecc` has type `fn(Curve) -> Policy`. `Option<Curve>::map(Policy::Ecc)` gives `Some(Policy::Ecc(curve))` or `None`, the same as `.map(|c| Policy::Ecc(c))`.
- **`self` by value.** `Policy` is `Copy` (two words at most), so `uri(self)` costs nothing and the caller keeps its value. The result is `&'static str` because every URI is a constant compiled into the program: there is nothing to own or free.
- **Why `Option`.** Both conversions read values sent by a client (the SecurityPolicyUri of an OpenSecureChannel, the MessageSecurityMode of a request). An unknown value is not a bug of the server but an input to refuse, and `None` forces the caller to answer it with a proper status code.

**Common mistakes:**

- Mapping 0 to `Mode::None`.
- Comparing URIs case-insensitively: OPC UA URIs are compared exactly.

## Solution R.4

**Result and the ? operator** · [`Config::decode`](../../course/standalone/R/reference/src/aggregate.rs#L17), [`Config::encode`](../../course/standalone/R/reference/src/aggregate.rs#L28)

**Approach, step by step:**

1. Write `Ok(Config { … })` with the five fields in wire order, each value being a read followed by `?`.
2. Write `encode` as five writes in the same order.
3. Run the tests: one decodes known bytes, one encodes then decodes, one gives every truncated length.

```rust
pub fn decode(r: &mut Reader) -> DResult<Config> {
    Ok(Config {
        use_server_defaults: r.bool()?,
        treat_uncertain_as_bad: r.bool()?,
        percent_bad: r.u8()?,
        percent_good: r.u8()?,
        sloped_extrapolation: r.bool()?,
    })
}

pub fn encode(&self, w: &mut Writer) {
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
- **The tests.** `decodes_the_five_fields_in_wire_order` gives five distinct bytes, so a field read out of order shows up; `a_truncated_message_is_an_error_not_a_panic` gives 0 to 4 bytes. In fastua, the server decodes the filter's configuration with [`Config::decode`](../../crates/fastua/src/aggregates.rs#L168) and writes it back in the filter result of the response.

**Common mistakes:**

- Reading into local variables in a different order from the struct, then building the struct: correct only if the reads are in wire order.

## Solution R.5

**Implementing a trait: Display for NodeId** · [`fmt`](../../course/standalone/R/reference/src/node_id.rs#L55)

**Approach, step by step:**

1. Compute `ns` with `self.namespace()` and write the prefix if it is not 0, with `?`.
2. `match self` and write the identifier part; the `match` is the last expression, so its value is returned.
3. Run the tests: one text form per kind of NodeId, with and without a namespace.

```rust
fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
    let ns = self.namespace();
    if ns != 0 {
        write!(f, "ns={ns};")?;
    }
    match self {
        NodeId::Numeric(_, v) => write!(f, "i={v}"),
        NodeId::String(_, s) => write!(f, "s={s}"),
        NodeId::Guid(_, g) => write!(f, "g={}", guid_text(g)),
        NodeId::Opaque(_, b) => write!(f, "b={}", b.len()),
    }
}
```

How it works:

- **The trait's contract.** `Display::fmt` receives a `Formatter`, a destination for text, and returns `fmt::Result`, which is `Result<(), fmt::Error>`. Every `write!` returns one; the `?` after the prefix stops at the first failure, and the `match` returns the result of the last `write!` as the function's result (no `;`, so it is the value of the block).
- **What implementing it gives.** `to_string()`, `format!("{id}")`, `println!` and the log lines all go through this one function. `to_string` comes for free because the standard library implements `ToString` for every type that implements `Display`.
- **Inline arguments.** `"ns={ns};"` prints the variable `ns`; this works for plain variable names. A call such as `guid_text(g)` must be passed as an argument to `{}`.
- **Opaque identifiers.** They print as `b=` and the length, not as base64: the output is for logs, and the opaque NodeIds a client could send are arbitrary bytes that would only make log lines long. (The JSON encoding, which must round-trip, writes them in base64 with its own function.)
- **The test.** `text_forms` checks the GUID form `ns=3;g=09087e75-…`, which needs the prefix, the separator and the GUID formatting to be right. In fastua, `NodeId::parse` reads the same text back, and its test checks the round trip.

**Common mistakes:**

- `write!(f, "ns={};", ns);` with a `;` and no `?`: the error is ignored, and clippy warns about an unused `Result`.

## Solution R.6

**Generics and closures: decoding an array** · [`Reader::array`](../../course/standalone/R/reference/src/codec.rs#L73)

**Approach, step by step:**

1. Read the count: `self.length(min_size)?` gives `Option<usize>`; a null array (`None`) returns an empty vector at once.
2. Allocate once with `Vec::with_capacity(n)`.
3. Loop `n` times, call `f(self)?`, push the result.
4. Return `Ok(v)`.

```rust
pub fn array<T>(&mut self, min_size: usize, mut f: impl FnMut(&mut Self) -> DResult<T>) -> DResult<Vec<T>> {
    let Some(n) = self.length(min_size)? else { return Ok(Vec::new()) };
    let mut out = Vec::with_capacity(n);
    for _ in 0..n {
        out.push(f(self)?);
    }
    Ok(out)
}
```

How it works:

- **Generic over the element.** `T` is whatever `f` decodes: a `u32` for a list of ids (`r.array(4, |r| r.u32())`), a `bool` in the tests, a tuple for the elements of a TranslateBrowsePaths path in fastua. The compiler makes one copy of `array` per closure, with the closure's body inlined into the loop, so a generic helper costs the same as writing the loop at each call site.
- **`FnMut` and `mut f`.** `FnMut` is the trait of closures that may modify what they captured (for example a counter: the test `the_closure_can_change_what_it_captures` counts its calls); calling one needs mutable access to it, so the parameter is declared `mut`. A caller can still pass a closure that changes nothing. (`Fn` would forbid modification; `FnOnce` would allow only one call.)
- **Passing `self` to the closure.** Inside the method, `self` is a `&mut Reader`. Passing it to `f(self)` lends it to the closure for the duration of that call only ("reborrowing"); when the call returns, the method can use `self` again for the next element.
- **One allocation, bounded.** `length(min_size)` has already refused a count that cannot fit in the remaining bytes, so `with_capacity(n)` cannot be turned into a huge allocation by a hostile count, and the vector never grows inside the loop. A null array (`None`) and an empty one both give an empty vector, which is what every caller wants. (`Vec::new()` does not allocate.) fastua's version writes `self.length(min_size)?.unwrap_or(0)`, which does the same in one line.
- **Error propagation.** The `?` after `f(self)` stops at the first element that fails to decode; the partly filled vector is dropped (freed) automatically.

**Common mistakes:**

- Declaring `f` without `mut`: calling an `FnMut` needs mutable access, so the compiler refuses.

## Solution R.7

**Iterators and lifetimes: finding a property** · [`Node::property`](../../course/standalone/R/reference/src/address_space.rs#L43)

**Approach, step by step:**

1. Start from `self.refs.iter()`.
2. `filter` on `r.forward && r.type_id == HAS_PROPERTY`.
3. `map` each reference to `space.node(r.target)`.
4. `find` the node whose BrowseName is `(0, name)`.

```rust
pub fn property<'a>(&self, space: &'a AddressSpace, name: &str) -> Option<&'a Node> {
    self.refs
        .iter()
        .filter(|r| r.forward && r.type_id == HAS_PROPERTY)
        .map(|r| space.node(r.target))
        .find(|n| n.browse_name.ns == 0 && &*n.browse_name.name == name)
}
```

How it works:

- **Lazy chain.** `iter()` yields `&Ref`; `filter` keeps the forward HasProperty references; `map` turns each into the target `&Node`; `find` pulls items until one matches and returns it in `Some`, or `None` at the end. Nothing is collected: no vector, no allocation, and the iteration stops at the first match.
- **`&*` on a `Box<str>`.** `n.browse_name.name` is a `Box<str>`. `*` gives the `str` inside and `&` borrows it, giving a `&str` that can be compared with `name`. (`n.browse_name.name.as_ref() == name` would do the same.)
- **The lifetime.** Without annotations, the compiler would assume the result borrows from `self` (the rule for methods). The signature says instead that it borrows from `space`: the nodes live in the address space, `self` is only where the search starts. The caller can therefore keep the property after it stops using the node it started from, as long as the address space is alive: the test `the_result_borrows_from_the_space_not_from_the_node` drops the starting node and keeps the property.
- **Where it is used.** In fastua, `Node::eu_range` calls `self.property(space, "EURange")?` to find the engineering range of a variable; the `?` works on `Option` and returns `None` when there is no such property. The percent deadband of a monitored item converts a percentage into an absolute change with that range, which fastua's test `percent_deadband_uses_eu_range` checks.

**Common mistakes:**

- Comparing only the name, not the namespace: a property `2:EURange` from a user file would be taken for the standard one (node 2 of the test).

## Solution R.8

**Sharing between threads: a Mutex that survives a panic** · [`History::lock`](../../course/standalone/R/reference/src/history.rs#L43)

**Approach, step by step:**

1. Lock, with `unwrap_or_else(|e| e.into_inner())` to survive poisoning; keep the guard in a `mut` variable.
2. Call `self.drain(&mut st)`: `&mut st` gives `&mut Store` through the guard.
3. Return the guard.

```rust
pub fn lock(&self) -> MutexGuard<'_, Store> {
    let mut st = self.store.lock().unwrap_or_else(|e| e.into_inner());
    self.drain(&mut st);
    st
}
```

How it works:

- **The guard.** `Mutex::lock` returns a `LockResult<MutexGuard<Store>>`. The guard dereferences to the `Store` and unlocks the mutex in its `Drop`, when the caller is done with it. The function returns the guard itself, so the lock is held exactly as long as the caller keeps it, and cannot be forgotten.
- **Poisoning.** `lock()` returns `Err(PoisonError)` if another thread panicked while it held the lock. `PoisonError::into_inner()` gives the guard anyway. `unwrap_or_else(|e| e.into_inner())` therefore never panics: a panic in one request (a bug) does not turn into a panic in every later request that reads this variable's history.
- **`'_` in the return type.** The guard borrows the mutex, which lives in `self`; `'_` tells the compiler to tie the guard's lifetime to `&self`, so the `History` cannot be dropped while the guard is alive.
- **Draining under the lock.** Values written since the last read are still in the staging area. Moving them into the store before handing the guard out means every reader sees all the values written before it took the lock, while writers only take the short lock of the staging area, never the store's. (fastua's staging area is lock-free, module 11 §2.2.)

**Common mistakes:**

- `self.store.lock().unwrap()`: works until the first panic, then panics forever; the test `the_history_survives_a_panic_while_locked` catches it.

## Solution R.9

**Collections and Arc: the table of conditions** · [`Alarms::upsert`](../../course/standalone/R/reference/src/alarms.rs#L96), [`Alarms::retain`](../../course/standalone/R/reference/src/alarms.rs#L110), [`Alarms::get`](../../course/standalone/R/reference/src/alarms.rs#L116)

**Approach, step by step:**

1. `upsert`: lock once; look the id up; if the kind and source match, update and return it with `false`; otherwise build, insert and return with `true`.
2. `retain`: collect `keep` into a `HashSet` of references, then `retain` on the map.
3. `get`: lock, `get`, `cloned`.

```rust
pub fn upsert(&self, id: NodeId, source: NodeId, source_name: &str, cfg: AlarmConfig) -> (Arc<Condition>, bool) {
    let mut map = self.lock();
    if let Some(c) = map.get(&id) {
        if c.type_id() == cfg.type_id() && c.source == source {
            c.set_config(cfg);
            return (c.clone(), false);
        }
    }
    let c = Arc::new(Condition::new(id.clone(), source, source_name, cfg));
    map.insert(id, c.clone());
    (c, true)
}

pub fn retain(&self, keep: &[NodeId]) {
    let keep: HashSet<&NodeId> = keep.iter().collect();
    self.lock().retain(|id, _| keep.contains(id));
}

pub fn get(&self, id: &NodeId) -> Option<Arc<Condition>> {
    self.lock().get(id).cloned()
}
```

How it works:

- **One lock for the whole upsert.** `let mut map = self.lock();` keeps the guard in a variable, so the lookup and the insert happen under the same lock. Calling `self.lock()` twice (once to look, once to insert) would let another thread change the map in between.
- **`if let Some(c) = map.get(&id)`.** `get` borrows the key (`&id`), so `id` is still ours afterwards and can be moved into `insert`. `c` is a `&Arc<Condition>` borrowed from the map.
- **Update in place.** `set_config` takes `&self`: the condition changes its own configuration behind its internal lock (interior mutability). This is why a reload keeps the alarm's state (acknowledged here; active, acknowledged and comments in fastua) and everyone holding the `Arc` sees the new limits.
- **`c.clone()` is `Arc::clone`.** It increments the reference count and returns a second pointer to the same condition; nothing is copied. The tuple `(Arc<Condition>, bool)` is owned, so it can leave the function while the guard is dropped.
- **Replace when the kind changed.** If the type (for example limit alarm → off-normal alarm) or the source changed, the old state means nothing for the new alarm: a new `Condition` is built and `insert` replaces the old entry. The old `Arc` is dropped from the map; the condition itself is freed when the last holder lets go of it.
- **`retain` with a set.** `keep.iter().collect()` into `HashSet<&NodeId>` makes each membership test O(1), so `retain` is linear in the size of the map. The set holds references, so no NodeId is cloned; it lives only during the call. `self.lock().retain(…)` takes the guard as a temporary: it is dropped at the end of the statement.
- **`get` returns an owned `Arc`.** `Option<&Arc<Condition>>` cannot leave the function, because the reference points into the map, which is only reachable through the guard. `.cloned()` clones the `Arc` inside the `Option`. The caller can then use the condition without holding the map's lock, so an Acknowledge never blocks a reload for long.
- **The tests.** `upsert_creates_then_updates_in_place` acknowledges a condition, upserts it again with new limits, and checks that it is the same `Arc` (`Arc::ptr_eq`) and still acknowledged. `concurrent_upserts_of_the_same_id_create_one_condition` runs eight threads at once: with two separate locks, two of them could both create the condition. In fastua, [`Alarms::upsert`](../../crates/fastua/src/alarms.rs#L946) also gives each condition the event bus, and the Acknowledge method finds conditions with `get`.

## Solution R.10

**Atomics: ids and counters without a lock** · [`Ids::next_id`](../../course/standalone/R/reference/src/diagnostics.rs#L48), [`count_request`](../../course/standalone/R/reference/src/diagnostics.rs#L77)

**Approach, step by step:**

1. Write `next_id` as a `loop` around `fetch_add(1, Relaxed)` that returns the first non-zero value.
2. For `count_request`, find the session with `let … else`, take the counters array, increment the totals, then the per-service pair if the type has a slot.

```rust
pub fn next_id(&self) -> u32 {
    loop {
        let id = self.next.fetch_add(1, Ordering::Relaxed);
        if id != 0 {
            return id;
        }
    }
}

pub fn count_request(session: Option<&Session>, auth_token: u32, type_id: &NodeId, result: Result<(), u32>) {
    let Some(s) = session.filter(|s| s.token == auth_token) else { return };
    let c = &s.counters;
    c[TOTAL_REQUESTS].fetch_add(1, Ordering::Relaxed);
    if result.is_err() {
        c[TOTAL_REQUESTS + 1].fetch_add(1, Ordering::Relaxed);
    }
    if result == Err(BAD_USER_ACCESS_DENIED) {
        c[UNAUTHORIZED_REQUESTS].fetch_add(1, Ordering::Relaxed);
    }
    if let Some(i) = type_id.as_ns0().and_then(service_slot) {
        c[2 * i].fetch_add(1, Ordering::Relaxed);
        if result.is_err() {
            c[2 * i + 1].fetch_add(1, Ordering::Relaxed);
        }
    }
}
```

How it works:

- **`fetch_add` returns the old value.** The counter starts at 1, so the first caller gets 1 and leaves 2. The read and the write are one indivisible operation: two threads that call it together get two different values, without a lock and without waiting. The test `ids_are_unique_across_threads` takes 80 000 ids from eight threads and finds no duplicate.
- **The loop skips 0.** After 2³² ids the counter wraps to 0; 0 means "no channel" or "no subscription" in OPC UA. The loop simply takes the next value; it runs a second time once every four billion ids. `Ids::starting_at(u32::MAX)` lets the test reach the wrap at once.
- **`Relaxed` is enough.** No other data is published through the id: the channel or subscription is built by the thread that got the id, and shared later through other synchronisation (a `Mutex`, an `Arc`). Only the uniqueness of the value matters, which every ordering guarantees. The same goes for the counters: each must be exact, and nothing is read through them.
- **`let … else`.** `let Some(s) = … else { return };` binds `s` when the pattern matches and leaves the function otherwise. `Option::filter` keeps the session only if its token matches the request's, so a request without a session (or for another session) is not counted.
- **An array of atomics.** `[AtomicU32; COUNTERS]` is built with `std::array::from_fn(|_| AtomicU32::new(0))`, since atomics are not `Copy`. Indexing gives a `&AtomicU32`, and `fetch_add` works through that shared reference: interior mutability, the same as R.9's `set_config`, but per counter instead of behind a lock.
- **The layout.** For service slot `i`, `2 * i` counts the requests and `2 * i + 1` the errors, which is the order of the `ServiceCounterDataType` pairs (totalCount, errorCount) in SessionDiagnosticsDataType; the totals come after. Writing the diagnostics later is then a loop over the array.
- **`and_then`.** `type_id.as_ns0()` gives `Option<u32>`; `and_then(service_slot)` applies a function that itself returns an `Option`, and gives `None` if either step does. A service that is not in the list (GetEndpoints or CreateSession, for example) only updates the totals.
- **Comparing a `Result`.** `result == Err(BAD_USER_ACCESS_DENIED)` works because `Result<(), u32>` implements `PartialEq`: it compares the variant and the code in one expression.
- **In fastua.** [`Server::next_channel_id`](../../crates/fastua/src/server.rs#L597) and [`count_request`](../../crates/fastua/src/services/mod.rs#L231) are the same code; `count_request` there is marked `#[cold]` and `#[inline(never)]`, which tell the compiler that it is rarely called (it runs only with `--session-diagnostics`), so it stays out of the hot path of the service dispatch.

**Common mistakes:**

- Forgetting the error counters (`2 * i + 1`, `TOTAL_REQUESTS + 1`): `counts_totals_errors_and_services` checks them.

## Solution R.11

**Writing a test** · [`count_and_transitions_on_strings`](../../course/standalone/R/reference/src/aggregate.rs#L59)

**Approach, step by step:**

1. Add the `tests` module at the bottom of `aggregate.rs`, with `use super::*`.
2. Build the values, compute the expected results by hand, write the `assert_eq!`.
3. Run `cargo course check R.11`, then break the function, watch the test fail, undo.

```rust
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn count_and_transitions_on_strings() {
        let values = ["on", "on", "off", "on"];
        assert_eq!(count_and_transitions(Some("off"), &values), (4, 3));
        assert_eq!(count_and_transitions(None, &values), (4, 2));
        assert_eq!(count_and_transitions(Some("off"), &[]), (0, 0));
    }
}
```

How it works:

- **`#[test]` and `#[cfg(test)]`.** The test lives in `mod tests` of `aggregate.rs`, compiled only by `cargo test`. `use super::*` brings in the items of the file, private ones included. That is the advantage of a unit test over an integration test (like the course's tests of the other exercises), which can only use the public API.
- **What is checked.** `Count` counts the four values, whatever their type; `NumberOfTransitions` starts from the value before the interval (`"off"`) and counts the changes: off → on, on → off, off → on, so 3. Without a value before the interval, the first `"on"` has nothing to change from: 2. The empty case checks that nothing is counted out of nothing. Comparing whole tuples with `assert_eq!` prints both sides when it fails: `left: (0, 3), right: (4, 3)` says at once which aggregate is wrong.
- **How `check` runs it.** `cargo course check R.11` runs `cargo test --lib -- --exact aggregate::tests::count_and_transitions_on_strings` in your crate, and passes only if exactly that test ran and passed: a test with another name would run zero tests, which `cargo test` reports as a success.
- **A test must be able to fail.** With the bug fastua once had (counting only the values convertible to a number), `count` is 0 on strings and this test fails. Breaking the code on purpose and watching the test fail is the only way to know it tests something; a test that passes on wrong code is worse than none, because it gives confidence it has not earned. fastua's own test, [`count_and_transitions_on_strings`](../../crates/fastua/src/aggregates.rs#L894), does the same through the full aggregate machinery (samples with timestamps and status codes, a time window).

**Common mistakes:**

- Writing a test that would also pass on the old code (for example with numeric strings such as `"1"`, `"2"`): it would not protect against the bug it is meant to guard.
