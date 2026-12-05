# Solution — Step 2, built-in types

[Statement](../steps/02-built-in-types.md) · Reference code: [`types.rs`](../reference/src/types.rs), second half of [`codec.rs`](../reference/src/codec.rs).

## Solution 2.1 — The types

[`NodeId`](../../../course/scratch/reference/src/types.rs#L8) · [`Variant`](../../../course/scratch/reference/src/types.rs#L71) · [`DataValue`](../../../course/scratch/reference/src/types.rs#L136) · [`now`](../../../course/scratch/reference/src/types.rs#L156)

**Approach, step by step:**

1. One enum per "one of several kinds" (NodeId, Variant), one struct per record (QualifiedName, LocalizedText, ExtensionObject, DataValue).
2. Large members of `Variant` are boxed, so that a `Variant` stays small (32 bytes): most values are numbers.
3. `now()` converts the Unix time to the OPC UA epoch.

```rust
#[derive(Clone, PartialEq, Eq, Hash, Debug)]
pub enum NodeId {
    Numeric(u16, u32),
    String(u16, String),
    Guid(u16, [u8; 16]),
    Opaque(u16, Vec<u8>),
}

pub fn now() -> i64 {
    const UNIX_EPOCH_AS_DATETIME: i64 = 116_444_736_000_000_000;
    let d = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default();
    UNIX_EPOCH_AS_DATETIME + (d.as_nanos() / 100) as i64
}
```

**How it works:**

- `NodeId::NULL` is a `const` (`Numeric(0, 0)`): it can be used in patterns and comparisons without allocating.
- `Variant::Array(u8, Vec<Variant>)` keeps the element type next to the elements. Each element is itself a scalar `Variant` of that type: simple, at the price of some memory per element (fastua does the same).
- `type_id` and `is_array` are what the Write service (step 9) uses to check a value against the data type of a variable.

**Common mistakes:** forgetting `Hash` on `NodeId`, or deriving `Default` for `NodeId` (there is no obvious default: use `NodeId::NULL` explicitly).

## Solution 2.2 — NodeId and ExpandedNodeId

[`Writer::node_id`](../../../course/scratch/reference/src/codec.rs#L430) · [`Reader::node_id`](../../../course/scratch/reference/src/codec.rs#L240) · [`Reader::expanded_node_id`](../../../course/scratch/reference/src/codec.rs#L275)

**Approach, step by step:** write the guards from the smallest form to the largest; decode with a `match` on the first byte, shared by `node_id` and `expanded_node_id` through a private `node_id_body(kind)`.

```rust
pub fn node_id(&mut self, id: &NodeId) {
    match id {
        NodeId::Numeric(0, v) if *v <= 0xFF => {
            self.u8(0x00);
            self.u8(*v as u8);
        }
        NodeId::Numeric(ns, v) if *ns <= 0xFF && *v <= 0xFFFF => {
            self.u8(0x01);
            self.u8(*ns as u8);
            self.u16(*v as u16);
        }
        NodeId::Numeric(ns, v) => {
            self.u8(0x02);
            self.u16(*ns);
            self.u32(*v);
        }
        NodeId::String(ns, s) => {
            self.u8(0x03);
            self.u16(*ns);
            self.string(s);
        }
        // Guid (0x04) and Opaque (0x05) alike.
    }
}

pub fn expanded_node_id(&mut self) -> DResult<NodeId> {
    let kind = self.u8()?;
    let id = self.node_id_body(kind & 0x3F)?;
    if kind & 0x80 != 0 {
        self.str()?; // namespace URI
    }
    if kind & 0x40 != 0 {
        self.u32()?; // server index
    }
    Ok(id)
}
```

**How it works:** `match` tries the arms in order, so the first guard that fits gives the smallest encoding. The decoder accepts all six forms whatever the value (a client may send `i=5` in the seven-byte form: it is valid, just not compact).

**Common mistakes:** `*ns < 0xFF` instead of `<=` (255 fits in a byte); testing only the value for the four-byte form; in `expanded_node_id`, passing the flagged byte to the NodeId decoder (`0x81` is not a known form).

## Solution 2.3 — Names, texts, ExtensionObject, DiagnosticInfo

[`Writer::localized_text`](../../../course/scratch/reference/src/codec.rs#L476) · [`Reader::extension_object`](../../../course/scratch/reference/src/codec.rs#L304) · [`Writer::begin_extension_object`](../../../course/scratch/reference/src/codec.rs#L505) · [`Reader::diagnostic_info`](../../../course/scratch/reference/src/codec.rs#L315)

```rust
pub fn localized_text(&mut self, t: &LocalizedText) {
    let mask = (!t.locale.is_empty()) as u8 | ((!t.text.is_empty()) as u8) << 1;
    self.u8(mask);
    if !t.locale.is_empty() { self.string(&t.locale); }
    if !t.text.is_empty() { self.string(&t.text); }
}

pub fn begin_extension_object(&mut self, encoding_id: u32) -> usize {
    self.node_id(&NodeId::Numeric(0, encoding_id));
    self.u8(1);
    let at = self.len();
    self.u32(0);
    at
}

pub fn end_extension_object(&mut self, at: usize) {
    let len = (self.len() - at - 4) as u32;
    self.patch_u32(at, len);
}
```

**How it works:**

- `begin`/`end` is the pattern of the whole server: write a placeholder, write the content, patch the length. No temporary buffer, no copy.
- `diagnostic_info` reads each optional field in the order of the mask bits and calls itself for the inner DiagnosticInfo; the `depth` counter (incremented on entry, decremented on exit) bounds the recursion. `variant` shares the same counter, so a mix of nested arrays of Variants and DiagnosticInfos is bounded too.

**Common mistakes:** writing the length of the ExtensionObject including its own 4 bytes; forgetting to decrement the depth on the way out (a long but flat message then fails).

## Solution 2.4 — Variant

[`Writer::variant`](../../../course/scratch/reference/src/codec.rs#L525) · [`Reader::variant`](../../../course/scratch/reference/src/codec.rs#L346) · [`Variant::type_id`](../../../course/scratch/reference/src/types.rs#L100)

**Approach, step by step:**

1. Separate "the encoding byte" from "the value": `scalar` writes or reads the value only, `variant` adds the byte (and the array around it).
2. Decode the type and the flags from the byte, check the two invalid combinations, then read one value or an array of them.

```rust
pub fn variant(&mut self) -> DResult<Variant> {
    self.enter()?;
    let mask = self.u8()?;
    let ty = mask & 0x3F;
    if ty == 24 && mask & 0x80 == 0 {
        return Err(DecodeError); // a Variant in a Variant must be in an array
    }
    let v = if mask & 0x80 != 0 {
        if ty == 0 {
            return Err(DecodeError);
        }
        let items = self.array(1, |r| r.scalar(ty))?;
        if mask & 0x40 != 0 {
            self.array(4, |r| r.i32())?; // matrix dimensions, dropped
        }
        Variant::Array(ty, items)
    } else {
        self.scalar(ty)?
    };
    self.depth -= 1;
    Ok(v)
}

pub fn variant(&mut self, v: &Variant) {   // Writer
    match v {
        Variant::Array(ty, items) => {
            self.u8(ty | 0x80);
            self.array(items, |w, it| if *ty == 24 { w.variant(it) } else { w.scalar(it) });
        }
        _ => {
            self.u8(v.type_id());
            self.scalar(v);
        }
    }
}
```

**How it works:**

- `Reader::scalar` is a `match` from type id to decoder: `6 => Variant::Int32(self.i32()?)`, `12 => Variant::String(self.string()?)`... and `24 => self.variant()?` for the elements of an array of Variants. Unknown or unsupported types (16, 18, 23, 25 and above 25) are errors.
- The depth check is what makes the test with 20 000 nested arrays fail cleanly instead of overflowing the stack.

**Common mistakes:**

- Writing `type_id() | 0x80` for an empty array whose type you forgot: keep the type in the `Array` itself.
- Reading the dimensions before the elements: they come **after** them.
- Calling `scalar(24)` for a top-level Variant: the specification forbids a Variant directly inside a Variant.

## Solution 2.5 — DataValue

[`Writer::data_value`](../../../course/scratch/reference/src/codec.rs#L567) · [`Reader::data_value`](../../../course/scratch/reference/src/codec.rs#L401)

```rust
pub fn data_value(&mut self) -> DResult<DataValue> {
    let mask = self.u8()?;
    let mut dv = DataValue::default();
    if mask & 0x01 != 0 { dv.value = Some(self.variant()?); }
    if mask & 0x02 != 0 { dv.status = Some(self.u32()?); }
    if mask & 0x04 != 0 { dv.source_timestamp = Some(self.i64()?); }
    if mask & 0x10 != 0 { self.u16()?; } // source picoseconds
    if mask & 0x08 != 0 { dv.server_timestamp = Some(self.i64()?); }
    if mask & 0x20 != 0 { self.u16()?; } // server picoseconds
    Ok(dv)
}
```

**How it works:** the bit values are not in wire order (`0x10` comes before `0x08`): the code follows the wire order, each `if` testing its own bit. The writer never sets the picosecond bits.

**Common mistakes:** reading the fields in the order of the bits; writing a Good status explicitly (`0x02` with 0): valid, but four useless bytes in every value.

**When you are done:** `05` = value and source timestamp. `0B` = Double, `00 00 00 00 00 00 34 40` = 20.0. `00 40 BA 19 E0 5B DB 01` = 133 801 632 000 000 000 intervals of 100 ns since 1601, that is 2025-01-01 00:00 UTC.

## In fastua

[`Reader::variant`](../../../crates/fastua/src/codec.rs#L340) and [`Writer::variant`](../../../crates/fastua/src/codec.rs#L722) handle every built-in type and matrices; [`Writer::node_id`](../../../crates/fastua/src/codec.rs#L593) is the same `match` as yours. [Module 1](../../modules/01-binary-encoding.md) of the main course.
