# Solutions — Module R, Rust for this course

[Statements](../modules/R-rust.md) · `cargo course solution <id>` prints the reference code.

## Solution R.1

**Enums and match: what a NodeId is** · [`NodeId::namespace`](../../crates/fastua/src/types.rs#L48), [`NodeId::is_null`](../../crates/fastua/src/types.rs#L64), [`NodeId::as_ns0`](../../crates/fastua/src/types.rs#L76)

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

## Solution R.2

**Moving a value: with_namespace** · [`NodeId::with_namespace`](../../crates/fastua/src/types.rs#L54)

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

- **Moving out of `self`.** Because the method owns `self`, `match self` takes it apart by value: in the `String` arm, `v` is the `Box<str>` itself, moved out of the old NodeId and into the new one. No byte of the string is copied, and no memory is allocated or freed; only the 8-byte pointer and length move.
- **With `&self`** the arm would only get a `&Box<str>`, and building a new NodeId would need `v.clone()`: a new allocation and a copy of the string, for every node of every configuration file loaded.
- **The caller decides.** The loader writes `it.node_id.clone().with_namespace(ns)` where it must keep the original, and the clone is then visible in the code. That is the general Rust style: an API that consumes its argument lets the caller choose between giving it away and paying for a copy.
- **The test.** `namespaces_are_stable_and_values_survive` builds an address space from two configuration files, then rebuilds it with one file removed and one added, and checks that each file's nodes are found in the namespace assigned to it, and that a file that stays keeps its namespace and its values.

## Solution R.3

**Option and string matching: security modes and policies** · [`Mode::from_u32`](../../crates/fastua/src/crypto.rs#L52), [`Policy::from_uri`](../../crates/fastua/src/crypto.rs#L76), [`Policy::uri`](../../crates/fastua/src/crypto.rs#L97)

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

## Solution R.4

**Result and the ? operator** · [`Config::decode`](../../crates/fastua/src/aggregates.rs#L110), [`Config::encode`](../../crates/fastua/src/aggregates.rs#L120)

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
- **The test.** `aggregate_filter_on_monitored_items` creates monitored items with an AggregateFilter. The server decodes the filter's configuration here and writes it back with `encode` in the filter result of the response (`sub_services.rs`); the test client encodes its own with the same function.

## Solution R.5

**Implementing a trait: Display for NodeId** · [`NodeId::fmt`](../../crates/fastua/src/types.rs#L120)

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

## Solution R.6

**Generics and closures: decoding an array** · [`Reader::array`](../../crates/fastua/src/codec.rs#L416)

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

## Solution R.7

**Iterators and lifetimes: finding a property** · [`Node::property`](../../crates/fastua/src/address_space.rs#L106)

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

## Solution R.8

**Sharing between threads: a Mutex that survives a panic** · [`History::lock`](../../crates/fastua/src/history.rs#L196)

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
