# Module R — Rust for this course

This module teaches the Rust needed by the rest of the course, using the repository's own code as examples. It is written for someone who already programs in another language (C, C++, Java, C#, Python, Go…) but has never written Rust. It does not cover the whole language: only what fastua uses, in the order you will meet it. Each section ends with a pointer to the chapter of [The Rust Programming Language](https://doc.rust-lang.org/book/) (the "Rust Book") that covers it in more depth, if you want it; you do not need to read the book first.

| | |
|---|---|
| **Code** | [`types.rs`](../../crates/fastua/src/types.rs), [`codec.rs`](../../crates/fastua/src/codec.rs), [`crypto.rs`](../../crates/fastua/src/crypto.rs), [`aggregates.rs`](../../crates/fastua/src/aggregates.rs), [`address_space.rs`](../../crates/fastua/src/address_space.rs), [`history.rs`](../../crates/fastua/src/history.rs) |
| **Documentation** | [The Rust Programming Language](https://doc.rust-lang.org/book/), [Rust by Example](https://doc.rust-lang.org/rust-by-example/), [standard library](https://doc.rust-lang.org/std/) |
| **Exercises** | R.1 to R.11 · [solutions](../solutions/R-rust.md) |
| **Prerequisite** | Programming in another language |

## Learning goals

After this module you can:

- build the project, run its tests and read the compiler's errors;
- read and write structs, enums, `match`, `Option` and `Result`;
- explain ownership, moves and borrows, and why `&str`, `String` and `Box<str>` all exist;
- implement a trait, write a generic function that takes a closure, and chain iterators;
- read a lifetime in a signature (`Reader<'a>`, `fn property<'a>`);
- share data between threads with `Arc`, `Mutex` and atomics, and recognise `unsafe` and macros when you meet them.

## 1. Tools

Install Rust with [rustup](https://rustup.rs/): it installs the compiler (`rustc`), the build tool and package manager (`cargo`), the formatter (`cargo fmt`) and the linter (`cargo clippy`). In the repository:

```sh
cargo build --release        # compile the server (the first build takes a few minutes)
cargo test -p fastua         # run every test of the fastua crate
cargo test -p fastua --lib codec::tests   # only the unit tests whose path starts with codec::tests
cargo course list R          # the exercises of this module
```

A **crate** is a compilation unit (a library or a program); `crates/fastua` is one, described by its `Cargo.toml`, which also lists its dependencies (the other crates it uses, downloaded by cargo). Each `.rs` file of `src/` is a **module**; `lib.rs` declares them with `mod codec;` and so on. An item is private to its module unless marked `pub` (or `pub(crate)`, visible in the whole crate). `use crate::types::NodeId;` brings a name into scope.

Use an editor with [rust-analyzer](https://rust-analyzer.github.io/) (VS Code, Zed, RustRover, Neovim…): it shows the type of every expression and the errors as you type, which helps more than anything else when you start.

**The compiler is your teacher.** Rust refuses many programs that other languages accept, and it explains why. Read the whole error: it names the rule, points at the lines involved and often suggests the fix. `rustc --explain E0502` gives a longer explanation of any error code.

Rust Book: "Getting Started", "Managing Growing Projects with Packages, Crates, and Modules".

## 2. Values, types and functions

```rust
let n = 5;               // immutable; type inferred (i32)
let mut pos: usize = 0;  // mutable, with an explicit type
pos += n as usize;       // conversions between number types are explicit, with `as`
```

Variables are immutable unless declared `mut`. Integer types say their size and sign: `u8`, `u16`, `u32`, `u64` (unsigned), `i8` to `i64` (signed), `usize` (unsigned, the size of a pointer: indexes and lengths). Floats are `f32` and `f64`, booleans `bool`. There is no implicit conversion: `x as u32` converts (and truncates or wraps if needed), `u32::try_from(x)` converts with a check. Arithmetic that overflows panics in a debug build; `wrapping_add`, `checked_add` and `saturating_mul` say explicitly what should happen, and fastua uses them where a value comes from the network.

A function names the type of each argument and of its result. Almost everything is an **expression**: the last expression of a block, without `;`, is its value, so most functions have no `return`.

```rust
pub fn is_good(code: u32) -> bool {
    code & 0xC000_0000 == 0
}
```

That is [`is_good`](../../crates/fastua/src/types.rs#L679) from `types.rs`. `if` is an expression too: `let x = if a { 1 } else { 2 };`.

Rust Book: "Common Programming Concepts".

## 3. Structs, methods and enums

A **struct** groups named fields; an `impl` block gives it methods. The first parameter of a method says how it uses the value: `&self` reads it, `&mut self` modifies it, `self` consumes it.

```rust
pub struct Reader<'a> {
    buf: &'a [u8],
    pos: usize,
}

impl<'a> Reader<'a> {
    pub fn remaining(&self) -> usize {
        self.buf.len() - self.pos
    }
}
```

That is the start of [`Reader`](../../crates/fastua/src/codec.rs#L28) (the `'a` is explained in section 5). A function in an `impl` without `self`, such as `Reader::new(buf)`, is an associated function: Rust's constructors are ordinary functions, by convention named `new`.

An **enum** is a type whose value is one of several variants, and each variant can carry data. It is how fastua represents a NodeId, which is a namespace plus one of four kinds of identifier:

```rust
pub enum NodeId {
    Numeric(u16, u32),
    String(u16, Box<str>),
    Guid(u16, [u8; 16]),
    Opaque(u16, Box<[u8]>),
}
```

**`match`** takes a value apart by its variant. It must cover every case (the compiler checks), and each arm can bind the data to names, test literal values, combine patterns with `|`, and end with `_` for "anything else":

```rust
match self {
    NodeId::Numeric(0, v) => Some(*v),   // only namespace 0; binds the id to v
    _ => None,
}
```

`#[derive(Clone, PartialEq, Eq, Debug)]` above a type asks the compiler to write the obvious implementation of those traits (copy, compare, print for debugging); section 6 explains traits. `if let NodeId::Numeric(ns, id) = x { … }` and `let NodeId::Numeric(ns, id) = x else { return … };` are shorter forms of a `match` with one interesting case.

Rust Book: "Using Structs to Structure Related Data", "Enums and Pattern Matching".

## 4. Option and Result: no null, no exceptions

Rust has no null pointer and no exceptions. A value that may be absent is an `Option<T>`: `Some(value)` or `None`. An operation that may fail returns a `Result<T, E>`: `Ok(value)` or `Err(error)`. Both are ordinary enums from the standard library, so the compiler forces you to handle the missing case before you can use the value.

```rust
pub fn from_u32(v: u32) -> Option<Mode> {
    match v {
        1 => Some(Mode::None),
        2 => Some(Mode::Sign),
        3 => Some(Mode::SignAndEncrypt),
        _ => None,
    }
}
```

The **`?` operator** propagates failure: `let b = r.u8()?;` gives the byte if `r.u8()` returned `Ok`, and otherwise returns the `Err` from the current function at once. It works on `Option` the same way (`None` is returned). A decoder is then a list of reads with a `?` after each, and a truncated message stops the decoding at the first missing byte. In `codec.rs`, `DResult<T>` is a short name (a type alias) for `Result<T, DecodeError>`.

Useful methods you will see everywhere: `map` (transform the value inside), `ok_or(e)` (turn an `Option` into a `Result`), `unwrap_or(default)`, `and_then`, `is_some_and(|x| …)`. `unwrap()` takes the value and **panics** (crashes the thread) if there is none; fastua uses it only where the value cannot be missing, and never on data that comes from a client.

Rust Book: "Error Handling".

## 5. Ownership and borrowing

This is the part of Rust that has no equivalent in most languages, and the reason it needs no garbage collector.

**Every value has one owner**, a variable or a field. When the owner goes out of scope, the value is freed (its `Drop` runs). Assigning a value or passing it to a function **moves** it: the old variable can no longer be used. Small plain values (integers, `bool`, `[u8; 16]`, and types marked `Copy`) are copied instead. To duplicate a value that owns memory, call `.clone()` explicitly.

```rust
let id = NodeId::String(2, "Pump".into());
let moved = id;              // `id` is moved: using it now is a compile error
let copy = moved.clone();    // an explicit copy of the string
```

**Borrowing** uses a value without taking it: `&x` is a shared reference (read only, as many as you want at the same time), `&mut x` an exclusive one (read and write, only one at a time, and no shared one meanwhile). The compiler checks these rules (the "borrow checker"), which rules out data races and use-after-free at compile time.

Strings come in several forms, all UTF-8:

| Type | Owns its memory | Can grow | Typical use |
|---|---|---|---|
| `&str` | no, borrows | no | function arguments, slices of a buffer, string literals |
| `String` | yes | yes | building text (`format!`) |
| `Box<str>` | yes | no | a string stored in a long-lived structure: 16 bytes instead of 24 |

The same goes for bytes: `&[u8]` (a **slice**, a borrowed view of part of an array or vector: pointer and length), `Vec<u8>` (owned, growable), `Box<[u8]>` (owned, fixed). `&buf[2..6]` is the slice of bytes 2 to 5. Indexing out of bounds panics; `buf.get(i)` returns an `Option`.

A **lifetime** names how long a borrow is valid. Most of the time the compiler infers it. It appears when a struct holds a reference, as in `Reader<'a>`: the reader borrows a buffer `buf: &'a [u8]`, and `take(n) -> &'a [u8]` returns a slice of that same buffer. The decoded strings of a request are therefore views into the receive buffer: no copy, and the compiler guarantees the buffer is not reused while they are alive. That is a large part of why fastua decodes a request without allocating.

Rust Book: "Understanding Ownership", "Validating References with Lifetimes".

## 6. Traits and generics

A **trait** is a set of methods that types can implement, like an interface. The standard library defines many that the language itself uses: `Display` (how `{}` prints a value), `Debug` (`{:?}`), `Clone`, `PartialEq` (`==`), `Hash`, `From` (conversions, and what `?` uses to convert errors), `Drop`, `Iterator`.

```rust
impl fmt::Display for NodeId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        // write!(f, "…") writes into the formatter, and returns a fmt::Result
    }
}
```

Once `Display` is implemented, `format!("{id}")`, `println!("{id}")` and `id.to_string()` all work.

A **generic** function works for any type that meets its bounds: `fn largest<T: PartialOrd>(items: &[T]) -> &T`. `impl Trait` in argument position is a short form: `f: impl FnMut(&mut Self) -> DResult<T>` means "any closure (or function) that can be called with a reader and returns a decoded T". The compiler generates one copy of the generic function per type it is used with (monomorphisation), so there is no runtime cost.

Rust Book: "Generic Types, Traits, and Lifetimes".

## 7. Closures and iterators

A **closure** is an anonymous function that can use the variables around it: `|x| x * 2`, `|s| s.status == GOOD`. fastua uses them constantly for small helpers inside a function (`let fail = |code| …;`).

An **iterator** produces values one at a time. `v.iter()` gives references to the elements of a vector, `0..n` the integers, `text.bytes()` the bytes of a string. **Adapters** build a new iterator from one: `map`, `filter`, `filter_map`, `enumerate`, `skip`, `rev`, `chain`. **Consumers** run it: `find` (first match, as an `Option`), `any`, `all`, `count`, `sum`, `fold`, `position`, `collect` (into a `Vec`, a `String`, a `HashMap`…). Nothing runs until a consumer asks, and the compiler turns the chain into a plain loop: iterators cost the same as a hand-written `for`.

```rust
let names: Vec<&str> = refs.iter().filter(|r| r.forward).map(|r| r.name()).collect();
```

`for x in iter { … }` is the loop form. A `while let Some(x) = queue.pop_front() { … }` loop runs while a value comes out.

Rust Book: "Functional Language Features: Iterators and Closures".

## 8. Collections

- `Vec<T>`: a growable array. `push`, `pop`, `len`, `clear` (keeps the memory, which fastua uses to avoid allocating again), `Vec::with_capacity(n)`, `swap_remove(i)` (removes in O(1) by moving the last element into the hole).
- `VecDeque<T>`: a ring buffer, push and pop at both ends (the publish request queue).
- `HashMap<K, V>`: a hash table. fastua uses it with its own fast hasher, `FxHasher`, because the default one is designed to resist attacks and is slower.
- `Box<T>`: one value on the heap. Used to keep an enum small when one variant is large (`Variant::NodeId(Box<NodeId>)`).

Rust Book: "Common Collections".

## 9. Threads and shared state

`std::thread::spawn(move || { … })` starts a thread that runs a closure; `move` makes the closure take ownership of what it uses. To share data between threads:

- **`Arc<T>`** (atomically reference-counted pointer) gives several owners to one immutable value; it is freed when the last `Arc` goes away. The address space snapshot is shared this way.
- **`Mutex<T>`** protects mutable data: `m.lock()` returns a **guard** that gives access to the data and unlocks the mutex when it is dropped, at the end of its scope. You cannot reach the data without the lock: the type system enforces it.
- **Atomics** (`AtomicU64`, `AtomicBool`…) are single values that threads can read and update without a lock (`load`, `store`, `fetch_add`, `swap`), with an `Ordering` that says what other memory the operation synchronises. `Relaxed` is enough for a counter; `Acquire`/`Release` pair up to publish data from one thread to another.

If a thread panics while holding a lock, the mutex becomes **poisoned**: the next `lock()` returns an error that holds the guard anyway. The `Send` and `Sync` marker traits, which the compiler checks, say which types may be moved to or shared with another thread; this is how Rust rules out data races.

Rust Book: "Fearless Concurrency".

## 10. Macros and unsafe, in brief

A name followed by `!` is a **macro**: code that writes code at compile time. You will use `format!`, `write!`, `vec!`, `assert_eq!`, `matches!` (does a value match a pattern), `todo!()` (panics with "not yet implemented": the runner puts it in the functions you write). `codec.rs` defines its own with `macro_rules!`: `read_le!(u32, u32)` generates the `Reader::u32` method, and the same for the other integer types.

**`unsafe`** marks a block where the programmer, not the compiler, guarantees memory safety: calling C functions (the `libc` system calls in `net.rs`), raw pointer copies, reading shared memory the borrow checker cannot follow. fastua has a few, each with a `// SAFETY:` comment that states why it is sound. You will not write any in this course.

Rust Book: "Macros" and "Unsafe Rust", in "Advanced Features".

## 11. Tests

A test is a function marked `#[test]`, usually in a `mod tests` at the bottom of the file, compiled only for tests (`#[cfg(test)]`). It passes when it returns without panicking; `assert!(cond)` and `assert_eq!(a, b)` panic with a message otherwise. The files of `crates/fastua/tests/` are **integration tests**: each is a separate program that uses the crate from outside, and most of fastua's start a real server and talk to it with the test client. `cargo test -p fastua --lib name` runs the unit tests whose path contains `name`; `cargo test -p fastua --test file name` the tests of one integration file.

Rust Book: "Writing Automated Tests".

## 12. Exercises

Each exercise is a small function of the repository that uses one idea of this module. Start it, write the body, check it, then compare with the [solutions](../solutions/R-rust.md):

```bash
cargo course start R.1
# … write the code …
cargo course check R.1
cargo course reset R.1   # put the original back
```

Blanking these functions breaks many tests at once (most of the server uses NodeIds), which is expected: only the tests named under "Validate" matter.

### Concepts and exercises

Each concept of this module and the exercises where you write its code.

| Concept | Section | Exercises |
|---|---|---|
| Cargo, building and running tests | §1, §11 | every exercise (`cargo course check`) |
| Integers, floats, `bool`, functions, `let`, shadowing | §2 | R.1, R.4 |
| Structs, `impl` blocks, methods and `self` | §3 | R.1, R.2, R.7 |
| Enums with data and `match` (literals, `|`, bindings) | §3 | R.1, R.3, R.5 |
| `Option`: `map`, `filter`, `and_then`, `cloned`, `let … else` | §4 | R.3, R.9, R.10 |
| `Result` and the `?` operator | §4 | R.4, R.5, R.6 |
| Ownership and moves (`self` by value) | §5 | R.2 |
| Borrowing, `&` and `&mut`, references inside a `match` | §5 | R.1, R.6, R.9 |
| Lifetimes in signatures | §5 | R.7, R.8 |
| Traits: implementing one (`Display`) | §6 | R.5 |
| Generics and closure parameters (`impl FnMut`) | §6, §7 | R.6 |
| Closures and iterator chains (`filter`, `map`, `find`, `collect`) | §7 | R.7, R.9, R.11 |
| `Vec`, `Vec::with_capacity` | §8 | R.6 |
| `HashMap` (`get`, `insert`, `retain`) and `HashSet` | §8 | R.9 |
| `Box<str>` | §8 | R.2, R.7 |
| `Arc` and shared ownership | §9 | R.9 |
| `Mutex`, guards and poisoning | §9 | R.8, R.9 |
| Atomics, `fetch_add`, `Ordering::Relaxed`, interior mutability | §9 | R.10 |
| Macros (`write!`, `assert_eq!`, `todo!`) | §10 | R.5, R.11 |
| `unsafe` | §10 | reading only: the course never asks you to write it |
| Writing a unit test, and checking that it can fail | §11 | R.11 |

### Exercise R.1

**Enums and match: what a NodeId is** · ★☆☆ · `types.rs`

Write three methods of `NodeId` (the enum of section 3) with `match`:

- `namespace(&self) -> u16`: the namespace of any variant. One arm can cover all four variants with `|`, as long as each binds the namespace to the same name.
- `is_null(&self) -> bool`: true for the "null" NodeId of each kind, which is in namespace 0 and has a zero or empty identifier: `Numeric(0, 0)`, an empty `String`, a GUID of sixteen zero bytes, an empty `Opaque`. Everything else is not null.
- `as_ns0(&self) -> Option<u32>`: `Some(id)` for a numeric NodeId of namespace 0, `None` otherwise. Patterns can contain literals: `NodeId::Numeric(0, v)` matches only namespace 0.

In a `match self` where `self` is `&NodeId`, the bindings are references (`v: &u32`): write `*v` to get the number.

**Why it matters.** A NodeId names every node of the server, and almost every request carries several. `namespace` and `as_ns0` are called on each of them (to find the node, to recognise a service or a reference type), so they must be correct and cheap. `is_null` decides whether a client left an optional NodeId empty.

**Before you start**, read:

- section 3 of this page (enums and `match`), and the definition of `enum NodeId` at the top of `types.rs`: four variants, each with the namespace (`u16`) first and the identifier second;
- section 4 (`Option`), for the return type of `as_ns0`.

**Pitfalls:**

- Forgetting that the null rule applies only in namespace 0: `NodeId::Numeric(2, 0)` is **not** null.
- Writing `NodeId::Numeric(ns, v) => v` in `as_ns0`: `v` is a `&u32` there, and `Some(v)` would not have the type `Option<u32>`; write `Some(*v)`.
- Adding a `_ =>` arm to `namespace`: it compiles, but it hides the error the compiler would give if a fifth variant were added one day.

**When you are done.** Run `cargo course solution R.1` and compare: the reference has one arm in `namespace`, five in `is_null`, two in `as_ns0`.

Validate: `cargo test -p fastua --lib types::tests::parse_node_ids` and `cargo test -p fastua --test end_to_end session_read_write_browse`

### Exercise R.2

**Moving a value: with_namespace** · ★☆☆ · `types.rs`

Write `NodeId::with_namespace(self, ns: u16) -> NodeId`, which returns the same identifier in another namespace. The configuration loader uses it to put the NodeIds of a file into the namespace that the server assigned to that file.

The method takes `self` **by value**: it consumes the NodeId. Use that: move the identifier (`v`, which may be a `Box<str>`) from the old value into the new one, without `clone()`. Ask yourself why this would not compile with `&self`, and what it would cost.

**Why it matters.** The configuration loader reads each file with namespace 0 everywhere, then moves every NodeId into the namespace the server gave that file. With a million nodes, copying each string identifier would double the memory work of a reload; moving it costs nothing.

**Before you start**, read:

- section 5 (ownership): what "moving" a value means and why it is free for a `Box`;
- your `namespace` from R.1, to see the shape of a `match` on all four variants.

**Pitfalls:**

- Writing `match &self` or `match self.clone()`: both compile but defeat the purpose, the first gives you references (so you would have to clone), the second copies the whole value.
- Keeping the old namespace: the first field of the new variant must be the parameter `ns`, not the one you matched (ignore it with `_`).

**When you are done.** Ask yourself what the caller must write if it wants to keep the original NodeId (answer in the solution).

Validate: `cargo test -p fastua --lib address_space::tests::namespaces_are_stable_and_values_survive`

### Exercise R.3

**Option and string matching: security modes and policies** · ★☆☆ · `crypto.rs`

Write three conversions of `crypto.rs`:

- `Mode::from_u32(v) -> Option<Mode>`: 1 is `Mode::None`, 2 `Mode::Sign`, 3 `Mode::SignAndEncrypt`, anything else `None` (a client sent an invalid MessageSecurityMode).
- `Policy::from_uri(uri: &str) -> Option<Policy>`: the four RSA-era policies from their URI constants (`URI_NONE`, `URI_BASIC256SHA256`, `URI_AES128_SHA256_RSAOAEP`, `URI_AES256_SHA256_RSAPSS`); any other URI is passed to `crate::ecc::Suite::from_uri(uri)`, and a suite it recognises becomes `Policy::Ecc(suite)`.
- `Policy::uri(self) -> &'static str`: the reverse. For `Policy::Ecc(s)`, the suite knows its URI: `s.uri()`.

A `match` on a `&str` can compare against string constants. `Option::map` turns an `Option<Suite>` into an `Option<Policy>`; an enum variant with one field, such as `Policy::Ecc`, can be passed to `map` directly, as a function. `&'static str` is a string that lives for the whole program (here, a constant).

**Why it matters.** These conversions are the first thing the server does with an OpenSecureChannel request: the client names the security policy by URI and the mode by number. A wrong mapping would refuse valid clients or, worse, accept an unknown policy as another one.

**Before you start**, read:

- the `Mode` and `Policy` enums and the `URI_*` constants at the top of `crypto.rs`;
- `ecc::Suite::from_uri` and `Suite::uri` in `ecc.rs` (already written): they handle the elliptic curve policies for you.

**Pitfalls:**

- Using a `let` variable as a pattern: `match uri { my_var => … }` *binds* any value instead of comparing; only `const` items compare.
- Forgetting the ECC case in `uri`: the `match` must be exhaustive, so the compiler reminds you.
- Returning `Some(Mode::None)` for 0: 0 is `Invalid` in the specification and must give `None`.

**When you are done.** Check that the round trip holds: `Policy::from_uri(p.uri()) == Some(p)` for every policy.

Validate: `cargo test -p fastua --test end_to_end secure_channels_end_to_end`

### Exercise R.4

**Result and the ? operator** · ★☆☆ · `aggregates.rs`

An AggregateConfiguration is five fields on the wire, in this order: `useServerDefaults` (Boolean), `treatUncertainAsBad` (Boolean), `percentDataBad` (Byte), `percentDataGood` (Byte), `useSlopedExtrapolation` (Boolean). Write:

- `Config::decode(r: &mut Reader) -> DResult<Config>`: read the five fields with `r.bool()` and `r.u8()`, and build the struct. Use `?` after each read: if the message is too short, the error must come back to the caller. It fits in one `Ok(Config { … })` expression.
- `Config::encode(&self, w: &mut Writer)`: write them in the same order with `w.bool` and `w.u8`.

**Why it matters.** An AggregateConfiguration arrives inside the AggregateFilter of a monitored item (module 12). If the five fields are not read in wire order, every field after the first mistake holds the wrong value, and the error is silent: the bytes are all valid Booleans and Bytes.

**Before you start**, read:

- section 4 (`Result` and `?`);
- `Reader::bool`, `Reader::u8`, `Writer::bool`, `Writer::u8` in `codec.rs` (module 1 explains the Reader and Writer);
- the `Config` struct just above `decode` in `aggregates.rs`: its field names are not exactly the wire names (`percent_bad` for `percentDataBad`).

**Pitfalls:**

- Reading `percentDataBad` with `r.bool()`: both are one byte, so it compiles and silently turns 80 into `true`.
- Calling `.unwrap()` instead of `?`: a short message from a client would then crash the connection's thread instead of returning a decoding error.

**When you are done.** Explain why the order of the fields inside `Ok(Config { … })` matters (answer in the solution).

Validate: `cargo test -p fastua --test history aggregate_filter_on_monitored_items`

### Exercise R.5

**Implementing a trait: Display for NodeId** · ★☆☆ · `types.rs`

Write `fmt` in `impl fmt::Display for NodeId`, which gives the textual form used in logs and configuration files:

- the prefix `ns=<n>;` only when the namespace is not 0 (use `self.namespace()`);
- then `i=<number>`, `s=<string>`, `g=<guid>` (use `format_guid`), or, for an opaque identifier, `b=` followed by its **length** (logs do not need the bytes).

`write!(f, "…", args)` writes into the formatter like `format!` and returns a `fmt::Result`; use `?` after the prefix, and let the `match` give the result of the last `write!`. Inside a format string, `{ns}` prints the variable `ns`.

**Why it matters.** Every log line and configuration file shows NodeIds as text (`ns=2;s=Pump.Speed`). Implementing `Display` once gives `to_string()`, `format!` and `println!` for free everywhere in the code.

**Before you start**, read:

- section 6 (traits) of this page;
- `format_guid` in `types.rs` (exercise 0.4) for the GUID text form;
- `NodeId::parse` just above, which reads the same text form back: your output must be what it accepts.

**Pitfalls:**

- Printing `ns=0;` for namespace 0: the prefix is omitted in that case.
- Ending the `match` arms with `;`: the arms must *return* the `fmt::Result` of `write!`.
- Printing opaque bytes: the statement asks for their length only.

**When you are done.** `format!("{}", NodeId::Numeric(0, 85))` must give `i=85`, and `NodeId::String(1, "a".into())` must give `ns=1;s=a`.

Validate: `cargo test -p fastua --lib types::tests::parse_node_ids`

### Exercise R.6

**Generics and closures: decoding an array** · ★★☆ · `codec.rs`

Write `Reader::array<T>(&mut self, min_size: usize, f: impl FnMut(&mut Self) -> DResult<T>) -> DResult<Vec<T>>`. It decodes an OPC UA array whose elements are decoded by `f`, and is used about thirty times in the services, for example `r.array(10, |r| { let rt = r.node_id()?; … })`.

1. Read the length with `self.length(min_size)?` (module 1): `None` (a null array) gives an empty vector; the length is already checked against the remaining bytes, so a client cannot make you allocate more than the message holds.
2. Allocate the vector once with `Vec::with_capacity(n)`.
3. Call `f(self)?` `n` times and push each element.

Why must the parameter be `mut f`? (An `FnMut` closure may change its own captured variables when called.) Why can you pass `self` to `f` inside the loop?

**Why it matters.** OPC UA messages are made of arrays: the nodes to read, the references to browse, the items to monitor. One correct, bounded array reader used everywhere means one place where a hostile length is refused, instead of thirty.

**Before you start**, read:

- section 6 (generics) and section 7 (closures) of this page;
- `Reader::length` in `codec.rs` (exercise 1.2): it returns `Ok(None)` for a null array and refuses a count larger than the remaining bytes allow;
- two callers, to see how it is used: search for `.array(` in the `services/` modules.

**Pitfalls:**

- Calling `Vec::new()` and letting it grow: correct, but it reallocates several times for large arrays.
- Using `self.length(min_size).unwrap()`: a malformed message would panic.
- Forgetting that `None` (null array) must give an empty vector, not an error.

**When you are done.** Answer the two questions of the statement before reading the solution.

Validate: `cargo test -p fastua --test end_to_end translate_browse_paths`

### Exercise R.7

**Iterators and lifetimes: finding a property** · ★★☆ · `address_space.rs`

Write `Node::property<'a>(&self, space: &'a AddressSpace, name: &str) -> Option<&'a Node>`: the property of this node with the given BrowseName, if it has one. A property is the target of a **forward** reference of type `HasProperty` (`ids::HAS_PROPERTY`), and its BrowseName is in namespace 0. The percent deadband of a subscription uses it to find the `EURange` of a variable.

Write it as one iterator chain over `self.refs`: keep the forward HasProperty references (`filter`), turn each into its target node (`map`, with `space.node(r.target)`), and take the first whose `browse_name.ns` is 0 and whose `browse_name.name` equals `name` (`find`). `browse_name.name` is a `Box<str>`: `&*n.browse_name.name == name` compares it with a `&str`.

The lifetime says that the returned node is borrowed from `space`, not from `self` or `name`: the caller may drop the node it started from and keep the property. Try to remove `'a` and read the compiler's error.

**Why it matters.** Some behaviours depend on a property of a variable rather than on the variable itself: the percent deadband of a subscription needs the `EURange` of an analog item. Finding a property must be quick and must not copy anything.

**Before you start**, read:

- section 7 (iterators) and the lifetime part of section 5;
- the `Node` struct and `Ref` (its references: `type_id`, `target`, `forward`) in `address_space.rs`;
- `AddressSpace::node`, which turns a target index into a `&Node`.

**Pitfalls:**

- Following inverse references too: an inverse HasProperty reference goes from a property to its owner, the opposite direction; keep only `r.forward`.
- Comparing `n.browse_name.name == name` directly: a `Box<str>` is not a `&str`; dereference it (`&*`).
- Collecting into a `Vec` and then searching it: correct but allocates for nothing; `find` stops at the first match.

**When you are done.** Remove the `'a` lifetimes, read the compiler's message, and put them back.

Validate: `cargo test -p fastua --test subscriptions percent_deadband_uses_eu_range`

### Exercise R.8

**Sharing between threads: a Mutex that survives a panic** · ★☆☆ · `history.rs`

`History` keeps the values of a variable in a `store: Mutex<Store>`. Writes of the variable's value usually do not take this lock: they put the value into a lock-free staging area (`History::stage`), and the next reader moves the staged values into the store (`drain`). Write `History::lock(&self) -> MutexGuard<'_, Store>`:

1. lock `self.store`; if the mutex is poisoned (a thread panicked while holding it), take the guard anyway with `unwrap_or_else(|e| e.into_inner())`, so that one failed request does not make the variable's history unreadable for the rest of the server's life;
2. call `self.drain(&mut st)` so the caller sees every value written so far;
3. return the guard. The lock is released when the caller drops it.

**Why it matters.** The history of a variable is read by many sessions and written by the value updates. If one request panics while holding the lock (a bug), a plain `lock().unwrap()` would make every later history read panic too: one bug would turn into a permanent outage of that variable.

**Before you start**, read:

- section 9 (threads, `Mutex`, poisoning);
- `History` and `History::drain` in `history.rs`; module 11 §2.2 explains the staging area.

**Pitfalls:**

- Dropping the guard before returning it (for example by returning `&mut Store`): the borrow checker refuses, because the data is only reachable while the guard lives.
- Forgetting `drain`: the tests then miss the values written just before the read.

**When you are done.** Explain in one sentence what `'_` in the return type ties together.

Validate: `cargo test -p fastua --lib history::tests::raw_ranges_bounds_and_paging`

### Exercise R.9

**Collections and Arc: the table of conditions** · ★★☆ · `alarms.rs`

Each alarm of the configuration is a **condition** (module 13), an `Arc<Condition>` shared by the variable that evaluates it, by the event bus and by the Acknowledge method. `Alarms` keeps them by NodeId in `map: Mutex<FxHashMap<NodeId, Arc<Condition>>>`; its private `lock()` already returns the guard (with the poison handling of R.8). When the configuration is loaded or reloaded, the loader calls `upsert` once per alarm, then `retain` with the list of the alarms it saw. Write the three methods:

- `upsert(&self, id: NodeId, source: NodeId, source_name: &str, cfg: AlarmConfig, bus: &Arc<EventBus>) -> (Arc<Condition>, bool)`:
  1. take the lock once, into a variable (`let mut map = self.lock();`), and keep it until the end, so that no other thread can insert the same id between your lookup and your insert;
  2. if `map.get(&id)` finds a condition `c` whose kind is unchanged (`c.type_id() == cfg.type_id()`) and whose `source` is the same NodeId, update it in place with `c.set_config(cfg)` and return `(c.clone(), false)`: the condition keeps its state (active, acknowledged), which is the point of a reload;
  3. otherwise build a new one, `Arc::new(Condition::new(id.clone(), source, source_name, cfg, bus.clone()))`, insert it under `id` (this replaces an old condition of another kind), and return it with `true`.
- `retain(&self, keep: &[NodeId])`: remove every condition whose id is not in `keep`. Build a set first, `HashSet<&NodeId, FxBuild>` collected from `keep.iter()`, then call `HashMap::retain` with a closure `|id, _| keep.contains(id)`. With a `Vec` instead of a set, each lookup would cost a scan of the whole list.
- `get(&self, id: &NodeId) -> Option<Arc<Condition>>`: the condition, if any. `map.get` returns an `Option<&Arc<Condition>>` borrowed from the guard; the guard is dropped when `get` returns, so you must return an owned `Arc`: `.cloned()` turns the `Option<&Arc<_>>` into an `Option<Arc<_>>`.

Concepts used:

- **`HashMap::get` / `insert` / `retain`**: `get` takes a reference to the key and returns a reference to the value; `insert` takes ownership of both and returns the old value, if any; `retain` keeps the entries for which the closure returns true, in place.
- **`Arc::clone`** copies the pointer and increments an atomic reference count; the `Condition` itself is not copied. That is why `c.clone()` is cheap and why everyone sees the same condition.
- **`collect` into a set**: `keep.iter()` yields `&NodeId`; collecting into a `HashSet<&NodeId, FxBuild>` borrows the ids without cloning them. `FxBuild` is the builder of the fast hasher (section 8); the type annotation is what tells `collect` which collection to build.
- **The guard's scope**: everything you return must be owned (`Arc`, `bool`), never a reference into the map, because the map is only reachable while the guard lives.

**Why it matters.** Alarms survive configuration reloads: an operator who acknowledged an alarm must not see it come back unacknowledged because a file changed. That is exactly what `upsert` guarantees, by updating the existing condition instead of replacing it.

**Before you start**, read:

- sections 8 and 9 (collections, `Arc`, `Mutex`);
- the `Alarms` struct and its `lock` method at the bottom of `alarms.rs`;
- the caller, at the end of `address_space::build` (search for `alarms.upsert`), to see how the boolean is used.

**Pitfalls:**

- Taking the lock twice (`self.lock().get(…)` then `self.lock().insert(…)`): another thread can slip in between.
- Returning `map.get(id)` from `get`: it is a reference into the map, which cannot outlive the guard.
- Cloning the `Condition` instead of the `Arc`: it would compile only if `Condition` were `Clone`, and the copies would no longer share their state.

**When you are done.** Check that the boolean is `true` only when a new condition was created.

Validate: `cargo test -p fastua --test alarms limit_alarm_acknowledge_and_refresh`

### Exercise R.10

**Atomics: ids and counters without a lock** · ★★☆ · `server.rs`, `services/mod.rs`

Every new secure channel and every new subscription needs a unique id, and many threads create them at the same time. A `Mutex<u32>` would work; an atomic does the same job with one processor instruction. Write:

- `Server::next_channel_id(&self) -> u32`: take the next value of `self.next_channel` (an `AtomicU32` that starts at 1) with `fetch_add(1, Ordering::Relaxed)`, which adds 1 and returns the value **before** the addition, atomically: two threads can never get the same number. When the counter wraps around past `u32::MAX` it returns 0, and 0 is not a valid id (Part 6 reserves it for "no channel"), so loop until the value is not 0.
- `Server::next_subscription_id(&self) -> u32`: the same, with `self.next_subscription`.
- `count_request(ctx: &Ctx, header: &RequestHeader, type_id: &NodeId, result: SResult)` in `services/mod.rs`: the per-session service counters of SessionDiagnostics (Part 5 §6.3.4), kept only with `--session-diagnostics`. `result` is the `Result<(), StatusCode>` of the service.
  1. Find the session: `ctx.session`, only if its `token` equals `header.auth_token` (a request with another token was not made by this session). Otherwise return. `let Some(s) = … else { return };` with `Option::filter` fits on one line.
  2. `let c = &s.diag.counters;` is an array of `AtomicU32` (`[AtomicU32; diagnostics::COUNTERS]`). Its layout: for the service in slot `i`, the total count is at `2 * i` and the error count at `2 * i + 1`; then `TOTAL_REQUESTS` (all requests), `TOTAL_REQUESTS + 1` (all errors), and `UNAUTHORIZED_REQUESTS`.
  3. Always increment `c[TOTAL_REQUESTS]`; if `result` is an error, also `c[TOTAL_REQUESTS + 1]`; if the error is exactly `Err(status::BAD_USER_ACCESS_DENIED)`, also `c[UNAUTHORIZED_REQUESTS]`.
  4. If the request type is a namespace 0 numeric id (`type_id.as_ns0()`, R.1) that has a slot (`crate::diagnostics::service_slot`, which returns `Option<usize>`), increment `c[2 * i]`, and `c[2 * i + 1]` on error. `Option::and_then` chains the two lookups.

Concepts used:

- **`fetch_add`** is a read-modify-write: no other thread can slip in between the read and the write. A `load` followed by a `store` would not be, and two threads could take the same id.
- **`Ordering::Relaxed`** guarantees only that the operation on this one atomic is indivisible; it orders nothing else. That is enough here because nothing else is published through these values: an id only has to be unique, a counter only has to be exact.
- **Atomics behind `&self`**: the methods take `&self`, not `&mut self`, yet change the counter. Atomics (like `Mutex`) give **interior mutability**: mutation through a shared reference, made safe by the hardware instruction. That is what lets every thread hold the same `Arc<Server>`.
- **Wrapping**: atomic `fetch_add` wraps on overflow instead of panicking, which is why the 0 check is needed.

**Why it matters.** Ids must be unique across all threads: two secure channels with the same id would receive each other's messages. Diagnostics counters must be exact even when several requests finish at the same time. Atomics give both without making threads wait for each other.

**Before you start**, read:

- section 9 (atomics);
- the fields `next_channel` and `next_subscription` of `Server` and their initial values in `Server::new`;
- `diagnostics.rs`: `COUNTERS`, `TOTAL_REQUESTS`, `UNAUTHORIZED_REQUESTS`, `service_slot`, and the comment above `COUNTERS` that gives the layout.

**Pitfalls:**

- Using `load` then `store(v + 1)`: two threads can read the same value and both return it.
- Returning the value *after* the addition: `fetch_add` returns the old value, which is what you want (the first id is 1).
- Counting requests of other sessions: compare the token before counting.

**When you are done.** Explain why `Ordering::Relaxed` is enough here (answer in the solution).

Validate: `cargo test -p fastua --test end_to_end session_diagnostics_arrays` and `cargo test -p fastua --test subscriptions data_changes_keep_alive_ack_and_republish`

### Exercise R.11

**Writing a test** · ★★☆ · `aggregates.rs`

The other exercises give you a function to write and tests that check it. This one is the other way round: the function exists, and you write the test. The course test run found that the `Count` (2352) and `NumberOfTransitions` (2355) aggregates of module 12 returned 0 on a String variable; the fix is in the code, and `tests::count_and_transitions_on_strings` guards it. `cargo course start R.11` empties that test: write it back.

1. Make samples with a closure `st(t: i64, v: &str)` that returns a `Sample { value: Variant::string(v), status: status::GOOD, source_ts: t * S, server_ts: t * S }` (`S` is one second in the units of the module, already defined in `tests`).
2. Build the samples `"on"` at 1 s, `"on"` at 2 s, `"off"` at 3 s, `"on"` at 4 s into a local array `values`, and a bounding value `before`, `"off"` at 0 s, before the interval. Give both a `let`: the window only borrows them, so they cannot be temporaries built inside the `Window` expression.
3. Make the window: `Window { before: Some(&before), values: &values, after: None }`.
4. Compute each aggregate on the interval [0, 10 s): `compute(agg, builtin::STRING, true, &Config::default(), Interval { start: 0, end: 10 * S, partial: false, ts: 0 }, &w)`. Read the signature of `compute` and the other tests of the module to see what each argument means; a closure `run(agg)` avoids repeating them. (The module already has a helper function named `run`, with other arguments; your local closure hides it inside this test, which is allowed.)
5. Check with `assert_eq!` that `Count` is `Variant::Int32(4)` and `NumberOfTransitions` `Variant::Int32(3)`: the value before the interval counts as the starting point, so off → on (1 s), on → on (2 s, no change), on → off (3 s), off → on (4 s).

Concepts used: `#[test]` functions in a `#[cfg(test)] mod tests` that sees the private items of its file through `use super::*`; `assert_eq!(left, right)`, which needs both sides to implement `PartialEq` and `Debug`; building test data with a closure; borrowing local arrays into a struct (`Window` holds references, so the arrays must outlive it).

`cargo course check R.11` only proves that your test compiles and passes. A test is useful when it **fails** on wrong code, so check that too: in `compute`, replace the first line of the `2352` arm by `let n = c.good_values().count();` (it counts only the values convertible to a number: the old bug) and run the test again; it must fail with `left: Int32(0), right: Int32(4)`. Then undo the change.

**Why it matters.** Every bug fixed should leave a test behind, so that it cannot come back unnoticed. Writing one is a skill of its own: choose the smallest input that shows the bug, compute the expected result by hand, and check that the test fails on the old code.

**Before you start**, read:

- section 11 (tests);
- the other tests at the bottom of `aggregates.rs` (`mod tests`), for the helpers and the constant `S`;
- the signature of `compute` in the same file and the `Window` struct.

**Pitfalls:**

- Asserting on a number instead of a `Variant`: `assert_eq!(run(2352).value, 4)` does not compile; compare with `Variant::Int32(4)`.
- Forgetting the bounding value `before`: without it, NumberOfTransitions has no starting point and gives 2, not 3.

Validate: `cargo test -p fastua --lib aggregates::tests::count_and_transitions_on_strings`

## Going further

- `NodeId::String` holds a `Box<str>` rather than a `String`. Measure `std::mem::size_of::<NodeId>()` with each, in a test. Why does it matter for a server with a million nodes?
- `Reader::array` returns a `Vec`. Find in `codec.rs` a function that reads an array **without** allocating (`skip_string_array`), and say when that is possible.
- Section 9 says the `Send` and `Sync` traits rule out data races. Try to share an `Rc<T>` (the non-atomic reference count) with a thread: what does the compiler say?
- Read `ValueCell` in `value.rs` (module 4): it uses atomics and `unsafe` instead of a `Mutex`. What does it gain, and what must its `SAFETY` comments justify?
