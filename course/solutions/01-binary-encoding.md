# Solutions — Module 1, UA Binary encoding

[Statements](../modules/01-binary-encoding.md) · The reference code is the repository's: `cargo course solution <id>` prints it.

## Solution 1.1

**NodeId from text** · [`NodeId::parse`](../../crates/fastua/src/types.rs#L89)

**Approach, step by step:**

1. Trim the input.
2. If it starts with `ns=`, split the rest at the first `;`, parse the left part as `u16`; otherwise the namespace is 0 and the rest is the whole text.
3. Split the rest at the first `=` into kind and value.
4. `match` on the kind; each arm converts the value and maps a failure to a message that includes the original text.

```rust
let text = text.trim();
let (ns, rest) = match text.strip_prefix("ns=") {
    Some(r) => {
        let (n, rest) = r.split_once(';').ok_or_else(|| format!("invalid NodeId '{text}': missing ';'"))?;
        let n: u16 = n.parse().map_err(|_| format!("invalid NodeId '{text}': bad namespace"))?;
        (n, rest)
    }
    None => (0, text),
};
let (kind, value) = rest.split_once('=').ok_or_else(|| /* … */)?;
match kind {
    "i" => value.parse::<u32>().map(|v| NodeId::Numeric(ns, v)).map_err(/* … */),
    "s" => { /* refuse empty */ Ok(NodeId::String(ns, value.into())) }
    "g" => parse_guid(value).map(|g| NodeId::Guid(ns, g)).ok_or_else(/* … */),
    "b" => decode_base64(value).map(|b| NodeId::Opaque(ns, b.into_boxed_slice())).ok_or_else(/* … */),
    _ => Err(/* unknown identifier type */),
}
```

How it works:

- `split_once(';')` splits on the **first** `;` only, and `split_once('=')` on the first `=`: a string identifier such as `s=a=b;c` keeps everything after `s=`. A hand-written loop over the characters would easily cut it.
- `n.parse::<u16>()` rejects `ns=x`, negative numbers and anything above 65 535 for free.
- The Guid text is big-endian for its first three groups, but fastua stores a Guid in its **wire** layout (Data1, Data2, Data3 little-endian). [`parse_guid`](../../crates/fastua/src/types.rs#L140) swaps the bytes once at parse time, so encoding a Guid is a plain 16-byte copy, and [`format_guid`](../../crates/fastua/src/types.rs#L159) swaps them back for display. The test checks the round trip `parse` → `to_string`.
- An empty string identifier is refused: `s=` is the null NodeId's string form in some stacks and would silently alias it.

Where it is used: [`config.rs`](../../crates/fastua/src/config.rs) parses each `NodeId` of a namespace file with it; the `ns=` part is then ignored, because the server assigns namespace indexes itself (module 3).

**Common mistakes:**

- `text.split(';')` then indexing: breaks string identifiers that contain `;`.
- Losing the original text in the error message, which then says "bad GUID" without saying which line.

## Solution 1.2

**Lengths, strings and the hostile client** · [`Reader::length`](../../crates/fastua/src/codec.rs#L156), [`Reader::bytes`](../../crates/fastua/src/codec.rs#L170), [`Reader::str`](../../crates/fastua/src/codec.rs#L179)

**Approach, step by step:**

1. `length`: read an `i32`; negative means null (`Ok(None)`); otherwise convert to `usize` and, if `min_elem_size > 0`, compare `n.saturating_mul(min_elem_size)` with `remaining()`.
2. `bytes`: `length(1)` (each byte is one byte), then `take(n)` for the slice.
3. `str`: `bytes()`, then `std::str::from_utf8`, mapping its error to `DecodeError`.

```rust
pub fn length(&mut self, min_elem_size: usize) -> DResult<Option<usize>> {
    let n = self.i32()?;
    if n < 0 {
        return Ok(None);
    }
    let n = n as usize;
    if n.saturating_mul(min_elem_size.max(1)) > self.remaining() && min_elem_size > 0 {
        return Err(DecodeError);
    }
    Ok(Some(n))
}

pub fn bytes(&mut self) -> DResult<Option<&'a [u8]>> {
    match self.length(1)? {
        None => Ok(None),
        Some(n) => self.take(n).map(Some),
    }
}

pub fn str(&mut self) -> DResult<Option<&'a str>> {
    match self.bytes()? {
        None => Ok(None),
        Some(b) => std::str::from_utf8(b).map(Some).map_err(|_| DecodeError),
    }
}
```

How it works:

- Any negative length is null, not only −1: the specification says so, and it avoids a special case.
- `saturating_mul` matters: on a 32-bit target `n × 8` can overflow `usize` and wrap to a small number that would pass the check.
- The check happens **before** the caller's `Vec::with_capacity(n)`. With it, the test's "array of 2³¹−1 Int32 in 5 bytes" fails immediately instead of trying to allocate 8 GiB.
- `min_elem_size = 0` disables the check. It exists for element types that can legitimately encode in zero bytes; every caller in fastua passes at least 1.
- The returned slice has the lifetime `'a` of the buffer, not of the `Reader`: the caller can keep it after the reader is gone, as long as the receive buffer lives. This is what makes the service decoders zero-copy.
- `std::str::from_utf8` validates without copying. `string_owned` exists for the few places that must keep a string beyond the request (session names, configuration).

The test `hostile_lengths_rejected` covers the three attacks: a string claiming 1 GiB, an array claiming 2³¹−1 elements, and invalid UTF-8.

**Common mistakes:**

- Using `length(0)` in `bytes`: the count would not be checked against the remaining bytes before `take`, which still fails safely, but the principle is to refuse early.

## Solution 1.3

**The six forms of a NodeId** · [`Writer::node_id_flags`](../../crates/fastua/src/codec.rs#L597), [`Reader::node_id_body`](../../crates/fastua/src/codec.rs#L231)

**Approach, step by step:**

1. Encoder: `match id` with guards in order of size: two-byte (`Numeric(0, v) if v <= 255`), four-byte (`ns <= 255 && v <= 65535`), then the full numeric form, then String, Guid, Opaque. Write the encoding byte OR `flags`, then the fields.
2. Decoder: `match enc` on 0x00 to 0x05, reading the fields in the same order; anything else is `Err(DecodeError)`.

```rust
fn node_id_flags(&mut self, id: &NodeId, flags: u8) {
    match id {
        NodeId::Numeric(0, v) if *v <= 0xFF => { self.u8(flags); self.u8(*v as u8); }
        NodeId::Numeric(ns, v) if *ns <= 0xFF && *v <= 0xFFFF => {
            self.u8(0x01 | flags); self.u8(*ns as u8); self.u16(*v as u16);
        }
        NodeId::Numeric(ns, v) => { self.u8(0x02 | flags); self.u16(*ns); self.u32(*v); }
        NodeId::String(ns, s) => { self.u8(0x03 | flags); self.u16(*ns); self.string(s); }
        NodeId::Guid(ns, g) => { self.u8(0x04 | flags); self.u16(*ns); self.raw(g); }
        NodeId::Opaque(ns, b) => { self.u8(0x05 | flags); self.u16(*ns); self.bytes(Some(b)); }
    }
}
```

How it works:

- The match arms are ordered from the most to the least specific: Rust tries them in order, so `Numeric(0, 85)` takes the two-byte form, `Numeric(5, 1000)` the four-byte form, and `Numeric(300, 1)` (namespace above 255) or `Numeric(1, 70000)` (id above 65 535) the full numeric form. The test checks the four sizes 2, 4, 7, 7.
- `flags` lets [`Writer::expanded_node_id`](../../crates/fastua/src/codec.rs#L632) reuse the same code: an ExpandedNodeId is a NodeId whose first byte also carries 0x80 / 0x40.
- On the decoding side, `node_id_body` is the generic `match enc { 0x00 => …, 0x05 => …, _ => Err }`. Its caller masks the flags (`enc & 0x3F`). It is only reached through the cold path [`Reader::node_id_slow`](../../crates/fastua/src/codec.rs#L226) or from `expanded_node_id`: the hot path [`Reader::node_id`](../../crates/fastua/src/codec.rs#L199) decodes the numeric and Guid forms with slice patterns before that.
- The Guid form is in the hot path because session authentication tokens are Guids: every request of every session carries one in its RequestHeader.

**Common mistakes:**

- Writing the namespace of the four-byte form as `u16`: it is one byte in that form.

## Solution 1.4

**Variant, scalars and arrays** · [`Reader::variant_depth`](../../crates/fastua/src/codec.rs#L344), [`Reader::scalar`](../../crates/fastua/src/codec.rs#L383), [`Writer::variant`](../../crates/fastua/src/codec.rs#L722)

The decoder:

**Approach, step by step:**

1. `scalar(ty, depth)`: one `match ty` with an arm per built-in type calling the matching Reader method; 0 gives `Empty`; 24 calls `variant_depth(depth + 1)`; 23, 25 and above give `Err`.
2. `variant_depth`: check `depth`, read the byte, split the three parts; if not an array, refuse the dimensions bit and return `scalar`.
3. For an array: `length(1)`, a `Vec::with_capacity`, one `scalar` per element; then, with the dimensions bit, read the dimension array, check each is ≥ 0 and their product equals the count.
4. `Writer::variant`: a scalar is the type byte and `scalar`; an array is the flagged byte, the count, the elements, the dimensions.

```rust
fn variant_depth(&mut self, depth: u32) -> DResult<Variant> {
    if depth > MAX_DEPTH { return Err(DecodeError); }
    let enc = self.u8()?;
    let ty = enc & 0x3F;
    if enc & 0x80 == 0 {
        if enc & 0x40 != 0 { return Err(DecodeError); }   // dimensions without array
        return self.scalar(ty, depth);
    }
    let n = self.length(1)?.unwrap_or(0);
    let mut items = Vec::with_capacity(n);               // bounded by length(1)
    for _ in 0..n { items.push(self.scalar(ty, depth)?); }
    let dims = if enc & 0x40 != 0 {
        let dn = self.length(4)?.unwrap_or(0);
        let mut dims = Vec::with_capacity(dn);
        let mut product: usize = 1;
        for _ in 0..dn {
            let d = self.i32()?;
            if d < 0 { return Err(DecodeError); }
            product = product.saturating_mul(d as usize);
            dims.push(d);
        }
        if product != n { return Err(DecodeError); }
        Some(dims)
    } else { None };
    Ok(Variant::Array(Box::new(VariantArray { type_id: ty, items, dims })))
}
```

How it works:

- `length(1)` for the elements, `length(4)` for the dimensions: these are the minimal encoded sizes (a Boolean is one byte, a dimension is an Int32). With them, the `with_capacity` calls are bounded by the message size.
- `MAX_DEPTH` is checked on entry, and `scalar(VARIANT, depth)` calls `variant_depth(depth + 1)`: a message made of 100 bytes `0x18` (type 24, scalar Variant) fails at depth 33 instead of overflowing the stack. That is the third case of `hostile_lengths_rejected`.
- A null array (count −1) is decoded as an empty one: the server's data model has no distinction to make there.
- `scalar` is a flat `match` from type id to `Variant` constructor. DataValue (23) and DiagnosticInfo (25) are legal inside a Variant but meaningless for the server's values; refusing them keeps the `Variant` enum small.

The encoder writes the same layout. The subtle point is arrays of Variant: their elements are full Variants (each with its own encoding byte), so `Writer::variant` calls itself for them and `scalar` for every other element type.

```rust
Variant::Array(a) => {
    let mut enc = a.type_id | 0x80;
    if a.dims.is_some() { enc |= 0x40; }
    self.u8(enc);
    self.i32(a.items.len() as i32);
    for item in &a.items {
        if a.type_id == builtin::VARIANT { self.variant(item) } else { self.scalar(item) }
    }
    if let Some(d) = &a.dims { self.i32(d.len() as i32); for x in d { self.i32(*x); } }
}
_ => { self.u8(v.type_id()); self.scalar(v); }
```

**Common mistakes:**

- Writing elements of an array of Variant as bare scalars: each needs its own encoding byte.
- Accepting a scalar with the dimensions bit: the specification forbids it.

## Solution 1.5

**DataValue** · [`Reader::data_value`](../../crates/fastua/src/codec.rs#L417), [`Writer::data_value`](../../crates/fastua/src/codec.rs#L782)

**Approach, step by step:**

1. Decoder: read the mask, then for each field in wire order, read it if its bit is set.
2. Encoder: compute the mask from the `Some` fields (status only if non-zero), write it, then the fields in the same wire order.

```rust
pub fn data_value(&mut self) -> DResult<DataValue> {
    let mask = self.u8()?;
    let mut dv = DataValue::default();
    if mask & 0x01 != 0 {
        dv.value = Some(self.variant()?);
    }
    if mask & 0x02 != 0 {
        dv.status = Some(self.u32()?);
    }
    if mask & 0x04 != 0 {
        dv.source_timestamp = Some(self.i64()?);
    }
    if mask & 0x10 != 0 {
        dv.source_picoseconds = Some(self.u16()?);
    }
    if mask & 0x08 != 0 {
        dv.server_timestamp = Some(self.i64()?);
    }
    if mask & 0x20 != 0 {
        dv.server_picoseconds = Some(self.u16()?);
    }
    Ok(dv)
}

pub fn data_value(&mut self, dv: &DataValue) {
    let mut mask = 0u8;
    if dv.value.is_some() {
        mask |= 0x01;
    }
    if dv.status.is_some_and(|s| s != 0) {
        mask |= 0x02;
    }
    if dv.source_timestamp.is_some() {
        mask |= 0x04;
    }
    if dv.server_timestamp.is_some() {
        mask |= 0x08;
    }
    if dv.source_picoseconds.is_some() {
        mask |= 0x10;
    }
    if dv.server_picoseconds.is_some() {
        mask |= 0x20;
    }
    self.u8(mask);
    if let Some(v) = &dv.value {
        self.variant(v);
    }
    if mask & 0x02 != 0 {
        self.u32(dv.status.unwrap());
    }
    if let Some(t) = dv.source_timestamp {
        self.i64(t);
    }
    if let Some(p) = dv.source_picoseconds {
        self.u16(p);
    }
    if let Some(t) = dv.server_timestamp {
        self.i64(t);
    }
    if let Some(p) = dv.server_picoseconds {
        self.u16(p);
    }
}
```

How it works:

Both functions follow the mask table. The two points that the test checks:

- the read order is Value, Status, SourceTimestamp, **SourcePicoseconds (0x10)**, ServerTimestamp (0x08), ServerPicoseconds (0x20). A decoder that reads the fields in bit order decodes `server_timestamp` from the source picoseconds bytes;
- the writer sets bit 0x02 only for a non-Good status (`dv.status.is_some_and(|s| s != 0)`): a Good status is never sent, which saves 4 bytes on nearly every value.

In the server, most DataValues are not encoded through this function: a variable's value is encoded straight from its storage cell by [`encode_raw`](../../crates/fastua/src/value.rs#L162) (module 4), which produces the same bytes. The test `value::tests::encode_matches_generic_encoder` checks that both encoders agree.

**Common mistakes:**

- Setting the status bit for `Some(0)`: decodes fine, but wastes 4 bytes in every Good value of every response.

## Solution 1.6

**The ReadValueId fast path** · [`Reader::numeric_value_id`](../../crates/fastua/src/codec.rs#L89)

**Approach, step by step:**

1. Match the start of `buf[pos..]` with three slice patterns (forms 0x00, 0x01, 0x02) to get the NodeId and its encoded length; anything else returns `None`.
2. Get the tail in one call: 8 bytes (attribute id and IndexRange) plus 6 with `encoding` (namespace and name of the DataEncoding).
3. Check that the IndexRange and the name are null or empty and the namespace is 0.
4. Read the attribute id, advance `pos` past everything, return.

```rust
pub fn numeric_value_id(&mut self, encoding: bool) -> Option<(NodeId, u32)> {
    let tail = 8 + if encoding { 6 } else { 0 };
    let (id, idlen) = match *self.buf.get(self.pos..)? {
        [0x00, v, ..] => (NodeId::Numeric(0, v as u32), 2),
        [0x01, ns, lo, hi, ..] => (NodeId::Numeric(ns as u16, u16::from_le_bytes([lo, hi]) as u32), 4),
        [0x02, n0, n1, v0, v1, v2, v3, ..] => {
            (NodeId::Numeric(u16::from_le_bytes([n0, n1]), u32::from_le_bytes([v0, v1, v2, v3])), 7)
        }
        _ => return None,
    };
    let t = self.buf.get(self.pos + idlen..self.pos + idlen + tail)?;
    let empty = |b: &[u8]| b == [0xFF; 4] || b == [0; 4];
    if !empty(&t[4..8]) || (encoding && (t[8..10] != [0, 0] || !empty(&t[10..14]))) {
        return None;
    }
    let attribute = u32::from_le_bytes(t[..4].try_into().unwrap());
    self.pos += idlen + tail;
    Some((id, attribute))
}
```

How it works:

- The tail is fixed: 4 bytes of AttributeId, 4 bytes of IndexRange length, and with `encoding` 2 bytes of QualifiedName namespace and 4 bytes of name length. 8 or 14 bytes, fetched with **one** `get(..)` that also rejects a truncated buffer.
- A null (`FF FF FF FF`) or empty (`00 00 00 00`) string is exactly a 4-byte length with no payload. Any other value means an IndexRange or a DataEncoding is present, and the generic path handles it.
- `self.pos` only moves at the very end. Every `return None` leaves the reader untouched, which is what the test's "nothing consumed on fallback" assertion checks; the caller can then decode the same bytes with the generic decoder.
- The slice patterns (`[0x01, ns, lo, hi, ..]`) compile to a length check and direct loads: no loop, no call.

The gain is measured, not guessed: with this path and the RequestHeader fast path (module 5), a one-value Read costs about 36 ns in the service layer on x86_64 CI ([Performance](../../docs/performance.md)). The caller is the Read handler, [`read`](../../crates/fastua/src/services/attribute.rs#L323).

**Common mistakes:**

- Returning `None` with `pos` already moved: the slow path then decodes from the middle of the structure.
