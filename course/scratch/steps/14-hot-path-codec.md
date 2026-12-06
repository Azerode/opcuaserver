# Step 14 — The codec on the hot path

Your part 1 `Reader` already borrows its buffer. This step makes it fast where it is called millions of times: a NodeId decoded with one bounds check instead of four, a ReadValueId recognised in one comparison, a hostile length refused before any allocation, strings and extension object bodies handed out as slices of the receive buffer, and a `Writer` that appends numbers without calling `memcpy`. The measure: decoding a 100-item Read request goes from about 1 µs to under 300 ns.

| | |
|---|---|
| **Specification** | [Part 6 §5.2](https://reference.opcfoundation.org/Core/Part6/v105/docs/5.2) (OPC UA Binary), [§5.2.2.9](https://reference.opcfoundation.org/Core/Part6/v105/docs/5.2.2.9) (NodeId forms), [§5.2.2.15](https://reference.opcfoundation.org/Core/Part6/v105/docs/5.2.2.15) (ExtensionObject), [§5.2.2.16](https://reference.opcfoundation.org/Core/Part6/v105/docs/5.2.2.16) (Variant, matrices), [§5.2.2.17](https://reference.opcfoundation.org/Core/Part6/v105/docs/5.2.2.17) (DataValue), [§5.2.5](https://reference.opcfoundation.org/Core/Part6/v105/docs/5.2.5) (arrays), [Part 4 §7.29](https://reference.opcfoundation.org/Core/Part4/v105/docs/7.29) (ReadValueId) |
| **You write** | `src/codec.rs` (rewritten) |
| **Tests** | [`tests/step14.rs`](../tests/step14.rs) · `cargo course scratch check 14` |
| **Benchmark** | [`bench/step14.rs`](../bench/step14.rs) · `cargo course scratch bench 14`; network: `cargo course scratch bench net` |
| **Solution** | [solutions/14-hot-path-codec.md](../solutions/14-hot-path-codec.md) · reference code: fastua's [`codec.rs`](../../../crates/fastua/src/codec.rs) |
| **Prerequisite** | step 13 |
| **Main course** | [module 1](../../modules/01-binary-encoding.md) (exercises 1.1 to 1.8 rewrite fastua's codec function by function) |

## What you build

fastua's `codec` module: the same `Reader` and `Writer`, with fast paths for the layouts real clients send, bounded decoding, borrowed results, and the complete encoding of every built-in type of step 13 (matrices included). The tests check the bytes, the bounds, the fast paths, that borrowed results point into the message, and that nothing allocates where nothing needs to: a counting allocator watches.

## Learning goals

- **OPC UA:** the exact layouts a server receives most (ReadValueId, null RequestHeader extension objects, numeric and GUID NodeIds); matrices; DataValue picoseconds; why every length is untrusted input.
- **Rust:** lifetimes on a struct (`Reader<'a>` hands out `&'a str` that outlive the reader); slice patterns (`[0x01, ns, lo, hi, ..]`); `const` generics (`peek::<N>()`); `#[inline(always)]`, `#[cold]` and `#[inline(never)]`; macros that generate methods; `From` for `?` conversions; an `unsafe` copy with its proof; a global allocator in a test.
- **Performance:** bounds checks and how to have one instead of several; branch layout (hot path inline, cold path out of line); allocation-free decoding; reusing buffers; measuring instead of assuming (one of fastua's encoders is slower than part 1's: you will see which and why).

## 1. OPC UA: what a server decodes most

### 1.1 Measured traffic

Every request starts with a RequestHeader: an authentication token (a GUID NodeId for most servers, fastua included), a timestamp, a handle, flags, an audit id (usually null), a timeout and an **AdditionalHeader**, an ExtensionObject that is almost always null: the three bytes `00 00 00`. Then, for the requests that dominate (Read, Write, Publish), arrays of small records. A Read item, a ReadValueId ([Part 4 §7.29](https://reference.opcfoundation.org/Core/Part4/v105/docs/7.29)), is:

```
NodeId | AttributeId (UInt32) | IndexRange (String) | DataEncoding (QualifiedName: UInt16 ns + String)
```

From UaExpert, open62541, the .NET stack or node-opcua, nearly every item has a numeric NodeId (two-, four- or seven-byte form), a null or empty IndexRange (`FF FF FF FF` or `00 00 00 00`) and a DataEncoding of namespace 0 with a null or empty name. That is 14 to 21 bytes whose layout is known in advance: a decoder can check it in one go.

### 1.2 Untrusted lengths

A String, ByteString or array starts with an Int32 length. A client can send `FF FF FF 7F` (2 147 483 647) in a 20-byte message. A decoder that calls `Vec::with_capacity(n)` first asks the allocator for gigabytes; one that pushes in a loop runs until the bytes run out. Part 6 lets a server limit array lengths ([§5.2.5](https://reference.opcfoundation.org/Core/Part6/v105/docs/5.2.5)); the cheapest limit is physical: `n` elements of at least `s` bytes each cannot be more than `remaining / s`. Check that **before** allocating.

### 1.3 Matrices

An array Variant with bit `0x40` set is followed by its dimensions: an Int32 count then that many Int32 ([§5.2.2.16](https://reference.opcfoundation.org/Core/Part6/v105/docs/5.2.2.16)). The product of the dimensions must equal the number of elements; a negative dimension is invalid. The bit on a scalar is invalid too.

### 1.4 DataValue

The mask ([§5.2.2.17](https://reference.opcfoundation.org/Core/Part6/v105/docs/5.2.2.17)) has six bits: `0x01` value, `0x02` status, `0x04` source timestamp, `0x08` server timestamp, `0x10` source picoseconds, `0x20` server picoseconds. The fields follow in this order: value, status, source timestamp, **source picoseconds**, server timestamp, server picoseconds (the picoseconds come right after their own timestamp, not in bit order). A status of Good (0) is the default when absent: an encoder leaves it out.

## 2. The Rust you need

### 2.1 Lifetimes on a struct

```rust
pub struct Reader<'a> { buf: &'a [u8], pos: usize }

impl<'a> Reader<'a> {
    pub fn str(&mut self) -> DResult<Option<&'a str>> { ... }
}
```

`&'a str` says the string lives as long as the **buffer**, not as long as the `&mut self` borrow of the reader. So you can decode a name, keep it, and go on decoding: the borrow checker sees the reader borrowed for the call only. Had `str` returned `&str` without `'a`, the elision rules would tie it to `&mut self`, and the next call would not compile while the first result is alive. The same holds for `take`, `bytes`, `rest`, `qualified_name_ref` and `extension_object_raw`.

### 2.2 Slice patterns

```rust
match *b {                             // b = &self.buf[self.pos..]
    [0x00, v, ..] => ...,              // at least 2 bytes, the first is 0x00
    [0x01, ns, lo, hi, ..] => ...,     // at least 4 bytes
    [0x02, n0, n1, v0, v1, v2, v3, ..] => ...,
    _ => ...,
}
```

A slice pattern checks the length once and binds the bytes by value. The compiler turns the whole `match` into a length comparison and a jump on the first byte: one bounds check for the whole NodeId instead of one per field.

### 2.3 Const generics

`fn peek<const N: usize>(&self) -> Option<&'a [u8; N]>` returns a reference to an array whose length is part of its type: the caller indexes it without bounds checks. `self.buf.get(pos..pos + N).map(|b| b.try_into().unwrap())`: the `unwrap` cannot fail (the slice has exactly N bytes) and the optimiser removes it.

### 2.4 Inlining

- `#[inline(always)]` on the tiny methods (`u8`, `u32`, `take`, `node_id`): they are called from other modules and must become a few instructions in the caller, not a call.
- `#[cold]` and `#[inline(never)]` on the rare path (`node_id_slow`: string and opaque ids): the compiler moves it out of the caller and lays the hot path out straight. Inlining everything would make the hot loop bigger and slower.
- A `macro_rules!` that generates the eight `u16`...`f64` methods keeps them identical and each `#[inline(always)]`.

### 2.5 Conversions for `?`

`impl From<DecodeError> for u32` (the status code Bad_DecodingError) lets a service written as `fn read(...) -> Result<(), u32>` call `r.u32()?`: `?` calls `From::from` on the error.

### 2.6 An `unsafe` copy, and its proof

`Vec::extend_from_slice(&x.to_le_bytes())` checks the capacity, then calls `memcpy` with a length known only at run time in its generic code, then updates the length. fastua's `raw_prefix` does one capacity check for 8 bytes, copies a **fixed** 8 bytes (a single `mov` on x86-64), and sets the length to the `n` bytes that count:

```rust
pub fn raw_prefix<const N: usize>(&mut self, b: &[u8; N], n: usize) {
    assert!(n <= N);
    self.buf.reserve(N);
    let len = self.buf.len();
    // SAFETY: `reserve` guarantees N writable bytes after `len`; the first
    // `n <= N` of them are initialised by the copy before `set_len`.
    unsafe {
        std::ptr::copy_nonoverlapping(b.as_ptr(), self.buf.as_mut_ptr().add(len), N);
        self.buf.set_len(len + n);
    }
}
```

The SAFETY comment is the proof: `reserve(N)` makes room for N bytes, the copy writes exactly N, `set_len` exposes only the `n` that were written. `assert!(n <= N)` keeps it sound even for a wrong caller (and is removed when `n` is a constant).

### 2.7 Watching allocations in a test

The test file installs a `#[global_allocator]` that counts calls in a thread-local counter, so tests running in parallel do not see each other. Each integration test file is its own program: the allocator only applies there.

## 3. Performance: what costs here

Numbers from `bench/step14.rs` on a 4-core x86-64 VM; part 1 is the miniua reference of step 12.

| | Part 1 | fastua | Why |
|---|---|---|---|
| decode a four-byte NodeId | 10.5 ns | 2.1 ns | one bounds check (slice pattern) instead of four, no error path in the way |
| decode ReadRequest x1 | 11.8 ns | 5.7 ns | |
| decode ReadRequest x100, every field | 970 ns | 350 ns | NodeIds, plus `qualified_name_ref` instead of building a `QualifiedName` |
| decode ReadRequest x100, `numeric_value_id` | - | 283 ns | one layout check per item, IndexRange and DataEncoding skipped |
| encode 100 DataValues (Double, 2 timestamps), reused buffer | 576 ns | 852 ns | see below |
| the same, new `Vec` every time | 725 ns | 940 ns | growing a `Vec` costs a few allocations and copies |

**Bounds checks.** Each `self.u8()?` is a comparison, a branch and an error path. They are cheap alone, but they keep the compiler from combining loads: four fields read separately are four checks and four byte loads; a slice pattern is one check and loads the compiler can merge.

**Allocation-free decoding.** A request decoded into owned `String`s and `Vec`s costs one allocation per string, plus the frees. fastua's services decode items one by one as they answer them (step 22), with `&str` borrowed from the message: a Read allocates nothing per item.

**Reusing buffers.** Writing a response into a new `Vec` grows it 8, 16, 32... bytes: several reallocations and copies. A per-connection buffer, `clear()`ed and reused, has the right capacity after the first response.

**Measure, do not assume.** The table shows one line where part 1 wins: encoding a whole `DataValue` costs fastua ~8.5 ns against ~5.8 for part 1. fastua's `Writer::data_value` handles six optional fields (picoseconds included) and tests the status against Good; part 1's handles four. It does not matter to fastua because its Read never calls it: step 15 stores values in cells that encode themselves into a fixed 30-byte buffer, and step 22 copies those bytes into the response. The lesson stands: a general function on a hot path costs what its generality costs, and only a measurement tells you where the hot path is.

## 4. The public items

```rust
pub struct DecodeError;                       // Debug, Clone, Copy, PartialEq, Eq
impl From<DecodeError> for u32                // Bad_DecodingError
pub type DResult<T> = Result<T, DecodeError>;

pub struct Reader<'a> { .. }
impl<'a> Reader<'a> {
    pub fn new(buf: &'a [u8]) -> Self;
    pub fn position(&self) -> usize;
    pub fn remaining(&self) -> usize;
    pub fn rest(&self) -> &'a [u8];
    pub fn peek<const N: usize>(&self) -> Option<&'a [u8; N]>;
    pub fn advance(&mut self, n: usize);                        // n already checked by the caller
    pub fn take(&mut self, n: usize) -> DResult<&'a [u8]>;      // does not move on failure
    pub fn u8 / i8 / bool / u16 / i16 / u32 / i32 / u64 / i64 / f32 / f64(&mut self) -> DResult<_>;
    pub fn length(&mut self, min_elem_size: usize) -> DResult<Option<usize>>;  // None: -1
    pub fn bytes(&mut self) -> DResult<Option<&'a [u8]>>;
    pub fn str(&mut self) -> DResult<Option<&'a str>>;
    pub fn string_owned(&mut self) -> DResult<Option<Box<str>>>;
    pub fn guid(&mut self) -> DResult<[u8; 16]>;
    pub fn node_id(&mut self) -> DResult<NodeId>;
    pub fn expanded_node_id(&mut self) -> DResult<ExpandedNodeId>;
    pub fn numeric_value_id(&mut self, encoding: bool) -> Option<(NodeId, u32)>;
    pub fn qualified_name_ref(&mut self) -> DResult<(u16, Option<&'a str>)>;
    pub fn qualified_name(&mut self) -> DResult<QualifiedName>;
    pub fn localized_text(&mut self) -> DResult<LocalizedText>;
    pub fn extension_object_raw(&mut self) -> DResult<(NodeId, u8, &'a [u8])>;
    pub fn extension_object(&mut self) -> DResult<ExtensionObject>;
    pub fn diagnostic_info(&mut self) -> DResult<()>;           // skipped
    pub fn variant(&mut self) -> DResult<Variant>;
    pub fn data_value(&mut self) -> DResult<DataValue>;
    pub fn array<T>(&mut self, min_size: usize, f: impl FnMut(&mut Self) -> DResult<T>) -> DResult<Vec<T>>;
    pub fn skip_string_array(&mut self) -> DResult<()>;
}

pub struct Writer<'a> { pub buf: &'a mut Vec<u8> }
impl<'a> Writer<'a> {
    pub fn new(buf: &'a mut Vec<u8>) -> Self;                   // appends to what buf holds
    pub fn len(&self) -> usize;  pub fn is_empty(&self) -> bool;
    pub fn u8 / i8 / bool / u16 / i16 / u32 / i32 / u64 / i64 / f32 / f64(&mut self, v: _);
    pub fn raw(&mut self, b: &[u8]);
    pub fn raw_prefix<const N: usize>(&mut self, b: &[u8; N], n: usize);
    pub fn patch_u32(&mut self, at: usize, v: u32);
    pub fn bytes(&mut self, b: Option<&[u8]>);
    pub fn str(&mut self, s: Option<&str>);
    pub fn string(&mut self, s: &str);
    pub fn null_array(&mut self);  pub fn empty_array(&mut self);
    pub fn string_array(&mut self, items: &[&str]);
    pub fn node_id(&mut self, id: &NodeId);
    pub fn expanded_node_id(&mut self, id: &ExpandedNodeId);
    pub fn local_expanded_node_id(&mut self, id: &NodeId);
    pub fn qualified_name(&mut self, q: &QualifiedName);
    pub fn localized_text(&mut self, t: &LocalizedText);
    pub fn text(&mut self, t: &str);                            // LocalizedText, text only
    pub fn null_extension_object(&mut self);
    pub fn begin_extension_object(&mut self, encoding_id: u32) -> usize;
    pub fn end_extension_object(&mut self, at: usize);
    pub fn extension_object(&mut self, e: &ExtensionObject);
    pub fn empty_diagnostic_info(&mut self);
    pub fn variant(&mut self, v: &Variant);
    pub fn data_value(&mut self, dv: &DataValue);
}
```

## 5. Tasks

### Task 14.1 — The cursor ★☆☆

**How to proceed:** `Reader { buf, pos }` (no depth field: the depth becomes a parameter, task 14.5). `take(n)` checks `n > remaining()` **before** moving, so a failed read leaves the position where it was. `peek::<N>` and `advance(n)` as in §2.3; `advance` only has a `debug_assert!`, its caller has checked. The eight numbers with a macro (§2.4), each `take(N)` then `from_le_bytes`. `impl From<DecodeError> for u32`.

**Pitfalls:** `remaining()` is `buf.len() - pos`; with `pos` never past the end it cannot underflow. Keep that invariant in every method that moves `pos`.

### Task 14.2 — Lengths, strings and borrowed results ★★☆

**Why it matters:** the one check that keeps a 20-byte message from making the server allocate 8 GB.

**How to proceed:**

1. `length(min)`: read an Int32; negative is `None`; then refuse `n * min > remaining` (`saturating_mul`, the product can overflow `usize` on 32-bit targets) when `min > 0`.
2. `bytes` = `length(1)` then `take`; `str` = `bytes` then `std::str::from_utf8` (an error is a `DecodeError`); `string_owned` copies.
3. `array(min, f)`: `length(min)`, then `Vec::with_capacity(n)`: safe now, `n` is bounded by the message size.
4. `qualified_name_ref` returns `(ns, Option<&'a str>)`; `skip_string_array` reads `length(4)` then `n` strings and keeps none.

**Pitfalls:** `min` must be the smallest **encoded** size of an element, never larger: 4 for a String (its length prefix alone), 14 for a ReadValueId (2 + 4 + 4 + 2 + 4 with the smallest NodeId). A larger value refuses valid messages.

### Task 14.3 — NodeIds with one bounds check ★★☆

**How to proceed:** `node_id` takes `let b = &self.buf[self.pos..];` (never out of bounds: `pos <= len`) and matches `*b` with the slice patterns of §2.2 for the two-, four- and seven-byte forms, plus the GUID form `[0x04, n0, n1, ref rest @ ..] if rest.len() >= 16` (session tokens). Every other case calls `node_id_slow`, `#[cold] #[inline(never)]`, which reads the encoding byte with `u8()?` and decodes the body: the general code you already have, string and opaque ids included. `expanded_node_id` reads the encoding byte, decodes the body with the flags masked off (`& 0x3F`), then the URI if `0x80`, the server index if `0x40`.

**Pitfalls:** a truncated four-byte id (`01 05 01`) must fail, not fall through to a shorter pattern: it does, because `[0x01, ns, lo, hi, ..]` does not match and the slow path then runs out of bytes. The Writer side keeps the smallest form (step 2); check both conditions of the four-byte form.

### Task 14.4 — The ReadValueId fast path ★★★

**Why it matters:** a Read of 100 values decodes 100 of these; the fast path skips two string decodings per item.

**How to proceed:** `numeric_value_id(encoding)`:

1. Match the NodeId's first bytes as in 14.3, numeric forms only, getting `(id, idlen)`; anything else returns `None`.
2. Take the `tail` that follows without consuming: 8 bytes (attribute + IndexRange length), 14 with `encoding` (plus UInt16 namespace and name length).
3. Accept only an IndexRange length of `FF FF FF FF` or `00 00 00 00`, and with `encoding` a namespace of `00 00` and a name length of null or 0.
4. Only then move `pos` past it all and return `Some((id, attribute))`.

**Pitfalls:** never move `pos` before you know you will return `Some`: the caller falls back to the general decoding from the same position. An empty IndexRange (length 0) is as valid as a null one: real clients send both.

### Task 14.5 — Variants, matrices and nesting ★★☆

**How to proceed:** pass the depth as a parameter: `variant()` calls `variant_depth(0)`, a nested Variant (type 24) calls `variant_depth(depth + 1)`, and `depth > 32` is an error. After the elements of an array whose mask has `0x40`: `length(4)`, then the dimensions, each `>= 0`, their product (`saturating_mul`) equal to the element count. `dims: Some(..)` only then. The `0x40` bit on a scalar is an error. The same depth parameter for `diagnostic_info` (it is skipped: the server never uses what clients send in it).

**Pitfalls:** the empty Variant (type 0) has no body; an array of type 0 is valid in fastua (it decodes to elements of `Empty`).

### Task 14.6 — Extension objects and DataValues ★★☆

**How to proceed:**

1. `extension_object_raw`: first compare the next three bytes with `[0, 0, 0]` (`self.buf.get(pos..pos + 3) == Some(&[0, 0, 0])`): the null object of every RequestHeader, returned without decoding anything. Otherwise NodeId, encoding byte (0: no body, 1 or 2: a ByteString body, anything else an error), and the body as a borrowed slice. `extension_object` copies the body into a `Box<[u8]>`.
2. `data_value` (both sides) per §1.4, picoseconds included; the writer leaves a Good status out.

**Pitfalls:** the wire order of the picoseconds (§1.4); `status: Some(0)` writes no status, so the round trip of such a value gives `status: None`.

### Task 14.7 — The Writer ★★☆

**How to proceed:** `raw_prefix` exactly as in §2.6, and the number methods through it (`let b = v.to_le_bytes(); self.raw_prefix(&b, b.len())`). Then `text` (mask 2 and the string), `string_array`, `null_array`, `empty_array`, `local_expanded_node_id` (a local id is encoded like a NodeId), `expanded_node_id` with its flags, `extension_object` (no length when the encoding is 0), and `variant` with the dimensions.

**Pitfalls:** in an array of Variants (type 24), each element is written with its own encoding byte (`variant`), the elements of any other array without (`scalar`).

### Task 14.8 — Use it ★★☆

Make your services use what this step provides: `qualified_name_ref` and `str` where they only compare or look up names, `numeric_value_id` in Read (and Write: a WriteValue starts like a ReadValueId without the DataEncoding, `numeric_value_id(false)`), `extension_object_raw` for the AdditionalHeader of the RequestHeader, one send buffer per connection reused for every response.

### Validate

```sh
cargo course scratch check 14
```

### Measure

`cargo course scratch bench 14`, then `cargo course scratch bench net` with your server restarted in release mode. In-process, the Read request decoding should be within ~25 % of fastua. Through the network, Read x100 should drop by about the decoding gain (~0.5-1 µs of a ~40 µs round trip: within the noise on loopback), and the 64-in-flight rate should rise a little. The round trips are still dominated by system calls and wake-ups: that is step 19.

### When you are done

Why must `numeric_value_id` accept both `FF FF FF FF` and `00 00 00 00` as the IndexRange length, and what would go wrong if it accepted any length and skipped the string? (Answer in the solution.)

## 6. Next

[Step 15](15-seqlock-values.md) stores the values themselves: a cell per variable that many threads read without a lock while one writes, and that encodes itself into the response.
