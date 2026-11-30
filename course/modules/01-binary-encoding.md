# Module 1 — UA Binary encoding

Every byte that fastua sends or receives on `opc.tcp` is UA Binary. Before a server can open a channel, read a value or publish a notification, it must turn bytes into typed values and back. This module builds that layer: the built-in types, the `NodeId`, the `Variant` and the `DataValue`.

| | |
|---|---|
| **Specification** | [Part 6 §5.1](https://reference.opcfoundation.org/Core/Part6/v105/docs/5.1) (built-in types), [Part 6 §5.2](https://reference.opcfoundation.org/Core/Part6/v105/docs/5.2) (UA Binary) |
| **Code** | [`codec.rs`](../../crates/fastua/src/codec.rs), [`types.rs`](../../crates/fastua/src/types.rs) |
| **Documentation** | [Transports and encodings](../../docs/transport.md#ua-binary-encoding) |
| **Exercises** | 1.1 to 1.6 · [solutions](../solutions/01-binary-encoding.md) |

## Learning goals

After this module you can:

- encode and decode every built-in type of OPC UA by hand;
- explain the six wire forms of a NodeId and why the smallest must be chosen;
- write a decoder that a hostile client cannot crash or make allocate memory;
- explain how a fast path can coexist with a generic decoder without changing behaviour.

## 1. What the specification says

### 1.1 The 25 built-in types

OPC UA defines 25 built-in types ([Part 6 §5.1.2](https://reference.opcfoundation.org/Core/Part6/v105/docs/5.1.2)). Every other type (structures, enumerations, requests, responses) is built from them. Each has a numeric id, used inside a `Variant` to say what it holds:

| Id | Type | UA Binary encoding |
|---|---|---|
| 1 | Boolean | 1 byte, 0 = false, anything else = true |
| 2, 3 | SByte, Byte | 1 byte |
| 4, 5 | Int16, UInt16 | 2 bytes little-endian |
| 6, 7 | Int32, UInt32 | 4 bytes little-endian |
| 8, 9 | Int64, UInt64 | 8 bytes little-endian |
| 10, 11 | Float, Double | IEEE 754, little-endian |
| 12 | String | Int32 length in bytes, then UTF-8; length −1 = null string |
| 13 | DateTime | Int64: 100 ns ticks since 1601-01-01 UTC |
| 14 | Guid | Data1 (UInt32 LE), Data2 (UInt16 LE), Data3 (UInt16 LE), Data4 (8 bytes) |
| 15 | ByteString | like String, raw bytes |
| 16 | XmlElement | like String |
| 17 | NodeId | encoding byte + compact body (see 1.2) |
| 18 | ExpandedNodeId | NodeId with flags 0x80 (namespace URI follows) and 0x40 (server index follows) |
| 19 | StatusCode | UInt32 |
| 20 | QualifiedName | UInt16 namespace index + String |
| 21 | LocalizedText | mask byte (1 = locale, 2 = text) + the present strings |
| 22 | ExtensionObject | NodeId of the encoding + encoding byte (0 none, 1 binary, 2 XML) + Int32 length + body |
| 23 | DataValue | mask byte + present fields (see 1.4) |
| 24 | Variant | encoding byte + value(s) (see 1.3) |
| 25 | DiagnosticInfo | mask byte + present fields, recursive |

Arrays are an Int32 count followed by the elements; −1 is a null array, 0 an empty one.

### 1.2 NodeId

A NodeId names a node: a namespace index (UInt16) and an identifier that is numeric, string, Guid or opaque (ByteString). On the wire, the first byte selects one of six forms ([§5.2.2.9](https://reference.opcfoundation.org/Core/Part6/v105/docs/5.2.2.9)):

| Byte | Form | Body | Size |
|---|---|---|---|
| `0x00` | Two byte | identifier (1 byte), namespace 0 implied | 2 |
| `0x01` | Four byte | namespace (1 byte) + identifier (UInt16) | 4 |
| `0x02` | Numeric | namespace (UInt16) + identifier (UInt32) | 7 |
| `0x03` | String | namespace (UInt16) + String | 3 + 4 + n |
| `0x04` | Guid | namespace (UInt16) + 16 bytes | 19 |
| `0x05` | Opaque | namespace (UInt16) + ByteString | 3 + 4 + n |

The upper two bits of the byte are the ExpandedNodeId flags. An encoder should use the **smallest** form that fits; a decoder must accept all of them. The textual form (`ns=2;i=42`, `s=Pump.Speed`, `g=09087e75-…`, `b=AQID`) is defined in [Part 6](https://reference.opcfoundation.org/Core/Part6/v105/docs/) (string form of a NodeId); `ns=` is omitted for namespace 0.

### 1.3 Variant

A Variant holds any built-in value. Its encoding byte ([§5.2.2.16](https://reference.opcfoundation.org/Core/Part6/v105/docs/5.2.2.16)) is:

- bits 0-5: the built-in type id;
- bit 7 (`0x80`): the value is an array (Int32 count, then the elements without their own encoding byte);
- bit 6 (`0x40`): array dimensions follow the array (Int32 count + Int32 each). The product of the dimensions must equal the element count. The bit is meaningless without bit 7.

A Variant can hold a Variant (type 24) only inside an array; nesting has no limit in the specification, so a decoder must impose one.

### 1.4 DataValue

A DataValue is a value with its quality and timestamps. Its mask byte ([§5.2.2.17](https://reference.opcfoundation.org/Core/Part6/v105/docs/5.2.2.17)) says which fields are present, and the fields follow **in this order**:

| Bit | Field |
|---|---|
| `0x01` | Value (Variant) |
| `0x02` | Status (StatusCode); omitted when Good (0) |
| `0x04` | SourceTimestamp (DateTime) |
| `0x10` | SourcePicoseconds (UInt16) |
| `0x08` | ServerTimestamp (DateTime) |
| `0x20` | ServerPicoseconds (UInt16) |

Note the trap: the bit order is not the field order. SourcePicoseconds (bit 4) comes **before** ServerTimestamp (bit 3).

## 2. How fastua does it

### 2.1 Reader and Writer

[`codec.rs`](../../crates/fastua/src/codec.rs) has two types:

- `Reader<'a>` holds a borrowed slice `buf: &'a [u8]` and a position. Every read is bounds-checked and returns `DResult<T> = Result<T, DecodeError>`; `DecodeError` converts to `BadDecodingError`. Strings and ByteStrings come back as `&'a str` / `&'a [u8]` **borrowed from the receive buffer**: decoding a request allocates nothing for them.
- `Writer<'a>` appends to a reused `&mut Vec<u8>`. The connection keeps its send buffer for its whole life, so encoding a response does not allocate either once the buffer has grown.

The integer readers and writers are generated by the macros `read_le!` and `write_le!` (`from_le_bytes` / `to_le_bytes`). `Writer::raw_prefix` copies a fixed-size array with one capacity check: it is how the write macros avoid calling `memcpy` for 4 or 8 bytes.

### 2.2 The hostile client rule

A client controls every length prefix. A naive decoder that does `Vec::with_capacity(n)` for a claimed `n = 2^31 − 1` allocates gigabytes before noticing that the message is 20 bytes long. fastua's rule is: **no allocation may exceed what the client actually sent**. `Reader::length(min_elem_size)` enforces it in one place: it rejects a count whose minimal encoded size (`count × min_elem_size`) is larger than what remains in the buffer, before anyone allocates. Every array and string decoder goes through it.

Recursion is the other attack: a Variant of Variant of Variant… or a DiagnosticInfo with nested inner infos. Both decoders carry a depth and fail past `MAX_DEPTH = 32`.

### 2.3 NodeId in memory

```rust
pub enum NodeId {
    Numeric(u16, u32),
    String(u16, Box<str>),
    Guid(u16, [u8; 16]),
    Opaque(u16, Box<[u8]>),
}
```

Numeric ids are the vast majority (namespace 0 is entirely numeric, and so are most client handles). They live inline, without heap, and the custom `Hash` implementation feeds them to `FxHasher` as **one** 64-bit word (`ns << 32 | id`): one multiplication per hash. String, Guid and Opaque ids carry a tag in bits 48+ so that `ns=1;s=x` and `ns=1;i=…` never collide by construction.

### 2.4 Fast paths

The generic decoder is correct for every input. Two fast paths make the common case cheaper **without changing the result**:

- `Reader::node_id` matches the first bytes as a slice pattern (`[0x00, v, ..]`, `[0x01, ns, lo, hi, ..]`…) and decodes the numeric and Guid forms inline; anything else falls to `node_id_slow`, marked `#[cold]` and `#[inline(never)]` so that it does not bloat the callers.
- `Reader::numeric_value_id` recognises in one bounds check the prefix that nearly every client sends in a Read: a numeric NodeId, an attribute id, a null or empty IndexRange and (for Read) a null or empty DataEncoding. For any other layout it returns `None` **without consuming anything**, and the caller uses the generic path.

The rule for a fast path is that it must accept a subset of what the generic decoder accepts and produce the same result for it. The test `numeric_value_id_fast_path` checks exactly that.

### 2.5 Extension objects without copies

`begin_extension_object` writes the encoding NodeId, the encoding byte 1 and a placeholder length, and returns the position of the length. The caller encodes the body directly into the buffer, then `end_extension_object` patches the length (`patch_u32`). No temporary buffer, no copy. The same "reserve, write, patch" technique is used for message headers in module 2.

## 3. Exercises

Start each exercise with the runner, which blanks the functions you have to write (their bodies become `todo!()`), and check it with the tests named in the exercise:

```bash
cargo course start 1.1
# … write the code …
cargo course check 1.1
cargo course reset 1.1   # put the original back
```

### Concepts and exercises

Each concept of this module and the exercises where you write its code.

| Concept | Section | Exercises |
|---|---|---|
| The 25 built-in types and their encoding | §1.1 | 0.2, 0.3, 1.2, 1.4 |
| NodeId: text form | §1.2 | 1.1 |
| NodeId: the six binary forms | §1.2, §2.3 | 1.3 |
| Variant: scalars, arrays, nesting depth | §1.3 | 1.4 |
| DataValue and its mask | §1.4 | 1.5 |
| Reader and Writer | §2.1 | 1.2 to 1.5 |
| The hostile client rule (lengths checked against the message) | §2.2 | 1.2, 1.4 |
| Fast paths | §2.4 | 1.6 |
| Extension objects without copies | §2.5 | reading; practised in 8.11 (`extension_object_raw`) and 14.5 |

### Exercise 1.1

**NodeId from text** · ★☆☆ · `types.rs`

Write `NodeId::parse(text: &str) -> Result<NodeId, String>`, which reads the textual form used in the configuration files.

Rules:

1. Surrounding spaces are ignored.
2. An optional `ns=<u16>;` prefix gives the namespace; without it the namespace is 0. A prefix without `;` or with a namespace that is not a `u16` is an error.
3. Then `<kind>=<value>` with kind `i` (UInt32), `s` (non-empty string, taken as is: it may contain `=` or `;`), `g` (Guid, use the existing `parse_guid`) or `b` (base64, use `decode_base64`).
4. Any other kind, or a missing `=`, is an error. The error message names the input.

**Why it matters.** Every node of a configuration file is named by a textual NodeId, and the server reads thousands of them at each load. A lenient parser would accept typos and create nodes nobody can find; a strict one with a clear message tells the user which line is wrong.

**Before you start**, read:

- §1.2 (the textual form `ns=<n>;<kind>=<value>`);
- `parse_guid` and `decode_base64` (module 0), which you reuse;
- `str::trim`, `str::strip_prefix`, `str::split_once` and `str::parse` in the standard library.

**Pitfalls:**

- Splitting the string identifier on `=` or `;` more than once: `s=a=b;c` is the string `a=b;c`. Use `split_once`, which cuts at the **first** separator only.
- Accepting `s=` (empty string): rule 3 says the string must not be empty.
- Parsing the namespace as `u32`: `ns=70000;i=1` must be an error, a namespace is a `u16`.

**When you are done.** Try by hand `ns=1;s=a=b`, `i=85`, `ns=x;i=1` and `z=1`, and say what each should give.

Validate: `cargo test -p fastua --lib types::tests::parse_node_ids`

### Exercise 1.2

**Lengths, strings and the hostile client** · ★★☆ · `codec.rs`

Write `Reader::length`, `Reader::bytes` and `Reader::str`.

- `length(min_elem_size)` reads an Int32. A negative value means null (`Ok(None)`). Otherwise, if `min_elem_size > 0` and `n × min_elem_size` exceeds the remaining bytes, it is an error. Beware of overflow in the multiplication.
- `bytes()` reads a ByteString as a slice **borrowed** from the buffer (`Option<&'a [u8]>`).
- `str()` is `bytes()` plus UTF-8 validation; invalid UTF-8 is a decoding error.

Questions to answer in your head before coding: why does `length` take a minimal element size instead of checking after decoding? What happens with `min_elem_size = 0`?

**Why it matters.** Lengths are the most dangerous field of a message: a client controls them, and a decoder that trusts a length allocates or reads whatever the client asks. `length` checks every count against the bytes that are really there before anything is allocated, so a 20-byte message can never cost more than 20 bytes of work.

**Before you start**, read:

- §2.1 and §2.2 (the Reader and the hostile client rule);
- your `take` from exercise 0.2;
- `usize::saturating_mul` in the standard library.

**Pitfalls:**

- Multiplying `n * min_elem_size` without saturation: on 32-bit targets, or with a large element size, it overflows and the check passes.
- Rejecting every count when `min_elem_size` is 0: 0 means "elements may be empty" (for example an array of null Variants could not be bounded), so no size check is possible; accept the count.
- Copying the bytes in `bytes()`: it must return a slice borrowed from the message, not a `Vec`.

Validate: `cargo test -p fastua --lib codec::tests::hostile_lengths_rejected` and `codec::tests::variants_roundtrip`

### Exercise 1.3

**The six forms of a NodeId** · ★★☆ · `codec.rs`

Write the encoder `Writer::node_id_flags(id, flags)` and the generic decoder `Reader::node_id_body(enc)`.

- The encoder picks the smallest form (table 1.2): two-byte for namespace 0 and id ≤ 255, four-byte for namespace ≤ 255 and id ≤ 65 535, numeric otherwise; String, Guid and Opaque have one form each. `flags` (the ExpandedNodeId bits) is OR-ed into the first byte.
- The decoder receives the encoding byte already stripped of its flags and reads the body. An unknown form is an error. A null String or ByteString identifier is read as empty.

**Why it matters.** NodeIds are in every request and response, so their size matters: the two-byte form encodes `i=85` in 2 bytes instead of 7. A server must decode all six forms, and should encode the smallest one; some clients compare encodings byte for byte.

**Before you start**, read:

- table 1.2 (the six forms and their encoding bytes 0x00 to 0x05);
- §2.3 (NodeId in memory);
- `Reader::guid`, `Writer::string`, `Writer::bytes` and `Writer::raw` in `codec.rs`.

**Pitfalls:**

- Choosing the four-byte form for `ns=0;i=200`: the two-byte form is smaller and must be preferred; the order of the `match` arms matters.
- Forgetting to OR `flags` into the first byte of every form, not only the numeric ones.
- Decoding a null String identifier as an error: the statement says to read it as empty.

Validate: `cargo test -p fastua --lib codec::tests::node_id_compact_encodings`

### Exercise 1.4

**Variant, scalars and arrays** · ★★★ · `codec.rs`

Write `Reader::variant_depth`, `Reader::scalar` and `Writer::variant`.

- Decoding: read the encoding byte, split type (bits 0-5), array (bit 7) and dimensions (bit 6). A scalar with the dimensions bit set is an error. For an array, read the count with `length(1)` (each element is at least one byte; a null array, count −1, decodes as an empty `VariantArray`), decode the elements with `scalar`, then the dimensions if present: each must be ≥ 0 and their product must equal the element count (use saturating multiplication).
- `scalar(ty, depth)` maps each type id of `types::builtin` to its `Variant`; type 0 is `Variant::Empty`; type 24 (a Variant inside a Variant: normally an array element, but a scalar is accepted too) recurses into `variant_depth` with `depth + 1`. DataValue (23), DiagnosticInfo (25) and any id above 25 are refused. `variant_depth` starts with `if depth > MAX_DEPTH`, like `diagnostic_info_depth`. The result of an array is `Variant::Array(Box<VariantArray { type_id, items, dims }>)`, where the elements of an array of Variant are stored as plain `Variant`s.
- Encoding: for a scalar, write `v.type_id()` then `Writer::scalar(v)`, which exists. For an array, write `type | 0x80` (and `| 0x40` with dimensions), the count, the elements (an element of an array of Variant is a full Variant with its own encoding byte, the others are bare scalars), then the dimensions.

**How to proceed:** write `scalar` first, as one `match` over the type ids of `types::builtin` (each arm calls the matching `Reader` method: `i32`, `string_owned`, `node_id`, `localized_text`, `extension_object`…), then `variant_depth` for scalars, then arrays and dimensions, then `Writer::variant`. `variants_roundtrip` covers each case; `hostile_lengths_rejected` sends an array that claims 2³¹ − 1 elements and 100 nested Variants, which must fail without allocating or panicking.

**Why it matters.** A Variant can hold any value, arrays and Variants inside Variants. That flexibility is what attackers use: a few bytes can claim two billion elements or nest a thousand levels deep. This decoder is where the server must refuse both, without allocating and without overflowing its stack.

**Before you start**, read:

- §1.3 (the encoding byte: type in bits 0-5, dimensions bit 6, array bit 7) and §2.2 (the hostile client rule);
- `types::builtin` (the type ids), the `Variant` enum and `VariantArray` in `types.rs`;
- `Writer::scalar` (already written) and `Reader::diagnostic_info_depth`, which shows the depth check pattern.

**Pitfalls:**

- Allocating with the claimed count before checking it: always go through `length(1)`.
- Forgetting the depth limit on type 24: a chain of nested Variants then recurses until the stack overflows.
- Multiplying dimensions with `*`: a hostile product overflows; use `saturating_mul` and compare with the element count.

Validate: `cargo test -p fastua --lib codec::tests::variants_roundtrip` and `codec::tests::hostile_lengths_rejected`

### Exercise 1.5

**DataValue** · ★☆☆ · `codec.rs`

Write `Reader::data_value` and `Writer::data_value`, following table 1.4. The encoder omits the status when it is Good (0) even if it is `Some(0)`.

**Why it matters.** A DataValue is what a Read returns and what a subscription reports: value, status and timestamps, each optional. The mask byte says which fields follow; a wrong bit or a wrong order shifts every field after it.

**Before you start**, read:

- table 1.4 (the mask bits and the **order** of the fields, which is not the order of the bits: source picoseconds come before the server timestamp);
- the `DataValue` struct in `types.rs`.

**Pitfalls:**

- Writing the fields in bit order: the source picoseconds (bit 0x10) come right after the source timestamp (0x04), before the server timestamp (0x08).
- Writing a Good status: the encoder must omit it (no bit, no field) even when it is `Some(0)`.

Validate: `cargo test -p fastua --lib codec::tests::data_value_roundtrip`

### Exercise 1.6

**The ReadValueId fast path** · ★★★ · `codec.rs`

Write `Reader::numeric_value_id(encoding: bool) -> Option<(NodeId, u32)>`.

A ReadValueId is NodeId, AttributeId (UInt32), IndexRange (String), DataEncoding (QualifiedName = UInt16 + String). A WriteValue starts the same way without the DataEncoding (`encoding = false`). Recognise in one go the layout: numeric NodeId (forms 0x00, 0x01, 0x02), attribute id, IndexRange null (`FF FF FF FF`) or empty (`00 00 00 00`), and with `encoding` a namespace 0 and a null or empty name. Return the NodeId and attribute id and advance past the whole prefix. For **any** other input, including a truncated buffer, return `None` and leave the position unchanged.

Constraint: a single slice access for the tail (`buf.get(a..b)?`), no per-field bounds checks.

**Why it matters.** Most Read requests ask for the Value of numeric NodeIds with no range and no encoding: the most common message of a SCADA system. Recognising that exact layout in one comparison, instead of decoding six fields one by one, is one of the reasons fastua answers a Read in microseconds.

**Before you start**, read:

- §2.4 (fast paths);
- the layouts of ReadValueId and WriteValue in the statement, and the numeric NodeId forms of table 1.2;
- slice patterns (`[0x00, v, ..]`) in the Rust reference: they match the first bytes of a slice.

**Pitfalls:**

- Advancing `pos` before every check has passed: on `None` the position must be unchanged, so that the slow path can decode the same bytes.
- Indexing `self.buf[i]` field by field: each index is a bounds check; the constraint asks for one `get(a..b)?` for the tail.
- Accepting a non-empty IndexRange or a non-zero DataEncoding namespace: those must go to the slow path.

Validate: `cargo test -p fastua --lib codec::tests::numeric_value_id_fast_path`

## Going further

- Count the bytes of a Read request for one value with the fast path layout. Where is the IndexRange?
- Why does `Reader::node_id` index `&self.buf[self.pos..]` without risk of panic?
- Read `Reader::extension_object_raw`: what does its first `if` save on every request? (Hint: every RequestHeader carries an empty `AdditionalHeader`.)
