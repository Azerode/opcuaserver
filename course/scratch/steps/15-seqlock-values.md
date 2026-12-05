# Step 15 — Values without locks: seqlock cells

In part 1 every value lived in the address space behind an `RwLock`: a Write took the write lock and every reader waited; a Read took the read lock, which looks free but is not, because taking it writes to the lock's counter, and that cache line then travels between the cores of every reading thread. This step gives each variable its own **cell**: a writer publishes a new value in a few nanoseconds, and readers copy it without writing anything to shared memory, so a hundred sessions reading the same variable do not slow each other down.

| | |
|---|---|
| **Specification** | [Part 4 §7.11](https://reference.opcfoundation.org/Core/Part4/v105/docs/7.11) (DataValue), [Part 4 §5.10.4](https://reference.opcfoundation.org/Core/Part4/v105/docs/5.10.4) (Write), [Part 3 §5.6.2](https://reference.opcfoundation.org/Core/Part3/v105/docs/5.6.2) (the Variable NodeClass and its Value), [Part 4 §7.39](https://reference.opcfoundation.org/Core/Part4/v105/docs/7.39) (StatusCode: Uncertain_InitialValue) |
| **You write** | `src/value.rs` (new); the Read and Write services and the subscriptions use it |
| **Tests** | [`tests/step15.rs`](../tests/step15.rs) · `cargo course scratch check 15` |
| **Benchmark** | [`bench/step15.rs`](../bench/step15.rs) · `cargo course scratch bench 15`; network: `cargo course scratch bench net` |
| **Solution** | [solutions/15-seqlock-values.md](../solutions/15-seqlock-values.md) · reference code: fastua's [`value.rs`](../../../crates/fastua/src/value.rs) |
| **Prerequisite** | step 14 |
| **Main course** | [module 4](../../modules/04-values-and-reload.md), [module R](../../modules/R-rust.md) (R.10, atomics) |

## What you build

`ValueCell`: the current value of one variable, with its status and two timestamps. Numbers, booleans and DateTimes (everything that fits in 64 bits) live in atomics protected by a **sequence lock**; Strings, ByteStrings and GUIDs fall back to a short mutex. A cell encodes itself as a DataValue into a fixed 30-byte array, and it publishes a **change stamp** shared by blocks of 64 cells, which the subscriptions of part 4 use to skip unchanged blocks. History and alarm hooks come with parts 5 (steps 31 and 33): leave them out for now.

## Learning goals

- **OPC UA:** what a value is (value, status, source and server timestamps), that a Write replaces all four together, and that a reader must see them together; Uncertain_InitialValue.
- **Rust:** atomics and memory orderings (`Relaxed`, `Acquire`, `Release`, fences); why the data of a seqlock must be atomics too; `compare_exchange_weak`; `Send` and `Sync`; a `&'static` value made with `Box::leak`; a poisoned `Mutex`.
- **Performance:** cache lines and the coherence protocol; why a read lock does not scale; what an atomic store costs on x86-64 and arm64; encoding without building a `Variant`.

## 1. OPC UA: one value, four fields, read together

A variable's Value attribute is read as a **DataValue** ([Part 4 §7.11](https://reference.opcfoundation.org/Core/Part4/v105/docs/7.11)): the value, a StatusCode (Good, Uncertain or Bad: is the value usable?), a SourceTimestamp (when the value was produced) and a ServerTimestamp (when the server got it). A Write ([§5.10.4](https://reference.opcfoundation.org/Core/Part4/v105/docs/5.10.4)) may set all four. They belong together: a client that reads 21.5 with the timestamp of the previous value 20.0 draws a wrong curve, and one that reads Good with a value written as Bad acts on a value it should have ignored. So the server owes every reader a **consistent** copy: the four fields of one single write.

Before anything is written, a variable has a value (the type's zero) whose status says it means nothing yet: **Uncertain_InitialValue** (`0x40920000`).

Who reads and who writes? In a typical plant server, many sessions read and subscribe, and few writers (a driver, an operator) write, each variable at most a few hundred times a second. The cell is built for that: reads are the fast path, writes are allowed to cost a little more, and writers of the same variable are rare enough to simply take turns.

## 2. The Rust you need

### 2.1 Atomics and orderings

`AtomicU64`, `AtomicU32`, `AtomicI64` are integers that several threads may access at once. Every operation takes an `Ordering`:

- `Relaxed`: the operation itself is atomic (no torn value), with no promise about the order other memory operations are seen in.
- `Release` (on a store): every memory write before it in this thread is visible to a thread that reads this store with `Acquire`.
- `Acquire` (on a load): every memory operation after it stays after it, and it "receives" what a `Release` store published.
- `fence(Release)` / `fence(Acquire)`: the same promises, not attached to one variable: they order all the loads or stores around them.

On x86-64, `Relaxed`, `Acquire` loads and `Release` stores all compile to plain `mov` instructions (the hardware already keeps that order); only read-modify-write operations (`compare_exchange`, `fetch_add`) cost a locked instruction. On arm64, `Acquire` and `Release` become `ldar` / `stlr`, slightly more expensive than plain loads and stores. Orderings are also instructions to the compiler, which may otherwise reorder memory accesses.

### 2.2 The sequence lock

A counter `seq`, even when the cell is at rest, odd while a writer is in the middle of a write.

```
writer:                                  reader:
  seq: s -> s+1 (odd)  (compare_exchange)  s1 = seq.load(Acquire); if odd, retry
  fence(Release)                           bits, status, timestamps: load(Relaxed)
  bits, status, timestamps: store(Relaxed) fence(Acquire)
  seq.store(s+2, Release)                  if seq.load(Relaxed) != s1, retry
```

Why it works:

- A reader that sees `s1` even with `Acquire` sees everything the write that stored `s1` wrote before its `Release`: the data of the last complete write.
- If any data load sees a value of a write in progress, the fences pair up (the writer's `fence(Release)` before its data stores, the reader's `fence(Acquire)` after its data loads), so the reader's second load of `seq` sees at least that writer's odd value: `s1` no longer matches, the reader retries.
- Writers take turns: `compare_exchange_weak(s, s + 1)` only succeeds from an even `s`, so a second writer spins until the first stores `s + 2`.

The reader never writes to shared memory. Its cache line stays in the **shared** state in every core that reads it.

### 2.3 Why the data must be atomics too

Reading a plain `u64` while another thread writes it is a **data race**: undefined behaviour in Rust's memory model, even if you throw the value away when `seq` changed. The compiler may assume no race and, for example, read the field twice and get two different values. Declaring the fields `AtomicU64` and using `Relaxed` costs nothing on the machine (an aligned 64-bit `mov`) and makes the program defined.

### 2.4 `compare_exchange_weak`

`compare_exchange_weak(current, new, success, failure)` writes `new` only if the value is still `current`, and returns `Ok(previous)` or `Err(actual)`. `weak` may fail spuriously (on arm64 it maps to a load-linked / store-conditional pair that can fail): use it in a loop, where you retry anyway. `std::hint::spin_loop()` in a spin loop tells the CPU you are waiting (`pause` on x86, `yield` on arm), which saves power and frees the core's resources for a hyperthread sibling.

### 2.5 `Send`, `Sync`, `Arc` and `&'static`

A type whose fields are all `Sync` is `Sync` automatically: atomics and `Mutex<T>` are, so `ValueCell` can be shared through `Arc<ValueCell>` between the connection threads. The change stamp is shared by 64 cells and lives as long as the process: `Box::leak(Box::new(AtomicU32::new(0)))` turns a box into a `&'static AtomicU32` that never gets freed (a few bytes per 64 variables, kept across reloads on purpose).

### 2.6 A poisoned mutex

If a thread panics while holding a `Mutex`, the mutex is marked **poisoned** and `lock()` returns `Err`. For a cell holding a `Variant`, nothing can be half-written by a panic (the assignment replaces the whole value), so fastua takes the guard anyway: `self.blob.lock().unwrap_or_else(|e| e.into_inner())`. One panicking connection must not make a variable unreadable for everyone else.

## 3. Performance: what costs here

`bench/step15.rs` on a 4-core x86-64 VM:

| | `RwLock<DataValue>` + clone (part 1) | `ValueCell` |
|---|---|---|
| read, one thread | 26 ns | 2.4 ns |
| read, 3 threads on the same variable | 400-460 ns | ~7 ns |
| read, 2 threads while a third writes a million times a second | 170-300 ns | 6-15 ns |
| write, one thread | | 8 ns |
| encode the value as a DataValue | | 1.5 ns |

**The cache line.** Memory moves between cores in 64-byte lines. A line can be shared by many cores while nobody writes it; a write needs the line in **exclusive** state, which invalidates every other copy. An `RwLock`'s `read()` increments a reader counter, `drop` decrements it: two atomic writes per read, so with three readers the lock's line ping-pongs between three cores, 50-100 ns per transfer. The seqlock reader only loads: the line stays shared, each core reads its own copy, readers do not slow each other down.

**The write.** One locked compare-exchange (~5-20 ns on x86-64 depending on contention), four plain stores, one release store. 8 ns, and no reader is ever blocked: a reader that races a write retries once, a few nanoseconds.

**No `Variant` on the read path.** `encode` turns the raw bits into the bytes of a DataValue with arithmetic (§5, task 15.5): the mask from three booleans, the value's bytes from `bits.to_le_bytes()`, the lengths added without branches. That is the 1.5 ns: cheaper than building a `Variant` and encoding it (step 14 measured ~8 ns for `Writer::data_value`).

**Size.** fastua's cell is 88 bytes (96 on macOS, whose `Mutex` is larger): it fits in two cache lines, the hot fields (`kind`, `seq`, `bits`, `status`, the timestamps) in the first 40 bytes. Fields ordered by size avoid padding; `size_of::<ValueCell>()` tells you.

## 4. The public items

```rust
pub struct ValueCell { .. }                         // Send + Sync
pub struct Raw { pub seq: u32, pub bits: u64, pub status: u32, pub source_ts: i64, pub server_ts: i64 }
pub struct Sample { pub value: Variant, pub status: u32, pub source_ts: i64, pub server_ts: i64 }  // Clone, Debug, PartialEq

pub const BLOCK: usize = 64;                        // cells per change stamp
pub const ENCODED_MAX: usize = 30;                  // 1 + 1 + 8 + 4 + 8 + 8
pub const NO_SOURCE_TS: i64 = i64::MIN;
pub fn new_stamp() -> &'static AtomicU32;

impl ValueCell {
    pub fn new(kind: u8, created: i64) -> Self;     // a stamp of its own
    pub fn with_stamp(kind: u8, created: i64, stamp: &'static AtomicU32, lane: u32) -> Self;
    pub fn kind(&self) -> u8;
    pub fn inline_size(&self) -> u8;                // encoded size of the value, 0 for String / ByteString / Guid
    pub fn version(&self) -> u32;                   // seq, Acquire
    pub fn version_relaxed(&self) -> u32;
    pub fn stamp(&self) -> &'static AtomicU32;
    pub fn raw(&self) -> Raw;                       // inline kinds only
    pub fn read(&self) -> Sample;
    pub fn write(&self, value: &Variant, status: u32, source_ts: i64, server_ts: i64);
    pub fn encode(&self, source: bool, server: bool, out: &mut [u8; ENCODED_MAX]) -> Option<usize>;
    pub fn to_data_value(&self) -> DataValue;
}
pub fn encode_raw(kind: u8, size: u8, bits: u64, st: u32, src: i64, srv: i64,
                  source: bool, server: bool, out: &mut [u8; ENCODED_MAX]) -> usize;
pub fn default_value(kind: u8) -> Variant;
pub fn bits_as_f64(kind: u8, b: u64) -> Option<f64>;
pub fn variant_as_f64(v: &Variant) -> Option<f64>;
pub fn variant_from_f64(kind: u8, f: f64) -> Option<Variant>;   // integers rounded and saturated
```

## 5. Tasks

### Task 15.1 — Values as 64 bits ★☆☆

**How to proceed:** private `is_inline(kind)` (Boolean to Double, and DateTime), `to_bits(&Variant) -> u64` and `from_bits(kind, u64) -> Variant`, `inline_size(kind)` (1, 2, 4 or 8, 0 for the rest). Then the public conversions of §4: `default_value` (the zero of the type; an empty String and ByteString, not null), `bits_as_f64`, `variant_as_f64`, `variant_from_f64` (`f.round()`, then `as`, which saturates in Rust).

**Pitfalls:** sign-extension. `Int16(-2)` must become `0xFFFE` in the low 16 bits and zeros above (`x as u16 as u64`), not `0xFFFF_FFFF_FFFF_FFFE` (`x as u64`): task 15.5 copies the low bytes of `bits` onto the wire, and the high bytes must not matter, but `from_bits` must also give back `-2`: `b as u16 as i16`.

### Task 15.2 — The cell and the read ★★★

**Why it matters:** the read is the operation every Read, every sampling pass and every Publish performs.

**Before you start:** draw the protocol of §2.2 and convince yourself of each ordering.

**How to proceed:**

1. The fields: `kind: u8`, `size: u8`, `seq: AtomicU32`, `bits: AtomicU64`, `status: AtomicU32`, `source_ts` and `server_ts: AtomicI64`, `blob: Mutex<Variant>` (task 15.4), `stamp: &'static AtomicU32`, `lane: u32`.
2. `with_stamp`: `seq` 0, `bits` 0, status Uncertain_InitialValue, both timestamps `created`, `blob` the default value. `new` = `with_stamp(kind, created, new_stamp(), 0)`.
3. `raw()`: the reader of §2.2, in a `loop`, returning a `Raw`. `read()`: for an inline kind the same loop, with `from_bits`; otherwise lock the blob (task 15.4).
4. `version()` loads `seq` with `Acquire`, `version_relaxed()` with `Relaxed`.

**Pitfalls:**

- the second load of `seq` must come **after** `fence(Acquire)`: a `Relaxed` load before the fence could be satisfied before the data loads;
- spin with `std::hint::spin_loop()` while `seq` is odd, do not return the odd state;
- `#[inline(always)]` on `raw`, `version` and `kind`: they are called from other modules in loops.

### Task 15.3 — The write ★★★

**How to proceed:**

1. Inline kinds: loop on `compare_exchange_weak(s, s + 1, Acquire, Relaxed)` from an even `s` (spin while odd); `fence(Release)`; store `bits`, `status`, `source_ts`, `server_ts` with `Relaxed`; `seq.store(s + 2, Release)`.
2. Then publish the change stamp: `stamp.store((lane << 26) | ((seq >> 1) & 0x03FF_FFFF), Release)`. The top 6 bits say which of the 64 cells wrote last, the low 26 bits are its write count: a value unique to (cell, write), so a reader of the stamp sees a change even if two cells of the block wrote.
3. Use `wrapping_add` for `seq`: after 2³¹ writes it wraps, and wrapping keeps it even.

**Pitfalls:** storing the stamp before `seq` (a sampler that sees the new stamp must find the new value); writing `seq` with `fetch_add(1)` twice instead of a compare-exchange (two writers then interleave and the counter ends odd forever).

### Task 15.4 — Strings and other variable-length values ★★☆

**How to proceed:** under the `blob` mutex: replace the `Variant`, store status and timestamps (`Relaxed`, the mutex orders them), then `seq.fetch_add(2, Release)` (the version must change for the subscriptions, and stay even), drop the guard, publish the stamp. `read()` locks, clones, and reads status and timestamps while it holds the guard.

**Pitfalls:** reading the timestamps after dropping the guard (a writer can slip in between: torn again); `lock().unwrap()` (a poisoned mutex, §2.6).

### Task 15.5 — Encoding from the cell ★★☆

**Why it matters:** the Read of step 22 copies these bytes into the response, with no `Variant` and no `DataValue` in between.

**How to proceed:** `encode_raw` writes into `out: &mut [u8; 30]`:

1. `out[0]` = the mask: `0x01 | bad << 1 | source << 2 | server << 3`, where `bad = status != GOOD` and `source` is false when the timestamp is `NO_SOURCE_TS`.
2. `out[1]` = the type id; `out[2..10]` = `bits.to_le_bytes()` (all 8 bytes: only the first `size` will count).
3. Then compute positions without branches: `n = 2 + size`; write the status at `n`, `n += 4 * bad as usize`; the source timestamp at `n`, `n += 8 * source as usize`; the server timestamp, `n += 8 * server as usize`. Return `n`.

`ValueCell::encode` returns `None` when `size == 0`, else `raw()` then `encode_raw`.

**Pitfalls:** the array is 30 bytes so that each `out[n..n + 8]` write stays in bounds for every combination: check the worst case (`2 + 8 + 4 + 8 + 8`). The bytes after `n` are garbage: the caller copies only `n` (step 14's `raw_prefix`).

### Task 15.6 — Use it in your server ★★☆

Give every variable of your address space an `Arc<ValueCell>` instead of a stored `DataValue`. Write: check the type (as in part 1), then `cell.write(value, status, source_ts, now_ticks())`, without the address space's write lock. Read: `cell.encode(...)` into the response for numbers, `cell.read()` for the rest. Subscriptions: compare `cell.version()` with the version last sampled instead of comparing values. The `RwLock` around the address space now only protects its structure (nodes, references), which does not change at run time any more.

### Validate

```sh
cargo course scratch check 15
```

The concurrency tests run writers and readers for a few hundred milliseconds and fail on the first torn read. A seqlock with a wrong ordering often passes on x86-64 (which orders more than Rust promises) and fails on arm64: the CI of the course runs both.

### Measure

`cargo course scratch bench 15`, then `cargo course scratch bench net`. Through the network, Write x1 and Read x1 should not move much on one client (the lock was not contended); run two `bench net` at once, or watch the 64-in-flight rate: with the `RwLock` gone, concurrent sessions stop serialising on the address space.

### When you are done

The reader spins while `seq` is odd. Can a reader starve if a writer writes in a tight loop? What bounds it in practice, and what would a real-time system do instead? (Answer in the solution.)

## 6. Next

[Step 16](16-namespace-zero.md) loads the whole of namespace 0, the 5 000 standard nodes of the specification, from a compiled NodeSet embedded in the binary.
