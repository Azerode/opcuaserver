# Step 13 — Compact types, status codes and fast clocks

Part 2 starts here. Your server works; from now on each step turns one layer of it into fastua's design, and measures what that changes. This first step is about the smallest things the server handles millions of times: the built-in values, the status codes and the clock. A `Variant` that takes 24 bytes instead of 32, a `NodeId` lookup that costs 5 ns instead of 13, a timestamp that costs 3 ns instead of 22: none of these matters once, all of them matter on every request.

| | |
|---|---|
| **Specification** | [Part 6 §5.1.2](https://reference.opcfoundation.org/Core/Part6/v105/docs/5.1.2) (built-in types), [§5.2.2.4](https://reference.opcfoundation.org/Core/Part6/v105/docs/5.2.2.4) (String: null and empty), [§5.2.2.5](https://reference.opcfoundation.org/Core/Part6/v105/docs/5.2.2.5) (DateTime), [§5.3.1.10](https://reference.opcfoundation.org/Core/Part6/v105/docs/5.3.1.10) (the text form of a NodeId), [Part 3 §8.2.4](https://reference.opcfoundation.org/Core/Part3/v105/docs/8.2.4) (null NodeIds), [Part 4 §7.39](https://reference.opcfoundation.org/Core/Part4/v105/docs/7.39) (StatusCode), [StatusCode.csv](https://github.com/OPCFoundation/UA-Nodeset/blob/latest/Schema/StatusCode.csv), [NodeIds.csv](https://github.com/OPCFoundation/UA-Nodeset/blob/latest/Schema/NodeIds.csv) |
| **You write** | `src/types.rs` (rewritten), `Cargo.toml` (dependencies per operating system, release profile); you adapt `src/codec.rs` and the services to the new types |
| **Tests** | [`tests/step13.rs`](../tests/step13.rs) · `cargo course scratch check 13` (also runs the network tests of steps 4 to 12) |
| **Benchmark** | [`bench/step13.rs`](../bench/step13.rs) · `cargo course scratch bench 13`; network: `cargo course scratch bench net` |
| **Solution** | [solutions/13-compact-types.md](../solutions/13-compact-types.md) · reference code: fastua's [`types.rs`](../../../crates/fastua/src/types.rs) |
| **Prerequisite** | part 1 (steps 1 to 12) |
| **Main course** | [module 1](../../modules/01-binary-encoding.md), [module R](../../modules/R-rust.md) (Rust) |

## What you build

The module `types` of fastua: every built-in type with null strings kept apart from empty ones, matrices with their dimensions, a `NodeId` that hashes in one multiplication, the hash map the whole server uses, all the status codes and well-known node ids, and two clocks per operating system, one precise and one cheap. Your server keeps working with them: the network tests of part 1 still pass.

## Learning goals

- **OPC UA:** null versus empty values; the layout of a StatusCode (severity, sub-code, info bits); the text form of NodeIds; the DateTime epoch.
- **Rust:** `Box<str>` against `String`; how the compiler lays out an enum and when `Option` is free; implementing `Hash` and `Hasher` by hand; `#[cfg]` per operating system, target-specific dependencies and a justified `unsafe` call into the C library.
- **Performance:** the size of hot types and cache lines; what an allocation costs; SipHash against FxHash; the price of reading the hardware clock; the release profile.

## Before you start: setting up part 2

Do this once, at the start of part 2.

1. **Commit** your part 1 (`git init` if your crate has no repository yet): each step of part 2 is a before and an after, and you will want to compare.
2. **Measure your baseline.** Start your server in release mode in one terminal (`cargo run --release`), then in another:

   ```sh
   cargo course scratch bench net
   ```

   It connects with fastua's client and prints the session setup time, Read, Write and Browse round trips and a pipelined throughput. It keeps the results in `target/course-bench/net.txt` of your crate: every later run prints them next to its own. Run it two or three times; loopback latencies move by 10-30 % from run to run.
3. **The tests from now on.** Part 2 replaces the types and the codec of steps 1 and 2: delete `tests/step01.rs`, `tests/step02.rs` and `tests/step03.rs` from your crate (they test the part 1 API). The network tests of steps 4 to 12 only use your `server::{Config, Server, User, Access}` and talk to the server through the network: `cargo course scratch check 13` keeps running them, so you know your server still works after each change. They stay until step 18, where the demo address space gives way to the configuration file; step 19 brings network tests written for fastua's server API.
4. **The reference changes.** The solution of each step is now fastua's own code: the solution page walks through it, with links. The tests run against it in CI, in the package [`course/scratch/fast`](../fast/Cargo.toml) that compiles fastua's sources under your crate's name.

## 1. OPC UA: what the types must say

### 1.1 Null is not empty

A String on the wire is an Int32 length then the bytes; the length −1 is a **null** string, 0 an **empty** one ([§5.2.2.4](https://reference.opcfoundation.org/Core/Part6/v105/docs/5.2.2.4)). They mean different things: a null LocaleId means "no locale", a null ByteString user token means "none given", and a value written as an empty string must be read back as an empty string, not as null. Part 1 merged the two; a server that passes the conformance tests cannot. The same holds for ByteString and XmlElement. In Rust: `Option<Box<str>>`, `None` for null.

### 1.2 All the built-in types

Part 1 refused a few types inside a Variant. fastua keeps all of them: XmlElement (type 16: a String holding XML), ExpandedNodeId (a NodeId plus an optional namespace URI and server index), and matrices: an array Variant whose mask has bit `0x40` carries its **dimensions** after the elements (`[2, 3]` for 2 rows of 3). The elements are still stored flat, row after row; `dims` keeps the shape. A server that drops the dimensions sends a matrix back as a flat array.

| Type | Holds | In fastua |
|---|---|---|
| String, XmlElement | UTF-8 text or null | `Option<Box<str>>` |
| ByteString | bytes or null | `Option<Box<[u8]>>` |
| ExpandedNodeId | NodeId, namespace URI, server index | `Box<ExpandedNodeId>` |
| ExtensionObject | type id, encoding (0 none, 1 binary, 2 XML), body | `Box<ExtensionObject>` with an `encoding` byte |
| Array | element type, elements, optional dimensions | `Box<VariantArray>` |

### 1.3 StatusCode

A StatusCode is a UInt32 ([Part 4 §7.39](https://reference.opcfoundation.org/Core/Part4/v105/docs/7.39)):

| Bits | Meaning |
|---|---|
| 31-30 | severity: `00` Good, `01` Uncertain, `10` Bad |
| 29-16 | sub-code: which condition (`0x0034` NodeIdUnknown...) |
| 15-14 | StructureChanged, SemanticsChanged |
| 11-10 | InfoType: `01` when the low bits are DataValue info bits |
| 9-0 | limit bits, overflow, historian bits |

So `0x8034_0000` is Bad_NodeIdUnknown; `0x4092_0000` is Uncertain_InitialValue, what a variable holds before anything was written. A code is Good when its two top bits are 0: `code & 0xC000_0000 == 0`, whatever the low bits say. The names and values are in [StatusCode.csv](https://github.com/OPCFoundation/UA-Nodeset/blob/latest/Schema/StatusCode.csv); fastua names each one it uses as a constant of `types::status`.

### 1.4 NodeIds in text

Configuration files, logs and the command line write NodeIds as text ([Part 6 §5.3.1.10](https://reference.opcfoundation.org/Core/Part6/v105/docs/5.3.1.10)): `ns=2;i=42`, `ns=2;s=Pump.Speed`, `g=09087e75-8e5e-499b-954f-f2a9603db28a`, `b=AQID` (Base64). `ns=` is left out for namespace 0. A GUID is written as 8-4-4-4-12 hex digits, but on the wire its first three groups are little-endian: `09087e75-...` is sent as `75 7e 08 09 ...`. fastua stores GUIDs in wire order, so encoding them is a copy. A **null** NodeId is namespace 0 with a zero or empty identifier, of any kind ([Part 3 §8.2.4](https://reference.opcfoundation.org/Core/Part3/v105/docs/8.2.4)).

### 1.5 DateTime

A DateTime is an Int64 count of 100 ns intervals since 1601-01-01 UTC ([§5.2.2.5](https://reference.opcfoundation.org/Core/Part6/v105/docs/5.2.2.5)), the Windows FILETIME epoch. Every response header carries one, every DataValue up to two. How precise must they be? A SourceTimestamp says when a value changed: as precise as you can. The timestamp of a response header only tells the client roughly when the server answered: a few milliseconds of error are harmless.

## 2. The Rust you need

### 2.1 `Box<str>` instead of `String`

A `String` is a pointer, a length and a **capacity**: 24 bytes, because it can grow. A value decoded from a message never grows, so fastua stores `Box<str>`: a pointer and a length, 16 bytes. `Box<[u8]>` replaces `Vec<u8>` the same way. Convert with `.into()` (`"abc".into()`, `vec.into_boxed_slice()`); read with `&*s` or `.as_deref()` on an `Option`.

### 2.2 How big is an enum?

An enum is as big as its largest variant, plus a tag, rounded up to its alignment. `Variant::Guid([u8; 16])` alone makes the enum 17 bytes, 24 with alignment: everything larger is boxed (`NodeId`, `QualifiedName`, `ExtensionObject`, arrays...), so a `Variant` is 24 bytes and a number never allocates. Measure with `std::mem::size_of::<Variant>()`.

**The niche.** `Box` is never null, so `Option<Box<str>>` uses the null pointer for `None`: it is exactly as big as `Box<str>`. The compiler finds such unused bit patterns ("niches") in many types (references, `NonZeroU32`, `bool`, enum tags) and puts the tag of an outer enum there.

### 2.3 `Hash` by hand

`#[derive(Hash)]` on `NodeId` feeds the hasher the discriminant, then the namespace, then the value: three calls. You can implement `std::hash::Hash` yourself and feed it **one** 64-bit word for a numeric id, `(ns as u64) << 32 | value`. Then `PartialEq` and `Hash` must still agree: equal ids must hash the same (they do: the word is built from the same fields). For the other kinds, put the kind in the top bits of the first word so that a string id can never hash like a numeric one by construction.

A `HashMap<K, V, S>` takes the hasher factory `S` as a type parameter: `BuildHasherDefault<FxHasher>` makes a new `FxHasher::default()` for every key. A `type` alias names the result: `pub type FxHashMap<K, V> = HashMap<K, V, FxBuild>;`. Create one with `FxHashMap::default()` (not `::new()`, which only exists for the default hasher).

### 2.4 One function, three operating systems

Reading the clock is a system call (or a vDSO call on Linux) with a different API per system. Rust compiles only what matches the target:

```rust
#[cfg(unix)]
pub fn now_ticks() -> i64 { /* libc::clock_gettime */ }

#[cfg(windows)]
pub fn now_ticks() -> i64 { /* GetSystemTimePreciseAsFileTime */ }
```

`#[cfg(target_os = "linux")]` narrows to one system; `cfg(not(...))`, `cfg(any(...))` and `cfg(all(...))` combine conditions. A constant can have one definition per system, which keeps a function body single:

```rust
#[cfg(target_os = "linux")]
const CLOCK: libc::clockid_t = libc::CLOCK_REALTIME_COARSE;
#[cfg(not(target_os = "linux"))]
const CLOCK: libc::clockid_t = libc::CLOCK_REALTIME;
```

**This matters on macOS:** `libc` is not the same crate on every system. `CLOCK_REALTIME_COARSE` and `CLOCK_MONOTONIC_COARSE` only exist on Linux; using them under `#[cfg(unix)]` compiles on Linux and fails on macOS. fastua's macOS CI job caught exactly that. Check each `libc` item you use against the targets you build for ([docs.rs/libc](https://docs.rs/libc) has a platform selector).

Dependencies follow the same rule in `Cargo.toml`:

```toml
[target.'cfg(unix)'.dependencies]
libc = "0.2"

[target.'cfg(windows)'.dependencies]
windows-sys = { version = "0.61", features = ["Win32_Foundation", "Win32_System_SystemInformation"] }
```

Calling C is `unsafe`: the compiler cannot check that the pointer you pass is valid. Keep the block to the one call, and write above it why it is sound (`// SAFETY: t is a valid, writable timespec`). That comment is the convention fastua follows for every `unsafe` block (and clippy's `undocumented_unsafe_blocks` lint can enforce it).

### 2.5 Modules of constants

`pub mod status { pub const GOOD: u32 = 0; ... }` groups the codes; `status::BAD_NODE_ID_UNKNOWN` reads well at the call site, and `use status::*` imports them where many are used. A `const` costs nothing: it is pasted where it is used.

## 3. Performance: what costs here

Numbers measured on a 4-core x86-64 Linux VM with `bench/step13.rs`; yours will differ, the ratios less.

| | Part 1 | fastua | Why |
|---|---|---|---|
| `size_of::<Variant>()` | 32 B | 24 B | `Box<str>`, boxed large members |
| `size_of::<LocalizedText>()` | 48 B | 32 B | two `Option<Box<str>>` |
| clone of a String Variant | ~10 ns | ~10 ns | one allocation either way: avoid cloning, step 14 |
| lookup of a NodeId among 5 000 | ~13 ns (SipHash) | ~5 ns (FxHash) | one multiply instead of SipHash's rounds |
| `SystemTime::now()` / `now_ticks()` | ~21 ns | ~22 ns | reads the hardware counter (TSC) |
| `coarse_now_ticks()` | - | ~3.5 ns | reads the time of the last kernel tick |

**Size.** A cache line is 64 bytes. An array of 24-byte Variants holds 2.7 per line, of 32-byte ones 2. Everything that copies values (responses, notifications, history) moves a quarter less memory.

**Allocations.** `malloc` + `free` costs 10-20 ns and touches shared allocator state. A `String` in every decoded request is a few allocations per request: step 14 removes them from the request path with borrowed slices. Here, at least, values that are stored do not carry a capacity they never use.

**Hashing.** Rust's default `HashMap` uses SipHash-1-3 with a random key: it resists an attacker who picks keys that collide (hash flooding). fastua's maps are keyed by server-owned NodeIds (the address space, built from configuration), looked up on every request: FxHash, a rotate, a xor and a multiply per word, is 2-3x faster. The trade-off is explicit: never use FxHash for a map whose keys a client chooses freely in large numbers.

**Clocks.** `clock_gettime(CLOCK_REALTIME)` on Linux runs in user space (vDSO) but reads the hardware counter and converts it: ~20 ns on x86-64, ~30 ns on arm64 runners. `CLOCK_REALTIME_COARSE` returns the time the kernel stored at its last tick (1 to 4 ms ago): ~3 ns. fastua uses the coarse clock where milliseconds are enough (response headers, session activity) and the precise one for SourceTimestamps. On a request that costs 40 ns in total, that choice is half the budget. On macOS there is no coarse real-time clock: `coarse_now_ticks` reads the precise one. On Windows, `GetSystemTimeAsFileTime` (last tick) against `GetSystemTimePreciseAsFileTime`, with no conversion at all: FILETIME already counts 100 ns since 1601.

**The release profile.** `cargo build --release` optimises each crate in 16 pieces and keeps unwinding tables. fastua's workspace sets:

```toml
[profile.release]
opt-level = 3
lto = "fat"          # optimise across crates: std and your code together
codegen-units = 1    # one piece: the optimiser sees every function
panic = "abort"      # no unwinding tables, smaller and faster code
```

Builds get slower (a minute instead of seconds); the code gets 5-20 % faster on hot paths, more where small functions from other crates get inlined. Benchmarks are only comparable with the same profile: set it now.

## 4. The public items

The tests use these items of `miniua::types` (your crate), with fastua's names and signatures:

```rust
pub enum NodeId { Numeric(u16, u32), String(u16, Box<str>), Guid(u16, [u8; 16]), Opaque(u16, Box<[u8]>) }
impl Hash for NodeId                 // numeric: one word, (ns << 32) | value
impl NodeId {
    pub const NULL: NodeId;
    pub const fn ns0(id: u32) -> NodeId;
    pub fn namespace(&self) -> u16;
    pub fn with_namespace(self, ns: u16) -> NodeId;
    pub fn is_null(&self) -> bool;
    pub fn as_ns0(&self) -> Option<u32>;
    pub fn parse(text: &str) -> Result<NodeId, String>;
}
impl Display for NodeId              // ns=2;s=Pump.Speed, i=85, ns=1;g=..., b=<length>
pub fn parse_guid(text: &str) -> Option<[u8; 16]>;
pub fn format_guid(g: &[u8; 16]) -> String;
pub fn decode_base64(text: &str) -> Option<Vec<u8>>;

pub struct FxHasher { .. }           // Default, Hasher
pub type FxBuild = BuildHasherDefault<FxHasher>;
pub type FxHashMap<K, V> = HashMap<K, V, FxBuild>;

pub struct QualifiedName { pub ns: u16, pub name: Box<str> }                         // Default
pub struct LocalizedText { pub locale: Option<Box<str>>, pub text: Option<Box<str>> } // Default, new(&str)
pub struct ExtensionObject { pub type_id: NodeId, pub encoding: u8, pub body: Box<[u8]> }
pub struct ExpandedNodeId { pub node_id: NodeId, pub namespace_uri: Option<Box<str>>, pub server_index: u32 }
pub struct VariantArray { pub type_id: u8, pub items: Vec<Variant>, pub dims: Option<Vec<i32>> }
pub enum Variant {
    Empty, Boolean(bool), SByte(i8), Byte(u8), Int16(i16), UInt16(u16), Int32(i32), UInt32(u32),
    Int64(i64), UInt64(u64), Float(f32), Double(f64), String(Option<Box<str>>), DateTime(i64),
    Guid([u8; 16]), ByteString(Option<Box<[u8]>>), XmlElement(Option<Box<str>>), NodeId(Box<NodeId>),
    ExpandedNodeId(Box<ExpandedNodeId>), StatusCode(u32), QualifiedName(Box<QualifiedName>),
    LocalizedText(Box<LocalizedText>), ExtensionObject(Box<ExtensionObject>), Array(Box<VariantArray>),
}
impl Variant { pub fn type_id(&self) -> u8; pub fn string(s: &str) -> Variant; pub fn string_array(items: &[&str]) -> Variant }
pub struct DataValue {
    pub value: Option<Variant>, pub status: Option<u32>,
    pub source_timestamp: Option<i64>, pub source_picoseconds: Option<u16>,
    pub server_timestamp: Option<i64>, pub server_picoseconds: Option<u16>,
}
impl DataValue { pub fn value(v: Variant) -> Self }

pub fn now_ticks() -> i64;           // precise
pub fn coarse_now_ticks() -> i64;    // last kernel tick where the system has one
pub mod builtin { pub const BOOLEAN: u8 = 1; ... pub const DIAGNOSTICINFO: u8 = 25; }
pub mod ids { pub const ORGANIZES: u32 = 35; ... }
pub mod status { pub const GOOD: u32 = 0; ... pub fn is_good(code: u32) -> bool; }
```

Every type derives `Clone, PartialEq, Debug`; `NodeId`, `QualifiedName`, `LocalizedText` and `ExpandedNodeId` also `Eq`; `Variant` and `DataValue` also `Default`.

`ids` and `status` hold every constant your server uses. The tests check these: in `ids`, ORGANIZES, HAS_COMPONENT, HAS_PROPERTY, HAS_SUBTYPE, HAS_TYPE_DEFINITION, HIERARCHICAL_REFERENCES, REFERENCES, FOLDER_TYPE, BASE_DATA_VARIABLE_TYPE, PROPERTY_TYPE, OBJECTS_FOLDER, SERVER, SERVER_NAMESPACE_ARRAY, SERVER_SERVER_STATUS, SERVER_SERVER_STATUS_CURRENT_TIME, READ_REQUEST, READ_RESPONSE, SERVICE_FAULT; in `status`, GOOD, UNCERTAIN_INITIAL_VALUE, BAD_DECODING_ERROR, BAD_NODE_ID_UNKNOWN, BAD_ATTRIBUTE_ID_INVALID, BAD_TYPE_MISMATCH, BAD_NOT_WRITABLE, BAD_SESSION_ID_INVALID, BAD_TOO_MANY_OPERATIONS. Later steps need more: add them as you go, with the names of the CSV files in upper snake case (`BadNodeIdUnknown` becomes `BAD_NODE_ID_UNKNOWN`, `Server_ServerStatus_CurrentTime` becomes `SERVER_SERVER_STATUS_CURRENT_TIME`).

## 5. Tasks

### Task 13.1 — Release profile and baseline ★☆☆

**Why it matters:** a measurement you cannot compare is noise. Fix the build settings before the first number.

**How to proceed:** add the `[profile.release]` of §3 to your `Cargo.toml` (your crate is its own workspace: the profile goes in its `Cargo.toml`). Rebuild, run your server with `cargo run --release` and `cargo course scratch bench net` twice: that is your **before** for the whole of part 2.

**Pitfalls:** `panic = "abort"` also applies to `cargo run --release`, not to `cargo test` (tests always unwind). A panicking connection thread now ends the whole server: part 1 code that `unwrap`s on client input becomes a way to stop your server remotely. Look for `unwrap()` on decoded data and turn them into errors.

### Task 13.2 — The types ★★☆

**Why it matters:** every other module uses them; changing them later costs a rewrite.

**Before you start:** list where your part 1 code builds or matches strings (`Variant::String(s)`, `LocalizedText { text: String }`): those places change.

**How to proceed:**

1. Rewrite the structs and enums of §4. Keep the order of the `Variant` variants: it follows the built-in type ids, and the code that converts between them is easier to check.
2. `Variant::type_id`: one `match`, with `Array(a) => a.type_id`. `Variant::string` and `string_array` build non-null strings.
3. `LocalizedText::new(text)`: no locale, `Some(text)`.
4. Check the sizes with a test of your own (`size_of`), before the course test does.

**Pitfalls:**

- deriving `Default` on `Variant` needs `#[default]` on `Empty`;
- `ExtensionObject` and `Variant` cannot derive `Eq` (they can hold an `f64`): only `PartialEq`;
- do not box `Guid([u8; 16])`: 16 bytes fit in the 24, and GUID values are common in some industries.

### Task 13.3 — NodeId: hash, text, null ★★☆

**Why it matters:** the address space is looked up by NodeId on every Read, Write and Browse; configuration files name nodes in text.

**How to proceed:**

1. Implement `Hash` for `NodeId` as in §2.3: `state.write_u64((ns as u64) << 32 | v as u64)` for numeric ids; `write_u64(1 << 48 | ns)` then `write(bytes)` for strings; 2 and 3 for GUIDs and opaque ids.
2. `parse`: trim, then an optional `ns=<u16>;` prefix (`strip_prefix`, `split_once(';')`), then `split_once('=')` into the kind and the identifier: `i` (u32), `s` (non-empty string, kept as is, `=` and `;` included), `g` (with `parse_guid`), `b` (with `decode_base64`). Every failure is an `Err` with a message that quotes the text.
3. `Display`: `ns=N;` when N is not 0, then `i=`, `s=`, `g=` (`format_guid`) or `b=<length>`.
4. `parse_guid`: 36 characters, the hex digits without the dashes, then swap the first three groups into wire order (§1.4). `format_guid` does the reverse. `decode_base64`: the standard alphabet, padding optional, `None` on any other character.
5. `is_null` per §1.4, `as_ns0`, `namespace`, `with_namespace`, `ns0` (a `const fn`, usable in constants).

**Pitfalls:**

- `split_once('=')` on `ns=1;s=a=b` after the prefix gives `("s", "a=b")`: right. Splitting the whole text on `;` would break string ids;
- a GUID's text is big-endian for the first three groups only: the last 8 bytes stay in order;
- `"ns=70000;i=1"` must fail: parse the namespace as `u16`, not as `u32` then cast.

### Task 13.4 — FxHasher ★★☆

**How to proceed:** a struct with one `u64`, `Default` (0). For each 64-bit word: `hash = (hash.rotate_left(5) ^ word).wrapping_mul(0x517c_c1b7_2722_0a95)`. `write_u8/u16/u32/u64/usize` add one word; `write(bytes)` adds the bytes 8 at a time (`chunks_exact(8)`, `u64::from_le_bytes`), then the remainder padded with zeros to one last word. `finish` returns the state. Then `FxBuild` and `FxHashMap` (§2.3), and use `FxHashMap` for every map keyed by NodeId in your server.

**Pitfalls:** `wrapping_mul`, not `*`: a plain multiply panics on overflow in debug builds, and this one overflows every time by design. Mark the small methods `#[inline]`: they are called through the generic `Hasher` interface and must disappear into the caller.

### Task 13.5 — Status codes and ids ★☆☆

**How to proceed:** `pub mod builtin` (the 25 type ids of Part 6 §5.1.2), `pub mod ids`, `pub mod status` with `is_good`. Move the constants your part 1 code defines into them (the request and response encoding ids your dispatch uses go into `ids`: `READ_REQUEST` is 631, the id of its binary encoding).

**Pitfalls:** NodeIds.csv lists data types, their encodings and their nodes: `ReadRequest` is 629 (the data type), `ReadRequest_Encoding_DefaultBinary` is 631. Messages carry the encoding id.

### Task 13.6 — Clocks on Linux, macOS and Windows ★★★

**Why it matters:** the first `#[cfg]` code of the course, and a measurable gain on every response.

**Before you start:** add `libc` and `windows-sys` as in §2.4 (feature `Win32_System_SystemInformation` for the clock calls, `Win32_Foundation` for `FILETIME`).

**How to proceed:**

1. Unix `now_ticks`: a zeroed `libc::timespec`, `unsafe { libc::clock_gettime(libc::CLOCK_REALTIME, &mut t) }` with its SAFETY comment, then `(t.tv_sec as i64 + 11_644_473_600) * 10_000_000 + t.tv_nsec as i64 / 100`.
2. Unix `coarse_now_ticks`: the same with the per-OS constant of §2.4.
3. Windows: a zeroed `FILETIME`, `GetSystemTimePreciseAsFileTime` (precise) or `GetSystemTimeAsFileTime` (coarse), and `(high as i64) << 32 | low as i64`: no epoch conversion, FILETIME counts from 1601 too.
4. Use `coarse_now_ticks` for the ResponseHeader timestamp and `now_ticks` for SourceTimestamps and ServerTimestamps of values.

**Pitfalls:**

- `tv_sec` and `tv_nsec` are not `i64` on every target (32-bit ARM Linux, some BSDs): cast them, and allow clippy's `unnecessary_cast` on the function, as fastua does;
- do not convert through `f64`: a DateTime has 19 digits, a double keeps 15-16;
- you cannot build the Windows code on Linux without a cross toolchain. `rustup target add x86_64-pc-windows-gnu` plus the MinGW linker (`apt install mingw-w64`) lets `cargo check --target x86_64-pc-windows-gnu` type-check it; CI does the rest.

### Task 13.7 — Port your server ★★☆

**How to proceed:** `cargo build` lists every place the new types break. In your codec, a null String decodes to `None`, and `Writer::str(None)` writes −1; the decoder keeps array dimensions in `dims` and the ExtensionObject's encoding byte in `encoding`. Run `cargo course scratch check 13` until the network tests of steps 4 to 12 pass again.

**Pitfalls:** a client sends a null LocaleId and a null user name in places you compared with `""`: compare with `None` or `as_deref().unwrap_or("")` explicitly.

### Validate

```sh
cargo course scratch check 13
```

### Measure

```sh
cargo course scratch bench 13
```

prints your numbers against fastua's: the sizes must match, the clocks and the lookup within ~25 %. Then the network: restart your server in release mode and run `cargo course scratch bench net`. Expect little change there, a few percent on Read x100 and on the pipelined rate (fewer bytes copied, cheaper lookups): the network wake-ups (~20-30 µs per round trip on loopback) hide everything else for now. Step 19 attacks those; until then the in-process benchmarks show the gains.

### When you are done

Why does fastua not simply use `#[derive(Hash)]` and the FxHasher? Count the words a numeric NodeId feeds the hasher with the derive, then with fastua's `Hash` (answer in the solution).

## 6. Next

[Step 14](14-zero-copy-codec.md) rewrites the codec around these types: a `Reader` that borrows the receive buffer instead of copying strings out of it, and fast paths for the layouts real clients send.
