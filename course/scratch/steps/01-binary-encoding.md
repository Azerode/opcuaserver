# Step 1 — UA Binary encoding: the primitive types

Everything an OPC UA client and server say to each other over `opc.tcp` is a sequence of bytes in the **UA Binary** encoding. Before a server can answer anything, it must read and write those bytes. In this step you create the crate and write its encoder and decoder for the primitive types: integers, floats, booleans, strings, byte strings, GUIDs and arrays.

| | |
|---|---|
| **Specification** | [Part 6 §5.2.2](https://reference.opcfoundation.org/Core/Part6/v105/docs/5.2.2) (built-in types), [§5.2.5](https://reference.opcfoundation.org/Core/Part6/v105/docs/5.2.5) (arrays) |
| **You write** | `src/lib.rs`, `src/codec.rs` |
| **Tests** | [`tests/step01.rs`](../tests/step01.rs) · `cargo course scratch check 1` |
| **Solution** | [solutions/01-binary-encoding.md](../solutions/01-binary-encoding.md) |
| **Prerequisite** | some Rust ([module R](../../modules/R-rust.md)); bytes, hexadecimal and little-endian ([module 0, §1](../../modules/00-foundations.md)) |

## What you build

A module `codec` with two types: `Writer`, which appends encoded values to a `Vec<u8>`, and `Reader`, which decodes values from a byte slice and never panics on bad input. Every later step uses them for every message.

## Learning goals

- encode and decode the fixed-size types in little-endian order;
- encode strings and byte strings with their length prefix, and tell null from empty;
- decode untrusted input safely: bounds checks, length checks before allocation, UTF-8 validation;
- write generic helpers for arrays.

## 1. What the specification says

UA Binary is a plain, compact encoding: no tags, no field names, the fields of a structure one after the other in a fixed order. The reader must know what comes next.

| Type | Encoding |
|---|---|
| Boolean | one byte: 0 is false, **any other value** is true; write 1 for true |
| SByte, Byte | one byte |
| Int16, UInt16, Int32, UInt32, Int64, UInt64 | 2, 4 or 8 bytes, **little-endian** (least significant byte first), two's complement for the signed ones |
| Float, Double | IEEE 754, 4 or 8 bytes, little-endian |
| String | Int32 length in bytes, then the UTF-8 bytes. Length **-1 is a null string**, 0 an empty one: they are different values |
| ByteString | the same with raw bytes |
| Guid | 16 bytes (the spec splits them in Data1 to Data4 with their own byte order; we keep the 16 bytes as they are on the wire, which is all a server needs) |
| Array | Int32 length, then the elements; -1 is a null array |

An example: the UInt32 `0x12345678` is `78 56 34 12`; the String `"abc"` is `03 00 00 00 61 62 63`; a null String is `FF FF FF FF`.

DateTime (an Int64 of 100 ns intervals since 1601-01-01) and StatusCode (a UInt32) need nothing more: step 2 uses `i64` and `u32` for them.

## 2. The public items

The tests use these (in `miniua::codec`):

```rust
pub struct DecodeError;                      // Debug, Clone, Copy, PartialEq, Eq
pub type DResult<T> = Result<T, DecodeError>;

pub struct Reader<'a> { /* private */ }
impl<'a> Reader<'a> {
    pub fn new(buf: &'a [u8]) -> Self;
    pub fn position(&self) -> usize;          // bytes consumed
    pub fn remaining(&self) -> usize;         // bytes left
    pub fn take(&mut self, n: usize) -> DResult<&'a [u8]>;
    pub fn u8(&mut self) -> DResult<u8>;      // also i8, bool, u16, i16, u32, i32, u64, i64, f32, f64
    pub fn length(&mut self, min_elem_size: usize) -> DResult<Option<usize>>;
    pub fn bytes(&mut self) -> DResult<Option<&'a [u8]>>;
    pub fn str(&mut self) -> DResult<Option<&'a str>>;
    pub fn string(&mut self) -> DResult<String>;      // null becomes ""
    pub fn guid(&mut self) -> DResult<[u8; 16]>;
    pub fn array<T>(&mut self, min_size: usize, f: impl FnMut(&mut Self) -> DResult<T>) -> DResult<Vec<T>>;
}

pub struct Writer<'a> { pub buf: &'a mut Vec<u8> }
impl<'a> Writer<'a> {
    pub fn new(buf: &'a mut Vec<u8>) -> Self;
    pub fn len(&self) -> usize;
    pub fn is_empty(&self) -> bool;
    pub fn u8(&mut self, v: u8);              // also i8, bool, u16, i16, u32, i32, u64, i64, f32, f64
    pub fn raw(&mut self, b: &[u8]);          // bytes as they are, no length
    pub fn patch_u32(&mut self, at: usize, v: u32);
    pub fn bytes(&mut self, b: Option<&[u8]>);
    pub fn str(&mut self, s: Option<&str>);
    pub fn string(&mut self, s: &str);
    pub fn guid(&mut self, g: &[u8; 16]);
    pub fn array<T>(&mut self, items: &[T], f: impl FnMut(&mut Self, &T));
}
```

These are the names of fastua's own [`Reader`](../../../crates/fastua/src/codec.rs#L28) and [`Writer`](../../../crates/fastua/src/codec.rs#L462): what you learn here reads the same in the real server.

## 3. Tasks

### Task 1.1 — Create the crate

Start from an empty directory, anywhere (next to the repository is the default the tool looks at):

```sh
mkdir miniua && cd miniua
cargo init --lib --edition 2021
```

That is the whole project: a `Cargo.toml` and a `src/lib.rs`. The tests of the course are not in it; `cargo course scratch check 1 ../miniua`, run from the repository, compiles them against your crate from outside ([How it works](../README.md#how-it-works)). (`cargo course scratch new` runs the same `cargo init` for you.) Replace the content of `src/lib.rs` with the module declaration:

```rust
pub mod codec;
```

and create `src/codec.rs`.

**Why it matters:** the tests import `miniua::codec::...`: the tool gives your crate the name `miniua` whatever its package name, and the module path is part of the contract.

### Task 1.2 — The Writer ★☆☆

Write `Writer` and its methods.

**Why it matters:** every response the server sends goes through it.

**Before you start:** `u32::to_le_bytes` gives the four bytes of a number in little-endian order, and `Vec::extend_from_slice` appends them. The ten number methods are the same code with a different type: a `macro_rules!` writes them once (fastua does so with `write_le!`), or write them out.

**How to proceed:**

1. `new`, `len`, `is_empty`, `raw`;
2. the numbers and `bool` (write `1` for true);
3. `bytes`: `-1` for `None`, otherwise the length as an `i32` and the bytes; `str` and `string` on top of it;
4. `guid`, `array`;
5. `patch_u32`: overwrite four bytes already written. Later steps write a message, then its length at the start, once it is known.

**Pitfalls:**

- the length of a string counts **bytes**, not characters: `"é"` is 2 bytes (`s.len()` is right, `s.chars().count()` is wrong);
- `bool` must be exactly 0 or 1 on the wire.

### Task 1.3 — The Reader ★★☆

Write `Reader`: a slice and a position.

**Why it matters:** the server decodes what any program on the network sends it. A panic on a short message, or a 2 GB allocation because a length field says so, is a denial of service. Every read checks the bounds and returns `Err(DecodeError)` instead.

**Before you start:** `<[u8]>::get(range)` returns `None` out of bounds; `u32::from_le_bytes` needs a `[u8; 4]`, which `slice.try_into()` gives.

**How to proceed:**

1. `take(n)`: if fewer than `n` bytes remain, `Err(DecodeError)` **without moving**; otherwise return the slice and advance. Every other method is built on it;
2. the numbers (a macro again), `u8`, `i8`, `bool` (any non-zero byte is true);
3. `length(min_elem_size)`: read an `i32`; negative means null (`Ok(None)`); otherwise, if `n * min_elem_size` is larger than what remains, it is an error. Use `saturating_mul`: `n * 8` can overflow on a 32-bit target;
4. `bytes` with `length(1)`, then `str` (check UTF-8 with `std::str::from_utf8`), then `string` (an owned `String`, null becomes empty: handy for fields where null and empty mean the same);
5. `guid`;
6. `array(min_size, f)`: the length (`length(min_size.max(1))`, null gives an empty vector), then `f` once per element.

**Pitfalls:**

- `length` must refuse a length that cannot fit **before** `Vec::with_capacity` allocates anything: that is the whole point of `min_elem_size` (the smallest encoded size of one element: 1 for a byte, 4 for a UInt32 or a String, which has at least its length);
- a failed read leaves the position unchanged (the tests check it after a failed `u32`);
- lengths below -1 are not an error in practice: treat every negative length as null, as fastua does.

### Validate

```sh
cargo course scratch check 1
```

The tests compare your bytes with the specification and with fastua's encoder, decode what fastua encodes, and feed your reader truncated and hostile input.

### When you are done

Write a test of your own that encodes a `u32`, a string and an array of `f64` with your `Writer`, prints the bytes in hexadecimal (`{:02X?}`), and decodes them back. Check one of them by hand against the table above.

## 4. Toward fastua

fastua's [`codec.rs`](../../../crates/fastua/src/codec.rs) has the same two types, with three differences that come from performance:

- decoding is **zero-copy**: `str()` returns a `&str` borrowed from the receive buffer, as yours does, and fastua uses it everywhere instead of `string()`: no allocation per request;
- the hot paths are `#[inline(always)]`, and fast paths read a whole fixed layout with one bounds check ([`Reader::peek`](../../../crates/fastua/src/codec.rs#L73), [`Reader::numeric_value_id`](../../../crates/fastua/src/codec.rs#L89));
- the writer appends to a buffer that lives as long as the connection, reserved once, so that encoding a response never allocates.

[Module 1](../../modules/01-binary-encoding.md) of the main course rebuilds these functions inside fastua.
