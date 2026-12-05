# Solution — Step 15, values without locks

[Statement](../steps/15-seqlock-values.md) · Reference code: fastua's [`value.rs`](../../../crates/fastua/src/value.rs). fastua's cell also carries the history and alarm hooks of steps 31 and 33 (`hooks`, `extras`, `run_hooks`, `stage_history`): the code below leaves them out, as your step-15 cell does.

## Solution 15.1 — Values as 64 bits

[`to_bits`](../../../crates/fastua/src/value.rs#L103) · [`from_bits`](../../../crates/fastua/src/value.rs#L122) · [`inline_size`](../../../crates/fastua/src/value.rs#L142) · [`variant_from_f64`](../../../crates/fastua/src/value.rs#L221) · [`default_value`](../../../crates/fastua/src/value.rs#L240)

```rust
#[inline(always)]
fn to_bits(v: &Variant) -> u64 {
    match *v {
        Variant::Boolean(x) => x as u64,
        Variant::SByte(x) => x as u8 as u64,
        Variant::Byte(x) => x as u64,
        Variant::Int16(x) => x as u16 as u64,
        Variant::UInt16(x) => x as u64,
        Variant::Int32(x) => x as u32 as u64,
        Variant::UInt32(x) => x as u64,
        Variant::Int64(x) => x as u64,
        Variant::UInt64(x) => x,
        Variant::Float(x) => x.to_bits() as u64,
        Variant::Double(x) => x.to_bits(),
        Variant::DateTime(x) => x as u64,
        _ => 0,
    }
}
```

**How it works:**

- `x as u16 as u64` first reinterprets the signed value as its unsigned twin of the same width (no change of bits), then zero-extends: the low 2 bytes are the little-endian encoding of the Int16, the rest zeros.
- `from_bits` reverses it: `b as u16 as i16` truncates then reinterprets.
- Floats keep their IEEE 754 bits (`to_bits` / `from_bits`): NaN payloads and `-0.0` survive the round trip, which a conversion through integers would lose.
- `variant_from_f64(INT32, 2.6)` rounds to 3.0, then `as i32`: Rust's float-to-int `as` saturates (300.0 as u8 is 255, NaN is 0) since Rust 1.45.

**Common mistakes:** `x as u64` for signed types (sign-extension: the bytes above the value's width are `FF`, harmless on the wire with `size`, wrong for the stamp comparisons of part 4 that compare raw bits).

## Solution 15.2 — The cell and the read

[`ValueCell`](../../../crates/fastua/src/value.rs#L19) · [`ValueCell::with_stamp`](../../../crates/fastua/src/value.rs#L258) · [`ValueCell::raw`](../../../crates/fastua/src/value.rs#L410) · [`ValueCell::read`](../../../crates/fastua/src/value.rs#L431)

```rust
#[inline(always)]
pub fn raw(&self) -> Raw {
    loop {
        let s1 = self.seq.load(Ordering::Acquire);
        if s1 & 1 != 0 {
            std::hint::spin_loop();
            continue;
        }
        let bits = self.bits.load(Ordering::Relaxed);
        let status = self.status.load(Ordering::Relaxed);
        let source_ts = self.source_ts.load(Ordering::Relaxed);
        let server_ts = self.server_ts.load(Ordering::Relaxed);
        fence(Ordering::Acquire);
        if self.seq.load(Ordering::Relaxed) == s1 {
            return Raw { seq: s1, bits, status, source_ts, server_ts };
        }
    }
}
```

**How it works:**

- `Acquire` on the first load: the data loads cannot move before it, and they see the data of the write that stored `s1`.
- `fence(Acquire)` after the data loads: the second load of `seq` cannot move before them. If one of them saw data of a newer write, that write's `fence(Release)` pairs with this fence and the second load sees the newer (odd or later) `seq`.
- On x86-64 the whole loop is six `mov`s, a compare and a branch: the fences cost nothing there (they only stop the compiler). On arm64 the first load is an `ldar`, the fence a `dmb ishld`.
- `Raw` carries `seq`: a subscription that sampled version 40 knows, from `raw().seq`, whether this copy is newer.

**Common mistakes:** loading the data with `Acquire` and skipping the fence (correct but slower on arm64: four `ldar`s); retrying without `spin_loop` (a hot spin steals cycles from a hyperthread sibling that may be the writer).

## Solution 15.3 — The write

[`ValueCell::write`](../../../crates/fastua/src/value.rs#L460) · [`ValueCell::publish`](../../../crates/fastua/src/value.rs#L404)

```rust
// Writers serialise on the odd sequence number.
let mut s = self.seq.load(Ordering::Relaxed);
loop {
    if s & 1 == 0 {
        match self.seq.compare_exchange_weak(s, s.wrapping_add(1), Ordering::Acquire, Ordering::Relaxed) {
            Ok(_) => break,
            Err(cur) => s = cur,
        }
    } else {
        std::hint::spin_loop();
        s = self.seq.load(Ordering::Relaxed);
    }
}
fence(Ordering::Release);
let bits = to_bits(value);
self.bits.store(bits, Ordering::Relaxed);
self.status.store(status, Ordering::Relaxed);
self.source_ts.store(source_ts, Ordering::Relaxed);
self.server_ts.store(server_ts, Ordering::Relaxed);
self.seq.store(s.wrapping_add(2), Ordering::Release);
self.publish(s.wrapping_add(2));

#[inline(always)]
fn publish(&self, seq: u32) {
    self.stamp.store((self.lane << 26) | ((seq >> 1) & 0x03FF_FFFF), Ordering::Release);
}
```

**How it works:**

- The compare-exchange is the writers' lock: it only succeeds from an even value, and the winner holds the cell until it stores `s + 2`. `Acquire` on success keeps the writer's later accesses after it.
- `fence(Release)` before the data stores is the half of §2.2 that makes a reader seeing new data also see the odd `seq`.
- The final `Release` store publishes the four fields to any reader that loads `s + 2` with `Acquire`.
- `publish` after it: a sampler loads the stamp with `Acquire`, sees a new value, and then reads the cell's `seq` (`version_relaxed` is enough after that `Acquire`): it finds the new version.
- `(seq >> 1) & 0x03FF_FFFF`: the write count of this cell on 26 bits, the lane on the 6 top bits. Two different writes of the block always store different stamps (until a cell has written 2²⁶ times since the sampler last looked, which at one write per microsecond is a minute: a sampler looks every few milliseconds).

**Common mistakes:** a `Release` store of the odd value instead of the fence (it orders what comes **before** it, not the data stores after it); publishing the stamp before `seq`.

## Solution 15.4 — Variable-length values

The first branch of [`ValueCell::write`](../../../crates/fastua/src/value.rs#L460), and of [`ValueCell::read`](../../../crates/fastua/src/value.rs#L431):

```rust
if !is_inline(self.kind) {
    let mut blob = self.blob.lock().unwrap_or_else(|e| e.into_inner());
    *blob = value.clone();
    self.status.store(status, Ordering::Relaxed);
    self.source_ts.store(source_ts, Ordering::Relaxed);
    self.server_ts.store(server_ts, Ordering::Relaxed);
    // Only a change counter here (readers take the mutex).
    let seq = self.seq.fetch_add(2, Ordering::Release).wrapping_add(2);
    drop(blob);
    self.publish(seq);
    return;
}
```

**How it works:** the mutex gives consistency (readers take it too); `seq` is only a version number here, and `fetch_add(2)` keeps it even. The clone of a `Variant::String` allocates (a write of a string is not on a nanosecond budget); fastua's mutex is held for the clone and four stores, well under a microsecond.

**Common mistakes:** cloning the value before taking the lock and swapping it in (fine, and shorter under the lock, but then remember to drop the old value **after** releasing the lock: freeing a large string under a lock lengthens it).

## Solution 15.5 — Encoding from the cell

[`encode_raw`](../../../crates/fastua/src/value.rs#L162) · [`ValueCell::encode`](../../../crates/fastua/src/value.rs#L365)

```rust
#[inline(always)]
#[allow(clippy::too_many_arguments)]
pub fn encode_raw(
    kind: u8, size: u8, bits: u64, st: u32, src: i64, srv: i64,
    source: bool, server: bool, out: &mut [u8; ENCODED_MAX],
) -> usize {
    let size = size as usize;
    let source = source && src != NO_SOURCE_TS;
    let bad = st != status::GOOD;
    out[0] = 0x01 | (bad as u8) << 1 | (source as u8) << 2 | (server as u8) << 3;
    out[1] = kind;
    // Bits are stored zero-extended little-endian: the first `size` bytes
    // are the encoding of the value.
    out[2..10].copy_from_slice(&bits.to_le_bytes());
    let mut n = 2 + size;
    out[n..n + 4].copy_from_slice(&st.to_le_bytes());
    n += 4 * bad as usize;
    out[n..n + 8].copy_from_slice(&src.to_le_bytes());
    n += 8 * source as usize;
    out[n..n + 8].copy_from_slice(&srv.to_le_bytes());
    n += 8 * server as usize;
    n
}
```

**How it works:**

- Every field is always written, and the position advances by 0 or by its size: no branch depends on the data, so no branch can be mispredicted. Writing a field that the next one then overwrites is cheaper than a mispredicted branch (~15 cycles).
- `out` is a fixed-size array: the compiler knows every index is in bounds once `size <= 8` (the largest `n` is 2 + 8 + 4 + 8 = 22, plus 8 = 30): no bounds checks remain.
- The result is the exact encoding `Writer::data_value` would produce for the same DataValue (the test compares them), with no `Variant` in between.

**Common mistakes:** a 22-byte array (the last write `out[n..n + 8]` then needs 30 bytes when everything is on); leaving out the status of a non-Good value.

## Solution 15.6 — Use it in your server

fastua's address space stores `ValueSource::Cell(Arc<ValueCell>)` in each configured variable ([`ValueSource`](../../../crates/fastua/src/address_space.rs#L37), step 17). Read encodes straight from the cell ([`write_cell`](../../../crates/fastua/src/services/attribute.rs#L64), step 22); Write calls [`ValueCell::write`](../../../crates/fastua/src/value.rs#L460) after its type checks; the subscriptions compare versions and stamps (part 4).

## When you are done: the answer

Yes, in theory: a reader retries while `seq` is odd or has changed, so a writer writing back to back can make it retry indefinitely. In practice the write's critical section is a few nanoseconds and writers of one variable come at most every few microseconds, so a reader retries once at most; a writer cannot write faster than its own compare-exchange allows, and every retry of the reader costs only a few loads. A hard real-time system that must bound the reader would use double buffering (two copies and an index the writer flips: the reader always reads a complete copy, at the price of the writer waiting for readers of the older copy) or a triple buffer (no waiting on either side, one more copy).
