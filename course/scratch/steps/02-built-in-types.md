# Step 2 — Built-in types: NodeId, Variant, DataValue

Step 1 encoded numbers and strings. OPC UA messages are made of richer values: the **NodeId** that names every node, the **Variant** that can hold a value of any type, the **DataValue** that adds a status and timestamps to it, and a few more. They are the vocabulary of every service. In this step you define them as Rust types and teach your `Reader` and `Writer` to encode them.

| | |
|---|---|
| **Specification** | [Part 6 §5.1.2](https://reference.opcfoundation.org/Core/Part6/v105/docs/5.1.2) (the 25 built-in types), [§5.2.2.9](https://reference.opcfoundation.org/Core/Part6/v105/docs/5.2.2.9) to [§5.2.2.17](https://reference.opcfoundation.org/Core/Part6/v105/docs/5.2.2.17) (their encoding) |
| **You write** | `src/types.rs`, more of `src/codec.rs` |
| **Tests** | [`tests/step02.rs`](../tests/step02.rs) · `cargo course scratch check 2` |
| **Solution** | [solutions/02-built-in-types.md](../solutions/02-built-in-types.md) |
| **Prerequisite** | step 1 |

## What you build

A module `types` with the built-in types the server needs, and the methods of `Reader` and `Writer` that encode them. The tests encode each value with your code and with fastua's: the bytes must be identical.

## Learning goals

- represent the built-in types with Rust enums and structs;
- encode a NodeId in its most compact form;
- encode and decode a Variant, including arrays, and refuse unbounded nesting;
- encode optional fields with an encoding mask (LocalizedText, DataValue, DiagnosticInfo).

## 1. What the specification says

### 1.1 NodeId

A NodeId is a namespace index (UInt16) and an identifier of one of four kinds: numeric (UInt32), string, GUID or opaque (ByteString). Written in text as `ns=1;s=Demo.Setpoint` or `i=85` (namespace 0 is implied). Numeric ids are by far the most common, so the encoding has three numeric forms; the first byte says which ([§5.2.2.9](https://reference.opcfoundation.org/Core/Part6/v105/docs/5.2.2.9)):

| First byte | Form | Then |
|---|---|---|
| `0x00` | two-byte | Byte value (namespace 0, value ≤ 255) |
| `0x01` | four-byte | Byte namespace (≤ 255), UInt16 value (≤ 65 535) |
| `0x02` | numeric | UInt16 namespace, UInt32 value |
| `0x03` | string | UInt16 namespace, String |
| `0x04` | GUID | UInt16 namespace, Guid |
| `0x05` | opaque | UInt16 namespace, ByteString |

An encoder must use the smallest form that fits: `i=72` is `00 48`, `ns=5;i=1025` is `01 05 01 04`.

An **ExpandedNodeId** is a NodeId whose first byte may carry two flags: `0x80` (a namespace URI String follows the NodeId) and `0x40` (a UInt32 server index follows). Browse results use it; a server can read it and keep the NodeId.

### 1.2 Names and texts

- **QualifiedName** (a browse name): UInt16 namespace index, then a String.
- **LocalizedText** (a display name): an encoding mask byte, `0x01` if a locale String follows, `0x02` if a text String follows, then those fields. An absent field is not encoded at all.

### 1.3 ExtensionObject

A structure that the decoder may not know: a NodeId (the id of its **binary encoding**, not of its data type), an encoding byte (0 no body, 1 binary, 2 XML), then the body as a ByteString. The receiver can skip it without understanding it. A null ExtensionObject is `00 00 00`: the null NodeId `i=0` and encoding 0.

### 1.4 Variant

A value of any built-in type ([§5.2.2.16](https://reference.opcfoundation.org/Core/Part6/v105/docs/5.2.2.16)). One encoding byte: bits 0-5 the built-in type id, bit 7 (`0x80`) an array, bit 6 (`0x40`) array dimensions follow the array (a matrix). Then the value, or the Int32 length and the values. The type ids are:

| Id | Type | Id | Type | Id | Type |
|---|---|---|---|---|---|
| 0 | (empty) | 9 | UInt64 | 17 | NodeId |
| 1 | Boolean | 10 | Float | 18 | ExpandedNodeId |
| 2 | SByte | 11 | Double | 19 | StatusCode |
| 3 | Byte | 12 | String | 20 | QualifiedName |
| 4 | Int16 | 13 | DateTime | 21 | LocalizedText |
| 5 | UInt16 | 14 | Guid | 22 | ExtensionObject |
| 6 | Int32 | 15 | ByteString | 23 | DataValue |
| 7 | UInt32 | 16 | XmlElement | 24 | Variant |
| 8 | Int64 | | | 25 | DiagnosticInfo |

`Int32 5` is `06 05 00 00 00`; an array of one Boolean is `81 01 00 00 00 01`. Type 24 (Variant) is only allowed inside an array: an array of Variants, whose elements are whole Variants with their own encoding byte.

### 1.5 DataValue and DiagnosticInfo

- **DataValue** ([§5.2.2.17](https://reference.opcfoundation.org/Core/Part6/v105/docs/5.2.2.17)): a mask byte, then the fields present, in this order: `0x01` Value (Variant), `0x02` Status (StatusCode), `0x04` SourceTimestamp (DateTime), `0x10` SourcePicoseconds (UInt16), `0x08` ServerTimestamp, `0x20` ServerPicoseconds. A missing status means Good. Note the order: picoseconds of the source come before the server timestamp.
- **DiagnosticInfo**: a mask, then optional fields, the last of which (`0x40`) is another DiagnosticInfo. Servers send an empty one (`00`); a server reads one only to skip it.

## 2. The public items

In `miniua::types`, with `#[derive(Clone, PartialEq, Debug)]` (and `Eq, Hash` for `NodeId`, `Default` where it makes sense):

```rust
pub enum NodeId { Numeric(u16, u32), String(u16, String), Guid(u16, [u8; 16]), Opaque(u16, Vec<u8>) }
impl NodeId { pub const NULL: NodeId; pub const fn ns0(id: u32) -> NodeId; pub fn string(ns: u16, s: &str) -> NodeId; pub fn as_ns0(&self) -> Option<u32>; }

pub struct QualifiedName { pub ns: u16, pub name: String }
pub struct LocalizedText { pub locale: String, pub text: String }   // "" = absent
impl LocalizedText { pub fn new(text: &str) -> Self; }
pub struct ExtensionObject { pub type_id: NodeId, pub body: Vec<u8> }

pub enum Variant {
    Empty, Boolean(bool), SByte(i8), Byte(u8), Int16(i16), UInt16(u16), Int32(i32), UInt32(u32),
    Int64(i64), UInt64(u64), Float(f32), Double(f64), String(String), DateTime(i64), Guid([u8; 16]),
    ByteString(Vec<u8>), NodeId(Box<NodeId>), StatusCode(u32), QualifiedName(Box<QualifiedName>),
    LocalizedText(Box<LocalizedText>), ExtensionObject(Box<ExtensionObject>),
    Array(u8, Vec<Variant>),          // element type id, elements
}
impl Variant { pub fn type_id(&self) -> u8; pub fn is_array(&self) -> bool; }

pub struct DataValue { pub value: Option<Variant>, pub status: Option<u32>,
                       pub source_timestamp: Option<i64>, pub server_timestamp: Option<i64> }
impl DataValue { pub fn value(v: Variant) -> Self; pub fn status(code: u32) -> Self; }

pub fn now() -> i64;   // DateTime of now: 100 ns intervals since 1601-01-01 UTC
```

And in `miniua::codec`:

```rust
impl Reader<'_> {
    pub fn node_id(&mut self) -> DResult<NodeId>;
    pub fn expanded_node_id(&mut self) -> DResult<NodeId>;   // keeps the NodeId
    pub fn qualified_name(&mut self) -> DResult<QualifiedName>;
    pub fn localized_text(&mut self) -> DResult<LocalizedText>;
    pub fn extension_object(&mut self) -> DResult<ExtensionObject>;
    pub fn diagnostic_info(&mut self) -> DResult<()>;          // skips it
    pub fn variant(&mut self) -> DResult<Variant>;
    pub fn data_value(&mut self) -> DResult<DataValue>;
}
impl Writer<'_> {
    pub fn node_id(&mut self, id: &NodeId);
    pub fn expanded_node_id(&mut self, id: &NodeId);
    pub fn qualified_name(&mut self, q: &QualifiedName);
    pub fn localized_text(&mut self, t: &LocalizedText);
    pub fn null_extension_object(&mut self);
    pub fn extension_object(&mut self, e: &ExtensionObject);
    pub fn begin_extension_object(&mut self, encoding_id: u32) -> usize;   // returns where the length goes
    pub fn end_extension_object(&mut self, at: usize);
    pub fn empty_diagnostic_info(&mut self);
    pub fn variant(&mut self, v: &Variant);
    pub fn data_value(&mut self, dv: &DataValue);
}
```

Two simplifications against the specification, both deliberate: a Variant `String` holds a `String` (a null string decodes as empty), and matrices are read as flat arrays. XmlElement, ExpandedNodeId, DataValue and DiagnosticInfo inside a Variant are refused: a server of this size never needs them.

## 3. Tasks

### Task 2.1 — The types ★☆☆

Write `src/types.rs` with the types above, and `now()`.

**Before you start:** `std::time::SystemTime::now().duration_since(UNIX_EPOCH)` gives the time since 1970; OPC UA counts from 1601. The difference is 11 644 473 600 seconds, that is 116 444 736 000 000 000 intervals of 100 ns.

**Pitfalls:**

- `Variant::Array` keeps the element type: an empty array of Int32 is still an Int32 array, and its encoding byte says so (`0x86`);
- `NodeId` must derive `Hash` and `Eq`: step 7 stores nodes in a `HashMap<NodeId, Node>`.

### Task 2.2 — NodeId and ExpandedNodeId ★★☆

**Why it matters:** every request starts with the NodeId of its type, and names the nodes it works on with NodeIds.

**How to proceed:** write `Writer::node_id` with a `match` whose arms have guards (`NodeId::Numeric(0, v) if *v <= 0xFF`), from the smallest form to the largest. Then `Reader::node_id`: one byte, then a `match` on it. For `expanded_node_id`, mask the flags off the first byte (`kind & 0x3F`), decode the NodeId, then skip the URI and the server index if their flags are set.

**Pitfalls:**

- the four-byte form needs **both** a namespace ≤ 255 **and** a value ≤ 65 535: `ns=256;i=1` and `ns=1;i=65536` use the seven-byte form;
- an unknown first byte is a decoding error, not a panic.

### Task 2.3 — QualifiedName, LocalizedText, ExtensionObject, DiagnosticInfo ★★☆

**How to proceed:** the mask of `localized_text` is `1` if the locale is not empty, plus `2` if the text is not empty. `begin_extension_object` writes the NodeId `ns0(encoding_id)`, the byte 1, and a placeholder length of 0; it returns the position of that length. `end_extension_object(at)` writes `len() - at - 4` there with `patch_u32`. Later steps write structures this way, without knowing their size in advance. For `diagnostic_info`, read the mask and skip the fields it announces, in order: SymbolicId, NamespaceUri, LocalizedText, Locale (Int32 each, `0x01` to `0x08`), AdditionalInfo (String, `0x10`), InnerStatusCode (UInt32, `0x20`), InnerDiagnosticInfo (`0x40`, recursively).

**Pitfalls:** a recursive decoder can be fed a message that nests a thousand levels deep and overflows the stack. Count the depth in the `Reader` (a field `depth`) and refuse more than 16 levels.

### Task 2.4 — Variant ★★★

**Why it matters:** every value the server reads, writes or publishes is a Variant. A wrong encoding byte, and the client sees garbage or closes the connection.

**How to proceed:**

1. `Variant::type_id`: the table of §1.4 as a `match`; `Array(ty, _)` returns `ty`.
2. Write a private `Writer::scalar(&Variant)` that writes the value without the encoding byte. Then `Writer::variant`: for an array, the byte `ty | 0x80`, then `array(items, scalar)`; otherwise the byte `type_id()`, then `scalar`. In an array of Variants (type 24), each element is written with `variant`, not `scalar`.
3. Write a private `Reader::scalar(ty)`: a `match` on the type id. For 24 it returns `self.variant()`.
4. `Reader::variant`: the mask, the type (`mask & 0x3F`); for an array, `array(1, |r| r.scalar(ty))`, then the dimensions if `0x40` is set (an array of Int32, read and dropped). Count the depth as in task 2.3.

**Pitfalls:**

- a scalar of type 24, or an array of type 0, is invalid: refuse them;
- `array(1, ...)`: the smallest element is one byte (a Boolean): use 1 as the minimum size, whatever the type, so that a valid message is never refused.

### Task 2.5 — DataValue ★★☆

The mask is the OR of `0x01` (value present), `0x02` (status), `0x04` (source timestamp) and `0x08` (server timestamp). When decoding, read the fields in the wire order of §1.5 and skip the picoseconds (UInt16) if their bits are set.

### Validate

```sh
cargo course scratch check 2
```

### When you are done

Decode by hand the DataValue `05 0B 00 00 00 00 00 00 34 40 00 40 BA 19 E0 5B DB 01`: which fields are there, and what is the value? (Answer in the solution.)

## 4. Toward fastua

fastua's [`types.rs`](../../../crates/fastua/src/types.rs) keeps every built-in type, with `Option<Box<str>>` for strings (null and empty differ) and matrices with their dimensions. Its NodeId has a custom `Hash`: a numeric NodeId hashes as one 64-bit word, because the address space is looked up on every read. [Module 1](../../modules/01-binary-encoding.md) of the main course covers its [`Reader::variant`](../../../crates/fastua/src/codec.rs#L340) and [`Writer::node_id`](../../../crates/fastua/src/codec.rs#L593).
