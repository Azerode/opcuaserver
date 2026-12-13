# Solutions — Module 0, foundations

[Statements](../modules/00-foundations.md) · The reference solution is the crate [`course/standalone/0/reference`](../standalone/0/reference/src/lib.rs), the crate you build in your own directory; its code is fastua's own (the links after each title point to it, and the text says where fastua has it).

## Solution 0.1

**Good, Uncertain or Bad: the StatusCode severity** · [`is_good`](../../course/standalone/0/reference/src/status.rs#L9) (fastua: [`status::is_good`](../../crates/fastua/src/types.rs#L679))

**Approach, step by step:**

1. Keep only the two severity bits with the mask `0xC000_0000`.
2. Compare the result with 0: the severity is Good exactly when both bits are 0.

```rust
pub fn is_good(code: u32) -> bool {
    code & 0xC000_0000 == 0
}
```

How it works:

- **One mask.** `0xC000_0000` is `1100 0000 …` in binary: it keeps bits 31 and 30, the severity, and clears the 30 others. The result is zero exactly when the severity is `00`, Good. The sub-code and the info bits cannot change the answer, which is why GoodNoData (`0x00A5_0000`) and a Good value with the "calculated" historian bit are both good.
- **Precedence.** In Rust, `&` binds tighter than `==` (unlike C, where `code & MASK == 0` parses as `code & (MASK == 0)`), so no parentheses are needed. In C this line would be a classic bug.
- **The other severities.** The repository does not need an `is_bad`: callers compare the masked value with `0x4000_0000` for Uncertain where they need it (see `Condition::evaluate` in `alarms.rs` and `is_uncertain` in `aggregates.rs`), and treat everything else as Bad, which also covers the reserved `11`.
- **Who uses it.** The history and aggregate code decide with it whether a raw value counts as good data. In fastua, the test `quality_aggregates` computes the DurationGood, DurationBad and PercentGood aggregates over values with mixed StatusCodes: with `is_good` wrong, the durations are wrong. The course's test tries every severity, with and without sub-codes and info bits.

**Common mistakes:**

- `code >> 30 == 0` is also correct; `code < 0x4000_0000` too. `code & 0xC000_0000 != 0x8000_0000` is wrong: it accepts Uncertain.

## Solution 0.2

**Reading bytes without trusting them** · [`Reader::take`](../../course/standalone/0/reference/src/codec.rs#L26), [`Reader::u8`](../../course/standalone/0/reference/src/codec.rs#L36), [`Reader::bool`](../../course/standalone/0/reference/src/codec.rs#L46) (fastua: [`codec.rs`](../../crates/fastua/src/codec.rs#L111))

**Approach, step by step:**

1. `take(n)`: if `n > self.remaining()`, return `Err(DecodeError)`; otherwise slice `self.buf[self.pos..self.pos + n]` (safe now), advance `pos` by `n`, return the slice.
2. `u8()`: `take(1)?` and return its only byte.
3. `bool()`: `self.u8()? != 0`.

```rust
pub fn take(&mut self, n: usize) -> DResult<&'a [u8]> {
    if n > self.remaining() {
        return Err(DecodeError);
    }
    let s = &self.buf[self.pos..self.pos + n];
    self.pos += n;
    Ok(s)
}

pub fn u8(&mut self) -> DResult<u8> {
    if self.pos >= self.buf.len() {
        return Err(DecodeError);
    }
    let v = self.buf[self.pos];
    self.pos += 1;
    Ok(v)
}

pub fn bool(&mut self) -> DResult<bool> {
    self.u8().map(|v| v != 0)
}
```

How it works:

- **Check before slicing, without overflow.** The test is `n > self.remaining()`, not `self.pos + n > self.buf.len()`. The second form overflows when a hostile length makes `n` close to `usize::MAX` (a panic in debug builds, a wrap-around in release that lets the check pass and the slice panic). `remaining()` is `buf.len() - pos`, which cannot underflow because `pos` never passes the end. After the check, `self.pos + n <= buf.len()`, so the slice cannot panic either.
- **The lifetime `'a`.** The return type is `&'a [u8]`: a slice of the original buffer, not of `self`. The caller can keep it after the next call to the reader, so decoding a string or a ByteString copies nothing; the request structures hold slices of the receive buffer. That is why `Reader<'a>` carries a lifetime at all.
- **No partial advance.** On error, `pos` does not move, which makes the reader easy to reason about.
- **`u8` on its own path.** `u8` could be `self.take(1).map(|s| s[0])`. The hand-written version does one comparison and one load; in fastua it is marked `#[inline(always)]` like `take`, because the NodeId and Variant decoders call it on every request.
- **Booleans.** UA Binary says a Boolean is one byte where 0 is false and any other value is true ([Part 6 §5.2.2](https://reference.opcfoundation.org/Core/Part6/v105/docs/5.2.2)). `v != 0` follows that: a client that sends `0x02` gets `true`, not an error.
- **The rest.** `i32` and `u32` (and, in fastua, the `read_le!` macro that generates `u16`, `i32`, `f64`…) are `take(N)` then `from_le_bytes`. The `try_into().unwrap()` from slice to array cannot fail because `take` returned exactly `N` bytes, and the compiler removes it.

**Common mistakes:**

- `self.buf.get(self.pos..self.pos + n)` looks safe but still computes `self.pos + n`, which can overflow.

## Solution 0.3

**Writing bytes, strings and null** · [`Writer::u8`](../../course/standalone/0/reference/src/codec.rs#L88), [`Writer::bool`](../../course/standalone/0/reference/src/codec.rs#L93), [`Writer::bytes`](../../course/standalone/0/reference/src/codec.rs#L98), [`Writer::string`](../../course/standalone/0/reference/src/codec.rs#L109) (fastua: [`codec.rs`](../../crates/fastua/src/codec.rs#L498))

**Approach, step by step:**

1. `u8`: push the byte. `bool`: `self.u8(v as u8)` (true gives 1).
2. `bytes(None)`: `self.i32(-1)`. `bytes(Some(b))`: `self.i32(b.len() as i32)` then `self.raw(b)`.
3. `string(s)`: a non-null String is the same as the ByteString of its UTF-8 bytes: `self.bytes(Some(s.as_bytes()))`.

```rust
pub fn u8(&mut self, v: u8) {
    self.buf.push(v);
}

pub fn bool(&mut self, v: bool) {
    self.buf.push(v as u8);
}

pub fn bytes(&mut self, b: Option<&[u8]>) {
    match b {
        None => self.i32(-1),
        Some(b) => {
            self.i32(b.len() as i32);
            self.raw(b);
        }
    }
}

pub fn string(&mut self, s: &str) {
    self.bytes(Some(s.as_bytes()))
}
```

How it works:

- **`bool as u8`** is `0` or `1` by definition in Rust, which is what the specification asks an encoder to write.
- **Null is a length.** `None` becomes the `Int32` `-1` with no bytes after it; `Some(&[])` becomes length `0`. Keeping the two apart matters: a client may treat a null string and an empty one differently, and the test `null_empty_and_full_byte_strings` checks both.
- **Strings are bytes.** A Rust `&str` is already valid UTF-8, so `string` writes `s.as_bytes()` with the **byte** length, not the character count. fastua's `Writer::str(Option<&str>)` is the nullable variant; `string` exists because most strings the server writes (URIs, names) are never null.
- **`b.len() as i32`.** The cast would wrap for a slice over 2 GiB. No value the server encodes comes near that size, so the code does not pay for a check here.
- **Reuse.** `raw` is `extend_from_slice`, one capacity check and one copy. Building `bytes` on `i32` and `raw`, and `string` on `bytes`, keeps a single place that knows the layout.

**Common mistakes:**

- Re-implementing `string` with its own length code: correct, but two places to keep in sync; reusing `bytes` is the reference's choice.

## Solution 0.4

**A GUID, from text to wire and back** · [`parse_guid`](../../course/standalone/0/reference/src/guid.rs#L4), [`format_guid`](../../course/standalone/0/reference/src/guid.rs#L23) (fastua: [`types.rs`](../../crates/fastua/src/types.rs#L140))

**Approach, step by step:**

1. Remove the dashes and check the two lengths.
2. Turn each pair of hex digits into a byte, in text order (`raw`).
3. Copy `raw` to `out`, then overwrite bytes 0-3, 4-5 and 6-7 with their reversed versions.
4. For `format_guid`, write one `{:02x}` per byte, reading the bytes in the order that undoes the reversal, with dashes after the 4th, 6th, 8th and 10th byte.

```rust
pub fn parse_guid(text: &str) -> Option<[u8; 16]> {
    let hex: Vec<u8> = text.bytes().filter(|b| *b != b'-').collect();
    if hex.len() != 32 || text.len() != 36 {
        return None;
    }
    let mut raw = [0u8; 16];
    for (i, chunk) in hex.chunks(2).enumerate() {
        let s = std::str::from_utf8(chunk).ok()?;
        raw[i] = u8::from_str_radix(s, 16).ok()?;
    }
    // Textual form is big-endian for the first three groups.
    let mut out = raw;
    out[0..4].copy_from_slice(&[raw[3], raw[2], raw[1], raw[0]]);
    out[4..6].copy_from_slice(&[raw[5], raw[4]]);
    out[6..8].copy_from_slice(&[raw[7], raw[6]]);
    Some(out)
}

pub fn format_guid(g: &[u8; 16]) -> String {
    format!(
        "{:02x}{:02x}{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}{:02x}{:02x}{:02x}{:02x}",
        g[3], g[2], g[1], g[0], g[5], g[4], g[7], g[6], g[8], g[9], g[10], g[11], g[12], g[13], g[14], g[15]
    )
}
```

How it works:

- **Two length checks.** After removing the dashes there must be 32 hex digits, and the whole text must be 36 characters, so exactly four characters were dashes. The function does not check where the dashes are: `09087e758-e5e-…` with the second dash moved would pass. The textual GUIDs come from the configuration and from JSON clients, and a misplaced dash still names one unambiguous value, so the leniency costs nothing. The "Going further" questions look at it.
- **Hex pairs.** `chunks(2)` gives the 16 pairs of digits; `from_str_radix(s, 16)` accepts upper and lower case. `from_utf8` cannot fail on ASCII, but a non-ASCII byte in the input fails here or in `from_str_radix`, and `?` turns any failure into `None`.
- **Reordering.** `raw` holds the bytes in text order. `Data1`, `Data2` and `Data3` are integers written most significant digit first in the text, but little-endian on the wire, so their bytes are reversed: `09 08 7e 75` becomes `75 7e 08 09`. `Data4` is a byte array and keeps its order.
- **Formatting** is the same permutation backwards, one `{:02x}` per byte (two lower-case hex digits, zero-padded). Reading `g[3], g[2], g[1], g[0]` first undoes the reversal of `Data1`.
- **Why store the wire layout.** The binary codec decodes a GUID with `take(16)` and encodes it with one copy; GUIDs on the wire are far more frequent than GUIDs in text. The course's tests check the example in both directions, a round trip of 51 GUIDs and the malformed forms; in fastua, `parse_node_ids` checks that `ns=1;g=09087e75-…` survives parse and display.

**Common mistakes:**

- Parsing the whole text as one `u128`: the byte order then has to be fixed for every group anyway, and the dashes get in the way.

## Solution 0.5

**Base64 by hand** · [`decode_base64`](../../course/standalone/0/reference/src/base64.rs#L4), [`encode_base64`](../../course/standalone/0/reference/src/base64.rs#L38) (fastua: [`types.rs`](../../crates/fastua/src/types.rs#L167) and [`json.rs`](../../crates/fastua/src/json.rs#L1105))

**Approach, step by step:**

1. Decoding: map each character to 6 bits (a small `match` on ranges); drop `=`; for each group of up to 4 characters, put each 6-bit value at shift 18, 12, 6, 0 of a `u32`; then take out 1, 2 or 3 bytes at shifts 16, 8, 0 depending on the group length.
2. Encoding: for each group of up to 3 bytes, put them at shifts 16, 8, 0 (missing bytes as 0); emit `len + 1` characters from shifts 18, 12, 6, 0 and complete with `=` up to 4.

```rust
pub fn decode_base64(text: &str) -> Option<Vec<u8>> {
    fn val(c: u8) -> Option<u32> {
        Some(match c {
            b'A'..=b'Z' => (c - b'A') as u32,
            b'a'..=b'z' => (c - b'a' + 26) as u32,
            b'0'..=b'9' => (c - b'0' + 52) as u32,
            b'+' => 62,
            b'/' => 63,
            _ => return None,
        })
    }
    let bytes: Vec<u8> = text.bytes().filter(|b| *b != b'=').collect();
    let mut out = Vec::with_capacity(bytes.len() * 3 / 4);
    for chunk in bytes.chunks(4) {
        let mut acc = 0u32;
        for (i, c) in chunk.iter().enumerate() {
            acc |= val(*c)? << (18 - 6 * i);
        }
        let n = chunk.len();
        if n < 2 {
            return None;
        }
        out.push((acc >> 16) as u8);
        if n > 2 {
            out.push((acc >> 8) as u8);
        }
        if n > 3 {
            out.push(acc as u8);
        }
    }
    Some(out)
}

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

How it works:

- **The 24-bit group.** Both directions gather one group in the low 24 bits of a `u32`. Character `i` of the group (0 to 3) is the 6 bits at shift `18 - 6 * i`: 18, 12, 6, 0. Byte `j` (0 to 2) is the 8 bits at shift `16 - 8 * j`.
- **Decoding the alphabet.** `val` maps a character to its 6-bit value with ranges instead of a 256-entry table; any other character, including whitespace, makes the whole decode `None` through `?`.
- **Padding and short groups.** The decoder drops every `=` first, then the last chunk may hold 2, 3 or 4 characters, which carry 1, 2 or 3 bytes (12, 18 or 24 bits, of which 8, 16 or 24 are data). One character alone is 6 bits and cannot make a byte, hence the `n < 2` error. The test `refuses_what_is_not_base64` checks it; in fastua, `parse_node_ids` decodes `b=AQID` to `[1, 2, 3]`.
- **Encoding the tail.** For the last chunk of 1 or 2 bytes, the missing bytes count as 0 (`get(..).unwrap_or(&0)`), and only `c.len() + 1` characters are real: 2 for one byte, 3 for two. The rest are `=`, so the output length is always a multiple of 4, as the JSON encoding expects. The tests check `AAECAwQ=`, five bytes with one padding character, and a round trip of every length from 0 to 255 bytes.
- **Capacity.** `div_ceil(3) * 4` is the exact output size, so the `String` never reallocates. The decoder's `len * 3 / 4` is an upper bound for the same reason.
- **Two files in fastua.** The decoder lives in `types.rs` because the textual NodeId, the PEM reader of `pki.rs` and the password hashes of `users.rs` need it; the encoder lives in `json.rs`, its only user (ByteStrings, binary ExtensionObject bodies and opaque NodeIds in JSON). The `Display` of a NodeId does not need it: it prints an opaque identifier as its length. The project has no base64 dependency: forty lines did not justify one.

**Common mistakes:**

- Indexing `c[1]` and `c[2]` in the last chunk: they may not exist, so `get(1).unwrap_or(&0)`.
