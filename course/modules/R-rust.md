# Module R — Rust for this course

This module teaches the Rust needed by the rest of the course. You do it in **a crate of your own**, in any directory, started with `cargo init`: it needs nothing from this repository except its tests, which the course tool runs against your crate from outside. The examples in the text are taken from fastua, so you will recognise them later, but every exercise gives you all the code it needs. It is written for someone who already programs in another language (C, C++, Java, C#, Python, Go…) but has never written Rust. It does not cover the whole language: only what fastua uses, in the order you will meet it. Each section ends with a pointer to the chapter of [The Rust Programming Language](https://doc.rust-lang.org/book/) (the "Rust Book") that covers it in more depth, if you want it; you do not need to read the book first.

| | |
|---|---|
| **Your crate** | an empty directory and `cargo init --lib`: no dependency, nothing from this repository |
| **Tests** | [`course/standalone/R/tests`](../standalone/R/tests), run from outside your crate by `cargo course check R.N DIR` |
| **Reference solution** | [`course/standalone/R/reference`](../standalone/R/reference/src/lib.rs) |
| **fastua code the examples come from** | [`types.rs`](../../crates/fastua/src/types.rs), [`codec.rs`](../../crates/fastua/src/codec.rs), [`crypto.rs`](../../crates/fastua/src/crypto.rs), [`aggregates.rs`](../../crates/fastua/src/aggregates.rs), [`address_space.rs`](../../crates/fastua/src/address_space.rs), [`history.rs`](../../crates/fastua/src/history.rs) |
| **Documentation** | [The Rust Programming Language](https://doc.rust-lang.org/book/), [Rust by Example](https://doc.rust-lang.org/rust-by-example/), [standard library](https://doc.rust-lang.org/std/) |
| **Exercises** | R.1 to R.11 · [solutions](../solutions/R-rust.md) |
| **Prerequisite** | Programming in another language |

## Learning goals

After this module you can:

- create a crate, build it, run tests and read the compiler's errors;
- read and write structs, enums, `match`, `Option` and `Result`;
- explain ownership, moves and borrows, and why `&str`, `String` and `Box<str>` all exist;
- implement a trait, write a generic function that takes a closure, and chain iterators;
- read a lifetime in a signature (`Reader<'a>`, `fn property<'a>`);
- share data between threads with `Arc`, `Mutex` and atomics, and recognise `unsafe` and macros when you meet them.

## 1. Tools

Install Rust with [rustup](https://rustup.rs/): it installs the compiler (`rustc`), the build tool and package manager (`cargo`), the formatter (`cargo fmt`) and the linter (`cargo clippy`).

**Your crate.** Make an empty directory anywhere and turn it into a library crate:

```sh
mkdir intro && cd intro
cargo init --lib
cargo build                  # compile it
cargo test                   # run the tests you write in it (R.11)
```

That is all the exercises need: each one tells you which file to create in `src/`, gives the code around the function you write, and names the module to declare in `src/lib.rs`. Replace the example function that `cargo init` put in `src/lib.rs` with those declarations as you go.

**Checking an exercise.** The tests of each exercise are files of this repository ([`course/standalone/R/tests`](../standalone/R/tests)). Clone the repository once, then, from it:

```sh
cargo course list R                  # the exercises of this module
cargo course check R.1 ../intro      # runs the tests of R.1 against your crate
cargo course solution R.1            # where the reference solution is
```

`check` writes a small test package of its own in the repository's `target/course-harness/intro/`: a `Cargo.toml` that depends on your crate by path, under the name `intro` (whatever you called your package), and lists the test files where they are. Then it runs `cargo test` on it. Your crate is compiled as any dependency is, and the tests see only what it makes `pub`. Nothing is written into your crate except the build output in its `target/`. With no directory, `check` looks for `intro` next to the repository. If you prefer to run the tool from your crate's directory, install it once with `cargo install --path course/tool` (from the repository): then `fastua-course check R.1`, run in your crate, checks the current directory.

Without the tool, you can also copy a test file into a `tests/` directory of your crate and run `cargo test`: that works if your package is named `intro`, the name the tests use.

A **crate** is a compilation unit (a library or a program); yours is one, and so is fastua (`crates/fastua`). Each is described by its `Cargo.toml`, which also lists its dependencies (the other crates it uses, downloaded by cargo; yours has none). Each `.rs` file of `src/` is a **module**; `lib.rs` declares them with `pub mod codec;` and so on. An item is private to its module unless marked `pub` (or `pub(crate)`, visible in the whole crate). `use crate::types::NodeId;` brings a name into scope.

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

A test is a function marked `#[test]`, usually in a `mod tests` at the bottom of the file, compiled only for tests (`#[cfg(test)]`). It passes when it returns without panicking; `assert!(cond)` and `assert_eq!(a, b)` panic with a message otherwise. Those are **unit tests**: they live inside the crate and can call its private functions. The files of a crate's `tests/` directory are **integration tests**: each is a separate program that uses the crate from outside, through its `pub` items only. The course's tests for your crate are integration tests of that kind, kept in this repository instead of your `tests/`. `cargo test name` runs the tests whose path contains `name`; `cargo test --test file` the tests of one integration file.

Rust Book: "Writing Automated Tests".

## 12. Exercises

Each exercise is a small piece of a toy OPC UA library that you build in your crate, one module per exercise: the same ideas as fastua's code, cut down to what the exercise teaches. The statement gives the code around the function you write (types, constants, helpers) with `todo!()` where your code goes: paste it into the file it names, declare the module in `src/lib.rs`, write the bodies, then check:

```bash
cargo course check R.1 ../intro    # from the repository; ../intro is your crate
```

then compare with the [solutions](../solutions/R-rust.md). The exercises are independent, except that R.9 and R.10 use the `NodeId` of R.1 (the enum only, not your methods) and R.4 and R.6 share `src/codec.rs`.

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
| `Arc` and shared ownership | §9 | R.8, R.9, R.10 |
| `Mutex`, guards and poisoning | §9 | R.8, R.9 |
| Atomics, `fetch_add`, `Ordering::Relaxed`, interior mutability | §9 | R.10 |
| Macros (`write!`, `assert_eq!`, `todo!`) | §10 | R.5, R.11 |
| `unsafe` | §10 | reading only: the course never asks you to write it |
| Writing a unit test, and checking that it can fail | §11 | R.11 |

### Exercise R.1

**Enums and match: what a NodeId is** · ★☆☆ · `src/node_id.rs`

Create `src/node_id.rs` with the enum of section 3 and the three methods to write, and add `pub mod node_id;` to `src/lib.rs`:

```rust
/// The identifier of a node: a namespace index and one of four kinds of
/// identifier.
#[derive(Clone, PartialEq, Eq, Hash, Debug)]
pub enum NodeId {
    Numeric(u16, u32),
    String(u16, Box<str>),
    Guid(u16, [u8; 16]),
    Opaque(u16, Box<[u8]>),
}

impl NodeId {
    pub fn namespace(&self) -> u16 {
        todo!()
    }

    pub fn is_null(&self) -> bool {
        todo!()
    }

    pub fn as_ns0(&self) -> Option<u32> {
        todo!()
    }
}
```

Write the three methods with `match`:

- `namespace(&self) -> u16`: the namespace of any variant. One arm can cover all four variants with `|`, as long as each binds the namespace to the same name.
- `is_null(&self) -> bool`: true for the "null" NodeId of each kind, which is in namespace 0 and has a zero or empty identifier: `Numeric(0, 0)`, an empty `String`, a GUID of sixteen zero bytes, an empty `Opaque`. Everything else is not null.
- `as_ns0(&self) -> Option<u32>`: `Some(id)` for a numeric NodeId of namespace 0, `None` otherwise. Patterns can contain literals: `NodeId::Numeric(0, v)` matches only namespace 0.

In a `match self` where `self` is `&NodeId`, the bindings are references (`v: &u32`): write `*v` to get the number.

**Why it matters.** A NodeId names every node of an OPC UA server, and almost every request carries several. `namespace` and `as_ns0` are called on each of them (to find the node, to recognise a service or a reference type), so they must be correct and cheap. `is_null` decides whether a client left an optional NodeId empty. fastua's [`NodeId`](../../crates/fastua/src/types.rs) has the same four variants and the same methods.

**Before you start**, read:

- section 3 of this page (enums and `match`): four variants, each with the namespace (`u16`) first and the identifier second;
- section 4 (`Option`), for the return type of `as_ns0`.

**Pitfalls:**

- Forgetting that the null rule applies only in namespace 0: `NodeId::Numeric(2, 0)` is **not** null.
- Writing `NodeId::Numeric(ns, v) => v` in `as_ns0`: `v` is a `&u32` there, and `Some(v)` would not have the type `Option<u32>`; write `Some(*v)`.
- Adding a `_ =>` arm to `namespace`: it compiles, but it hides the error the compiler would give if a fifth variant were added one day.

**When you are done.** Compare with the solution: the reference has one arm in `namespace`, five in `is_null`, two in `as_ns0`.

Validate: `cargo course check R.1 ../intro` (tests: [`r01.rs`](../standalone/R/tests/r01.rs))

### Exercise R.2

**Moving a value: with_namespace** · ★☆☆ · `src/node_id.rs`

Add to the `impl NodeId` block of R.1:

```rust
    pub fn with_namespace(self, ns: u16) -> NodeId {
        todo!()
    }
```

It returns the same identifier in another namespace. A server's configuration loader uses it to put the NodeIds of a file into the namespace that the server assigned to that file.

The method takes `self` **by value**: it consumes the NodeId. Use that: move the identifier (`v`, which may be a `Box<str>`) from the old value into the new one, without `clone()`. Ask yourself why this would not compile with `&self`, and what it would cost.

**Why it matters.** A configuration loader reads each file with namespace 0 everywhere, then moves every NodeId into the namespace the server gave that file. With a million nodes, copying each string identifier would double the memory work of a reload; moving it costs nothing. The test checks it: the string must still be at the same address after the call.

**Before you start**, read:

- section 5 (ownership): what "moving" a value means and why it is free for a `Box`;
- your `namespace` from R.1, to see the shape of a `match` on all four variants.

**Pitfalls:**

- Writing `match &self` or `match self.clone()`: both compile but defeat the purpose, the first gives you references (so you would have to clone), the second copies the whole value. The test `the_string_is_moved_not_copied` fails on both.
- Keeping the old namespace: the first field of the new variant must be the parameter `ns`, not the one you matched (ignore it with `_`).

**When you are done.** Ask yourself what the caller must write if it wants to keep the original NodeId (answer in the solution).

Validate: `cargo course check R.2 ../intro` (tests: [`r02.rs`](../standalone/R/tests/r02.rs))

### Exercise R.3

**Option and string matching: security modes and policies** · ★☆☆ · `src/security.rs`

Create `src/security.rs` (and `pub mod security;` in `lib.rs`):

```rust
pub const URI_NONE: &str = "http://opcfoundation.org/UA/SecurityPolicy#None";
pub const URI_BASIC256SHA256: &str = "http://opcfoundation.org/UA/SecurityPolicy#Basic256Sha256";
pub const URI_AES128_SHA256_RSAOAEP: &str = "http://opcfoundation.org/UA/SecurityPolicy#Aes128_Sha256_RsaOaep";
pub const URI_AES256_SHA256_RSAPSS: &str = "http://opcfoundation.org/UA/SecurityPolicy#Aes256_Sha256_RsaPss";
pub const URI_ECC_NISTP256: &str = "http://opcfoundation.org/UA/SecurityPolicy#ECC_nistP256";
pub const URI_ECC_NISTP384: &str = "http://opcfoundation.org/UA/SecurityPolicy#ECC_nistP384";

/// The MessageSecurityMode of a channel.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Mode {
    None,
    Sign,
    SignAndEncrypt,
}

/// The elliptic curve policies (given, already written).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Curve {
    NistP256,
    NistP384,
}

impl Curve {
    pub fn from_uri(uri: &str) -> Option<Curve> {
        match uri {
            URI_ECC_NISTP256 => Some(Curve::NistP256),
            URI_ECC_NISTP384 => Some(Curve::NistP384),
            _ => None,
        }
    }

    pub fn uri(self) -> &'static str {
        match self {
            Curve::NistP256 => URI_ECC_NISTP256,
            Curve::NistP384 => URI_ECC_NISTP384,
        }
    }
}

/// A SecurityPolicy.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Policy {
    None,
    Basic256Sha256,
    Aes128Sha256RsaOaep,
    Aes256Sha256RsaPss,
    Ecc(Curve),
}

impl Mode {
    pub fn from_u32(v: u32) -> Option<Mode> {
        todo!()
    }
}

impl Policy {
    pub fn from_uri(uri: &str) -> Option<Policy> {
        todo!()
    }

    pub fn uri(self) -> &'static str {
        todo!()
    }
}
```

Write the three conversions:

- `Mode::from_u32(v) -> Option<Mode>`: 1 is `Mode::None`, 2 `Mode::Sign`, 3 `Mode::SignAndEncrypt`, anything else `None` (a client sent an invalid MessageSecurityMode).
- `Policy::from_uri(uri: &str) -> Option<Policy>`: the four RSA-era policies from their URI constants; any other URI is passed to `Curve::from_uri(uri)`, and a curve it recognises becomes `Policy::Ecc(curve)`.
- `Policy::uri(self) -> &'static str`: the reverse. For `Policy::Ecc(c)`, the curve knows its URI: `c.uri()`.

A `match` on a `&str` can compare against string constants, as `Curve::from_uri` does. `Option::map` turns an `Option<Curve>` into an `Option<Policy>`; an enum variant with one field, such as `Policy::Ecc`, can be passed to `map` directly, as a function. `&'static str` is a string that lives for the whole program (here, a constant).

**Why it matters.** These conversions are the first thing a server does with an OpenSecureChannel request: the client names the security policy by URI and the mode by number. A wrong mapping would refuse valid clients or, worse, accept an unknown policy as another one. fastua's versions are in [`crypto.rs`](../../crates/fastua/src/crypto.rs).

**Before you start**, read section 4 (`Option`) and `Curve::from_uri` above: it is the pattern to follow.

**Pitfalls:**

- Using a `let` variable as a pattern: `match uri { my_var => … }` *binds* any value instead of comparing; only `const` items compare.
- Forgetting the ECC case in `uri`: the `match` must be exhaustive, so the compiler reminds you.
- Returning `Some(Mode::None)` for 0: 0 is `Invalid` in the specification and must give `None`.

**When you are done.** The test `uri_round_trip` checks that `Policy::from_uri(p.uri()) == Some(p)` for every policy.

Validate: `cargo course check R.3 ../intro` (tests: [`r03.rs`](../standalone/R/tests/r03.rs))

### Exercise R.4

**Result and the ? operator** · ★☆☆ · `src/codec.rs`, `src/aggregate.rs`

First create `src/codec.rs`, a small reader and writer of OPC UA's binary encoding (module 1 of the course explains it). It is given, apart from `Reader::array`, which is exercise R.6: leave its `todo!()` for now.

```rust
/// The message is truncated or malformed.
#[derive(Debug, PartialEq, Eq)]
pub struct DecodeError;

pub type DResult<T> = Result<T, DecodeError>;

/// Reads values from a received message, front to back.
pub struct Reader<'a> {
    buf: &'a [u8],
    pos: usize,
}

impl<'a> Reader<'a> {
    pub fn new(buf: &'a [u8]) -> Reader<'a> {
        Reader { buf, pos: 0 }
    }

    /// How many bytes are left.
    pub fn remaining(&self) -> usize {
        self.buf.len() - self.pos
    }

    /// The next `n` bytes, borrowed from the message.
    pub fn take(&mut self, n: usize) -> DResult<&'a [u8]> {
        if n > self.remaining() {
            return Err(DecodeError);
        }
        let s = &self.buf[self.pos..self.pos + n];
        self.pos += n;
        Ok(s)
    }

    pub fn u8(&mut self) -> DResult<u8> {
        Ok(self.take(1)?[0])
    }

    /// A Boolean: one byte, any non-zero value is true.
    pub fn bool(&mut self) -> DResult<bool> {
        Ok(self.u8()? != 0)
    }

    pub fn i32(&mut self) -> DResult<i32> {
        Ok(i32::from_le_bytes(self.take(4)?.try_into().unwrap()))
    }

    pub fn u32(&mut self) -> DResult<u32> {
        Ok(u32::from_le_bytes(self.take(4)?.try_into().unwrap()))
    }

    /// The length of an array or string: `None` for null (-1). A length
    /// larger than the remaining bytes allow (each element takes at least
    /// `min_size` bytes) is an error, so a client cannot make the server
    /// allocate more than the message holds.
    pub fn length(&mut self, min_size: usize) -> DResult<Option<usize>> {
        let n = self.i32()?;
        if n == -1 {
            return Ok(None);
        }
        if n < 0 {
            return Err(DecodeError);
        }
        let n = n as usize;
        if n.saturating_mul(min_size.max(1)) > self.remaining() {
            return Err(DecodeError);
        }
        Ok(Some(n))
    }

    // Exercise R.6.
    pub fn array<T>(&mut self, min_size: usize, mut f: impl FnMut(&mut Self) -> DResult<T>) -> DResult<Vec<T>> {
        todo!()
    }
}

/// Appends values to a message being built.
#[derive(Default)]
pub struct Writer {
    buf: Vec<u8>,
}

impl Writer {
    pub fn new() -> Writer {
        Writer::default()
    }

    pub fn u8(&mut self, v: u8) {
        self.buf.push(v);
    }

    pub fn bool(&mut self, v: bool) {
        self.buf.push(v as u8);
    }

    pub fn i32(&mut self, v: i32) {
        self.buf.extend_from_slice(&v.to_le_bytes());
    }

    pub fn u32(&mut self, v: u32) {
        self.buf.extend_from_slice(&v.to_le_bytes());
    }

    pub fn as_bytes(&self) -> &[u8] {
        &self.buf
    }
}
```

Then create `src/aggregate.rs` (and declare both modules in `lib.rs`):

```rust
use crate::codec::{DResult, Reader, Writer};

/// The AggregateConfiguration of OPC UA Part 13.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub struct Config {
    pub use_server_defaults: bool,
    pub treat_uncertain_as_bad: bool,
    pub percent_bad: u8,
    pub percent_good: u8,
    pub sloped_extrapolation: bool,
}

impl Config {
    pub fn decode(r: &mut Reader) -> DResult<Config> {
        todo!()
    }

    pub fn encode(&self, w: &mut Writer) {
        todo!()
    }
}
```

An AggregateConfiguration is five fields on the wire, in this order: `useServerDefaults` (Boolean), `treatUncertainAsBad` (Boolean), `percentDataBad` (Byte), `percentDataGood` (Byte), `useSlopedExtrapolation` (Boolean). Write:

- `Config::decode`: read the five fields with `r.bool()` and `r.u8()`, and build the struct. Use `?` after each read: if the message is too short, the error must come back to the caller. It fits in one `Ok(Config { … })` expression.
- `Config::encode`: write them in the same order with `w.bool` and `w.u8`.

**Why it matters.** An AggregateConfiguration arrives inside the AggregateFilter of a monitored item (module 12). If the five fields are not read in wire order, every field after the first mistake holds the wrong value, and the error is silent: the bytes are all valid Booleans and Bytes.

**Before you start**, read:

- section 4 (`Result` and `?`);
- `Reader::u8` and `Reader::bool` above: each returns a `DResult`, and `bool` is itself written with `?`;
- the field names of `Config`: they are not exactly the wire names (`percent_bad` for `percentDataBad`).

**Pitfalls:**

- Reading `percentDataBad` with `r.bool()`: both are one byte, so it compiles and silently turns 80 into `true`.
- Calling `.unwrap()` instead of `?`: a short message from a client would then crash the connection's thread instead of returning a decoding error. The test `a_truncated_message_is_an_error_not_a_panic` checks it.

**When you are done.** Explain why the order of the fields inside `Ok(Config { … })` matters (answer in the solution).

Validate: `cargo course check R.4 ../intro` (tests: [`r04.rs`](../standalone/R/tests/r04.rs))

### Exercise R.5

**Implementing a trait: Display for NodeId** · ★☆☆ · `src/node_id.rs`

Add to `src/node_id.rs`:

```rust
use std::fmt;

impl fmt::Display for NodeId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        todo!()
    }
}

/// The text form of a GUID (given; module 0, section 2.6, explains it).
pub fn guid_text(g: &[u8; 16]) -> String {
    format!(
        "{:02x}{:02x}{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}{:02x}{:02x}{:02x}{:02x}",
        g[3], g[2], g[1], g[0], g[5], g[4], g[7], g[6], g[8], g[9], g[10], g[11], g[12], g[13], g[14], g[15]
    )
}
```

Write `fmt`, which gives the textual form used in logs and configuration files:

- the prefix `ns=<n>;` only when the namespace is not 0 (use `self.namespace()` from R.1);
- then `i=<number>`, `s=<string>`, `g=<guid>` (use `guid_text`), or, for an opaque identifier, `b=` followed by its **length** (logs do not need the bytes).

`write!(f, "…", args)` writes into the formatter like `format!` and returns a `fmt::Result`; use `?` after the prefix, and let the `match` give the result of the last `write!`. Inside a format string, `{ns}` prints the variable `ns`.

**Why it matters.** Every log line and configuration file shows NodeIds as text (`ns=2;s=Pump.Speed`). Implementing `Display` once gives `to_string()`, `format!` and `println!` for free everywhere in the code.

**Before you start**, read section 6 (traits) of this page.

**Pitfalls:**

- Printing `ns=0;` for namespace 0: the prefix is omitted in that case.
- Ending the `match` arms with `;`: the arms must *return* the `fmt::Result` of `write!`.
- Printing opaque bytes: the statement asks for their length only.

**When you are done.** `format!("{}", NodeId::Numeric(0, 85))` must give `i=85`, and `NodeId::String(1, "a".into())` must give `ns=1;s=a`.

Validate: `cargo course check R.5 ../intro` (tests: [`r05.rs`](../standalone/R/tests/r05.rs))

### Exercise R.6

**Generics and closures: decoding an array** · ★★☆ · `src/codec.rs`

Write `Reader::array` in the `src/codec.rs` of R.4. It decodes an OPC UA array whose elements are decoded by `f`; fastua uses its own about thirty times in the services, for example `r.array(10, |r| { let rt = r.node_id()?; … })`.

1. Read the length with `self.length(min_size)?`: `None` (a null array) gives an empty vector; the length is already checked against the remaining bytes, so a client cannot make you allocate more than the message holds.
2. Allocate the vector once with `Vec::with_capacity(n)`.
3. Call `f(self)?` `n` times and push each element.

Why must the parameter be `mut f`? (An `FnMut` closure may change its own captured variables when called.) Why can you pass `self` to `f` inside the loop?

**Why it matters.** OPC UA messages are made of arrays: the nodes to read, the references to browse, the items to monitor. One correct, bounded array reader used everywhere means one place where a hostile length is refused, instead of thirty.

**Before you start**, read:

- section 6 (generics) and section 7 (closures) of this page;
- `Reader::length` in your `codec.rs`: it returns `Ok(None)` for a null array and refuses a count larger than the remaining bytes allow.

**Pitfalls:**

- Calling `Vec::new()` and letting it grow: correct, but it reallocates several times for large arrays.
- Using `self.length(min_size).unwrap()`: a malformed message would panic.
- Forgetting that `None` (null array) must give an empty vector, not an error.

**When you are done.** Answer the two questions of the statement before reading the solution.

Validate: `cargo course check R.6 ../intro` (tests: [`r06.rs`](../standalone/R/tests/r06.rs))

### Exercise R.7

**Iterators and lifetimes: finding a property** · ★★☆ · `src/address_space.rs`

Create `src/address_space.rs`:

```rust
/// The NodeId of the HasProperty reference type (namespace 0).
pub const HAS_PROPERTY: u32 = 46;
/// The NodeId of the HasComponent reference type (namespace 0).
pub const HAS_COMPONENT: u32 = 47;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct QualifiedName {
    pub ns: u16,
    pub name: Box<str>,
}

/// A reference from a node to another: its type, the index of the target
/// node in the address space, and its direction.
#[derive(Debug, Clone)]
pub struct Ref {
    pub type_id: u32,
    pub target: usize,
    pub forward: bool,
}

#[derive(Debug, Clone)]
pub struct Node {
    pub browse_name: QualifiedName,
    pub refs: Vec<Ref>,
}

#[derive(Debug, Default)]
pub struct AddressSpace {
    pub nodes: Vec<Node>,
}

impl AddressSpace {
    /// The node at index `i`.
    pub fn node(&self, i: usize) -> &Node {
        &self.nodes[i]
    }
}

impl Node {
    pub fn property<'a>(&self, space: &'a AddressSpace, name: &str) -> Option<&'a Node> {
        todo!()
    }
}
```

Write `Node::property`: the property of this node with the given BrowseName, if it has one. A property is the target of a **forward** reference of type `HasProperty`, and its BrowseName is in namespace 0. The percent deadband of a subscription uses it to find the `EURange` of a variable.

Write it as one iterator chain over `self.refs`: keep the forward HasProperty references (`filter`), turn each into its target node (`map`, with `space.node(r.target)`), and take the first whose `browse_name.ns` is 0 and whose `browse_name.name` equals `name` (`find`). `browse_name.name` is a `Box<str>`: `&*n.browse_name.name == name` compares it with a `&str`.

The lifetime says that the returned node is borrowed from `space`, not from `self` or `name`: the caller may drop the node it started from and keep the property (the test `the_result_borrows_from_the_space_not_from_the_node` does). Try to remove `'a` and read the compiler's error.

**Why it matters.** Some behaviours depend on a property of a variable rather than on the variable itself: the percent deadband of a subscription needs the `EURange` of an analog item. Finding a property must be quick and must not copy anything.

**Before you start**, read section 7 (iterators) and the lifetime part of section 5.

**Pitfalls:**

- Following inverse references too: an inverse HasProperty reference goes from a property to its owner, the opposite direction; keep only `r.forward`.
- Comparing `n.browse_name.name == name` directly: a `Box<str>` is not a `&str`; dereference it (`&*`).
- Collecting into a `Vec` and then searching it: correct but allocates for nothing; `find` stops at the first match.

**When you are done.** Remove the `'a` lifetimes, read the compiler's message, and put them back.

Validate: `cargo course check R.7 ../intro` (tests: [`r07.rs`](../standalone/R/tests/r07.rs))

### Exercise R.8

**Sharing between threads: a Mutex that survives a panic** · ★☆☆ · `src/history.rs`

Create `src/history.rs`:

```rust
use std::sync::{Mutex, MutexGuard};

/// One historical value: a time (ms) and a value.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Sample {
    pub t: i64,
    pub v: f64,
}

/// The values of a variable, oldest first.
#[derive(Default, Debug)]
pub struct Store {
    pub samples: Vec<Sample>,
}

/// The history of one variable. Writers put new values in `staged`, a
/// short lock; the next reader moves them into the store.
#[derive(Default)]
pub struct History {
    store: Mutex<Store>,
    staged: Mutex<Vec<Sample>>,
}

impl History {
    pub fn new() -> History {
        History::default()
    }

    /// Records a new value.
    pub fn stage(&self, s: Sample) {
        self.staged.lock().unwrap_or_else(|e| e.into_inner()).push(s);
    }

    /// Moves the staged values into the store.
    pub fn drain(&self, st: &mut Store) {
        let mut staged = self.staged.lock().unwrap_or_else(|e| e.into_inner());
        st.samples.append(&mut staged);
    }

    pub fn lock(&self) -> MutexGuard<'_, Store> {
        todo!()
    }
}
```

`History` keeps the values of a variable in `store`. Writes of the variable's value do not take that lock: they put the value into a staging area (`stage`), and the next reader moves the staged values into the store (`drain`). fastua's [`History`](../../crates/fastua/src/history.rs) does the same with a lock-free staging area. Write `History::lock`:

1. lock `self.store`; if the mutex is poisoned (a thread panicked while holding it), take the guard anyway with `unwrap_or_else(|e| e.into_inner())`, so that one failed request does not make the variable's history unreadable for the rest of the server's life;
2. call `self.drain(&mut st)` so the caller sees every value written so far;
3. return the guard. The lock is released when the caller drops it.

**Why it matters.** The history of a variable is read by many sessions and written by the value updates. If one request panics while holding the lock (a bug), a plain `lock().unwrap()` would make every later history read panic too: one bug would turn into a permanent outage of that variable. The test `the_history_survives_a_panic_while_locked` makes a thread panic with the lock held.

**Before you start**, read section 9 (threads, `Mutex`, poisoning); `stage` and `drain` above already use the same poison handling.

**Pitfalls:**

- Dropping the guard before returning it (for example by returning `&mut Store`): the borrow checker refuses, because the data is only reachable while the guard lives.
- Forgetting `drain`: the tests then miss the values written just before the read.

**When you are done.** Explain in one sentence what `'_` in the return type ties together.

Validate: `cargo course check R.8 ../intro` (tests: [`r08.rs`](../standalone/R/tests/r08.rs))

### Exercise R.9

**Collections and Arc: the table of conditions** · ★★☆ · `src/alarms.rs`

Each alarm of a server's configuration is a **condition** (module 13), an `Arc<Condition>` shared by the variable that evaluates it, by the event bus and by the Acknowledge method. `Alarms` keeps them by NodeId (the enum of R.1). Create `src/alarms.rs`:

```rust
use crate::node_id::NodeId;
use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};

/// The configuration of an alarm.
#[derive(Clone, Debug, PartialEq)]
pub enum AlarmConfig {
    /// Active when the value is above `high`.
    Limit { high: f64 },
    /// Active when the value is false.
    Off,
}

impl AlarmConfig {
    /// The kind of condition, as the NodeId of its type in namespace 0.
    pub fn type_id(&self) -> u32 {
        match self {
            AlarmConfig::Limit { .. } => 2955,
            AlarmConfig::Off => 10637,
        }
    }
}

/// One alarm, shared by everyone that needs it.
#[derive(Debug)]
pub struct Condition {
    pub id: NodeId,
    pub source: NodeId,
    pub source_name: String,
    config: Mutex<AlarmConfig>,
    acked: AtomicBool,
}

impl Condition {
    pub fn new(id: NodeId, source: NodeId, source_name: &str, cfg: AlarmConfig) -> Condition {
        Condition {
            id,
            source,
            source_name: source_name.to_string(),
            config: Mutex::new(cfg),
            acked: AtomicBool::new(false),
        }
    }

    pub fn type_id(&self) -> u32 {
        self.config().type_id()
    }

    pub fn config(&self) -> AlarmConfig {
        self.config.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }

    pub fn set_config(&self, cfg: AlarmConfig) {
        *self.config.lock().unwrap_or_else(|e| e.into_inner()) = cfg;
    }

    pub fn acknowledge(&self) {
        self.acked.store(true, Ordering::Relaxed);
    }

    pub fn is_acknowledged(&self) -> bool {
        self.acked.load(Ordering::Relaxed)
    }
}

/// The conditions of the server, by NodeId.
#[derive(Default)]
pub struct Alarms {
    map: Mutex<HashMap<NodeId, Arc<Condition>>>,
}

impl Alarms {
    pub fn new() -> Alarms {
        Alarms::default()
    }

    /// The map, even if a thread panicked while holding it (R.8).
    fn lock(&self) -> MutexGuard<'_, HashMap<NodeId, Arc<Condition>>> {
        self.map.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// How many conditions there are.
    pub fn len(&self) -> usize {
        self.lock().len()
    }

    /// Whether there is none.
    pub fn is_empty(&self) -> bool {
        self.lock().is_empty()
    }

    pub fn upsert(&self, id: NodeId, source: NodeId, source_name: &str, cfg: AlarmConfig) -> (Arc<Condition>, bool) {
        todo!()
    }

    pub fn retain(&self, keep: &[NodeId]) {
        todo!()
    }

    pub fn get(&self, id: &NodeId) -> Option<Arc<Condition>> {
        todo!()
    }
}
```

When the configuration is loaded or reloaded, the loader calls `upsert` once per alarm, then `retain` with the list of the alarms it saw. Write the three methods:

- `upsert(…) -> (Arc<Condition>, bool)`:
  1. take the lock once, into a variable (`let mut map = self.lock();`), and keep it until the end, so that no other thread can insert the same id between your lookup and your insert;
  2. if `map.get(&id)` finds a condition `c` whose kind is unchanged (`c.type_id() == cfg.type_id()`) and whose `source` is the same NodeId, update it in place with `c.set_config(cfg)` and return `(c.clone(), false)`: the condition keeps its state (acknowledged), which is the point of a reload;
  3. otherwise build a new one, `Arc::new(Condition::new(id.clone(), source, source_name, cfg))`, insert it under `id` (this replaces an old condition of another kind), and return it with `true`.
- `retain(&self, keep: &[NodeId])`: remove every condition whose id is not in `keep`. Build a set first, `HashSet<&NodeId>` collected from `keep.iter()`, then call `HashMap::retain` with a closure `|id, _| keep.contains(id)`. With a `Vec` instead of a set, each lookup would cost a scan of the whole list.
- `get(&self, id: &NodeId) -> Option<Arc<Condition>>`: the condition, if any. `map.get` returns an `Option<&Arc<Condition>>` borrowed from the guard; the guard is dropped when `get` returns, so you must return an owned `Arc`: `.cloned()` turns the `Option<&Arc<_>>` into an `Option<Arc<_>>`.

Concepts used:

- **`HashMap::get` / `insert` / `retain`**: `get` takes a reference to the key and returns a reference to the value; `insert` takes ownership of both and returns the old value, if any; `retain` keeps the entries for which the closure returns true, in place.
- **`Arc::clone`** copies the pointer and increments an atomic reference count; the `Condition` itself is not copied. That is why `c.clone()` is cheap and why everyone sees the same condition.
- **`collect` into a set**: `keep.iter()` yields `&NodeId`; collecting into a `HashSet<&NodeId>` borrows the ids without cloning them. The type annotation is what tells `collect` which collection to build. (fastua uses a faster hasher than the standard one, section 8; the code is otherwise the same.)
- **The guard's scope**: everything you return must be owned (`Arc`, `bool`), never a reference into the map, because the map is only reachable while the guard lives.

**Why it matters.** Alarms survive configuration reloads: an operator who acknowledged an alarm must not see it come back unacknowledged because a file changed. That is exactly what `upsert` guarantees, by updating the existing condition instead of replacing it.

**Before you start**, read sections 8 and 9 (collections, `Arc`, `Mutex`).

**Pitfalls:**

- Taking the lock twice (`self.lock().get(…)` then `self.lock().insert(…)`): another thread can slip in between. The test `concurrent_upserts_of_the_same_id_create_one_condition` tries.
- Returning `map.get(id)` from `get`: it is a reference into the map, which cannot outlive the guard.
- Cloning the `Condition` instead of the `Arc`: it would compile only if `Condition` were `Clone`, and the copies would no longer share their state.

**When you are done.** Check that the boolean is `true` only when a new condition was created.

Validate: `cargo course check R.9 ../intro` (tests: [`r09.rs`](../standalone/R/tests/r09.rs))

### Exercise R.10

**Atomics: ids and counters without a lock** · ★★☆ · `src/diagnostics.rs`

Every new secure channel and every new subscription needs a unique id, and many threads create them at the same time. A `Mutex<u32>` would work; an atomic does the same job with one processor instruction. Create `src/diagnostics.rs`:

```rust
use crate::node_id::NodeId;
use std::sync::atomic::{AtomicU32, Ordering};

/// StatusCode Bad_UserAccessDenied.
pub const BAD_USER_ACCESS_DENIED: u32 = 0x801F_0000;

/// The services that have their own counters, by the NodeId (in namespace
/// 0) of their request type: Read, Write, Browse, Publish.
pub const SERVICES: [u32; 4] = [631, 673, 527, 826];

/// The slot of a service in the counters, if it has one.
pub fn service_slot(type_id: u32) -> Option<usize> {
    SERVICES.iter().position(|&s| s == type_id)
}

/// Index of the total request count; the total error count follows it.
pub const TOTAL_REQUESTS: usize = 2 * SERVICES.len();
/// Index of the count of requests refused with Bad_UserAccessDenied.
pub const UNAUTHORIZED_REQUESTS: usize = TOTAL_REQUESTS + 2;
/// The number of counters.
pub const COUNTERS: usize = UNAUTHORIZED_REQUESTS + 1;

/// Hands out unique ids to every thread.
pub struct Ids {
    next: AtomicU32,
}

impl Default for Ids {
    fn default() -> Ids {
        Ids::new()
    }
}

impl Ids {
    /// The first id is 1.
    pub fn new() -> Ids {
        Ids { next: AtomicU32::new(1) }
    }

    /// Starts at `v` (to test the wrap around).
    pub fn starting_at(v: u32) -> Ids {
        Ids { next: AtomicU32::new(v) }
    }

    pub fn next_id(&self) -> u32 {
        todo!()
    }
}

/// A session and its service counters.
pub struct Session {
    pub token: u32,
    pub counters: [AtomicU32; COUNTERS],
}

impl Session {
    pub fn new(token: u32) -> Session {
        Session { token, counters: std::array::from_fn(|_| AtomicU32::new(0)) }
    }

    /// The value of counter `i`.
    pub fn counter(&self, i: usize) -> u32 {
        self.counters[i].load(Ordering::Relaxed)
    }
}

pub fn count_request(session: Option<&Session>, auth_token: u32, type_id: &NodeId, result: Result<(), u32>) {
    todo!()
}
```

Write:

- `Ids::next_id(&self) -> u32`: take the next value of `self.next` with `fetch_add(1, Ordering::Relaxed)`, which adds 1 and returns the value **before** the addition, atomically: two threads can never get the same number. When the counter wraps around past `u32::MAX` it returns 0, and 0 is not a valid id (OPC UA reserves it for "no channel"), so loop until the value is not 0.
- `count_request(session, auth_token, type_id, result)`: the per-session service counters of SessionDiagnostics (Part 5 §6.3.4). `result` is the result of the service: `Ok(())` or `Err(status_code)`.
  1. Find the session: `session`, only if its `token` equals `auth_token` (a request with another token was not made by this session). Otherwise return. `let Some(s) = … else { return };` with `Option::filter` fits on one line.
  2. `let c = &s.counters;` is an array of `AtomicU32`. Its layout: for the service in slot `i`, the total count is at `2 * i` and the error count at `2 * i + 1`; then `TOTAL_REQUESTS` (all requests), `TOTAL_REQUESTS + 1` (all errors), and `UNAUTHORIZED_REQUESTS`.
  3. Always increment `c[TOTAL_REQUESTS]`; if `result` is an error, also `c[TOTAL_REQUESTS + 1]`; if the error is exactly `Err(BAD_USER_ACCESS_DENIED)`, also `c[UNAUTHORIZED_REQUESTS]`.
  4. If the request type is a namespace 0 numeric id (`type_id.as_ns0()`, R.1) that has a slot (`service_slot`, which returns `Option<usize>`), increment `c[2 * i]`, and `c[2 * i + 1]` on error. `Option::and_then` chains the two lookups.

Concepts used:

- **`fetch_add`** is a read-modify-write: no other thread can slip in between the read and the write. A `load` followed by a `store` would not be, and two threads could take the same id.
- **`Ordering::Relaxed`** guarantees only that the operation on this one atomic is indivisible; it orders nothing else. That is enough here because nothing else is published through these values: an id only has to be unique, a counter only has to be exact.
- **Atomics behind `&self`**: the methods take `&self`, not `&mut self`, yet change the counter. Atomics (like `Mutex`) give **interior mutability**: mutation through a shared reference, made safe by the hardware instruction. That is what lets every thread hold the same `Arc<Ids>`.
- **Wrapping**: atomic `fetch_add` wraps on overflow instead of panicking, which is why the 0 check is needed.

**Why it matters.** Ids must be unique across all threads: two secure channels with the same id would receive each other's messages. Diagnostics counters must be exact even when several requests finish at the same time. Atomics give both without making threads wait for each other. The tests run eight threads at once.

**Before you start**, read section 9 (atomics), and the comments of the constants above, which give the layout of the counters.

**Pitfalls:**

- Using `load` then `store(v + 1)`: two threads can read the same value and both return it.
- Returning the value *after* the addition: `fetch_add` returns the old value, which is what you want (the first id is 1).
- Counting requests of other sessions: compare the token before counting.

**When you are done.** Explain why `Ordering::Relaxed` is enough here (answer in the solution).

Validate: `cargo course check R.10 ../intro` (tests: [`r10.rs`](../standalone/R/tests/r10.rs))

### Exercise R.11

**Writing a test** · ★★☆ · `src/aggregate.rs`

The other exercises give you a function to write and tests that check it. This one is the other way round: the function exists, and you write the test, in your own crate. The course's test run once found that two aggregates of fastua, `Count` and `NumberOfTransitions` (module 12), returned 0 on a String variable; the fix came with a test that guards it. Here is the function, cut down to those two aggregates. Add it to `src/aggregate.rs` (from R.4):

```rust
/// The Count and NumberOfTransitions aggregates of a series of String
/// values. `before` is the last value before the interval, the starting
/// point of the transitions; it is not counted.
pub fn count_and_transitions(before: Option<&str>, values: &[&str]) -> (usize, usize) {
    let count = values.len();
    let mut last = before;
    let mut transitions = 0;
    for v in values {
        if last.is_some_and(|l| l != *v) {
            transitions += 1;
        }
        last = Some(v);
    }
    (count, transitions)
}
```

At the bottom of the same file, write a unit test module with one test named `count_and_transitions_on_strings`:

1. `#[cfg(test)] mod tests { use super::*; … }`: the module sees the items of its file, private ones included.
2. Build the values `"on"`, `"on"`, `"off"`, `"on"` into a local array.
3. Check with `assert_eq!` that `count_and_transitions(Some("off"), &values)` is `(4, 3)`: the value before the interval counts as the starting point, so off → on, on → on (no change), on → off, off → on.
4. Add two more cases: with no value before the interval (`None`), the first value has nothing to change from, so there are 2 transitions; with no value at all, `(0, 0)`.

`cargo course check R.11 ../intro` runs exactly that test in your crate (`cargo test --lib aggregate::tests::count_and_transitions_on_strings`) and checks that it exists and passes. A test is useful when it **fails** on wrong code, so check that too: in `count_and_transitions`, replace `l != *v` by `l == *v` and run `cargo test` in your crate; your test must fail. Then reproduce the original bug: make `count` count only the values that parse as a number (`values.iter().filter(|v| v.parse::<f64>().is_ok()).count()`); your test must fail with `left: (0, 3), right: (4, 3)`. Then undo the changes.

**Why it matters.** Every bug fixed should leave a test behind, so that it cannot come back unnoticed. Writing one is a skill of its own: choose the smallest input that shows the bug, compute the expected result by hand, and check that the test fails on the old code.

**Before you start**, read section 11 (tests).

**Pitfalls:**

- Naming the test or its module differently: the check looks for `aggregate::tests::count_and_transitions_on_strings` exactly.
- Forgetting the value before the interval: without it, NumberOfTransitions has no starting point and gives 2, not 3.

Validate: `cargo course check R.11 ../intro`

## Going further

- `NodeId::String` holds a `Box<str>` rather than a `String`. Measure `std::mem::size_of::<NodeId>()` with each, in a test. Why does it matter for a server with a million nodes?
- `Reader::array` returns a `Vec`. Find in fastua's [`codec.rs`](../../crates/fastua/src/codec.rs) a function that reads an array **without** allocating (`skip_string_array`), and say when that is possible.
- Section 9 says the `Send` and `Sync` traits rule out data races. Try to share an `Rc<T>` (the non-atomic reference count) with a thread in your crate: what does the compiler say?
- Read `ValueCell` in fastua's [`value.rs`](../../crates/fastua/src/value.rs) (module 4): it uses atomics and `unsafe` instead of a `Mutex`. What does it gain, and what must its `SAFETY` comments justify?
