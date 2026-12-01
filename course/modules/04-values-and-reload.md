# Module 4 — Values and hot reload

A variable's value is written by one side (a client Write, or the process feeding the server) and read by many others (Reads, subscription sampling, history, alarms), often on different cores, millions of times per second. And the configuration that defines the variables can change at any moment. This module builds the storage cell that makes reads wait-free, and the reload machinery that swaps a whole address space without ever blocking a request or losing a value.

| | |
|---|---|
| **Specification** | [Part 4](https://reference.opcfoundation.org/Core/Part4/v105/docs/) (DataValue and StatusCode, in the common parameter types of §7), [Part 5 §6.4](https://reference.opcfoundation.org/Core/Part5/v105/docs/6.4) (event types, BaseModelChangeEventType) |
| **Code** | [`value.rs`](../../crates/fastua/src/value.rs), [`reload.rs`](../../crates/fastua/src/reload.rs) |
| **Documentation** | [Architecture](../../docs/architecture.md#value-storage), [Configuration](../../docs/configuration.md#hot-reload) |
| **Exercises** | 4.1 to 4.6 · [solutions](../solutions/04-values-and-reload.md) |
| **Prerequisite** | Modules 1 and 3 |

## Learning goals

- implement a seqlock with the right memory orderings and explain why each is needed;
- explain why a read that writes to shared memory (a lock, a reference count) does not scale across cores;
- encode a DataValue from raw bits without building any intermediate value;
- publish a new immutable snapshot with an atomic pointer swap, and keep per-variable state across it;
- explain how a watcher debounces file system events.

## 1. What the specification says

A variable's Value attribute is read as a **DataValue** (Part 4 §7, common parameter types): the value, a StatusCode, a SourceTimestamp (when the value was produced) and a ServerTimestamp (when the server got it). The three must be consistent: a client must never get the value of one write with the timestamp of another.

Before any write, a server may report its initial value with `UncertainInitialValue` (0x40920000). Every value has a quality given by the top two bits of its StatusCode: Good (00), Uncertain (01) or Bad (10).

When the address space changes, a server should emit a `BaseModelChangeEventType` (or `GeneralModelChangeEventType`) event ([Part 5 §6.4](https://reference.opcfoundation.org/Core/Part5/v105/docs/6.4)) so that clients can browse again.

## 2. How fastua does it

### 2.1 The ValueCell

```rust
pub struct ValueCell {
    kind: u8,              // built-in type
    size: u8,              // encoded size of an inline type, 0 otherwise
    hooks: AtomicU8,       // HOOK_HISTORY | HOOK_ALARM
    seq: AtomicU32,        // seqlock sequence: odd while a write is in progress
    bits: AtomicU64,       // the value, zero-extended little-endian bits
    status: AtomicU32,
    source_ts: AtomicI64,
    server_ts: AtomicI64,
    blob: Mutex<Variant>,  // String, ByteString, Guid
    stamp: &'static AtomicU32, lane: u32,     // change stamp of the block of 64 cells
    extras: AtomicPtr<Extras>,                // history and alarm, allocated on demand
}
```

Every numeric, Boolean or DateTime value fits in 64 bits: `to_bits` stores it zero-extended (a signed Int16 −7 is `0xFFF9`), `from_bits` turns it back into a `Variant`. Because UA Binary is little-endian too, **the first `size` bytes of `bits.to_le_bytes()` are exactly the value's encoding**. That is what lets `encode_raw` produce a whole DataValue with a few fixed-size copies.

### 2.2 The seqlock

A seqlock lets readers read without writing anything to shared memory:

```
writer:  seq: even → odd (CAS) ── store bits, status, timestamps ── seq: odd → even + 2 (Release)
reader:  s1 = seq (Acquire); if odd, retry
         read bits, status, timestamps (Relaxed)
         fence(Acquire); if seq != s1, retry
```

- A **mutex** or an `Arc` clone would make every reader write to the lock's cache line: 100 clients reading the same variable from 16 cores would bounce that line between cores, and the read would cost hundreds of nanoseconds instead of a few.
- With a seqlock, readers only read; the cache line stays shared in every core's cache until the next write.
- Writers serialise among themselves by CAS-ing `seq` from even to odd. The fields are atomics with `Relaxed` ordering, so a torn read is impossible at the language level (no data race, no UB), and the sequence check rejects mixed snapshots.

Variable-length values (String, ByteString, Guid) do not fit in 64 bits: they live in `blob` behind a mutex, and `seq` is only bumped by 2 per write as a change counter.

### 2.3 Change stamps and hooks

Cells are created in blocks of 64 that share a **change stamp** (`&'static AtomicU32`). Every write stores into it `lane << 26 | seq >> 1`, a value unique to (cell, write). A subscription sampling pass (module 9) can therefore skip 64 unchanged cells with one load. The stamp store happens after the cell's own `seq` release, so a reader that sees the stamp sees the value.

`hooks` says whether a write must also feed the history or evaluate an alarm. A variable with neither pays one load and one test; the hook code is `#[cold]` and `#[inline(never)]`, outside the write's hot path. `extras` is a pointer to a lazily allocated `Extras` (history and alarm), which keeps the cell at 88 bytes or less (test `cell_size`).

### 2.4 Snapshots and the Store

[`Store`](../../crates/fastua/src/reload.rs#L21) holds the current `AddressSpace` in an `ArcSwap` (the `arc-swap` crate: an atomic `Arc` pointer):

- `load()` returns the current snapshot (a couple of atomic operations);
- `cached(&mut Option<Arc<AddressSpace>>)` is what connection threads use: each keeps an `Arc` of the snapshot it last used and only reloads it when the store's `generation` counter has changed. In steady state, one atomic load per request;
- `reload()` re-reads the directory, builds a new snapshot **next to** the live one (the builder takes the previous snapshot to reuse its cells), swaps the pointer, then bumps `generation`.

A request in flight keeps the snapshot it loaded until it ends: there is no lock, and no request ever waits for a reload. A variable that keeps its NodeId and type keeps the **same `Arc<ValueCell>`**: its value, history and alarm state survive, and a write that races with the reload lands in the cell both snapshots share.

### 2.5 Watching the directory

`Store::watch` starts the `fastua-reload` thread. On Linux, `Watcher` uses inotify with one watch per directory (re-armed after each change, so new subdirectories are covered); elsewhere it compares `(path, size, mtime)` of every file every 250 ms. In both cases, after the first event it waits for **50 ms of quiet** (`DEBOUNCE`): editors and `cp` write a file in several steps, and reloading after the first one would read half a file. A successful reload emits a `BaseModelChangeEventType` event; a rejected one logs the reason and emits a `SystemEventType` event of severity 700, and the previous snapshot stays live.

## 3. Exercises

### Concepts and exercises

Each concept of this module and the exercises where you write its code.

| Concept | Section | Exercises |
|---|---|---|
| Values as 64 bits, inline sizes | §2.1 | 4.1 |
| A DataValue encoded once | §2.1 | 4.2 |
| The seqlock: reader and writer | §2.2 | 4.3, 4.4 |
| Change stamps and hooks | §2.3 | 4.4, 9.5 |
| Extras allocated once (history, alarms) | §2.1 | 4.5 |
| Snapshots, the Store and the per-connection cache | §2.4 | 4.6 |
| Watching the directory | §2.5 | reading; the watcher calls `Store::reload` (4.6) |

### Exercise 4.1

**Values as 64 bits** · ★☆☆ · `value.rs`

Write `to_bits(v)`, `from_bits(kind, b)` and `inline_size(kind)`.

- `to_bits`: every inline type, zero-extended to 64 bits (go through the unsigned type of the same width for signed integers, `to_bits()` for floats); 0 for any other variant.
- `from_bits`: the inverse, giving a `Variant` of the cell's `kind`; `Variant::Empty` for a non-inline kind.
- `inline_size`: encoded size in bytes (1, 2, 4 or 8), 0 for non-inline kinds.

**Why it matters.** Most variables hold a number or a Boolean. Storing every such value as 64 raw bits lets one `ValueCell` type, with plain atomics, hold any of them without a lock and without an enum tag per write. These three functions are the conversion between the 64 bits and the typed `Variant`.

**Before you start**, read:

- §2.1 (the ValueCell: inline kinds and the rest);
- `f32::to_bits`, `f64::to_bits` and `from_bits` in the standard library, and the `Variant` enum.

**Pitfalls:**

- Sign-extending a negative integer: `-1i8 as u64` gives `0xFFFF…FF`; the statement asks for zero extension, so go through `u8` first (`v as u8 as u64`).
- Forgetting DateTime: it is an inline 64-bit kind too.
- Returning a non-zero size for String or ByteString in `inline_size`.

Validate: `cargo test -p fastua --lib value::tests::encode_matches_generic_encoder` and `value::tests::write_then_read`

### Exercise 4.2

**A DataValue in a few stores** · ★★☆ · `value.rs`

Write `encode_raw(kind, size, bits, st, src, srv, source, server, out) -> usize`, which encodes into the fixed array `out` exactly what `Writer::data_value` would produce for this value (module 1): mask byte (value always present, status when not Good, source timestamp when asked and not `NO_SOURCE_TS`, server timestamp when asked), Variant type byte, `size` value bytes, then the optional fields. Return the length.

Constraint: no branch per optional field. Write each field at the current position unconditionally (the array is large enough) and advance the position by `field_len * (present as usize)`.

**Why it matters.** Reading a variable means encoding a DataValue. Doing it straight from the cell's raw bits into a small fixed array, without building a `Variant` or a `Vec`, is what lets a Read of 1 000 values take microseconds. The "no branch" constraint keeps the code free of unpredictable jumps.

**Before you start**, read:

- §2.1, and the DataValue mask table of module 1 (exercise 1.5), which this must match byte for byte;
- the constant `NO_SOURCE_TS` and the encoders used for comparison in the test `encode_matches_generic_encoder`.

**Pitfalls:**

- Writing the fields in mask-bit order: same trap as 1.5, the order is value, status, source timestamp, server timestamp.
- Writing more than `size` value bytes: copy only the low `size` bytes of `bits`, little-endian.
- Using `if present { write }`: the constraint asks to write always and advance by `len * present as usize`.

Validate: `cargo test -p fastua --lib value::tests::encode_matches_generic_encoder`

### Exercise 4.3

**The seqlock reader** · ★★☆ · `value.rs`

Write `ValueCell::raw()` and `ValueCell::read()`.

- `raw()` (inline kinds only) loops: load `seq` with Acquire; if odd, a write is in progress: `spin_loop()` and retry. Load the four fields with Relaxed, then `fence(Acquire)`, then load `seq` again (Relaxed); if unchanged, return the `Raw`, otherwise retry.
- `read()` does the same and builds a `Sample` with `from_bits`; for a non-inline kind, it locks `blob` (recovering from poisoning with `unwrap_or_else(|e| e.into_inner())`) and clones the value.

**Why it matters.** A value may be written by one thread while thousands of readers read it. A seqlock lets readers proceed without any lock: they read, then check that no write happened meanwhile, and retry if one did. Readers never block writers, and never see half a value.

**Before you start**, read:

- §2.2 (the seqlock), and module 0 §3.3 for atomics and memory orderings;
- the `ValueCell` fields (`seq`, `bits`, `status`, the timestamps, `blob`) and the `Raw` and `Sample` structs.

**Pitfalls:**

- Reading the fields before checking that `seq` is even: you might read during a write and, if `seq` is the same afterwards, accept torn data.
- Omitting the `fence(Acquire)` between the field loads and the second `seq` load: the processor may move the field loads after it.
- Calling `lock().unwrap()` on `blob`: use the poison-tolerant form (R.8).

Validate: `cargo test -p fastua --lib value::tests::write_then_read` and `value::tests::readers_never_see_torn_values`

### Exercise 4.4

**The seqlock writer** · ★★★ · `value.rs`

Write `ValueCell::write(value, status, source_ts, server_ts)`.

- Non-inline kinds: lock `blob`, replace the value, store status and timestamps, add 2 to `seq` (Release), release the lock, `publish` the new sequence, then run the hooks if any (`run_hooks`).
- Inline kinds: acquire the cell by CAS-ing `seq` from an even value `s` to `s + 1` (`compare_exchange_weak`, Acquire on success; spin while it is odd); `fence(Release)`; store the bits, status and timestamps (Relaxed); load the hooks and, if history is on, stage the sample (`stage_history`, while the cell is still held: it makes this writer the only producer of the staging buffer); release with `seq = s + 2` (Release); `publish`; then run `run_inline_hooks` if the staging asked for a flush or an alarm is set.

**Why it matters.** The writer is the other half of the seqlock: it marks the cell busy (odd `seq`), writes, and marks it done (even `seq`). It also feeds history and alarms while it still owns the cell, which is what makes those features consistent with the value readers see.

**Before you start**, read:

- §2.2 and §2.3 (change stamps and hooks);
- your `raw` (4.3), and `publish`, `run_hooks`, `run_inline_hooks`, `stage_history` in `value.rs`.

**Pitfalls:**

- Storing `seq + 1` with a plain `store`: two writers could both do it; acquire with `compare_exchange_weak` from an even value.
- Staging history after releasing the cell: two writers could then stage out of order, and the staging buffer assumes one producer at a time.
- Running hooks while holding the cell: hooks can be slow (alarms emit events) and readers would spin meanwhile.

Validate: `cargo test -p fastua --lib value::tests::readers_never_see_torn_values` and `value::staging_tests::concurrent_history_writes`

### Exercise 4.5

**Extras, allocated once** · ★★☆ · `value.rs`

Write `ValueCell::extras()` and `ValueCell::set_history(capacity)`.

- `extras()` returns the cell's `Extras`, allocating it on first use. Several threads may race: allocate a `Box<Extras>`, try to install it with `compare_exchange(null, new)`; the loser frees its box and uses the winner's. Every `unsafe` block needs a `SAFETY:` comment saying why it is sound.
- `set_history(Some(cap))` creates the history on first use (`OnceLock::get_or_init`), sets its capacity and sets `HOOK_HISTORY`; `set_history(None)` clears the hook but **keeps** the history, so that a reload that switches history back on finds its data.

**Why it matters.** History and alarms are rare: most variables have neither. Keeping them in a separately allocated `Extras`, created on first use, keeps every `ValueCell` small. The allocation must be safe when two threads ask for it at the same moment.

**Before you start**, read:

- §2.1 (extras);
- `AtomicPtr::compare_exchange`, `Box::into_raw`, `Box::from_raw`, and `OnceLock::get_or_init` in the standard library;
- the `SAFETY:` comments elsewhere in `value.rs`, for their style.

**Pitfalls:**

- Leaking the loser's box: if the exchange fails, turn the raw pointer back into a `Box` and drop it.
- Dropping the history when it is switched off: the statement says keep it, so a reload that switches it on again finds the data.

Validate: `cargo test -p fastua --lib value::staging_tests::concurrent_history_writes` and `cargo test -p fastua --test history writes_are_recorded_and_read_back`

### Exercise 4.6

**Reload and the per-connection cache** · ★★☆ · `reload.rs`

Write `Store::reload()` and `Store::cached(cache)`.

- `reload`: load the directory (an error returns at once: the live snapshot is untouched), lock the registry, build the new snapshot from the previous one with the next generation number, store it, and only then publish the generation (Release). Return the new generation.
- `cached`: load the generation (Acquire); if the cached snapshot is missing or has another generation, replace it with `load_full()`; return a reference to it.

Why must the generation be stored after the snapshot, and not before? Answer before you code.

**Why it matters.** Editing a configuration file must change the server's nodes without restarting it and without stopping requests. The Store builds a new snapshot beside the live one and swaps it in; each connection notices the change with one atomic load and refreshes its own cached copy.

**Before you start**, read:

- §2.4 (snapshots and the Store);
- the `Store` fields (the snapshot holder, `generation`, the registry) and `address_space::build`;
- the question at the end of the statement.

**Pitfalls:**

- Publishing the generation before storing the snapshot: a connection could see the new number, load the old snapshot, and cache it under the new number forever.
- Touching the live snapshot when loading fails: return the error first.

Validate: `cargo test -p fastua --lib reload::tests::hot_reload_follows_the_directory` and `cargo test -p fastua --test end_to_end hot_reload_is_visible_to_connected_clients`

## Going further

- The reader's second load of `seq` is Relaxed but preceded by `fence(Acquire)`. Draw the happens-before edges with the writer's `fence(Release)`. What could a reader observe without the fence on a weakly ordered CPU (aarch64)?
- `version_relaxed` exists for the sampling loop. When is a Relaxed load of `seq` enough? (Module 9.)
- The non-Linux `Watcher` polls every 250 ms. What is the worst-case delay between saving a file and the new snapshot being live, on each platform?
