# Solution — Step 14, the codec on the hot path

[Statement](../steps/14-hot-path-codec.md) · Reference code: fastua's [`codec.rs`](../../../crates/fastua/src/codec.rs). The main course rewrites the same functions one by one in [module 1](../../modules/01-binary-encoding.md); its solutions go deeper into each.

## Solution 14.1 — The cursor

[`Reader`](../../../crates/fastua/src/codec.rs#L28) · [`Reader::take`](../../../crates/fastua/src/codec.rs#L111) · [`Reader::peek`](../../../crates/fastua/src/codec.rs#L73) · [`read_le`](../../../crates/fastua/src/codec.rs#L33) · [`DecodeError`](../../../crates/fastua/src/codec.rs#L12)

```rust
macro_rules! read_le {
    ($name:ident, $t:ty) => {
        /// Reads one little-endian integer or float.
        #[inline(always)]
        pub fn $name(&mut self) -> DResult<$t> {
            const N: usize = std::mem::size_of::<$t>();
            let b = self.take(N)?;
            Ok(<$t>::from_le_bytes(b.try_into().unwrap()))
        }
    };
}

#[inline(always)]
pub fn take(&mut self, n: usize) -> DResult<&'a [u8]> {
    if n > self.remaining() {
        return Err(DecodeError);
    }
    let s = &self.buf[self.pos..self.pos + n];
    self.pos += n;
    Ok(s)
}

#[inline(always)]
pub fn peek<const N: usize>(&self) -> Option<&'a [u8; N]> {
    self.buf.get(self.pos..self.pos + N).map(|b| b.try_into().unwrap())
}
```

**How it works:**

- `take` checks once, then slices: the slice indexing has its own check, which the optimiser removes because it follows from the first (`n <= len - pos`).
- In `read_le`, `N` is a constant: `take(N)` and `try_into` on a slice of length `N` compile to a bounds check and one load.
- `peek` returns `&'a [u8; N]`: the bytes of the buffer itself, typed with their length. A fast path that peeks 8 bytes can then read `b[7]` without any check.

**Common mistakes:** moving `pos` before the check (a failed read then corrupts the position); a `Reader` with a `depth` field mutated in place (fine, but a parameter cannot be forgotten on an error path).

## Solution 14.2 — Lengths, strings and borrowed results

[`Reader::length`](../../../crates/fastua/src/codec.rs#L156) · [`Reader::str`](../../../crates/fastua/src/codec.rs#L179) · [`Reader::array`](../../../crates/fastua/src/codec.rs#L442) · [`Reader::qualified_name_ref`](../../../crates/fastua/src/codec.rs#L270)

```rust
#[inline(always)]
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

#[inline]
pub fn str(&mut self) -> DResult<Option<&'a str>> {
    match self.bytes()? {
        None => Ok(None),
        Some(b) => std::str::from_utf8(b).map(Some).map_err(|_| DecodeError),
    }
}

pub fn array<T>(&mut self, min_size: usize, mut f: impl FnMut(&mut Self) -> DResult<T>) -> DResult<Vec<T>> {
    let n = self.length(min_size)?.unwrap_or(0);
    let mut v = Vec::with_capacity(n);
    for _ in 0..n {
        v.push(f(self)?);
    }
    Ok(v)
}
```

**How it works:**

- After `length(min)`, `n * min <= remaining`: `with_capacity(n)` asks for at most `remaining / min` elements, and `remaining` is bytes the client really sent. The allocation is bounded by the message size, itself bounded by the receive buffer (step 20).
- `str` validates UTF-8 (`from_utf8` is vectorised: a few bytes per cycle) and returns a slice of the message: no copy, no allocation. The test checks the pointer falls inside the buffer.
- `array` takes the element decoder as `impl FnMut`: a generic, so each call site gets its own copy of the loop with the decoder inlined. A `&dyn FnMut` would cost an indirect call per element and block inlining: when a helper of fastua's history read once took its predicate as `&dyn Fn`, the history benchmark got 16 % slower on x86-64 and 94 % on arm64.

**Common mistakes:** `min = 0` for strings (no bound at all); `n as usize` before the sign test (−1 becomes `usize::MAX`).

## Solution 14.3 — NodeIds with one bounds check

[`Reader::node_id`](../../../crates/fastua/src/codec.rs#L199) · [`Reader::node_id_slow`](../../../crates/fastua/src/codec.rs#L226) · [`Reader::expanded_node_id`](../../../crates/fastua/src/codec.rs#L260)

```rust
#[inline(always)]
pub fn node_id(&mut self) -> DResult<NodeId> {
    let b = &self.buf[self.pos..];
    match *b {
        [0x00, v, ..] => {
            self.pos += 2;
            Ok(NodeId::Numeric(0, v as u32))
        }
        [0x01, ns, lo, hi, ..] => {
            self.pos += 4;
            Ok(NodeId::Numeric(ns as u16, u16::from_le_bytes([lo, hi]) as u32))
        }
        [0x02, n0, n1, v0, v1, v2, v3, ..] => {
            self.pos += 7;
            Ok(NodeId::Numeric(u16::from_le_bytes([n0, n1]), u32::from_le_bytes([v0, v1, v2, v3])))
        }
        // Session authentication tokens are Guids.
        [0x04, n0, n1, ref rest @ ..] if rest.len() >= 16 => {
            let g: [u8; 16] = rest[..16].try_into().unwrap();
            self.pos += 19;
            Ok(NodeId::Guid(u16::from_le_bytes([n0, n1]), g))
        }
        _ => self.node_id_slow(),
    }
}

#[cold]
#[inline(never)]
fn node_id_slow(&mut self) -> DResult<NodeId> {
    let enc = self.u8()?;
    self.node_id_body(enc & 0x3F)
}
```

**How it works:**

- Each arm requires a minimum length (2, 4, 7, 19): the compiler checks `b.len()` against it once and reads the bytes directly. The arms are tried by first byte, which compiles to a comparison chain or a jump table.
- `node_id_slow` is out of line and marked cold: the inlined `node_id` stays a few dozen instructions in every caller, and the branch predictor sees the slow path as unlikely.
- `node_id_body` (the general decoder, one field at a time) also serves `expanded_node_id`, which masks the flags off first.

**Common mistakes:** inlining the slow path too (string ids allocate: their code is large and bloats every caller); forgetting that a truncated numeric id must reach the slow path and fail there.

## Solution 14.4 — The ReadValueId fast path

[`Reader::numeric_value_id`](../../../crates/fastua/src/codec.rs#L89)

```rust
#[inline(always)]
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

**How it works:**

- The function returns `Option`, so `?` on `get` returns `None` when the buffer is short: the caller falls back to the general path, which reports the real error.
- `t` is one slice of 8 or 14 bytes: the comparisons of 4-byte groups with constant arrays compile to 32-bit compares.
- `pos` moves only on success: the fallback starts from the NodeId again.
- In the Read service (step 22): `let (id, attr) = match r.numeric_value_id(true) { Some(x) => x, None => general(r)? };`.

**Common mistakes:** consuming the NodeId before checking the tail; accepting a non-empty DataEncoding name (a client asking for a specific encoding must get Bad_DataEncodingInvalid or the encoding, never a silent default).

## Solution 14.5 — Variants, matrices and nesting

[`Reader::variant`](../../../crates/fastua/src/codec.rs#L340) · [`Reader::variant_depth`](../../../crates/fastua/src/codec.rs#L344) · [`Reader::diagnostic_info`](../../../crates/fastua/src/codec.rs#L313)

```rust
fn variant_depth(&mut self, depth: u32) -> DResult<Variant> {
    if depth > MAX_DEPTH {
        return Err(DecodeError);
    }
    let enc = self.u8()?;
    let ty = enc & 0x3F;
    if enc & 0x80 == 0 {
        if enc & 0x40 != 0 {
            return Err(DecodeError);
        }
        return self.scalar(ty, depth);
    }
    let n = self.length(1)?.unwrap_or(0);
    let mut items = Vec::with_capacity(n);
    for _ in 0..n {
        items.push(self.scalar(ty, depth)?);
    }
    let dims = if enc & 0x40 != 0 {
        let dn = self.length(4)?.unwrap_or(0);
        let mut dims = Vec::with_capacity(dn);
        let mut product: usize = 1;
        for _ in 0..dn {
            let d = self.i32()?;
            if d < 0 {
                return Err(DecodeError);
            }
            product = product.saturating_mul(d as usize);
            dims.push(d);
        }
        if product != n {
            return Err(DecodeError);
        }
        Some(dims)
    } else {
        None
    };
    Ok(Variant::Array(Box::new(VariantArray { type_id: ty, items, dims })))
}
```

**How it works:**

- `MAX_DEPTH` is 32: deep enough for any real structure, far from a stack overflow (each level is one frame of a few hundred bytes).
- `length(1)`: one byte is the smallest element (a Boolean). Exact per type would refuse nothing more for valid messages, so the simple bound is kept.
- `scalar(ty, depth)` is the `match` of step 2 extended to every type; type 24 calls `variant_depth(depth + 1)`.

**Common mistakes:** checking the product with `*` (overflow panics in debug, wraps in release and accepts a lie); not refusing negative dimensions.

## Solution 14.6 — Extension objects and DataValues

[`Reader::extension_object_raw`](../../../crates/fastua/src/codec.rs#L290) · [`Reader::data_value`](../../../crates/fastua/src/codec.rs#L417) · [`Writer::data_value`](../../../crates/fastua/src/codec.rs#L782)

```rust
pub fn extension_object_raw(&mut self) -> DResult<(NodeId, u8, &'a [u8])> {
    // Fast path: the null extension object (every RequestHeader carries one).
    if self.buf.get(self.pos..self.pos + 3) == Some(&[0, 0, 0]) {
        self.pos += 3;
        return Ok((NodeId::NULL, 0, &[]));
    }
    let type_id = self.node_id()?;
    let enc = self.u8()?;
    let body: &'a [u8] = match enc {
        0 => &[],
        1 | 2 => self.bytes()?.unwrap_or(&[]),
        _ => return Err(DecodeError),
    };
    Ok((type_id, enc, body))
}
```

**How it works:** the comparison of a 3-byte slice with a constant is two loads and two compares; the general path would decode a NodeId and a byte. The borrowed body lets a service decode the structure inside with a second `Reader::new(body)`, still without copying (the user identity token of ActivateSession is decoded that way).

For the writer, fastua computes the six mask bits from the `Option`s (`dv.status.is_some_and(|s| s != 0)` for the status), writes the mask, then each present field in wire order. The benchmark shows it at ~8.5 ns per DataValue against ~5.8 ns for part 1's four-field version: six optional fields and a status comparison. fastua's Read and Publish do not use it (step 15's `ValueCell::encode` writes a DataValue from a cell with branch-free arithmetic), so the generality costs nothing there.

**Common mistakes:** the picoseconds in mask order instead of wire order; encoding a Good status.

## Solution 14.7 — The Writer

[`Writer`](../../../crates/fastua/src/codec.rs#L462) · [`Writer::raw_prefix`](../../../crates/fastua/src/codec.rs#L529) · [`Writer::variant`](../../../crates/fastua/src/codec.rs#L722) · [`Writer::begin_extension_object`](../../../crates/fastua/src/codec.rs#L690)

```rust
macro_rules! write_le {
    ($name:ident, $t:ty) => {
        #[inline(always)]
        pub fn $name(&mut self, v: $t) {
            let b = v.to_le_bytes();
            self.raw_prefix(&b, b.len());
        }
    };
}
```

**How it works:**

- For a number, `raw_prefix(&b, b.len())` has `N == n`: the copy is a single store of 2, 4 or 8 bytes after one `reserve`. The benchmark's 300 `i64` writes: 239 ns with `raw_prefix`, 284 ns with `extend_from_slice`.
- `raw_prefix` with `n < N` serves fixed-size scratch arrays of which only a prefix counts: step 15 encodes a value into a 30-byte array and copies it with `raw_prefix::<30>(&out, len)`, one fixed copy whatever the value's type.
- `begin_extension_object` / `end_extension_object` write a structure without knowing its size first: a placeholder length, the body, then `patch_u32` with the real length. No second buffer, no copy.

**Common mistakes:** `set_len` before writing (exposes uninitialised memory if anything panics in between); `reserve(n)` instead of `reserve(N)` (the copy writes N bytes).

## Solution 14.8 — Use it

Where fastua uses each piece, as a map for steps 20 to 22: `numeric_value_id(true)` in the Read service, `numeric_value_id(false)` in Write ([`services/attribute.rs`](../../../crates/fastua/src/services/attribute.rs)); `extension_object_raw` for the RequestHeader and the identity token ([`services/session.rs`](../../../crates/fastua/src/services/session.rs)); one send buffer per connection ([`channel.rs`](../../../crates/fastua/src/channel.rs)).

## When you are done: the answer

Null (−1) and empty (0) IndexRanges both mean "the whole value", and both are sent by real clients (the .NET stack sends empty strings, open62541 null ones); accepting only one would send half the clients to the slow path. Accepting any length and skipping the string would be wrong, not just slow: a client asking for elements `1:2` of an array would silently get the whole array, a different answer from the one it asked for. A fast path may only take the cases where it gives the same answer as the general path.
