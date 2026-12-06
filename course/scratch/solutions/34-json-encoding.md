# Solution — Step 34, the JSON encoding

[Statement](../steps/34-json-encoding.md) · Reference code: fastua's [`json.rs`](../../../crates/fastua/src/json.rs), the generator [`tools/gen_types.py`](../../../crates/fastua/tools/gen_types.py).

## Solution 34.1 — The type table

[`Types::parse`](../../../crates/fastua/src/json.rs#L132) · [`Types::get`](../../../crates/fastua/src/json.rs#L127) · [`Types::builtin`](../../../crates/fastua/src/json.rs#L165)

**Approach, step by step:**

1. Read the format from the header of `gen_types.py`: a magic, a count, then per type its ids, kind, name and fields (or enumeration values).
2. Write a cursor that returns `None` past the end, so a truncated table fails cleanly with `?`.
3. Decode every type into `by_id`, and record both its binary and JSON encoding ids in `by_encoding`.
4. Keep the result in a `OnceLock` and resolve built-in types by walking supertypes, with a bound.

```rust
fn data_type(&mut self) -> Option<DataType> {
    let id = self.u32()?;
    let supertype = self.u32()?;
    let binary_encoding = self.u32()?;
    let json_encoding = self.u32()?;
    let kind = match self.u8()? {
        0 => Kind::Structure,
        1 => Kind::StructureWithOptionalFields,
        2 => Kind::Union,
        3 => Kind::Enumeration,
        _ => Kind::Other,
    };
    let name = self.name()?;
    let count = self.u16()?;
    let (mut fields, mut values) = (Vec::new(), Vec::new());
    for _ in 0..count {
        let fname = self.name()?;
        if kind == Kind::Enumeration {
            values.push((fname, self.i64()?));
        } else {
            let data_type = self.u32()?;
            let value_rank = self.i32()?;
            let optional = self.u8()? != 0;
            fields.push(Field { name: fname, data_type, value_rank, optional });
        }
    }
    let (fields, values) = (fields.into(), values.into());
    Some(DataType { id, supertype, binary_encoding, json_encoding, kind, name, fields, values })
}
```

```rust
pub fn get() -> &'static Types {
    static T: OnceLock<Types> = OnceLock::new();
    T.get_or_init(|| Types::parse(DATA).expect("data/types.bin is valid"))
}

fn parse(d: &[u8]) -> Option<Types> {
    let mut r = TableReader { d, at: 0 };
    if r.take(4)? != b"FUAT" {
        return None;
    }
    let count = r.u32()?;
    let mut by_id = HashMap::with_capacity(count as usize);
    let mut by_encoding = HashMap::new();
    for _ in 0..count {
        let t = r.data_type()?;
        if t.binary_encoding != 0 {
            by_encoding.insert(t.binary_encoding, t.id);
        }
        if t.json_encoding != 0 {
            by_encoding.insert(t.json_encoding, t.id);
        }
        by_id.insert(t.id, t);
    }
    Some(Types { by_id, by_encoding })
}

pub fn builtin(&self, mut id: u32) -> u32 {
    for _ in 0..32 {
        if (1..=25).contains(&id) {
            return id;
        }
        let Some(t) = self.by_id(id) else { return 22 };
        match t.kind {
            Kind::Enumeration => return 6,
            Kind::Structure | Kind::StructureWithOptionalFields | Kind::Union => return 22,
            Kind::Other => id = t.supertype,
        }
    }
    22
}
```

**How it works:** the table holds every DataType of namespace 0, services included (497 types). A structure's fields keep the order of the NodeSet's definition, which is the binary encoding's order; an enumeration keeps its `(name, value)` pairs. `builtin` turns Duration into Double, UtcTime into DateTime, any enumeration into Int32 and any structure into ExtensionObject (22): the transcoder then needs only one function per built-in type.

**Common mistakes:** building the maps at every request (`Types::parse` costs far more than a message: the `OnceLock` makes it once per process); a `HashMap<String, ...>` keyed by name (the JSON side looks types up by id: `i=629`).

## Solution 34.2 — JSON to binary

[`Transcoder::message_to_binary`](../../../crates/fastua/src/json.rs#L218) · [`Transcoder::write_structure`](../../../crates/fastua/src/json.rs#L279) · [`Transcoder::write_builtin`](../../../crates/fastua/src/json.rs#L333) · [`Transcoder::write_variant`](../../../crates/fastua/src/json.rs#L432)

**Approach, step by step:**

1. Parse the whole message into a `Value`, find `TypeId`, resolve it to a message type, write its binary encoding NodeId.
2. Write the body with `write_structure`: for each field of the definition, look the field up by name in the JSON object and write it with `write_value`.
3. `write_value` handles arrays and passes scalars to `write_scalar`, which recurses into structures, writes enumerations as Int32 and the rest with `write_builtin`.
4. `write_builtin` is one arm per built-in type, each checking its range.

```rust
pub fn message_to_binary(&self, json: &[u8], out: &mut Vec<u8>) -> JResult<()> {
    let v: Value = serde_json::from_slice(json).map_err(|e| format!("invalid JSON: {e}"))?;
    let obj = v.as_object().ok_or("the message is not a JSON object")?;
    let id = eo_field(obj, "TypeId").and_then(Value::as_str).ok_or("the message has no TypeId")?;
    let t = self.message_type(id)?;
    let mut w = Writer::new(out);
    w.node_id(&NodeId::ns0(t.binary_encoding));
    self.write_structure(t, eo_field(obj, "Body"), &mut w, 0)
}

fn message_type(&self, id: &str) -> JResult<&'static DataType> {
    match self.node_id(id)? {
        NodeId::Numeric(0, n) => self
            .types
            .by_id(n)
            .filter(|t| t.binary_encoding != 0)
            .or_else(|| self.types.by_encoding(n))
            .ok_or_else(|| format!("unknown message type {id}")),
        _ => Err(format!("unknown message type {id}")),
    }
}
```

```rust
fn write_value(&self, v: Option<&Value>, data_type: u32, rank: i32, w: &mut Writer, depth: u32) -> JResult<()> {
    if depth > MAX_DEPTH {
        return Err("nested too deeply".into());
    }
    if rank >= 0 {
        match v {
            None | Some(Value::Null) => w.i32(-1),
            Some(Value::Array(items)) => {
                w.i32(items.len() as i32);
                for item in items {
                    self.write_scalar(Some(item), data_type, w, depth + 1)?;
                }
            }
            Some(_) => return Err("an array was expected".into()),
        }
        return Ok(());
    }
    self.write_scalar(v, data_type, w, depth)
}

fn write_scalar(&self, v: Option<&Value>, data_type: u32, w: &mut Writer, depth: u32) -> JResult<()> {
    let v = v.filter(|v| !v.is_null());
    if let Some(t) = self.types.by_id(data_type) {
        match t.kind {
            Kind::Structure | Kind::StructureWithOptionalFields | Kind::Union => {
                return self.write_structure(t, v, w, depth + 1)
            }
            Kind::Enumeration => {
                w.i32(enum_value(t, v)?);
                return Ok(());
            }
            Kind::Other => {}
        }
    }
    // The abstract Enumeration is an Int32 in a structure.
    let builtin = if data_type == 29 { 6 } else { self.types.builtin(data_type) };
    self.write_builtin(builtin, v, w, depth)
}
```

```rust
fn write_structure(&self, t: &DataType, v: Option<&Value>, w: &mut Writer, depth: u32) -> JResult<()> {
    let empty = Map::new();
    let obj = match v {
        None | Some(Value::Null) => &empty,
        Some(Value::Object(o)) => o,
        Some(_) => return Err(format!("{} must be a JSON object", t.name)),
    };
    let present = |f: &Field| obj.get(&*f.name).is_some_and(|v| !v.is_null());
    match t.kind {
        Kind::Union => {
            let switch = match obj.get("SwitchField").and_then(Value::as_u64) {
                Some(s) => s as usize,
                None => t.fields.iter().position(present).map_or(0, |i| i + 1),
            };
            w.u32(switch as u32);
            if switch > 0 {
                let f = t.fields.get(switch - 1).ok_or("SwitchField out of range")?;
                self.write_value(obj.get(&*f.name), f.data_type, f.value_rank, w, depth)?;
            }
        }
        Kind::StructureWithOptionalFields => {
            let given = obj.get("EncodingMask").and_then(Value::as_u64);
            let mut mask = 0u32;
            for (bit, f) in t.fields.iter().filter(|f| f.optional).enumerate() {
                let on = match given {
                    Some(m) => m & (1 << bit) != 0,
                    None => present(f),
                };
                if on {
                    mask |= 1 << bit;
                }
            }
            w.u32(mask);
            let mut bit = 0;
            for f in t.fields.iter() {
                if f.optional {
                    let on = mask & (1 << bit) != 0;
                    bit += 1;
                    if !on {
                        continue;
                    }
                }
                self.write_value(obj.get(&*f.name), f.data_type, f.value_rank, w, depth)?;
            }
        }
        _ => {
            for f in t.fields.iter() {
                self.write_value(obj.get(&*f.name), f.data_type, f.value_rank, w, depth)?;
            }
        }
    }
    Ok(())
}
```

```rust
fn write_builtin(&self, builtin: u32, v: Option<&Value>, w: &mut Writer, depth: u32) -> JResult<()> {
    let bad = |what: &str| format!("invalid {what}");
    match builtin {
        1 => w.bool(v.and_then(Value::as_bool).unwrap_or(false)),
        2 => w.i8(int(v)?.try_into().map_err(|_| bad("SByte"))?),
        3 => w.u8(int(v)?.try_into().map_err(|_| bad("Byte"))?),
        4 => w.i16(int(v)?.try_into().map_err(|_| bad("Int16"))?),
        5 => w.u16(int(v)?.try_into().map_err(|_| bad("UInt16"))?),
        6 => w.i32(int(v)?.try_into().map_err(|_| bad("Int32"))?),
        7 => w.u32(int(v)?.try_into().map_err(|_| bad("UInt32"))?),
        8 => w.i64(int(v)?.try_into().map_err(|_| bad("Int64"))?),
        9 => w.u64(int(v)?.try_into().map_err(|_| bad("UInt64"))?),
        10 => w.f32(float(v)? as f32),
        11 => w.f64(float(v)?),
        12 => w.str(string(v)?),
        13 => w.i64(match string(v)? {
            Some(s) => parse_date_time(s)?,
            None => 0,
        }),
        14 => w.raw(&match string(v)? {
            Some(s) => parse_guid(s).ok_or_else(|| bad("Guid"))?,
            None => [0; 16],
        }),
        15 => match string(v)? {
            Some(s) => w.bytes(Some(&decode_base64(s).ok_or_else(|| bad("ByteString"))?)),
            None => w.bytes(None),
        },
        16 => w.bytes(string(v)?.map(str::as_bytes)),
        17 => w.node_id(&match string(v)? {
            Some(s) => self.node_id(s)?,
            None => NodeId::NULL,
        }),
        18 => w.expanded_node_id(&match string(v)? {
            Some(s) => self.expanded_node_id(s)?,
            None => ExpandedNodeId { node_id: NodeId::NULL, namespace_uri: None, server_index: 0 },
        }),
        19 => w.u32(status_code(v)?),
        20 => {
            let (ns, name) = match string(v)? {
                Some(s) => self.qualified_name(s)?,
                None => (0, None),
            };
            w.u16(ns);
            w.str(name);
        }
        21 => {
            let (locale, text) = match v {
                Some(Value::Object(o)) => (
                    o.get("Locale").and_then(Value::as_str).filter(|s| !s.is_empty()),
                    o.get("Text").and_then(Value::as_str),
                ),
                Some(Value::String(s)) => (None, Some(s.as_str())),
                None => (None, None),
                Some(_) => return Err(bad("LocalizedText")),
            };
            w.u8(locale.map_or(0, |_| 1) | text.map_or(0, |_| 2));
            if let Some(l) = locale {
                w.string(l);
            }
            if let Some(t) = text {
                w.string(t);
            }
        }
        22 => self.write_extension_object(v, w, depth)?,
        23 => self.write_data_value(v, w, depth)?,
        24 => self.write_variant(v, w, depth)?,
        25 => self.write_diagnostic_info(v, w, depth)?,
        _ => return Err(format!("unsupported built-in type {builtin}")),
    }
    Ok(())
}
```

```rust
fn write_variant(&self, v: Option<&Value>, w: &mut Writer, depth: u32) -> JResult<()> {
    let Some(o) = v.and_then(Value::as_object) else {
        w.u8(0);
        return Ok(());
    };
    let ty = o.get("UaType").and_then(Value::as_u64).unwrap_or(0) as u32;
    if ty == 0 {
        w.u8(0);
        return Ok(());
    }
    if ty > 25 {
        return Err("invalid Variant type".into());
    }
    let dims: Option<Vec<i32>> = o
        .get("Dimensions")
        .and_then(Value::as_array)
        .map(|d| d.iter().map(|x| x.as_i64().unwrap_or(0) as i32).collect());
    let value = o.get("Value");
    match value {
        Some(Value::Array(items)) => {
            w.u8(ty as u8 | 0x80 | if dims.is_some() { 0x40 } else { 0 });
            w.i32(items.len() as i32);
            for item in items {
                self.write_builtin(ty, Some(item).filter(|i| !i.is_null()), w, depth + 1)?;
            }
            if let Some(d) = dims {
                w.i32(d.len() as i32);
                for x in d {
                    w.i32(x);
                }
            }
        }
        _ => {
            w.u8(ty as u8);
            self.write_builtin(ty, value.filter(|v| !v.is_null()), w, depth + 1)?;
        }
    }
    Ok(())
}
```

**How it works:** the table drives everything: a ReadRequest is written by the same code as a CreateSessionRequest, field after field. A missing field is written as its default (`None` reaches `write_builtin`, which writes 0, null, an empty array), which is what the compact encoding means. Optional fields: the mask comes from the client's `EncodingMask` or, when absent, from the fields present; the fields are then written only where their bit is set. Integers go through `int` (`i128`) and `try_from` into the target type, so 300 in a Byte is an error. Depth is counted on every structure, array and Variant: past 64 levels, the message is refused.

**Common mistakes:** looking fields up with a case-insensitive comparison (the spec's names are exact); treating `"Value": null` in a Variant as an error (it is an empty value of that type: fastua writes the default).

## Solution 34.3 — Binary to JSON

[`Transcoder::message_to_json`](../../../crates/fastua/src/json.rs#L626) · [`Transcoder::read_structure`](../../../crates/fastua/src/json.rs#L679) · [`Transcoder::read_builtin`](../../../crates/fastua/src/json.rs#L721) · [`encode_base64`](../../../crates/fastua/src/json.rs#L1105)

```rust
pub fn message_to_json(&self, binary: &[u8]) -> JResult<Vec<u8>> {
    let mut r = Reader::new(binary);
    let id = r.node_id().map_err(|_| "invalid message")?;
    let t = match id {
        NodeId::Numeric(0, n) => self.types.by_encoding(n),
        _ => None,
    }
    .ok_or_else(|| format!("unknown message type {id}"))?;
    let body = self.read_structure(t, &mut r, 0)?;
    let mut m = Map::new();
    m.insert("TypeId".into(), Value::String(format!("i={}", t.id)));
    m.insert("Body".into(), body);
    serde_json::to_vec(&Value::Object(m)).map_err(|e| e.to_string())
}
```

```rust
fn read_structure(&self, t: &DataType, r: &mut Reader, depth: u32) -> JResult<Value> {
    let mut m = Map::new();
    match t.kind {
        Kind::Union => {
            let switch = r.u32().map_err(dec)? as usize;
            if switch > 0 {
                let f = t.fields.get(switch - 1).ok_or("invalid union switch")?;
                m.insert("SwitchField".into(), switch.into());
                let v = self.read_value(r, f.data_type, f.value_rank, depth)?;
                m.insert(f.name.to_string(), v.unwrap_or(Value::Null));
            }
        }
        Kind::StructureWithOptionalFields => {
            let mask = r.u32().map_err(dec)?;
            m.insert("EncodingMask".into(), mask.into());
            let mut bit = 0;
            for f in t.fields.iter() {
                if f.optional {
                    let on = mask & (1 << bit) != 0;
                    bit += 1;
                    if !on {
                        continue;
                    }
                }
                if let Some(v) = self.read_value(r, f.data_type, f.value_rank, depth)? {
                    m.insert(f.name.to_string(), v);
                }
            }
        }
        _ => {
            for f in t.fields.iter() {
                if let Some(v) = self.read_value(r, f.data_type, f.value_rank, depth)? {
                    m.insert(f.name.to_string(), v);
                }
            }
        }
    }
    Ok(Value::Object(m))
}
```

```rust
fn read_builtin(&self, r: &mut Reader, builtin: u32, depth: u32) -> JResult<Option<Value>> {
    fn num<T: Into<Number> + PartialEq + Default>(v: T) -> Option<Value> {
        (v != T::default()).then(|| Value::Number(v.into()))
    }
    Ok(match builtin {
        1 => r.bool().map_err(dec)?.then_some(Value::Bool(true)),
        2 => num(r.i8().map_err(dec)?),
        3 => num(r.u8().map_err(dec)?),
        4 => num(r.i16().map_err(dec)?),
        5 => num(r.u16().map_err(dec)?),
        6 => num(r.i32().map_err(dec)?),
        7 => num(r.u32().map_err(dec)?),
        8 => Some(r.i64().map_err(dec)?).filter(|&v| v != 0).map(|v| Value::String(v.to_string())),
        9 => Some(r.u64().map_err(dec)?).filter(|&v| v != 0).map(|v| Value::String(v.to_string())),
        10 => float_value(r.f32().map_err(dec)? as f64),
        11 => float_value(r.f64().map_err(dec)?),
        12 => r.str().map_err(dec)?.map(|s| Value::String(s.into())),
        13 => {
            let t = r.i64().map_err(dec)?;
            (t != 0).then(|| Value::String(format_date_time(t)))
        }
        14 => {
            let g: [u8; 16] = r.take(16).map_err(dec)?.try_into().unwrap();
            (g != [0; 16]).then(|| Value::String(format_guid(&g)))
        }
        15 => r.bytes().map_err(dec)?.map(|b| Value::String(encode_base64(b))),
        16 => r.bytes().map_err(dec)?.map(|b| Value::String(String::from_utf8_lossy(b).into())),
        17 => {
            let id = r.node_id().map_err(dec)?;
            (id != NodeId::NULL).then(|| Value::String(self.node_id_string(&id)))
        }
        18 => {
            let e = r.expanded_node_id().map_err(dec)?;
            (e.node_id != NodeId::NULL || e.namespace_uri.is_some() || e.server_index != 0)
                .then(|| Value::String(self.expanded_node_id_string(&e)))
        }
        19 => {
            let code = r.u32().map_err(dec)?;
            (code != 0).then(|| {
                let mut m = Map::new();
                m.insert("Code".into(), code.into());
                Value::Object(m)
            })
        }
        20 => {
            let ns = r.u16().map_err(dec)?;
            let name = r.str().map_err(dec)?;
            match (ns, name) {
                (0, None) => None,
                (0, Some(n)) => Some(Value::String(n.into())),
                (ns, n) => Some(Value::String(match self.namespaces.get(ns as usize) {
                    Some(uri) => format!("nsu={};{}", percent_encode(uri), n.unwrap_or("")),
                    None => format!("{ns}:{}", n.unwrap_or("")),
                })),
            }
        }
        21 => {
            let mask = r.u8().map_err(dec)?;
            let mut m = Map::new();
            if mask & 1 != 0 {
                if let Some(l) = r.str().map_err(dec)?.filter(|l| !l.is_empty()) {
                    m.insert("Locale".into(), Value::String(l.into()));
                }
            }
            if mask & 2 != 0 {
                if let Some(t) = r.str().map_err(dec)? {
                    m.insert("Text".into(), Value::String(t.into()));
                }
            }
            (!m.is_empty()).then_some(Value::Object(m))
        }
        22 => self.read_extension_object(r, depth)?,
        23 => self.read_data_value(r, depth)?,
        24 => self.read_variant(r, depth)?.map(Value::Object),
        25 => self.read_diagnostic_info(r, depth)?,
        _ => return Err(format!("unsupported built-in type {builtin}")),
    })
}
```

```rust
pub fn encode_base64(b: &[u8]) -> String {
    const A: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(b.len().div_ceil(3) * 4);
    for c in b.chunks(3) {
        let n = (c[0] as u32) << 16 | (*c.get(1).unwrap_or(&0) as u32) << 8 | *c.get(2).unwrap_or(&0) as u32;
        for i in 0..4 {
            if i <= c.len() {
                out.push(A[(n >> (18 - 6 * i) & 63) as usize] as char);
            } else {
                out.push('=');
            }
        }
    }
    out
}
```

**How it works:** `read_builtin` returns `None` for a default value, and `read_structure` inserts only the `Some` fields: that is the compact form, a Good ResponseHeader without `ServiceResult`. 64-bit integers become strings, NaN and infinities become strings (`float_value`), dates go through `format_date_time`. An ExtensionObject whose encoding the table knows is transcoded into a JSON body (the ServerStatus of a Read of `i=2256` arrives as `{"TypeId":"i=862","Body":{...}}`); an unknown one keeps its bytes in Base64 with its `Encoding`, so nothing is lost. NodeIds of namespaces other than 0 are written with their URI.

**Common mistakes:** writing a default array as `[]` (a null array, length −1, is not an empty one: fastua leaves it out, and a client reads it as null); using `f64::to_string` for Doubles (it prints `NaN` and `inf`, which are not JSON).

## When you are done — the answer

2^60 + 1 = 1 152 921 504 606 846 977 arrives as the string `"1152921504606846977"`, because the JSON encoding writes Int64 and UInt64 as strings. `Number("1152921504606846977")` rounds to the nearest double, **1152921504606846976**: a JavaScript number has 53 bits of mantissa, so every integer past 2^53 is rounded. The application should keep the string, or use `BigInt("1152921504606846977")`. If the server had written a JSON number, `JSON.parse` would round it before the application could do anything, which is exactly why Part 6 writes 64-bit integers as strings. The binary encoding has no such problem: it writes the eight bytes of the integer, and the reader gets them back as an `i64` or a `u64`.

## Going further

- Main course: [module 14](../../modules/14-https-and-json.md), exercises on `write_structure`, `read_builtin` and `node_id`.
- The transcoder builds a `serde_json::Value` tree in both directions. Write `message_to_json` straight into a `String` (no `Map`, no `Value`) and measure the last two lines of the bench before and after.
- Read Part 6 §5.4.1 on the **verbose** form (field names for enumerations, defaults written out) and compare it with the compact one fastua writes.
