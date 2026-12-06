# Step 34 — The JSON encoding

Every message so far has been UA Binary: compact, fast, and unreadable without an OPC UA stack. Web applications, scripts and cloud services speak JSON. OPC UA Part 6 defines a **JSON encoding** of every type and service, so that a browser can call Read with a `fetch` and a person can read the answer. This step builds fastua's JSON encoding the way fastua does it: not a second service layer, but a **transcoder** between JSON and binary, driven by a table of every data type of namespace 0. The services you wrote in parts 2 to 5 stay exactly as they are; at step 35 the HTTPS transport puts the transcoder in front of them.

| | |
|---|---|
| **Specification** | [Part 6 §5.4](https://reference.opcfoundation.org/Core/Part6/v105/docs/5.4) (the JSON encoding: built-in types, Variant, DataValue, ExtensionObject, structures, enumerations), [§5.4.7](https://reference.opcfoundation.org/Core/Part6/v105/docs/5.4.7) (structures with optional fields), [§5.2](https://reference.opcfoundation.org/Core/Part6/v105/docs/5.2) (UA Binary, the other side of the transcoder) |
| **You write** | `src/json.rs` (`Types`, `DataType`, `Field`, `Kind`, `Transcoder`, `encode_base64`, `CONTENT_TYPE`); you copy `data/types.bin` |
| **Tests** | [`tests/step34.rs`](../tests/step34.rs) · `cargo course scratch check 34` |
| **Benchmark** | [`bench/step34.rs`](../bench/step34.rs) · `cargo course scratch bench 34` |
| **Solution** | [solutions/34-json-encoding.md](../solutions/34-json-encoding.md) · reference code: fastua's [`json.rs`](../../../crates/fastua/src/json.rs), the generator [`tools/gen_types.py`](../../../crates/fastua/tools/gen_types.py) |
| **Prerequisite** | step 33 |
| **Main course** | [module 14](../../modules/14-https-and-json.md) |

## What you build

```rust
let t = Transcoder::new(&space.namespaces);
let mut binary = Vec::new();
t.message_to_binary(br#"{"TypeId":"i=629","Body":{"NodesToRead":[{"NodeId":"nsu=urn:oven;i=1","AttributeId":13}]}}"#, &mut binary)?;
// binary = the ReadRequest's binary encoding id (i=631), then its body: what services::dispatch reads
let json = t.message_to_json(&response_binary)?; // {"TypeId":"i=632","Body":{"Results":[{"UaType":11,"Value":21.5,...}]}}
```

`message_to_binary` parses the JSON, finds the message's data type in the table, and walks its fields in definition order, writing each one with the binary `Writer` of step 14. `message_to_json` does the opposite with the `Reader`. Neither knows any service: ReadRequest, CreateSessionRequest and HistoryUpdateRequest are all rows of the same table.

## Learning goals

- **OPC UA:** the JSON encoding of each built-in type (Int64 as strings, Doubles with `"NaN"` and `"Infinity"`, DateTime in ISO 8601 with 100 ns precision, ByteString in Base64, NodeId as `ns=1;i=5` or `nsu=<uri>;i=5`); Variant as `{"UaType": n, "Value": ..., "Dimensions": [...]}`; DataValue with its Variant inline; ExtensionObject as `{"TypeId", "Body"}`; enumerations as numbers (or `Name_N`); the compact form that leaves default values out; structures with optional fields (`EncodingMask`) and unions (`SwitchField`); a message is an ExtensionObject named by its DataType or its binary encoding id.
- **Rust:** a table decoded once into a `OnceLock<Types>` (`include_bytes!` keeps it in the binary); `serde_json::Value` as a dynamic tree; recursion with an explicit depth limit (the stack is the attacker's target); `Option<&Value>` for "absent or null"; integer ranges checked with `i128` and `try_from`; RFC 3339 dates with the `time` crate (already a dependency of fastua).
- **Performance:** what a self-describing text format costs compared with a binary one: a tree of heap-allocated values and hash maps, number formatting and parsing, Base64 and date conversions; the measured gap (a binary Read decode is a few nanoseconds per value, JSON a few hundred); why the hot path stays binary and JSON is a door beside it.

## Before you start

`cargo course scratch check 33` passes. Copy the table (generated from the official `Opc.Ua.NodeSet2.Services.xml` by fastua's `tools/gen_types.py`; you do not need to run it):

```sh
cp ../fastua/crates/fastua/data/types.bin data/
```

Read the header comment of [`gen_types.py`](../../../crates/fastua/tools/gen_types.py): it documents the format. Add `serde_json` to your dependencies if it is not there yet (step 18 already uses it for the configuration).

## 1. OPC UA: the encoding

### 1.1 Built-in types

| Type | JSON | Example |
|---|---|---|
| Boolean, (S)Byte, (U)Int16, (U)Int32, Float, Double | number (`true`/`false` for Boolean) | `-5`, `1.5` |
| Int64, UInt64 | **string** (a JSON number loses precision past 2^53) | `"-9007199254740993"` |
| Float, Double special values | string | `"NaN"`, `"Infinity"`, `"-Infinity"` |
| String, XmlElement | string | `"héllo"` |
| DateTime | ISO 8601, UTC, up to 7 decimals | `"2026-11-25T21:00:00.1234567Z"` |
| Guid | string | `"72962b91-fa75-4ae6-8d28-b404dc7daf63"` |
| ByteString | Base64 | `"AAECAwQ="` |
| NodeId | string; namespace 0 bare, others by URI (`nsu=`) when the server knows it | `"i=85"`, `"nsu=urn:oven;s=Temp"`, `"g=..."`, `"b=AAE="` |
| ExpandedNodeId | string, with `svr=` and a URI the server may not know | `"svr=1;nsu=urn:other;b=AAE="` |
| StatusCode | object | `{"Code": 2155085824}` |
| QualifiedName | string | `"nsu=urn:a;Name"`, `"2:Name"` |
| LocalizedText | object | `{"Locale": "fr", "Text": "bonjour"}` |
| ExtensionObject | object | `{"TypeId": "i=884", "Body": {"Low": -1.5, "High": 2.5}}` |
| Variant | object | `{"UaType": 6, "Value": [1,2,3,4,5,6], "Dimensions": [2,3]}` |
| DataValue | object: the Variant's fields inline, then the status and timestamps | `{"UaType": 11, "Value": 2.5, "ServerTimestamp": "..."}` |
| DiagnosticInfo | object, recursive (`InnerDiagnosticInfo`) | `{"AdditionalInfo": "x"}` |

In the **compact** form, a field equal to its default (0, false, null, an empty string, a Good status) is left out: a Good ResponseHeader has no `ServiceResult`. A reader treats a missing field as its default.

### 1.2 Structures, enumerations, messages

A structure is a JSON object, its fields by name, in any order; the binary side writes them in **definition order**, which is why the table keeps the fields in that order. An **enumeration** is its numeric value (fastua also accepts `"Neither_3"`, the verbose form). A structure with **optional fields** has an `EncodingMask` (one bit per optional field, in order); a **union** a `SwitchField` (1-based index of the field present). When a client sends neither, the server computes them from the fields present.

A **message** is an ExtensionObject: `{"TypeId": "i=629", "Body": {...}}`. The TypeId may be the DataType (ReadRequest, `i=629`) or its binary encoding (`i=631`); the answer names the DataType.

### 1.3 Namespaces

JSON is meant to be read without a session's NamespaceArray at hand, so NodeIds of namespaces other than 0 travel with their URI. The transcoder takes the server's namespace table: `nsu=urn:oven;i=1` becomes `ns=2;i=1` on the binary side if `urn:oven` is index 2, and back. An unknown URI in a NodeId is an error; in an ExpandedNodeId it is kept as a URI (that is what ExpandedNodeId is for).

## 2. The Rust you need

### 2.1 A static table

```rust
static DATA: &[u8] = include_bytes!("../data/types.bin");
pub fn get() -> &'static Types {
    static T: OnceLock<Types> = OnceLock::new();
    T.get_or_init(|| Types::parse(DATA).expect("data/types.bin is valid"))
}
```

The file is compiled into the binary; the first JSON request decodes it into two `HashMap`s (by DataType id, by encoding id); every later call gets a `&'static Types`. Compare step 16: namespace 0 is decoded the same way.

### 2.2 Walking a dynamic tree

`serde_json::from_slice` gives a `Value` (`Null`, `Bool`, `Number`, `String`, `Array`, `Object(Map)`). The transcoder walks it guided by the table: `write_value(v: Option<&Value>, data_type, rank, w, depth)`. `None` (absent) and `Some(Value::Null)` both mean "default". Every recursive call passes `depth + 1` and fails past `MAX_DEPTH` (64): a request of 200 nested DiagnosticInfos must be an error, not a stack overflow that kills the server.

### 2.3 Numbers

A JSON number can be anything. `int(v)` reads it into an `i128` (from a number or, for 64-bit types, a string), then the caller checks the range of the target type (`u8::try_from`): `{"UaType": 3, "Value": 300}` is an error, not 44.

## 3. Performance: what to expect

| Measure (`bench/step34.rs`, in process) | fastua, dev VM |
|---|---|
| ReadRequest JSON → binary, 1 value | ~1.1 µs |
| ReadRequest JSON → binary, per value of 100 | ~400 ns |
| ReadResponse binary → JSON, 1 value | ~0.9 µs |
| ReadResponse binary → JSON, per value of 100 | ~320 ns |

Compare with step 22: the whole binary Read service, decode and encode included, is ~33 ns for one value. JSON costs **30 to 100 times more** per value: `serde_json` builds a `Value` tree (a `Map` per object, a `String` per key and per string), the transcoder looks up each field by name, formats and parses numbers and dates, and the output is a second tree serialised to text. That is the price of a self-describing format, and why fastua keeps the binary path untouched: JSON is a door beside it, used by clients that value readability over speed.

## 4. The public items

```rust
// src/json.rs
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Kind { Structure, StructureWithOptionalFields, Union, Enumeration, Other }
pub struct Field { pub name: Box<str>, pub data_type: u32, pub value_rank: i32, pub optional: bool }
pub struct DataType { pub id: u32, pub supertype: u32, pub binary_encoding: u32, pub json_encoding: u32,
                      pub kind: Kind, pub name: Box<str>, pub fields: Box<[Field]>, pub values: Box<[(Box<str>, i64)]> }
pub struct Types { /* by_id, by_encoding */ }
impl Types { pub fn get() -> &'static Types; pub fn by_id(&self, id: u32) -> Option<&DataType>;
             pub fn by_encoding(&self, encoding: u32) -> Option<&DataType>; pub fn builtin(&self, id: u32) -> u32; }
pub const CONTENT_TYPE: &str = "application/json";
pub struct Transcoder<'a> { /* types, namespaces */ }
impl<'a> Transcoder<'a> {
    pub fn new(namespaces: &'a [Arc<str>]) -> Transcoder<'a>;
    pub fn message_to_binary(&self, json: &[u8], out: &mut Vec<u8>) -> Result<(), String>;
    pub fn message_to_json(&self, binary: &[u8]) -> Result<Vec<u8>, String>;
}
pub fn encode_base64(b: &[u8]) -> String;
```

## 5. Tasks

### Task 34.1 — The type table ★☆☆

**How to proceed:** `Kind`, `Field`, `DataType`, `Types`; a little-endian `TableReader` (`take`, `u8`, `u16`, `u32`, `i32`, `i64`, `name`, `data_type`); `Types::parse` (the `FUAT` magic, then the types; index both encodings); `get` (§2.1); `builtin` (walk the supertypes up to a built-in type; enumerations are Int32, structures ExtensionObject).

**Pitfalls:** a loop on supertypes without a bound (a broken table would hang the server: fastua stops after 32 steps); forgetting the JSON encoding id in `by_encoding`.

### Task 34.2 — JSON to binary ★★★

**How to proceed:** `message_to_binary` (parse, `TypeId`, `message_type`: the DataType or an encoding, then the binary encoding NodeId, then the body); `write_value` (arrays: a length then the elements, null = −1), `write_scalar` (structures, enumerations, built-ins), `write_structure` (§1.2, the three kinds), `write_builtin` (one arm per row of §1.1), `write_variant`, `write_data_value`, `write_diagnostic_info`, `write_extension_object` (a JSON body is transcoded to its binary encoding between `begin_extension_object` and `end_extension_object`, which patch the body's length once written; a body with an `Encoding` is passed through); `node_id`, `expanded_node_id`, `qualified_name` with the namespace table (§1.3); helpers `int`, `float`, `string`, `status_code`, `enum_value`, `parse_date_time`.

**Pitfalls:** accepting a JSON number for Int64 and losing precision (accept both a number and a string, write strings); writing the fields in the JSON object's order instead of the definition's; an ExtensionObject whose body length is computed by encoding the body twice (write a placeholder once, then patch it).

### Task 34.3 — Binary to JSON ★★☆

**How to proceed:** `message_to_json` (the encoding NodeId, the type, `read_structure`, then `{"TypeId": "i=<DataType>", "Body": ...}`); `read_value`, `read_scalar`, `read_structure`, `read_builtin` (returns `None` for a default value, so that the structure leaves it out), `read_variant`, `read_data_value`, `read_diagnostic_info`, `read_extension_object` (a known binary body becomes a JSON body, an unknown one stays Base64); `node_id_string` and `expanded_node_id_string` (URIs for namespaces other than 0), `format_date_time`, `encode_base64`.

**Pitfalls:** printing `NaN` as a JSON number (it is not valid JSON: write the string `"NaN"`); a DateTime past year 9999 (the format has four digits: fastua writes `9999-12-31T23:59:59Z`), and a parsed date before 1601 (clamp it to 0).

### Validate

```sh
cargo course scratch check 34
```

### Measure

`cargo course scratch bench 34`, then `cargo course scratch bench 22` and compare the Read lines: that ratio is the cost of JSON.

### When you are done

A browser application reads a counter of type UInt64 whose value is 2^60 + 1 through JSON, with `JSON.parse` and then `Number(...)`. What does it display, and what should it do instead? Why does the binary encoding not have this problem? (Answer in the solution.)

## 6. Next

Step 35: the HTTPS transport. Requests arrive as HTTP POSTs over TLS, in binary or in JSON, and reach the same `services::dispatch` as opc.tcp.
