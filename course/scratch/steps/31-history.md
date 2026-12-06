# Step 31 — History and persistence

A value of OPC UA is the value **now**. Plant engineers also want yesterday's: the temperature curve of a batch, what a setpoint was before someone changed it, which events happened during the night. OPC UA Part 11 gives them **historical access**: a variable that is *Historizing* keeps its past values, HistoryRead reads them back (raw, as they were recorded; modified, as HistoryUpdate changed them; at given times, interpolated), and HistoryUpdate inserts, replaces and deletes them. Objects can keep the history of their events too. This step builds the history of fastua: in memory, with almost no cost on the write path, and on disk, so that it survives a restart.

| | |
|---|---|
| **Specification** | [Part 11 §5](https://reference.opcfoundation.org/Core/Part11/v105/docs/5) (history model, HistoryServerCapabilities), [§6.4](https://reference.opcfoundation.org/Core/Part11/v105/docs/6.4) (ReadRawModifiedDetails, ReadAtTimeDetails, ReadEventDetails), [§6.5](https://reference.opcfoundation.org/Core/Part11/v105/docs/6.5) (HistoryData, HistoryModifiedData, HistoryEvent), [§6.8](https://reference.opcfoundation.org/Core/Part11/v105/docs/6.8) (HistoryUpdate details), [Part 4 §5.10.3](https://reference.opcfoundation.org/Core/Part4/v105/docs/5.10.3) (HistoryRead), [§5.10.5](https://reference.opcfoundation.org/Core/Part4/v105/docs/5.10.5) (HistoryUpdate), [Part 5 §6.4.27](https://reference.opcfoundation.org/Core/Part5/v105/docs/6.4.27) (AuditHistoryUpdateEventType and subtypes) |
| **You write** | `src/history.rs` but the processed reads of step 32 (`Details::Processed`, `read_processed`); `src/persist.rs`; in `src/value.rs`, the history hook of a cell (`set_history`, `history`, `stage_history`); in `src/config.rs`, `Historizing` and `HistoryCapacity`; in `src/address_space.rs`, the history access bits, the Historizing attribute, `history_capabilities`, and the HistoryRead bit of the Server's EventNotifier; the event history of `EventBus` (`set_history_capacity`, `history_with`, `EventHistory`); HistoryRead and HistoryUpdate in the dispatch |
| **Tests** | [`tests/step31.rs`](../tests/step31.rs) · `cargo course scratch check 31` |
| **Benchmark** | [`bench/step31.rs`](../bench/step31.rs) · `cargo course scratch bench 31` |
| **Solution** | [solutions/31-history.md](../solutions/31-history.md) · reference code: fastua's [`history.rs`](../../../crates/fastua/src/history.rs), [`persist.rs`](../../../crates/fastua/src/persist.rs) |
| **Prerequisite** | step 30 |
| **Main course** | [module 11](../../modules/11-history.md) |

## What you build

Variables marked `"Historizing": true` in the configuration keep their last `HistoryCapacity` values (default 10 000) in a ring sorted by source timestamp. A write of a number, a Boolean or a DateTime goes into a small lock-free staging buffer of the cell; the store's mutex is taken once per 32 writes. HistoryRead returns raw or modified values with bounds and continuation points, values at given times (interpolated), and the events the bus recorded for the Server object. HistoryUpdate inserts, replaces, updates and deletes, logs what it changed for modified reads, and raises audit events. A `Persistence` pass appends what was recorded to one file per variable and reads it back at start-up.

## Learning goals

- **OPC UA:** the history model (Historizing, AccessLevel HistoryRead / HistoryWrite, EventNotifier HistoryRead); the four kinds of read and their results; start / end / numValuesPerNode and the direction of a read; bounding values; continuation points; interpolation and its status bits (Interpolated, UncertainDataSubNormal); the HistoryUpdate types and their per-value results; ModificationInfo; the audit events of HistoryUpdate; HistoryServerCapabilities.
- **Rust:** a single-producer single-consumer ring with `UnsafeCell` and two atomics, and the `unsafe impl Sync` that states why it is sound; `OnceLock` for data allocated on first use; `VecDeque::partition_point` and `as_slices` for binary searches and zero-copy windows over a ring; a closure called under a lock (`read_raw_with(.., |sample, modification| ..)`) to encode without copying; append-only files with `sync_data`, an atomic rewrite with `rename`; a stable hash (FNV-1a) for file names because `DefaultHasher` may change between builds.
- **Performance:** what a mutex costs uncontended (~16 ns on the dev VM) and how to pay it once per 32 writes; a write path that tests one flag for variables without history; reads that encode straight from the ring; continuation points that hold no server state; a disk thread that never blocks writers.

## Before you start

`cargo course scratch check 30` passes. Read Part 11 §6.4.3 (ReadRawModifiedDetails: the table of start / end / numValuesPerNode combinations and what they return) and §6.8.2 (UpdateDataDetails: insert, replace, update and their result codes).

## 1. OPC UA: the rules

### 1.1 What is historized

A variable that keeps history has **Historizing** (attribute 18) true and the **HistoryRead** bit (0x04) in its AccessLevel; it has **HistoryWrite** (0x08) when HistoryUpdate may change it (fastua: when the variable is writable). A history keeps `Sample`s: value, status, source timestamp, server timestamp. The Server object has the HistoryRead bit (4) of its **EventNotifier** when events are recorded (`Limits::event_history > 0`). `HistoryServerCapabilities` (`i=11192`) tells clients what is supported: AccessHistoryDataCapability, AccessHistoryEventsCapability, MaxReturnDataValues, MaxReturnEventValues, Insert/Replace/Update/Delete capabilities...

### 1.2 HistoryRead

The request has a **details** ExtensionObject (what to read), TimestampsToReturn (0 Source, 1 Server, 2 Both; anything else is a fault Bad_TimestampsToReturnInvalid), `releaseContinuationPoints`, and a list of HistoryReadValueIds (node, index range, data encoding, continuation point). The result per node: a status, a continuation point, and the history data as an ExtensionObject.

**ReadRawModifiedDetails** (`isReadModified`, start, end, numValuesPerNode, returnBounds). DateTime 0 means unspecified:

| Given | Values | Order |
|---|---|---|
| start and end, start ≤ end | `[start, end)`; `[start]` when equal | oldest first |
| start and end, start > end | `(end, start]` | newest first |
| start only (needs a maximum) | from start | oldest first |
| end only (needs a maximum) | up to end | newest first |
| neither, or one of them without a maximum | Bad_InvalidTimestampArgument | |

With **returnBounds**, the value just before the range and the value just after are added (the "bounding values"); a missing one is a placeholder at the bound's time with Bad_BoundNotFound. Raw values come as a **HistoryData** (`i=658`): an array of DataValues. Modified values (`isReadModified`) are the values HistoryUpdate changed: what was inserted, the old value of what was replaced or deleted, each with a **ModificationInfo** (time, update type, user name), as a **HistoryModifiedData** (`i=11227`). No value in the range is Good_NoData.

**Continuation points.** When numValuesPerNode cuts a read short, the result carries a continuation point; the client sends it back with the same details to get the next page, or with `releaseContinuationPoints` to drop it. fastua's continuation points hold no server state: they encode where to resume (a timestamp and how many values with that timestamp were already returned) and are bound to the node and the kind of read. There is nothing to free, nothing to run out of; one presented for another node is Bad_ContinuationPointInvalid.

**ReadAtTimeDetails** (reqTimes, useSimpleBounds): one value per requested time. The value at that exact time if there is one; else interpolated between its neighbours (linear for numbers, stepped otherwise) with the **Interpolated** bit (`0x0400 | 0x02` in the status's info bits) and Good, or UncertainDataSubNormal when a neighbour is not Good; after the last value, the last value stepped and Uncertain; before the first, Bad_NoData.

**ReadEventDetails** (numValuesPerNode, start, end, an EventFilter encoded in place, not in an ExtensionObject): the recorded events of the object that match the filter, their selected fields as a **HistoryEvent** (`i=661`). Same rules as raw reads for the direction and the count. On a node that is not an object with the EventNotifier HistoryRead bit: Bad_HistoryOperationUnsupported.

**Per node errors:** an unknown node is Bad_NodeIdUnknown; a node without history Bad_HistoryOperationUnsupported; a historized node without the HistoryRead bit Bad_NotReadable; a data encoding Bad_DataEncodingUnsupported. Details of an unknown type are a fault Bad_HistoryOperationInvalid.

### 1.3 HistoryUpdate

A list of details, each an ExtensionObject; a result per details: a status, a status per operation, diagnostics.

| Details | Encoding | Effect | Per value |
|---|---|---|---|
| UpdateDataDetails (node, PerformUpdateType, values) | 682 | Insert (1): only new timestamps; Replace (2): only existing; Update (3): either | Good_EntryInserted, Good_EntryReplaced, Bad_EntryExists, Bad_NoEntryExists, Bad_TypeMismatch, Bad_InvalidTimestampArgument (no source timestamp) |
| DeleteRawModifiedDetails (node, isDeleteModified, start, end) | 688 | deletes raw values in `[start, end)`, or modified values | — (Bad_NoData when nothing was deleted) |
| DeleteAtTimeDetails (node, reqTimes) | 691 | deletes the values at those times | Good, Bad_NoEntryExists |
| UpdateEventDetails, DeleteEventDetails | 685, 694 | Bad_HistoryOperationUnsupported in fastua | |

A node without the HistoryWrite bit is Bad_NotWritable; a session that may not write, Bad_UserAccessDenied. Every change is logged in the variable's modified history with the time, the type (an insert as Insert, a replace as Replace with the **old** value, a delete as Delete with the deleted value) and the session's user name.

**Audit.** Each details structure raises, when someone subscribes to events, an AuditHistoryValueUpdateEventType (UpdatedNode, PerformInsertReplace), an AuditHistoryRawModifyDeleteEventType (UpdatedNode, IsDeleteModified, StartTime, EndTime) or an AuditHistoryAtTimeDeleteEventType (UpdatedNode, ReqTimes), all with ParameterDataTypeId (the data type of the details) and the outcome, even when the update was refused. Add these types to step 30's table.

### 1.4 Persistence

fastua keeps the history in memory and, with `--history-dir` (step 37), on disk: one file per historized variable, named by a hash of its namespace URI and identifier (a namespace index can change from one run to the next, a URI cannot). The file is a header ("FUAH", a version, the value kind, the key) and records: tag 0 and a value, or tag 1, a modification and its value. A background thread appends what was recorded since its last pass and syncs; a HistoryUpdate, a damaged file, or a file holding more than twice the capacity make the next pass **rewrite** the file (a temporary file renamed over the old one: a crash leaves the old or the new, never half of each). At start-up, a torn last record (a crash during an append) is dropped; a file of another kind or key is ignored and replaced.

## 2. The Rust you need

### 2.1 A single-producer single-consumer ring

```rust
struct Stage { tail: AtomicU32, head: AtomicU32, slots: [UnsafeCell<Staged>; 64] }
unsafe impl Sync for Stage {}
```

The writers of a cell are already serialised by its seqlock (step 15): there is **one producer** at a time. It writes `slots[tail % 64]`, then publishes it with `tail.store(tail + 1, Release)`. The consumer is whoever holds the store's mutex: it reads `[head, tail)` after `tail.load(Acquire)`, moves them into the store, and frees them with `head.store(tail, Release)`. The producer reuses a slot only after `head.load(Acquire)` shows it free. `UnsafeCell` is what lets a shared reference write; `unsafe impl Sync` is your promise that the protocol above makes it safe, written next to it as a `// SAFETY:` comment.

### 2.2 Encoding under a lock

```rust
pub fn read_raw_with(&self, q: &RawQuery, resume: Option<Resume>,
                     f: impl FnMut(&Sample, Option<(i64, u32, &Arc<str>)>)) -> Result<Option<Resume>, u32>
```

The service passes a closure that encodes each sample into the response; the history calls it for each value in order, under its lock. No `Vec<Sample>` is built, no value cloned. The lifetime of `&Sample` ends with the call: the borrow checker guarantees the closure keeps no reference after the lock is released.

### 2.3 Searching a ring

`VecDeque::partition_point(|s| s.source_ts < ts)` is a binary search on a ring. `as_slices()` gives its two contiguous halves; `make_contiguous()` rotates it when a window straddles them (step 32 needs a `&[Sample]`).

### 2.4 Files

`OpenOptions::new().append(true)`, `write_all`, `sync_data` (data on disk, without the metadata `sync_all` would also flush); `File::create(tmp)` + `rename(tmp, path)` for an atomic replacement.

## 3. Performance: what to expect

| Measure (`bench/step31.rs`, in process) | fastua, dev VM |
|---|---|
| Write a Double, no history | ~8 ns |
| Write a Double, historized | ~12 ns |
| Write a String, historized | ~50 ns |
| Raw read, per value | ~3 ns |
| Read at time (interpolated), per value | ~25 ns |
| Persistence pass, per value appended | ~85 ns |

**The write path.** Without history, a write tests one bit of `hooks` (step 15) and goes on: no cost for the variables that do not historize. With history, the staging buffer adds four plain stores and a Release store, ~4 ns; the drain, under the mutex, appends 32 values at once. A design that took the mutex at every write measured 36 ns per historized write; a String still takes it (its value is not 64 bits) and costs 50.

**Reads.** 3 ns per value is encoding straight from the ring: a DataValue mask, the Variant, two timestamps. Interpolating clones and converts each value (~25 ns). **Persistence** runs on its own thread: the writers pay nothing for it but the journal entry pushed while the store's lock is already held; the 85 ns per value are encoding, `write_all` and the `fsync` of each pass.

## 4. The public items

```rust
// src/history.rs
pub const ACCESS_HISTORY_READ: u8 = 0x04; pub const ACCESS_HISTORY_WRITE: u8 = 0x08;
pub const DEFAULT_CAPACITY: usize = 10_000; pub const MAX_RETURN_VALUES: usize = 10_000;
pub const UPDATE_INSERT: u32 = 1; pub const UPDATE_REPLACE: u32 = 2; pub const UPDATE_UPDATE: u32 = 3; pub const UPDATE_DELETE: u32 = 4;
pub const INFO_DATA_VALUE: u32 = 0x0400; pub const INTERPOLATED: u32 = INFO_DATA_VALUE | 0x02; // and CALCULATED, PARTIAL... (step 32)
pub struct Modified { pub sample: Sample, pub time: i64, pub kind: u32, pub user: Arc<str> }
pub struct Entry { pub sample: Sample, pub modification: Option<(i64, u32, Arc<str>)> }
pub struct Resume { pub ts: i64, pub skip: u32 }
pub struct RawQuery { pub modified: bool, pub start: i64, pub end: i64, pub max: usize, pub bounds: bool }
pub struct History { .. }
impl History {
    pub fn new(kind: u8, capacity: usize) -> History;
    pub fn record(&self, s: Sample);
    pub fn len(&self) -> usize;
    pub fn read_raw(&self, q: &RawQuery, resume: Option<Resume>) -> Result<(Vec<Entry>, Option<Resume>), u32>;
    pub fn read_raw_with(&self, ..) -> Result<Option<Resume>, u32>;   // §2.2
    pub fn read_at_time(&self, times: &[i64], stepped: bool) -> Vec<Sample>;
    pub fn window(&self, start: i64, end: i64) -> (Option<Sample>, Vec<Sample>, Option<Sample>);
    pub fn update(&self, mode: u32, s: Sample, user: &Arc<str>, now: i64) -> u32;
    pub fn delete_raw(&self, modified: bool, start: i64, end: i64, user: &Arc<str>, now: i64) -> usize;
    pub fn delete_at(&self, ts: i64, user: &Arc<str>, now: i64) -> u32;
    pub fn start_persisting(&self, ..); pub fn take_for_disk(&self, ..) -> bool;
}
// src/value.rs
impl ValueCell { pub fn set_history(&self, capacity: Option<usize>); pub fn history(&self) -> Option<&History>; }
// src/persist.rs
impl Persistence {
    pub fn open(dir: &Path) -> std::io::Result<Persistence>;
    pub fn pass(&mut self, space: &AddressSpace);
    pub fn spawn(self, store: Arc<Store>, interval: Duration);
}
```

## 5. Tasks

### Task 31.1 — The history of a cell ★★★

**How to proceed:** `Store` (raw `VecDeque<Sample>` sorted by source timestamp, capacity, modified log, journal, rewrite flag), `History { kind, stage, store: Mutex<Store> }`, `Stage` (§2.1), `lock` (the mutex, then `drain`), `drain` (the usual case, values after the newest, appended in one batch after making room; otherwise one sorted insert each), `stage` (returns true when half full: the writer calls `flush` after releasing the cell), `record`, `set_capacity`. In `value.rs`: `set_history` creates the `History` once in the cell's extras (`OnceLock`) and sets or clears `HOOK_HISTORY`; `history()` returns it only while the hook is set (the data survives turning history off and on, across reloads); the write path stages inline kinds while it holds the cell, and records other kinds after.

**Pitfalls:** flushing while the cell is still held (the flush takes the store's mutex; a reader holding it may wait on the cell: deadlock); staging from two writers at once (only the seqlock's writer may produce); a capacity of 0 (`max(1)`).

### Task 31.2 — Raw, modified and at-time reads ★★★

**How to proceed:** `Direction::of` (§1.2's table), `Rows` (the raw values, or the modified log), `index_range`, `start_bound`, `Page` (counts, stops at `max` and returns the `Resume`), `read_raw_with`, `read_raw`; `read_at_time` (§1.2); `window` and `window_with` (used at step 32).

**Pitfalls:** resuming by timestamp alone (with several values at the same timestamp, a page boundary between them repeats or skips some: `Resume` also counts how many of that timestamp were returned); bounds placed by index rather than by time in a reverse read.

### Task 31.3 — The HistoryRead service ★★☆

**How to proceed:** `history_read`: session, details (`parse_details`; events: `parse_event_details`, the filter encoded in place), TimestampsToReturn, release flag, the node count; per node `read_node`: `history_of` (§1.2's errors), `cp_decode`, release only, or `read_raw` / `read_at_time` / `read_events`, then `write_node_result`. `write_sample` writes a DataValue from a `Sample` with the timestamps asked for and an optional index range. `cp_encode` / `cp_decode`. For events: `EventBus::set_history_capacity` (step 30's `emit` now also records), `history_with`, `read_events` and `write_events` (forward from the oldest, backward from the newest, resuming at a sequence number).

**Pitfalls:** a continuation point that is a server-side handle (a client that never comes back leaks it; one that sends many exhausts a table); applying `numValuesPerNode` to the bounds in a way that loses the last value of a page.

### Task 31.4 — HistoryUpdate ★★☆

**How to proceed:** `history_update`: session, count, `Updater { space, can_write, user, audit, now }`, per details `apply` → `update_data` / `delete_raw_modified` / `delete_at_time` (each records what the audit event reports before checking the node, so a refused update is audited too), then `audit_history_update`. In `History`: `update`, `delete_raw`, `delete_at`, all logging into the modified history.

**Pitfalls:** logging a replace with the new value (the modified history must show what was there before); accepting a value of another type into a history (the ring stores values of one kind: Bad_TypeMismatch).

### Task 31.5 — Persistence ★★☆

**How to proceed:** `Persistence { dir, records, buf }`; `pass`: for each historized cell of the snapshot, the file of its key; the first time, `read_file` and `start_persisting` (restored values, modifications, rewrite needed); then `write`: `take_for_disk` encodes either the journal (append) or everything (rewrite to a temporary file, rename); compact when the file holds more than twice the capacity. `key` (namespace URI and identifier), `fnv1a`, `header`, `read_file`. `spawn` runs `pass` every interval.

**Pitfalls:** naming files by namespace index (a new namespace in the configuration shifts the indices: every history would be read into the wrong variable); `DefaultHasher` for the file name (its algorithm is not stable across Rust versions); doing file I/O while holding the history's lock (`take_for_disk` only encodes under it; the writes happen after).

### Validate

```sh
cargo course scratch check 31
```

### Measure

`cargo course scratch bench 31`. Then make `stage` take the mutex and record directly (no staging) and measure the second line again; then replace `read_raw_with`'s closure in `read_raw` (the service) by `read_raw` (which clones every sample into a `Vec<Entry>`) and compare a HistoryRead of 10 000 values with `bench/net.rs`'s timing approach.

### When you are done

A client reads raw values from 10:00 to 11:00, ten per page. Between its first and second call, the server records new values (the ring is full, so the oldest are dropped) and a HistoryUpdate deletes the value at 10:00:05. What does the second page contain with fastua's stateless continuation points? What would a server that kept an index into the ring as its continuation point return? (Answer in the solution.)

## 6. Next

Step 32: aggregates. ReadProcessedDetails computes, per interval, an average, a minimum, a count, a duration in state... over the history of this step, and monitored items can report aggregates as values arrive.
