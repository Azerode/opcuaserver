# Solutions — Module 4, values and hot reload

[Statements](../modules/04-values-and-reload.md) · `cargo course solution <id>` prints the reference code.

## Solution 4.1

**Values as 64 bits** · [`to_bits`](../../crates/fastua/src/value.rs#L103), [`from_bits`](../../crates/fastua/src/value.rs#L122), [`inline_size`](../../crates/fastua/src/value.rs#L142)

**Approach, step by step:**

1. `to_bits`: one arm per inline variant, converting through the unsigned type of the same width; floats with `to_bits()`; Boolean as 0 or 1; `_ => 0`.
2. `from_bits`: `match kind` on the type id and truncate back (`b as u8 as i8` for SByte, `f32::from_bits(b as u32)`).
3. `inline_size`: the byte width per kind, 0 otherwise.

```rust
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

How it works:

- `x as u16 as u64` for an `i16`: the first cast reinterprets the bits, the second zero-extends. A direct `x as u64` would **sign**-extend −7 to `0xFFFF_FFFF_FFFF_FFF9`, and the first two bytes would still be right, but the stored bits would differ for equal values written through different paths, and the change stamp logic compares bits.
- Floats are stored as their IEEE bit pattern (`to_bits`), so NaN payloads and −0.0 survive a round trip.
- `from_bits` is the mirror (`b as u16 as i16` for Int16, `f32::from_bits(b as u32)` for Float). `inline_size` is the table 1, 2, 4, 8 bytes.
- `encode_matches_generic_encoder` writes every inline type through a cell and compares the result with the generic encoder of module 1: a wrong extension or size shows up as a byte mismatch.

**Common mistakes:**

- `from_bits` for Boolean returning `b == 1`: any non-zero should not appear, but `b != 0` is the safe reading.

## Solution 4.2

**A DataValue in a few stores** · [`encode_raw`](../../crates/fastua/src/value.rs#L162)

**Approach, step by step:**

1. Compute the three presence flags (status not Good, source asked and not `NO_SOURCE_TS`, server asked).
2. Build the mask with shifts of those flags; write it, the type byte and the value bytes.
3. Write status at the position, advance by `4 * has_status`; the same for each timestamp with 8.
4. Return the final position.

```rust
let size = size as usize;
let source = source && src != NO_SOURCE_TS;
let bad = st != status::GOOD;
out[0] = 0x01 | (bad as u8) << 1 | (source as u8) << 2 | (server as u8) << 3;
out[1] = kind;
out[2..10].copy_from_slice(&bits.to_le_bytes());
let mut n = 2 + size;
out[n..n + 4].copy_from_slice(&st.to_le_bytes());
n += 4 * bad as usize;
out[n..n + 8].copy_from_slice(&src.to_le_bytes());
n += 8 * source as usize;
out[n..n + 8].copy_from_slice(&srv.to_le_bytes());
n += 8 * server as usize;
n
```

How it works:

- All 8 bytes of `bits` are copied, then the position advances by `size` only: the extra bytes are overwritten by the next field or ignored. A copy of exactly `size` bytes would need a variable-length `memcpy`; a fixed 8-byte copy is one store.
- Same trick for each optional field: it is always written, and `n` moves only if it is present. The compiler turns `4 * bad as usize` into a shift or a conditional move; there is no branch to mispredict.
- `ENCODED_MAX = 30` is the worst case (1 + 1 + 8 + 4 + 8 + 8), and the copies at `n` never go past it because each one starts at most at the end of the previous present field.
- The Variant is written as a type byte followed by the value, with no array flag: an inline value is always a scalar.
- The Read handler calls this (through `ValueCell::encode`) and copies the result into the response: a Read of a Double costs one seqlock read and a 30-byte copy.

**Common mistakes:**

- Forgetting the Variant type byte between the mask and the value.

## Solution 4.3

**The seqlock reader** · [`ValueCell::raw`](../../crates/fastua/src/value.rs#L410), [`ValueCell::read`](../../crates/fastua/src/value.rs#L431)

**Approach, step by step:**

1. Loop: load `seq` (Acquire); if odd, `spin_loop()` and continue.
2. Load the four fields (Relaxed), `fence(Acquire)`, load `seq` again; if equal to the first value, return; otherwise continue.
3. `read`: for an inline kind, use the same loop and convert with `from_bits`; otherwise lock `blob` and clone.

```rust
pub fn raw(&self) -> Raw {
    loop {
        let s1 = self.seq.load(Ordering::Acquire);
        if s1 & 1 != 0 { std::hint::spin_loop(); continue; }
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

How it works:

- **Acquire on the first load** of `seq` pairs with the writer's final Release store of `s + 2`: if the reader sees an even `s1` written by a writer, it sees all of that writer's field stores.
- **`fence(Acquire)` before the second load**: it orders the four field loads before the re-check. Without it, on aarch64 the CPU could perform the second `seq` load before the field loads, see an unchanged `seq`, and then read fields of a later write: a torn sample that passes the check. The writer's `fence(Release)` right after taking the cell pairs with this fence.
- An odd `s1` means a writer holds the cell: the reader spins (`spin_loop` is a `pause`/`yield` hint) for the few nanoseconds the write takes.
- `readers_never_see_torn_values` runs two writers and a reader for 200 000 iterations each and checks that the value and both timestamps always come from the same write (they are equal by construction).
- The `blob` path for strings locks a mutex: reading a string allocates anyway (the clone), so the lock is not the dominant cost.

**Common mistakes:**

- Using `SeqCst` everywhere: correct but slower; the exercise is about the minimal orderings that are still correct.

## Solution 4.4

**The seqlock writer** · [`ValueCell::write`](../../crates/fastua/src/value.rs#L460)

The inline path:

**Approach, step by step:**

1. Non-inline: lock `blob`, store, `seq += 2` (Release), unlock, `publish`, hooks.
2. Inline: loop until `compare_exchange_weak(s, s + 1)` succeeds with `s` even.
3. `fence(Release)`, store the fields (Relaxed), stage history if enabled.
4. Store `s + 2` (Release), `publish`, then run the inline hooks if needed.

```rust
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
let hooks = self.hooks.load(Ordering::Relaxed);
let flush = hooks & HOOK_HISTORY != 0 && self.stage_history(bits, status, source_ts, server_ts);
self.seq.store(s.wrapping_add(2), Ordering::Release);
self.publish(s.wrapping_add(2));
if flush || hooks & HOOK_ALARM != 0 {
    self.run_inline_hooks(hooks, flush, value, status, source_ts);
}
```

How it works:

- The CAS makes writers mutually exclusive: two writers cannot both move `seq` from the same even value to odd. `compare_exchange_weak` may fail spuriously; the loop retries with the current value.
- `fence(Release)` after taking the cell: it orders the odd `seq` store before the field stores, so a reader that sees a new field value also sees an odd (or newer) `seq` on its re-check.
- `wrapping_add`: after 2³¹ writes the counter wraps; parity is all that matters.
- `stage_history` runs **while the writer holds the cell**. The history staging buffer is single-producer: only the current holder of the cell writes into it, which makes it lock-free without a multi-producer queue. Every 32 samples it returns `true` and the flush (which takes the history mutex) happens **after** the release, so readers are not held up by it. This optimisation took a historized write from 36 to 18 ns ([Performance](../../docs/performance.md)).
- The alarm is evaluated after the release too: `Condition::evaluate` takes a mutex and may emit an event; doing it inside the seqlock would stall every reader.
- `concurrent_history_writes` runs 4 writers on a historized cell and checks that all 80 000 writes are recorded once, in timestamp order.

**Common mistakes:**

- Forgetting `fence(Release)` after acquiring: field stores may then become visible before `seq` turns odd.

## Solution 4.5

**Extras, allocated once** · [`ValueCell::extras`](../../crates/fastua/src/value.rs#L312), [`ValueCell::set_history`](../../crates/fastua/src/value.rs#L278)

**Approach, step by step:**

1. `extras`: load the pointer (Acquire); if not null, return a reference.
2. Otherwise allocate, `compare_exchange(null, new)` (AcqRel on success, Acquire on failure); on failure free your box and use the pointer returned; on success use yours.
3. `set_history(Some(cap))`: `get_or_init` the history in the extras, set the capacity, set the hook bit; `set_history(None)`: clear the hook bit only.

```rust
fn extras(&self) -> &Extras {
    if let Some(x) = self.extras_get() { return x; }
    let new = Box::into_raw(Box::<Extras>::default());
    match self.extras.compare_exchange(std::ptr::null_mut(), new, Ordering::AcqRel, Ordering::Acquire) {
        // SAFETY: just published, owned by the cell.
        Ok(_) => unsafe { &*new },
        Err(cur) => {
            // SAFETY: `new` was never shared; `cur` is owned by the cell.
            drop(unsafe { Box::from_raw(new) });
            unsafe { &*cur }
        }
    }
}

pub fn set_history(&self, capacity: Option<usize>) {
    match capacity {
        Some(cap) => {
            self.extras().history.get_or_init(|| History::new(self.kind, cap)).set_capacity(cap);
            self.hooks.fetch_or(HOOK_HISTORY, Ordering::Release);
        }
        None => { self.hooks.fetch_and(!HOOK_HISTORY, Ordering::Release); }
    }
}
```

How it works:

- The pointer goes from null to a box exactly once and is never replaced: the returned reference lives as long as the cell, and `Drop for ValueCell` frees the box. That is why a plain `&Extras` can be handed out without reference counting.
- `AcqRel` on success: Release publishes the initialised `Extras` to other threads, Acquire is not needed for our own box but is harmless. On failure, Acquire makes the winner's initialisation visible before we use `cur`.
- Why not `OnceLock<Box<Extras>>` in the cell? A `OnceLock` is bigger than a pointer and the cell must stay small (≤ 88 bytes, test `cell_size`): it is touched by every write.
- `set_history` is `#[cold]`: it runs at build time only. `fetch_or` with Release publishes the history before the hook bit: a writer that sees the bit finds the history.
- Turning history off keeps the data: `hooks` loses the bit, the `OnceLock` keeps the `History`, and turning it back on finds it (`get_or_init` does nothing the second time).

**Common mistakes:**

- `unsafe` blocks without a `SAFETY:` comment: the statement requires one; say why the pointer is valid for the lifetime returned.

## Solution 4.6

**Reload and the per-connection cache** · [`Store::reload`](../../crates/fastua/src/reload.rs#L77), [`Store::cached`](../../crates/fastua/src/reload.rs#L57)

**Approach, step by step:**

1. `reload`: `load_dir`; on error return it. Lock the registry, build from the previous snapshot with generation + 1, store the snapshot, then store the generation (Release). Return it.
2. `cached`: load the generation (Acquire); if the cache is empty or older, replace it with `load_full()`; return it.

```rust
pub fn reload(&self) -> Result<u64, String> {
    let configs = config::load_dir(&self.dir)?;
    let mut registry = self.registry.lock().unwrap_or_else(|e| e.into_inner());
    let previous = self.space.load_full();
    let generation = self.generation.load(Ordering::Relaxed) + 1;
    let space = address_space::build(&configs, &mut registry, Some(&previous), self.info.clone(), generation)?;
    self.space.store(Arc::new(space));
    self.generation.store(generation, Ordering::Release);
    Ok(generation)
}

pub fn cached<'c>(&self, cache: &'c mut Option<Arc<AddressSpace>>) -> &'c AddressSpace {
    let generation = self.generation.load(Ordering::Acquire);
    if !cache.as_ref().is_some_and(|s| s.generation == generation) {
        *cache = Some(self.space.load_full());
    }
    cache.as_ref().unwrap()
}
```

How it works:

- **Order of the two stores**: if the generation were published first, a connection could see the new number, load the **old** snapshot (not yet swapped), cache it under the new number and keep using it until the next reload. Storing the snapshot first, then the generation with Release, means that any thread that sees the new number (Acquire) also sees the new pointer.
- The cache compares the snapshot's own `generation` field with the store's counter, so there is no separate "cached generation" to keep in sync.
- Why bother: `ArcSwap::load` is cheap but runs a small "debt" protocol on every call (about 4× the work of one atomic load). A connection serves millions of requests between two reloads; one Acquire load per request is the minimum.
- `build` fails before anything is stored: a reload error leaves the live snapshot and the registry's assignments for existing URIs unchanged. A new URI may have been registered by the failed build; that is harmless (it keeps its index for a later successful load).
- The registry mutex serialises reloads; only the reload thread takes it, so it never blocks a request.
- `hot_reload_is_visible_to_connected_clients` writes a value, changes the file, and checks over the same connection that the new node appears, the removed one is gone (`BadNodeIdUnknown`), and the written value survived.

**Common mistakes:**

- Holding the registry lock while connections read: they never take it, so this is fine; the lock only serialises two reloads.
