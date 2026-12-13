# Module 0 — Foundations

This module is for readers who know some programming but have never met OPC UA, have not written a network protocol, or have only heard of the cryptography it uses. It gives the notions that the other modules take for granted, points to the Rust you need, and ends with five warm-up exercises that you do in a crate of your own, started with `cargo init` in any directory: they need nothing from this repository but its tests. If you already know all of it, skim the [map of the code](#6-a-map-of-the-code) and go to module 1.

| | |
|---|---|
| **Specification** | [Part 1](https://reference.opcfoundation.org/Core/Part1/v105/docs/) (overview and concepts), [Part 6 §5.2](https://reference.opcfoundation.org/Core/Part6/v105/docs/5.2) (UA Binary) |
| **Code** | [`codec.rs`](../../crates/fastua/src/codec.rs), [`types.rs`](../../crates/fastua/src/types.rs), [`json.rs`](../../crates/fastua/src/json.rs) |
| **Documentation** | [Glossary and OPC UA primer](../../docs/glossary.md), [Architecture](../../docs/architecture.md) |
| **Exercises** | 0.1 to 0.5, in your own crate (`cargo init --lib`) · [solutions](../solutions/00-foundations.md) · [reference crate](../standalone/0/reference/src/lib.rs) |
| **Prerequisite** | [Module R](R-rust.md), or some Rust |

## Learning goals

After this module you can:

- say what an OPC UA server does, and name its main parts: address space, services, secure channel, session, subscription;
- read a hexadecimal dump and find in it a little-endian integer, a float, a UTF-8 string and a GUID;
- explain why a TCP protocol needs framing, and what a thread per connection means;
- tell apart a hash, a MAC, a cipher, a signature and a key exchange, and say what each one protects against;
- find your way in fastua's source tree, and check an exercise of your own crate with `cargo course`.

## 1. The Rust you need

If you do not know Rust yet, do [module R, Rust for this course](R-rust.md) first: it teaches all of the following, in a crate of your own. Otherwise, check that you can read and write the following. Each point names the chapter of [The Rust Programming Language](https://doc.rust-lang.org/book/) (the "Rust Book") where it is taught.

| Notion | Where fastua uses it | Rust Book chapter |
|---|---|---|
| Ownership, borrowing, slices | everywhere; the decoder returns slices **borrowed** from the receive buffer instead of copies | "Understanding Ownership" |
| Structs, enums, `match` | `NodeId`, `Variant`, the service dispatch | "Using Structs…", "Enums and Pattern Matching" |
| `Vec`, `String`, `HashMap` | buffers, address space indexes | "Common Collections" |
| `Result`, `Option`, the `?` operator | every decoding step can fail | "Error Handling" |
| Generics, traits, lifetimes | `Reader<'a>`, the `'a` that ties a decoded string to its buffer | "Generic Types, Traits, and Lifetimes" |
| Tests, `cargo test` | every exercise is checked by tests | "Writing Automated Tests" |
| Closures and iterators | filters, browse results, aggregates | "Functional Language Features: Iterators and Closures" |
| `Arc`, `Mutex`, threads, atomics | one thread per connection, shared address space | "Fearless Concurrency" |
| `unsafe` | a few system calls and one buffer copy, each with a `SAFETY` comment | "Unsafe Rust" (in "Advanced Features") |
| Macros by example | `read_le!` and `write_le!` generate the integer readers and writers | "Macros" (in "Advanced Features") |

Two more references are useful while working: the [standard library documentation](https://doc.rust-lang.org/std/) (search for `u32::from_le_bytes`, `slice::chunks`, `str::from_utf8`) and, for the module on performance, [The Rustonomicon](https://doc.rust-lang.org/nomicon/) on what `unsafe` code must guarantee.

## 2. Bits and bytes

OPC UA's binary encoding (UA Binary, [Part 6 §5.2](https://reference.opcfoundation.org/Core/Part6/v105/docs/5.2)) is a sequence of bytes with no field names and no separators: the reader knows the type of the next field and reads exactly its size. To debug it, and to do the exercises, you need to read bytes the way the encoder wrote them.

### 2.1 Hexadecimal and bit masks

A byte is 8 bits, written as two hexadecimal digits: `0x00` to `0xFF`. A 32-bit value is 8 hex digits: `0x8000_0000` has only its top bit set (Rust allows `_` as a separator). To test bits, use a mask and `&`: `code & 0xC000_0000` keeps the two top bits of `code` and clears the others. To extract a field, shift then mask: `(code >> 16) & 0xFFFF` is the upper 16 bits.

OPC UA uses this everywhere. The clearest example is the **StatusCode** ([Part 4 §7, StatusCode](https://reference.opcfoundation.org/Core/Part4/v105/docs/7)), the 32-bit result of every operation:

| Bits | Meaning |
|---|---|
| 31–30 | **Severity**: `00` Good, `01` Uncertain, `10` Bad (`11` is reserved, and treated as Bad) |
| 29–16 | **Sub-code**: which Good, Uncertain or Bad (`BadNodeIdUnknown`, `UncertainDataSubNormal`…) |
| 15–0 | Flags and info bits (for example, a historian sets bits here to say a value was calculated) |

So `0x8034_0000` is Bad (top bits `10`), and `0x0000_0000` is plain Good.

### 2.2 Integers: size, sign and byte order

An integer type has a size (1, 2, 4 or 8 bytes) and is signed or unsigned. Signed integers use **two's complement**: `-1` as an `i32` is `0xFFFF_FFFF`, `-2` is `0xFFFF_FFFE`. In Rust, `-1i32 as u32 == 0xFFFF_FFFF` and the cast changes no bit.

A multi-byte integer must be written in some byte order. UA Binary uses **little-endian**: least significant byte first. The `u32` value `0x1234_5678` goes on the wire as `78 56 34 12`. Rust does it with `u32::to_le_bytes` and `u32::from_le_bytes`, which compile to a plain load or store on x86 and ARM (both little-endian).

### 2.3 Floats

`Float` and `Double` are IEEE 754 single and double precision, also little-endian. `1.5f64` is `0x3FF8_0000_0000_0000`, so on the wire `00 00 00 00 00 00 F8 3F`. IEEE 754 has values that integers do not: `NaN` (not a number), `+∞`, `-∞`, and `-0.0`. A decoder must accept them; the JSON encoding writes them as the strings `"NaN"`, `"Infinity"`, `"-Infinity"` because JSON numbers cannot.

### 2.4 Strings and byte strings

A `String` is UTF-8 text: ASCII characters take one byte, others two to four (`é` is `C3 A9`). On the wire it is an `Int32` **byte** length followed by the bytes, so `"héllo"` is `06 00 00 00 68 C3 A9 6C 6C 6F`. A length of `-1` (`FF FF FF FF`) means **null**, which is not the same as the empty string (length 0). A `ByteString` is the same thing without the UTF-8 rule. Arrays use the same prefix: element count, or `-1` for a null array.

Since the length comes from the client, a decoder must never trust it: a client that sends a length of two billion must get an error, not make the server allocate two gigabytes. Module 1 builds the decoder around that rule.

### 2.5 Base64

Text formats (the JSON encoding, the textual NodeId `b=AQID`, PEM certificates, the hashed passwords of the users file) need a way to write arbitrary bytes as text. **Base64** ([RFC 4648](https://www.rfc-editor.org/rfc/rfc4648)) takes the bytes 3 by 3 (24 bits) and writes them as 4 characters of 6 bits each, from the alphabet `A–Z a–z 0–9 + /`. When the input length is not a multiple of 3, the last group is padded with `=`: one byte gives 2 characters and `==`, two bytes give 3 characters and `=`. So `[1, 2, 3]` is `AQID` and `[0, 1, 2, 3, 4]` is `AAECAwQ=`.

### 2.6 GUID

A GUID is 16 bytes, usually written as 32 hex digits in groups of 8-4-4-4-12: `09087e75-8e5e-499b-954f-f2a9603db28a`. The binary encoding ([Part 6 §5.2.2](https://reference.opcfoundation.org/Core/Part6/v105/docs/5.2.2)) does not store these bytes in text order: it is a structure of `Data1` (UInt32), `Data2` (UInt16), `Data3` (UInt16) and `Data4` (8 bytes), and the three integers are little-endian like every other integer. The GUID above is therefore, on the wire:

```text
75 7e 08 09 | 5e 8e | 9b 49 | 95 4f f2 a9 60 3d b2 8a
 Data1 (LE)  Data2   Data3   Data4 (as written)
```

fastua stores a GUID as `[u8; 16]` in this wire layout, so encoding and decoding are a plain copy; only the conversion to and from text reorders bytes.

### 2.7 DateTime

A `DateTime` is an `Int64` count of 100-nanosecond intervals since 1 January 1601 UTC (the Windows `FILETIME` convention). The Unix epoch (1970) is `116_444_736_000_000_000` of these ticks.

## 3. Networking

### 3.1 TCP is a byte stream

TCP gives two programs a reliable, ordered stream of bytes in each direction. It does **not** keep message boundaries: one `send` of 100 bytes can arrive as two `read`s of 60 and 40, and two small sends can arrive in one read. A protocol on top of TCP must therefore say where each message ends. That is **framing**. UA TCP ([Part 6 §7.1](https://reference.opcfoundation.org/Core/Part6/v105/docs/7.1)) starts every message with an 8-byte header: a 3-byte type (`HEL`, `ACK`, `ERR`, `OPN`, `MSG`, `CLO`), a 1-byte chunk type (`F` final, `C` intermediate, `A` abort) and a `UInt32` total size. The receiver reads the header, then exactly the remaining bytes. Module 2 builds it.

By default the kernel delays small sends to group them (Nagle's algorithm). For a request/response protocol that costs up to tens of milliseconds, so fastua sets `TCP_NODELAY` on every connection.

### 3.2 Blocking, threads and polling

A **blocking** `read` puts the thread to sleep until data arrives. A **non-blocking** read returns at once, with the data or with "nothing yet" (`WouldBlock`). There are two classic designs for a server with many connections:

- one thread per connection, each blocking on its own socket (simple, and each connection's data stays in one CPU core's cache);
- a few threads multiplexing all sockets with an event loop (`epoll`, async runtimes such as Tokio), which scales to tens of thousands of connections.

fastua takes the first, because an industrial server has a few dozen clients that each want the lowest latency; [Architecture](../../docs/architecture.md#why-one-thread-per-connection-without-tokio) explains why. With `--busy-poll`, a thread may also spin on a non-blocking read for a while instead of sleeping, which saves the wake-up time of the scheduler (module 15).

### 3.3 Sharing data between threads

Threads that read the same data need it to be either immutable or protected. fastua uses three tools: `Arc` (shared ownership of immutable data, such as the address space snapshot), atomics (counters, flags, and the pointer to the current snapshot, swapped on reload) and, where unavoidable, a `Mutex`. The values of variables use a **seqlock**: readers never wait, and retry if a writer was in the middle of an update (module 4).

## 4. Cryptography, in concepts

The security modules (7 and 8) use the following building blocks. You do not need the mathematics, but you need to know what each one guarantees. fastua calls them from the [aws-lc-rs](https://crates.io/crates/aws-lc-rs) library and never implements them itself.

| Building block | What it does | Example in OPC UA |
|---|---|---|
| **Hash** (SHA-256, SHA-1) | Fixed-size fingerprint of any data. Anyone can compute it; changing one bit of the input changes the output completely. | A certificate's **thumbprint** is the SHA-1 of its bytes (20 bytes). |
| **MAC** (HMAC-SHA256) | A hash that needs a secret key: proves that someone holding the key wrote the message, and that it was not changed. | The symmetric signature of every message under the RSA policies. |
| **Key derivation** (P_SHA256, HKDF) | Turns a shared secret and some public values into as many key bytes as needed. | The channel's signing keys, encryption keys and IVs. |
| **Symmetric cipher** (AES-CBC) | Encrypts with a key both sides share. Fast. Gives confidentiality only, so it is paired with a MAC. | Message encryption under the RSA policies. |
| **AEAD** (AES-GCM, ChaCha20-Poly1305) | Encryption and authentication in one operation, with a **nonce** that must never repeat for a given key. | Message protection under the ECC policies. |
| **Asymmetric encryption** (RSA-OAEP) | Anyone can encrypt with the public key; only the owner of the private key decrypts. Slow, for small data. | Exchanging the channel's random nonces, encrypting a user's password. |
| **Signature** (RSA PKCS#1 v1.5 or PSS, ECDSA, Ed25519) | Only the private key signs; anyone with the public key verifies. Proves who wrote the data. | Signing the OpenSecureChannel messages and the session handshake. |
| **Key exchange** (ECDH, X25519) | Two parties each send a public key and compute the same secret, which an eavesdropper cannot. | The ECC policies' shared secret. |
| **X.509 certificate** | A public key with a name (the application URI), signed by an authority (CA) or by itself. Has a validity period and can be revoked (CRL). | Every OPC UA application has one; the server checks the client's against its trust list. |
| **Nonce** | A random value used once, so that replaying an old message or key does not work. | The client and server nonces of OpenSecureChannel and CreateSession. |

The general idea of a secure channel: the slow asymmetric operations (certificates, signatures, RSA or ECDH) are used once, at the start, to agree on symmetric keys; then every message uses the fast symmetric ones. The keys are renewed periodically. [Part 2](https://reference.opcfoundation.org/Core/Part2/v105/docs/) of the specification describes the security model, and [Security](../../docs/security.md) how fastua implements it.

## 5. OPC UA in ten minutes

Read the [Glossary and OPC UA primer](../../docs/glossary.md) now: it is short, and the rest of the course uses its vocabulary. The essentials:

- A **server** exposes an **address space**: a graph of **nodes** (objects, variables, methods, types) linked by typed **references**. Each node has a **NodeId** (`ns=2;s=Pump.Speed`) and **attributes** (`Value`, `DisplayName`, `DataType`…).
- A **client** calls **services** (Part 4) on it: `Browse` follows references, `Read` and `Write` access attributes, `Call` runs methods, `CreateSubscription` and `CreateMonitoredItems` ask to be notified of changes and events, `Publish` collects the notifications.
- The calls travel in a **secure channel** (signed and possibly encrypted), inside a **session** that identifies the user and their rights.
- On top of this, optional parts of the specification add **history** (Part 11), **aggregates** (Part 13: averages, minimums over intervals) and **alarms and conditions** (Part 9).

The specification is split into parts, all readable online at the [OPC Foundation reference](https://reference.opcfoundation.org/): Part 3 (address space model), Part 4 (services), Part 5 (standard nodes), Part 6 (encodings and transports) are the core. The course links the precise sections where they matter.

## 6. A map of the code

The whole server is one crate, [`crates/fastua`](../../crates/fastua). The table of [Architecture](../../docs/architecture.md#code-layout) lists every source file with the part of the specification it implements. In the order of the course:

| Modules | Files |
|---|---|
| 1 Encoding | `codec.rs`, `types.rs` |
| 2 Transport | `channel.rs`, `net.rs` |
| 3–4 Address space, values | `config.rs`, `address_space.rs`, `ns0.rs`, `value.rs`, `reload.rs` |
| 5–6 Services | `server.rs`, `services/` |
| 7–8 Security | `crypto.rs`, `ecc.rs`, `pki.rs`, `users.rs` |
| 9–10 Subscriptions, events, methods | `subscription.rs`, `services/subscription.rs`, `events.rs` |
| 11–13 History, aggregates, alarms | `history.rs`, `persist.rs`, `aggregates.rs`, `alarms.rs` |
| 14 HTTPS and JSON | `https.rs`, `json.rs` |
| 15 Performance and operations | `net.rs`, `diagnostics.rs`, `logging.rs` |

`client/` is a minimal client used by the tests and benchmarks; `cli.rs` reads the command line and `main.rs` starts the server. The end-to-end tests in [`crates/fastua/tests`](../../crates/fastua/tests) start a real server and talk to it.

To get started with fastua: build with `cargo build --release`, run `cargo test -p fastua` once to see everything pass, then try `cargo course list` and read the [course README](../README.md#how-an-exercise-works). The exercises of this module do not need any of that: they are written in a crate of your own (section 7).

## 7. Exercises

These warm-ups are the small functions that a server's encoder relies on. You write them in **a crate of your own**, in any directory, with no dependency and nothing from this repository:

```sh
mkdir foundations && cd foundations
cargo init --lib
```

Each exercise names the file to create in `src/`, gives the code around the functions you write (with `todo!()` where your code goes), and the module to declare in `src/lib.rs` (replace the example function that `cargo init` wrote there). The tests stay in this repository ([`course/standalone/0/tests`](../standalone/0/tests)); from the repository, the course tool runs them against your crate from outside, under the name `foundations`:

```bash
cargo course check 0.1 ../foundations    # ../foundations is your crate
cargo course solution 0.1                # where the reference solution is
```

`check` writes a small test package in the repository's `target/course-harness/foundations/` that depends on your crate by path, and runs `cargo test` on it; nothing is copied into your crate. With no directory, it looks for `foundations` next to the repository; installed with `cargo install --path course/tool`, `fastua-course check 0.1` checks the crate of the current directory. Module R, section 1, explains the same mechanism in more detail.

### Concepts and exercises

Each concept of this module and the exercises where you write its code.

| Concept | Section | Exercises |
|---|---|---|
| Hexadecimal and bit masks | §2.1 | 0.1, 0.4 |
| Integer sizes, sign and little-endian order | §2.2 | 0.2, 0.3 |
| Floats | §2.3 | reading; practised in 1.4 and 4.1 |
| Strings, byte strings and null | §2.4 | 0.2, 0.3 |
| Base64 | §2.5 | 0.5 |
| GUID text and wire forms | §2.6 | 0.4 |
| DateTime (100 ns ticks since 1601) | §2.7 | reading; practised in 14.7 |
| TCP as a byte stream | §3.1 | reading; practised in 2.2 |
| Blocking, threads and polling | §3.2 | reading; practised in 15.1, 15.3 |
| Sharing data between threads | §3.3 | R.8 to R.10, 4.3, 4.4 |
| Cryptography concepts | §4 | reading; practised in modules 7 and 8 |
| OPC UA overview, map of the code | §5, §6 | reading; every module builds on it |

### Exercise 0.1

**Good, Uncertain or Bad: the StatusCode severity** · ★☆☆ · `src/status.rs`

Create `src/status.rs` (and `pub mod status;` in `src/lib.rs`):

```rust
pub const GOOD: u32 = 0;
pub const GOOD_NO_DATA: u32 = 0x00A5_0000;
pub const UNCERTAIN: u32 = 0x4000_0000;
pub const BAD: u32 = 0x8000_0000;

pub fn is_good(code: u32) -> bool {
    todo!()
}
```

Write `is_good(code: u32) -> bool`, which says whether a StatusCode has the severity Good (section 2.1). One line is enough. `Uncertain` and `Bad` codes, and codes with the reserved severity `11`, are not good; the sub-code and the low 16 bits must not change the answer (`0x00A5_0000`, GoodNoData, is good).

**Why it matters.** Every value a server returns carries a StatusCode, and many decisions depend only on its severity: an aggregate counts good values, an alarm ignores bad ones, a client knows whether to trust a reading. A wrong test here silently changes all of those. fastua's version is [`status::is_good`](../../crates/fastua/src/types.rs#L679).

**Before you start**, read section 2.1 (hexadecimal, masks and shifts) and the StatusCode layout in section 5: the severity is the top two bits, `00` Good, `01` Uncertain, `10` Bad, `11` reserved.

**Pitfalls:**

- Comparing the whole code with `0` (`code == 0`): GoodNoData (`0x00A5_0000`) and every other good code with a sub-code would be treated as not good.
- Testing only the top bit (`code & 0x8000_0000 == 0`): that also accepts Uncertain codes (`01`).

**When you are done.** Check by hand: `is_good(0x00A5_0000)` is true, `is_good(0x4000_0000)` and `is_good(0x8000_0000)` are false.

Validate: `cargo course check 0.1 ../foundations` (tests: [`f01.rs`](../standalone/0/tests/f01.rs))

### Exercise 0.2

**Reading bytes without trusting them** · ★☆☆ · `src/codec.rs`

Create `src/codec.rs` (and `pub mod codec;`). It is the start of a UA Binary reader and writer; 0.2 writes three functions of the reader, 0.3 four of the writer:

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

    // Exercise 0.2.
    pub fn take(&mut self, n: usize) -> DResult<&'a [u8]> {
        todo!()
    }

    // Exercise 0.2.
    pub fn u8(&mut self) -> DResult<u8> {
        todo!()
    }

    // Exercise 0.2.
    pub fn bool(&mut self) -> DResult<bool> {
        todo!()
    }

    /// A little-endian Int32, built on `take`.
    pub fn i32(&mut self) -> DResult<i32> {
        Ok(i32::from_le_bytes(self.take(4)?.try_into().unwrap()))
    }

    /// A little-endian UInt32.
    pub fn u32(&mut self) -> DResult<u32> {
        Ok(u32::from_le_bytes(self.take(4)?.try_into().unwrap()))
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

    /// Bytes as they are.
    pub fn raw(&mut self, b: &[u8]) {
        self.buf.extend_from_slice(b);
    }

    /// A little-endian Int32.
    pub fn i32(&mut self, v: i32) {
        self.raw(&v.to_le_bytes());
    }

    /// What has been written.
    pub fn as_bytes(&self) -> &[u8] {
        &self.buf
    }

    // Exercise 0.3.
    pub fn u8(&mut self, v: u8) {
        todo!()
    }

    // Exercise 0.3.
    pub fn bool(&mut self, v: bool) {
        todo!()
    }

    // Exercise 0.3.
    pub fn bytes(&mut self, b: Option<&[u8]>) {
        todo!()
    }

    // Exercise 0.3.
    pub fn string(&mut self, s: &str) {
        todo!()
    }
}
```

A `Reader` holds a buffer `buf: &'a [u8]` and a position `pos`. Write:

- `Reader::take(n)`, which returns the next `n` bytes as a slice **borrowed from the buffer** (`&'a [u8]`, not tied to `&mut self`) and advances `pos`, or `Err(DecodeError)` if fewer than `n` bytes remain. It must not panic for any `n`, including `usize::MAX`, and a failed `take` must not move the position.
- `Reader::u8()`, which reads one byte.
- `Reader::bool()`: a Boolean is one byte, where 0 is false and any other value is true.

Then read `i32` and `u32`: every integer and float reader is built on `take`. (fastua generates them all with a macro, `read_le!`, in [`codec.rs`](../../crates/fastua/src/codec.rs).)

**Why it matters.** Everything a server reads from the network goes through `take`. If it trusted a length sent by a client, a few bytes could make the server read past its buffer or allocate gigabytes. Writing it correctly once protects every decoder built on top of it.

**Before you start**, read section 2.2 (integer sizes) and the Rust of section 1 (`Option`, `Result`, slices).

**Pitfalls:**

- Computing `self.pos + n` before checking it: with `n = usize::MAX` the addition overflows (a panic in debug builds). Compare `n` with `remaining()` instead.
- Returning a slice with the lifetime of `&mut self` instead of `'a`: the slice could then not be kept after the next read (the test `the_slice_outlives_the_reader` does). Take the slice from `self.buf` (which is `&'a [u8]`), not through `self`.
- Treating only `1` as true in `bool`: the specification says any non-zero byte is true.

Validate: `cargo course check 0.2 ../foundations` (tests: [`f02.rs`](../standalone/0/tests/f02.rs))

### Exercise 0.3

**Writing bytes, strings and null** · ★☆☆ · `src/codec.rs`

The `Writer` of 0.2's `codec.rs` appends to a `Vec<u8>`. Write:

- `Writer::u8(v)` and `Writer::bool(v)` (true is written as `1`);
- `Writer::bytes(b: Option<&[u8]>)`: a null ByteString (`None`) is the length `-1`; otherwise the `Int32` length, then the bytes. `Writer::i32` and `Writer::raw` exist.
- `Writer::string(s: &str)`, for a string that is never null: a String is UTF-8 bytes with the same length prefix.

**Why it matters.** The Writer builds every response. A ByteString or String written with a wrong length makes the client read the rest of the message shifted by a few bytes, and the error appears far from its cause. Null versus empty is a classic interoperability bug: `-1` and `0` mean different things.

**Before you start**, read section 2.4 (strings, byte strings and null).

**Pitfalls:**

- Writing an empty ByteString (`Some(&[])`) as `-1`: it must be length `0`; only `None` is `-1`.
- Writing the length as `usize` (8 bytes): the wire length is an `Int32` (4 bytes).
- Writing the number of characters instead of the number of bytes: `"héllo"` is 5 characters and 6 bytes; `str::len` gives bytes.

Validate: `cargo course check 0.3 ../foundations` (tests: [`f03.rs`](../standalone/0/tests/f03.rs))

### Exercise 0.4

**A GUID, from text to wire and back** · ★★☆ · `src/guid.rs`

Create `src/guid.rs` (and `pub mod guid;`):

```rust
pub fn parse_guid(text: &str) -> Option<[u8; 16]> {
    todo!()
}

pub fn format_guid(g: &[u8; 16]) -> String {
    todo!()
}
```

Write the two functions (section 2.6):

- `parse_guid` accepts the 36-character form with dashes (`09087e75-8e5e-499b-954f-f2a9603db28a`), upper or lower case hex, and returns the 16 bytes in **wire order**: the first three groups reversed byte by byte, the last two as written. Return `None` unless the text is 36 characters long and has exactly 32 hex digits once the dashes are removed. Braces (`{…}`) and the form without dashes are not accepted; you do not need to check where the dashes are.
- `format_guid` does the reverse: lower-case hex in groups of 8-4-4-4-12 separated by dashes.

**Why it matters.** GUID NodeIds appear in configuration files and in JSON as text, and on the binary wire as 16 bytes in a mixed byte order. Getting the order wrong gives a GUID that looks right in logs but names another node for every binary client.

**Before you start**, read:

- section 2.6 (GUID): the four fields `Data1` (UInt32), `Data2`, `Data3` (UInt16), `Data4` (8 bytes) and why the first three are reversed on the wire;
- `u8::from_str_radix` in the standard library documentation.

**Pitfalls:**

- Reversing all 16 bytes, or none: only the first 4, the next 2 and the next 2 are reversed.
- Checking only the digit count: a 40-character string with 8 dashes would pass. Check the total length (36) too.
- Formatting with `{:x}` instead of `{:02x}`: a byte below 16 would lose its leading zero.
- Slicing the text by byte positions without checking it is ASCII: `&text[0..2]` panics if it cuts a multi-byte character. Work on `text.bytes()`.

**When you are done.** Test with the example of the statement: its wire bytes start with `75 7e 08 09`.

Validate: `cargo course check 0.4 ../foundations` (tests: [`f04.rs`](../standalone/0/tests/f04.rs))

### Exercise 0.5

**Base64 by hand** · ★★☆ · `src/base64.rs`

Create `src/base64.rs` (and `pub mod base64;`):

```rust
const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

pub fn encode_base64(b: &[u8]) -> String {
    todo!()
}

pub fn decode_base64(text: &str) -> Option<Vec<u8>> {
    todo!()
}
```

Write the two functions (section 2.5), with the standard alphabet and `=` padding:

- `encode_base64` must produce the padded form: `[0, 1, 2, 3, 4]` gives `AAECAwQ=`.
- `decode_base64` accepts the padded and the unpadded forms, and returns `None` for a character outside the alphabet, and for an input whose last group has a single character (6 bits cannot make a byte).

Hints: work on groups of 3 bytes and 4 characters, and gather each group in a `u32` with shifts; `slice::chunks` gives the groups and the shorter last one.

**Why it matters.** ByteStrings travel as base64 in JSON (module 14) and in textual opaque NodeIds (`b=…`), and PEM certificates and password hashes are base64 too. fastua has no base64 dependency: its own two functions are what everything uses.

**Before you start**, read:

- section 2.5 (base64): 3 bytes become 4 characters of 6 bits, `=` pads the last group;
- `slice::chunks` and the shift operators `<<`, `>>`, `&`, `|` (section 2.1).

**Pitfalls:**

- Forgetting the padding in `encode_base64`: the tests expect `AAECAwQ=`, not `AAECAwQ`.
- Accepting a last group of one character in `decode_base64`: 6 bits cannot make a byte; return `None`.
- Pushing three bytes for every group when decoding: a last group of 2 characters gives 1 byte, of 3 characters 2 bytes.

Validate: `cargo course check 0.5 ../foundations` (tests: [`f05.rs`](../standalone/0/tests/f05.rs))

## Going further

- Decode by hand the bytes `0C 00 00 00 68 C3 A9 6C 6C 6F 20 77 6F 72 6C 64`. How many characters, how many bytes? What would `FF FF FF FF` mean in their place?
- Why can `Reader::take` return a slice that outlives the `&mut self` borrow? What would the decoder have to do if it returned `&[u8]` tied to `self`?
- `u8::from_str_radix` accepts a leading `+`. Does your `parse_guid` accept a string that is not a GUID because of it? Does it check where the dashes are? Do these leniencies matter for a server?
- Does your `decode_base64` accept `=` in the middle of the text? Find an input it accepts that RFC 4648 rejects. Is it worth rejecting?
- A thread per connection costs a stack (a few hundred KB of address space) and a kernel task. At what number of clients would you change the design, and what would you measure first?
