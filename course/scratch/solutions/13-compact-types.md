# Solution — Step 13, compact types, status codes and fast clocks

[Statement](../steps/13-compact-types.md) · Reference code: fastua's [`types.rs`](../../../crates/fastua/src/types.rs). From this step on, the reference solution is fastua itself; the code below is quoted from it.

## Solution 13.1 — Release profile and baseline

The profile is the one of the repository's [`Cargo.toml`](../../../Cargo.toml) (`[profile.release]`): `opt-level = 3`, `lto = "fat"`, `codegen-units = 1`, `panic = "abort"`. fastua also sets `debug = false` and `strip = "symbols"` (a smaller binary; no effect on speed) and, for profiling, a `[profile.bench]` that inherits release but keeps debug information.

**How it works:**

- Without LTO, a function of another crate (`std`'s `HashMap::get`, your `types` module seen from a test crate) is only inlined if it is generic or marked `#[inline]`. With `lto = "fat"`, the linker hands the whole program to LLVM again, which inlines and specialises across crates.
- `codegen-units = 1` gives up parallel code generation: one unit, so the optimiser sees every function of the crate together.
- `panic = "abort"` removes the landing pads that unwinding needs: less code around every call that can panic.

**Common mistakes:** measuring a debug build (10-50x slower, and not uniformly so: the ranking of two designs can flip); comparing two runs built with different profiles.

## Solution 13.2 — The types

[`Variant`](../../../crates/fastua/src/types.rs#L323) · [`VariantArray`](../../../crates/fastua/src/types.rs#L354) · [`ExpandedNodeId`](../../../crates/fastua/src/types.rs#L362) · [`DataValue`](../../../crates/fastua/src/types.rs#L417) · [`LocalizedText`](../../../crates/fastua/src/types.rs#L271) · [`ExtensionObject`](../../../crates/fastua/src/types.rs#L285)

**Approach, step by step:**

1. Strings and byte strings that can be null: `Option<Box<str>>` and `Option<Box<[u8]>>`.
2. Anything bigger than 16 bytes inside `Variant` goes behind a `Box`, so the enum stays at 24 bytes.
3. Arrays keep their element type and their dimensions next to the flat list of elements.

```rust
#[derive(Clone, PartialEq, Debug, Default)]
pub enum Variant {
    #[default]
    Empty,
    Boolean(bool),
    SByte(i8),
    Byte(u8),
    Int16(i16),
    UInt16(u16),
    Int32(i32),
    UInt32(u32),
    Int64(i64),
    UInt64(u64),
    Float(f32),
    Double(f64),
    String(Option<Box<str>>),
    DateTime(i64),
    Guid([u8; 16]),
    ByteString(Option<Box<[u8]>>),
    XmlElement(Option<Box<str>>),
    NodeId(Box<NodeId>),
    ExpandedNodeId(Box<ExpandedNodeId>),
    StatusCode(u32),
    QualifiedName(Box<QualifiedName>),
    LocalizedText(Box<LocalizedText>),
    ExtensionObject(Box<ExtensionObject>),
    Array(Box<VariantArray>),
}

#[derive(Clone, PartialEq, Debug)]
pub struct VariantArray {
    pub type_id: u8,
    pub items: Vec<Variant>,
    pub dims: Option<Vec<i32>>,
}
```

**How it works:**

- The largest unboxed payloads are `Guid` (16 bytes) and `Option<Box<str>>` (16 bytes); with the tag and 8-byte alignment, 24 bytes. A `Box<VariantArray>` is 8: the array's 48 bytes (a `Vec`, an `Option<Vec>` and a byte) are paid once per array, not by every scalar.
- `Option<Box<str>>` is 16 bytes like `Box<str>`: `None` is the null pointer (the niche of §2.2).
- `Variant::Array` boxes the whole array, not just the `Vec`: one allocation for the header, one for the elements.
- `DataValue` is 72 bytes: a 24-byte `Option<Variant>` (the Variant's tag has spare values, so `None` costs nothing), and five optional numbers. fastua builds few `DataValue`s on its hot path anyway (step 22 encodes values straight from their cells).

```rust
pub fn type_id(&self) -> u8 {
    use builtin::*;
    match self {
        Variant::Empty => 0,
        Variant::Boolean(_) => BOOLEAN,
        // ... one arm per variant, in the order of the type ids
        Variant::ExtensionObject(_) => EXTENSIONOBJECT,
        Variant::Array(a) => a.type_id,
    }
}
```

**Common mistakes:** boxing `Guid` (an allocation per GUID value, for nothing); forgetting `dims` and sending matrices back flat; `#[derive(Eq)]` on a type that holds an `f64` (it does not compile: `NaN != NaN`).

## Solution 13.3 — NodeId: hash, text, null

[`NodeId`](../../../crates/fastua/src/types.rs#L9) · [`NodeId::hash`](../../../crates/fastua/src/types.rs#L20) · [`NodeId::parse`](../../../crates/fastua/src/types.rs#L89) · [`NodeId::is_null`](../../../crates/fastua/src/types.rs#L68) · [`parse_guid`](../../../crates/fastua/src/types.rs#L140) · [`format_guid`](../../../crates/fastua/src/types.rs#L159) · [`decode_base64`](../../../crates/fastua/src/types.rs#L167)

**Approach, step by step:**

1. `Hash`: one word for a numeric id; the kind in bits 48-49 of the first word of the others.
2. `parse`: strip the optional namespace, split the kind from the identifier at the first `=`, parse per kind.
3. GUIDs: hex text to 16 bytes, then reverse the first three groups into wire order.

```rust
impl std::hash::Hash for NodeId {
    #[inline(always)]
    fn hash<H: Hasher>(&self, state: &mut H) {
        match self {
            NodeId::Numeric(ns, v) => state.write_u64((*ns as u64) << 32 | *v as u64),
            NodeId::String(ns, s) => {
                state.write_u64(1 << 48 | *ns as u64);
                state.write(s.as_bytes());
            }
            NodeId::Guid(ns, g) => {
                state.write_u64(2 << 48 | *ns as u64);
                state.write(g);
            }
            NodeId::Opaque(ns, b) => {
                state.write_u64(3 << 48 | *ns as u64);
                state.write(b);
            }
        }
    }
}

pub fn parse(text: &str) -> Result<NodeId, String> {
    let text = text.trim();
    let (ns, rest) = match text.strip_prefix("ns=") {
        Some(r) => {
            let (n, rest) = r.split_once(';').ok_or_else(|| format!("invalid NodeId '{text}': missing ';'"))?;
            let n: u16 = n.parse().map_err(|_| format!("invalid NodeId '{text}': bad namespace"))?;
            (n, rest)
        }
        None => (0, text),
    };
    let (kind, value) =
        rest.split_once('=').ok_or_else(|| format!("invalid NodeId '{text}': missing identifier type"))?;
    match kind {
        "i" => value
            .parse::<u32>()
            .map(|v| NodeId::Numeric(ns, v))
            .map_err(|_| format!("invalid NodeId '{text}': bad numeric identifier")),
        "s" => {
            if value.is_empty() {
                return Err(format!("invalid NodeId '{text}': empty string identifier"));
            }
            Ok(NodeId::String(ns, value.into()))
        }
        "g" => parse_guid(value)
            .map(|g| NodeId::Guid(ns, g))
            .ok_or_else(|| format!("invalid NodeId '{text}': bad GUID")),
        "b" => decode_base64(value)
            .map(|b| NodeId::Opaque(ns, b.into_boxed_slice()))
            .ok_or_else(|| format!("invalid NodeId '{text}': bad base64")),
        _ => Err(format!("invalid NodeId '{text}': unknown identifier type '{kind}'")),
    }
}
```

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
```

**How it works:**

- `Hash` and `Eq` agree: two equal ids have the same fields, so they write the same words. Two different ids may still collide (any hash allows that); the map then compares them with `Eq`.
- A string id writes `1 << 48 | ns` first: a numeric id in namespace 0 never has bits 48 and up set (`ns << 32` is at most bit 47), so the first word already tells the kinds apart.
- `#[inline(always)]` on `hash`: it is called through generics and is a handful of instructions; inlined into the lookup, the `match` on the kind of a numeric id folds away when the caller already knows it is numeric.
- In `parse`, the `?` operator with `ok_or_else` turns each `None` into an error message built only on failure (a closure: no `format!` on the success path).
- `is_null` matches on `(kind, namespace 0)` and the identifier: `Numeric(0, 0)`, an empty string, an all-zero GUID, an empty opaque id.

**Common mistakes:** a derived `Hash` with a hand-written `PartialEq` that disagrees with it (a map then loses entries); `text.split(';')` (breaks `s=a;b`); `format_guid` writing the bytes in wire order (the text must be big-endian for the first three groups).

## Solution 13.4 — FxHasher

[`FxHasher`](../../../crates/fastua/src/types.rs#L204) · [`FxHashMap`](../../../crates/fastua/src/types.rs#L260)

```rust
#[derive(Default, Clone, Copy)]
pub struct FxHasher {
    hash: u64,
}

const FX_SEED: u64 = 0x51_7c_c1_b7_27_22_0a_95;

impl FxHasher {
    #[inline(always)]
    fn add(&mut self, word: u64) {
        self.hash = (self.hash.rotate_left(5) ^ word).wrapping_mul(FX_SEED);
    }
}

impl Hasher for FxHasher {
    #[inline]
    fn write(&mut self, bytes: &[u8]) {
        let mut chunks = bytes.chunks_exact(8);
        for c in &mut chunks {
            self.add(u64::from_le_bytes(c.try_into().unwrap()));
        }
        let rem = chunks.remainder();
        if !rem.is_empty() {
            let mut buf = [0u8; 8];
            buf[..rem.len()].copy_from_slice(rem);
            self.add(u64::from_le_bytes(buf));
        }
    }
    #[inline(always)]
    fn write_u64(&mut self, i: u64) {
        self.add(i)
    }
    // write_u8, write_u16, write_u32, write_usize: self.add(i as u64)
    #[inline(always)]
    fn finish(&self) -> u64 {
        self.hash
    }
}

pub type FxBuild = BuildHasherDefault<FxHasher>;
pub type FxHashMap<K, V> = std::collections::HashMap<K, V, FxBuild>;
```

**How it works:**

- The multiply spreads the bits of the word over the whole 64-bit result; the rotation mixes the previous state in. The map uses the top bits to pick a group of buckets (hashbrown), which the multiply fills well.
- `chunks_exact(8)` gives full 8-byte chunks and keeps the remainder apart, so the loop body has no bounds check; `c.try_into().unwrap()` converts a `&[u8]` of length 8 into a `[u8; 8]` and the compiler removes the `unwrap` because the length is known.
- A numeric NodeId lookup costs: one `write_u64` (rotate, xor, multiply: 3 instructions, ~4 cycles), then the probe. SipHash-1-3 runs several rounds of additions, rotations and xors over each word, plus finalisation rounds.
- Why it is safe here: the maps keyed by NodeId hold server-owned nodes. The one place a client chooses keys, the request itself, only looks up existing entries: a client cannot fill the map with colliding keys.

**Common mistakes:** `*` instead of `wrapping_mul` (a debug build panics on the first hash); a `write` that hashes byte by byte (8x more multiplies).

## Solution 13.5 — Status codes and ids

[`status`](../../../crates/fastua/src/types.rs#L674) · [`ids`](../../../crates/fastua/src/types.rs#L488) · [`builtin`](../../../crates/fastua/src/types.rs#L293)

```rust
pub mod status {
    pub const GOOD: u32 = 0;
    pub const UNCERTAIN_INITIAL_VALUE: u32 = 0x4092_0000;
    pub const BAD_DECODING_ERROR: u32 = 0x8007_0000;
    pub const BAD_NODE_ID_UNKNOWN: u32 = 0x8034_0000;
    // ...

    /// Severity Good (top two bits 00).
    #[inline]
    pub fn is_good(code: u32) -> bool {
        code & 0xC000_0000 == 0
    }
}
```

**How it works:** the constants are grouped by subject with a comment naming the part of the specification (sessions, subscriptions, history, certificates...). `_` in numeric literals (`0x8034_0000`) separates the sub-code from the info bits, which makes a wrong code visible at a glance. fastua has about 300 of these constants in total; it only defines the ones it uses.

**Common mistakes:** `code == GOOD` to test success: Good codes with info bits (`Good_MoreData`, `0x00A6_0000`) are good too.

## Solution 13.6 — Clocks

[`now_ticks`](../../../crates/fastua/src/types.rs#L437) · [`coarse_now_ticks`](../../../crates/fastua/src/types.rs#L452)

**Approach, step by step:** one pair of functions under `#[cfg(unix)]`, one under `#[cfg(windows)]`; inside the Unix coarse clock, a `const` chosen per operating system.

```rust
#[cfg(unix)]
#[inline]
#[allow(clippy::unnecessary_cast)] // time_t / c_long are not i64 on every target
pub fn now_ticks() -> i64 {
    const EPOCH_DIFF_SECS: i64 = 11_644_473_600;
    let mut t = libc::timespec { tv_sec: 0, tv_nsec: 0 };
    // SAFETY: valid pointer; CLOCK_REALTIME always exists (vDSO, no syscall).
    unsafe { libc::clock_gettime(libc::CLOCK_REALTIME, &mut t) };
    (t.tv_sec as i64 + EPOCH_DIFF_SECS) * 10_000_000 + t.tv_nsec as i64 / 100
}

#[cfg(unix)]
#[inline]
#[allow(clippy::unnecessary_cast)]
pub fn coarse_now_ticks() -> i64 {
    const EPOCH_DIFF_SECS: i64 = 11_644_473_600;
    // Only Linux has a coarse real-time clock; elsewhere the precise one.
    #[cfg(target_os = "linux")]
    const CLOCK: libc::clockid_t = libc::CLOCK_REALTIME_COARSE;
    #[cfg(not(target_os = "linux"))]
    const CLOCK: libc::clockid_t = libc::CLOCK_REALTIME;
    let mut t = libc::timespec { tv_sec: 0, tv_nsec: 0 };
    // SAFETY: valid pointer; CLOCK is a real-time clock of this system.
    unsafe { libc::clock_gettime(CLOCK, &mut t) };
    (t.tv_sec as i64 + EPOCH_DIFF_SECS) * 10_000_000 + t.tv_nsec as i64 / 100
}

#[cfg(windows)]
#[inline]
pub fn now_ticks() -> i64 {
    let mut t = windows_sys::Win32::Foundation::FILETIME { dwLowDateTime: 0, dwHighDateTime: 0 };
    // SAFETY: valid pointer.
    unsafe { windows_sys::Win32::System::SystemInformation::GetSystemTimePreciseAsFileTime(&mut t) };
    ((t.dwHighDateTime as i64) << 32) | t.dwLowDateTime as i64
}
// coarse_now_ticks on Windows: the same with GetSystemTimeAsFileTime.
```

**How it works:**

- On Linux, `clock_gettime` does not enter the kernel: the vDSO, a page of kernel code mapped into every process, reads the time from shared memory. For `CLOCK_REALTIME` it also reads the CPU's time-stamp counter and scales it (~20 ns); for `CLOCK_REALTIME_COARSE` it only copies the value the kernel stored at its last tick (~3 ns).
- The cast `as i64` is a no-op on 64-bit Linux, where `time_t` is already `i64`, hence clippy's `unnecessary_cast` warning; on 32-bit targets it is needed. `#[allow]` on the function documents that.
- Integer arithmetic only: seconds × 10 000 000 plus nanoseconds / 100 stays exact (an `i64` holds ~29 000 years of 100 ns ticks).
- fastua's server uses `coarse_now_ticks` for the ResponseHeader timestamp of every response, and `now_ticks` when a value is written. The step 13 benchmark shows the difference; on a Read of one value (~40 ns of server work in fastua) the coarse clock saves about a third.

**Common mistakes:** `CLOCK_REALTIME_COARSE` under `#[cfg(unix)]` (does not build on macOS); `SystemTime` and `f64` seconds (loses precision); the coarse clock for SourceTimestamps (two writes in the same millisecond get the same timestamp, and a client sees the value change without the time moving).

## Solution 13.7 — Port your server

No fastua code here: the port is the part 1 code adapted. What fastua does with null strings, for reference: [`Reader::str`](../../../crates/fastua/src/codec.rs#L179) returns `Option<&str>` (step 14), and the services compare with `Option`s (`locale.as_deref()`), never with `""`.

## When you are done: the answer

With `#[derive(Hash)]`, a `NodeId::Numeric(ns, v)` feeds the hasher three values: the discriminant (`write_isize` or `write_u64`, one word), `ns` (`write_u16`, one word with FxHasher) and `v` (`write_u32`, one word): three rotate-xor-multiply rounds, each depending on the previous one. fastua's `Hash` feeds one word: one round. On a lookup that costs ~5 ns, two dependent multiplies are ~2 ns.

## Going further

Main course: [module 1](../../modules/01-binary-encoding.md) (fastua's types and encoding), [module R](../../modules/R-rust.md) (Rust: enums, `Option`, traits).
