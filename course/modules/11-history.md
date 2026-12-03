# Module 11 — Historical data and persistence

A historized variable remembers its values. Clients read them back by time range, at given times, or modified by HistoryUpdate, and fix them with inserts, replacements and deletions. This module builds the in-memory history (a sorted ring per variable fed by a lock-free staging buffer), the read and update operations, the stateless continuation points, and the files that make the history survive a restart.

| | |
|---|---|
| **Specification** | [Part 4 §5.11.3](https://reference.opcfoundation.org/Core/Part4/v105/docs/5.11.3) (HistoryRead), [§5.11.5](https://reference.opcfoundation.org/Core/Part4/v105/docs/5.11.5) (HistoryUpdate), [Part 11 §6](https://reference.opcfoundation.org/Core/Part11/v105/docs/6) (details structures, result codes) |
| **Code** | [`history.rs`](../../crates/fastua/src/history.rs), [`persist.rs`](../../crates/fastua/src/persist.rs), [`value.rs`](../../crates/fastua/src/value.rs) |
| **Documentation** | [History](../../docs/history.md) |
| **Exercises** | 11.1 to 11.7 · [solutions](../solutions/11-history.md) |
| **Prerequisite** | Module 4 (value cells, `stage_history`), module 6 (Read) |

## Learning goals

- keep values sorted by source timestamp in a bounded ring, with out-of-order inserts;
- move values from a single-producer lock-free buffer into the ring in batches;
- implement the raw read rules: direction, open ranges, bounds, and paging that survives equal timestamps;
- interpolate values at arbitrary times;
- apply HistoryUpdate operations and log them for "read modified";
- make continuation points that need no server memory;
- append to a file without losing data on a crash, and recover from a torn record.

## 1. What the specification says

### 1.1 Reading raw values

`ReadRawModifiedDetails` has `isReadModified`, `startTime`, `endTime`, `numValuesPerNode` and `returnBounds`. A time of 0 (DateTime "minimum") means unspecified.

- **Direction**: forward when start ≤ end; reverse when start > end. With only a start, read forward from it; with only an end, read backward from it; then `numValuesPerNode` must be set (otherwise the read would be unbounded). Neither: `BadInvalidTimestampArgument`.
- **Range**: start inclusive, end exclusive; when start = end, the values at exactly that time.
- **Bounds**: with `returnBounds`, the result also includes the value just before the range and the value just after it (in reading order), unless a value sits exactly on the bound; when there is none, a placeholder with `BadBoundNotFound`.
- **Paging**: when `numValuesPerNode` cuts the result, the server returns a **continuation point**; the next HistoryRead with it returns the rest. `releaseContinuationPoints` abandons them.

`isReadModified` reads the values that HistoryUpdate replaced, deleted or inserted, as a **HistoryModifiedData** with the time, type and user of each modification.

### 1.2 Reading at given times

`ReadAtTimeDetails` gives a list of times. For each, the value at that time if there is one, else an interpolated value between its neighbours (with the `Interpolated` bit; fastua interpolates numbers linearly, and repeats the previous value for other types), and `BadNoData` where there is nothing to interpolate from. After the last value, fastua returns the last value with `UncertainDataSubNormal` (stepped extrapolation).

### 1.3 Updating

`UpdateDataDetails` with `PerformUpdateType`: **Insert** (only at a free timestamp: `GoodEntryInserted` or `BadEntryExists`), **Replace** (only an existing one: `GoodEntryReplaced` or `BadNoEntryExists`), **Update** (either). `DeleteRawModifiedDetails` deletes a range of raw values (or of modified values), `DeleteAtTimeDetails` the values at given times (`BadNoEntryExists` per missing time).

## 2. How fastua does it

### 2.1 Storage

A [`History`](../../crates/fastua/src/history.rs#L73) has a value kind, a staging buffer and a mutex-protected [`Store`](../../crates/fastua/src/history.rs#L59): `raw`, a `VecDeque<Sample>` sorted by source timestamp (equal timestamps in arrival order) and bounded by `cap`; `modified`, the HistoryUpdate log; and, when persistence is on, a `journal` of values recorded since the last flush. [`lower`](../../crates/fastua/src/history.rs#L108) and [`upper`](../../crates/fastua/src/history.rs#L113) are binary searches (`partition_point`): the first value at or after a time, and the first value after it. [`Store::insert`](../../crates/fastua/src/history.rs#L118) evicts the oldest value when full and appends, or inserts at `upper` for an out-of-order timestamp.

### 2.2 Staging

Module 4 showed `ValueCell::write` calling `stage_history` while it holds the cell. [`History::stage`](../../crates/fastua/src/history.rs#L443) writes the value's bits, status and timestamps into a 64-slot ring with plain stores and moves `tail` with Release; because the writers of a cell are serialised by its seqlock, it has a single producer. When half the slots are in use it returns `true`, and the writer calls [`History::flush`](../../crates/fastua/src/history.rs#L460) after releasing the cell. Every reader calls [`History::lock`](../../crates/fastua/src/history.rs#L388), which takes the mutex and runs [`History::drain`](../../crates/fastua/src/history.rs#L395) first: the consumer side moves `[head, tail)` into `raw` (in one batch when the timestamps are in order) and moves `head`. The mutex is taken once per 32 writes instead of once per write. Strings and other non-inline kinds skip the buffer and take the mutex (`History::record`).

### 2.3 Raw reads

[`History::read_raw_with`](../../crates/fastua/src/history.rs#L561) works on index ranges: it computes `[lo, hi)` with binary searches according to the direction, then walks it forward or backward and calls `f` for each value, under the lock, so that the service encodes the response straight from the ring. Bounds are emitted before and after. A read cut by `max` returns a [`Resume`](../../crates/fastua/src/history.rs#L158) `{ts, skip}`: the timestamp of the next value, and how many values **with that timestamp** were already returned. A timestamp alone would loop forever (or skip values) when more than `max` values share one timestamp.

### 2.4 Continuation points

A history continuation point is the resume position itself, encoded by [`cp_encode`](../../crates/fastua/src/history.rs#L733) with a magic, a hash of the node and the kind of read, and checked by [`cp_decode`](../../crates/fastua/src/history.rs#L743). The server keeps nothing: there is no limit on continuation points, and releasing one does nothing. A continuation point presented for another node or another kind of read is `BadContinuationPointInvalid`.

### 2.5 At time, updates and deletes

[`History::read_at_time`](../../crates/fastua/src/history.rs#L604) finds each time with `lower` and interpolates between the neighbours. [`History::update`](../../crates/fastua/src/history.rs#L672), [`History::delete_raw`](../../crates/fastua/src/history.rs#L695) and [`History::delete_at`](../../crates/fastua/src/history.rs#L715) change `raw` and log each change with [`Store::log`](../../crates/fastua/src/history.rs#L138) (the value **before** the change, or the inserted value), which also asks persistence to rewrite the file.

### 2.6 Persistence

With `--history-dir`, a background thread runs [`Persistence::pass`](../../crates/fastua/src/persist.rs#L52) every second. For each historized variable it restores the file once ([`read_file`](../../crates/fastua/src/persist.rs#L166), then `History::start_persisting`), then [`Persistence::write`](../../crates/fastua/src/persist.rs#L73) asks the history for what to write ([`History::take_for_disk`](../../crates/fastua/src/history.rs#L523), under the lock): normally the journal, appended to the file and synced; after a HistoryUpdate, a damaged file or too many evicted values in the file, everything, written to a temporary file renamed over the old one. Files are named by an FNV-1a hash of the namespace **URI** and identifier ([`key`](../../crates/fastua/src/persist.rs#L135)), so a change of namespace index does not lose them.

## 3. Exercises

Start one with `cargo course start <id>`, then check with `cargo course check <id>`.

### Concepts and exercises

Each concept of this module and the exercises where you write its code.

| Concept | Section | Exercises |
|---|---|---|
| Sorted, bounded storage | §2.1 | 11.1 |
| Staging and draining | §2.2 | 11.2, R.8 |
| Raw reads, bounds and paging | §1.1, §2.3 | 11.3 |
| Continuation points | §2.4 | 11.6 |
| Reading at given times | §1.2, §2.5 | 11.4 |
| Updates, deletes, modification log | §1.3, §2.5 | 11.5 |
| Persistence | §2.6 | 11.7 |

### Exercise 11.1

**A sorted, bounded ring** · ★☆☆ · `history.rs`

Write `lower(raw, ts)`, `upper(raw, ts)` and `Store::insert(s)`, following §2.1.

**Why it matters.** A history read asks for a time range. Keeping the values sorted by source timestamp in a bounded ring lets both ends of the range be found by binary search, and keeps memory fixed whatever the write rate.

**Before you start**, read:

- §2.1 (storage);
- `slice::partition_point` (and `VecDeque::partition_point`), and the `Store` fields `raw` and `cap`.

**Pitfalls:**

- Mixing up `lower` and `upper`: `lower` is the first value **at or after** a time, `upper` the first **after** it.
- Inserting an out-of-order value at `lower`: values with equal timestamps keep arrival order, so insert at `upper`.
- Evicting after inserting: the ring would briefly exceed its capacity; evict first when full.

Validate: `cargo test -p fastua --lib history::tests::ring_keeps_order_and_capacity` and `cargo test -p fastua --test history writes_are_recorded_and_read_back`

### Exercise 11.2

**Staging and draining** · ★★★ · `history.rs`

Write `History::stage(bits, status, source_ts, server_ts)` and `History::drain(st)`, following §2.2. In `stage`, a full buffer (`STAGE` slots in use) is flushed first. In `drain`, convert slots with `value::from_bits`; when every staged timestamp is at or after the previous one (starting from the newest stored value), evict what the capacity requires once, append the batch (skipping the oldest staged values if there are more than the capacity), and copy it to the journal if there is one; otherwise insert them one by one with `push_new`. Release `head` at the end.

**Why it matters.** Historized variables can be written thousands of times a second. Taking the history mutex on each write would make writers wait for readers. Staging writes in a lock-free ring and moving them in batches when someone reads takes the mutex once per batch instead of once per write.

**Before you start**, read:

- §2.2 (staging) and module 4 §2.2 (why there is a single producer);
- the staging ring fields (`slots`, `head`, `tail`, `STAGE`), `value::from_bits`, `push_new`, and the journal.

**Pitfalls:**

- Reading the slots before loading `tail` with Acquire: the values written by the producer might not be visible.
- Evicting once per value in the batch path: evict once for the whole batch, as the statement says.
- Forgetting the journal: persisted histories would miss the drained values.

Validate: `cargo test -p fastua --lib value::staging_tests::concurrent_history_writes`, `history::tests::ring_keeps_order_and_capacity` and `cargo test -p fastua --test history writes_are_recorded_and_read_back`

### Exercise 11.3

**Raw reads with bounds and paging** · ★★★ · `history.rs`

Write `History::read_raw_with(q, resume, f)` and its helpers (`Direction::of`, the `Rows` view and `Page::emit`), following §1.1 and §2.3. Read modified values (sorted by source timestamp through an index vector) the same way, without bounds. Limit `max` to `MAX_RETURN_VALUES` (0 means that limit). When a read is cut short on a bound rather than a value, resume with an empty range at the end time.

**Inputs.** `q` is a [`RawQuery`](../../crates/fastua/src/history.rs#L165): `modified`, `start`, `end` (0 means unset), `max` (0 means no limit) and `bounds`. `resume` is the [`Resume`](../../crates/fastua/src/history.rs#L158) of the previous page, if any. `f` receives each entry in reading order, with the modification info for modified values. The function returns the `Resume` of the next page, or `None` when the read is complete.

**How to proceed:**

1. **Arguments.** Neither time set, or only one set with `q.max == 0` (tested before 0 is turned into `MAX_RETURN_VALUES`): `BadInvalidTimestampArgument`. The direction is forward when both are set and `start <= end`, or when only `start` is set. This is `Direction::of(q)`.
2. **The list to read.** Take the lock. Raw values are already sorted by source timestamp in `st.raw`. Modified values (`st.modified`) are in modification order: sort a vector of indexes by timestamp and read through it. `Rows::new` builds that view; `Rows::sample(i)` hides the difference and `Rows::modification(i)` gives the modification info.
3. **The range `[lo, hi)`.** Write a binary search `Rows::partition_point(pred)` over the timestamps (the first index where `pred` is false). The first timestamp to read is `start` (or `end` when reading backward with only an end), or `resume.ts` when resuming. Forward: `lo` = first `t >= first`, `hi` = first `t >= end` (or `t > end` when `start == end`, or the length without an end). Backward: `hi` = first `t > first`, `lo` = first `t > end` when both are set, else 0. The first timestamp in reading order is always inclusive: a backward read with only an end includes the value at `end`. This is `Rows::index_range`.
4. **Emitting.** Write `Page::emit`: it counts entries and, when `max` entries were already given, records the `Resume` instead of calling `f` and returns `true` (stop). For a value, `Resume { ts, skip }` where `skip` counts the values with that timestamp already returned, on this page and, if this page started on the same timestamp, on the previous ones. Bounds never count in `skip`. For a bound, resume with an empty range at the end time (`Resume { ts: q.end, skip: 0 }`): the next page then has `lo == hi` and emits only the end bound.
5. **Bounds** (raw values only). The start bound, when `start` is set and the page is not a resumed one: the value just outside the range on the start side, unless a value sits exactly on `start`; forward that is index `lo − 1`, backward index `hi` (`Rows::start_bound`). Then the values. Then the end bound, only when both times are set and differ and the read was not cut: forward index `hi`, backward index `lo − 1`. A missing bound is `bound_missing(ts)`, a placeholder with `BadBoundNotFound`.
6. **Values.** Walk `lo..hi` forward or `.rev()`. When resuming, skip the first `resume.skip` values whose timestamp is `resume.ts`.

For a modified value, `f` also gets `Some((m.time, m.kind, &m.user))` from the `Modified` entry; for a raw value or a bound, `None`. To walk forward or backward with the same code, write the per-value work as a closure that returns `true` to stop, and call `(lo..hi).any(&mut value)` or `(lo..hi).rev().any(&mut value)`.

Run `history::tests::raw_ranges_bounds_and_paging` first (ranges in both directions, bounds and pages), then `paging_over_equal_timestamps`, which pages over many values with the same timestamp: it fails if `skip` is wrong. The `--test history` test goes through the HistoryRead service, with modified values.

**Why it matters.** HistoryReadRaw is the most used history request: a trend display asks for a range, possibly backwards, possibly with the values just outside it (bounds), possibly in pages. Each of those options changes which indexes to read, and paging must never lose or repeat a value, even when many values share a timestamp.

Validate: `cargo test -p fastua --lib history::tests::raw_ranges_bounds_and_paging`, `history::tests::paging_over_equal_timestamps` and `cargo test -p fastua --test history update_delete_paging_and_at_time`

### Exercise 11.4

**Values at given times** · ★★☆ · `history.rs`

Write `History::read_at_time(times, stepped)`, following §1.2. An interpolated status is `Good` when both neighbours are Good, `UncertainDataSubNormal` otherwise, plus `INTERPOLATED`; sloped interpolation only for numeric kinds when not `stepped`, else the previous value. (The service always passes `stepped = false`: `useSimpleBounds` only matters for aggregates.)

**Why it matters.** A client that wants values at precise times (every minute on the minute) asks for them with ReadAtTime. Values rarely fall exactly on those times, so the server interpolates between neighbours and marks the result with a status that tells the client it is computed.

**Before you start**, read:

- §1.2 (reading at given times);
- your `lower`/`upper`, `value::bits_as_f64` (numeric kinds) and the `INTERPOLATED` bit.

**Pitfalls:**

- Interpolating strings or Booleans: only numeric kinds slope; others take the previous value.
- Returning Good for a value interpolated from a Bad or Uncertain neighbour: it is UncertainDataSubNormal.
- Forgetting the edge cases: a value exactly at the time is returned as is; after the last stored value there is no next neighbour, so the last value is repeated with UncertainDataSubNormal and `INTERPOLATED` (stepped extrapolation); before the first stored value the answer is `BadNoData`.

Validate: `cargo test -p fastua --lib history::tests::at_time_interpolates` and `cargo test -p fastua --test history update_delete_paging_and_at_time`

### Exercise 11.5

**Updates, deletes and the modification log** · ★★☆ · `history.rs`

Write `Store::log`, `History::update`, `History::delete_raw` and `History::delete_at`, following §1.3 and §2.5. The log is bounded by the capacity like `raw`, and sets `rewrite` when persistence is on. A replaced value is logged as `UPDATE_REPLACE` with its old value, an insert as `UPDATE_INSERT` with the new value, a deletion as `UPDATE_DELETE` with the deleted value. `delete_raw` with `modified` removes log entries instead, without logging.

**Why it matters.** HistoryUpdate lets a client correct the past: insert a missing value, replace a wrong one, delete a range. The server must keep a record of each change (the modification log) so that a client can read what was changed, when and by whom.

**Before you start**, read:

- §1.3 (updating) and §2.5;
- the `Modified` entry, the update kind constants, and `rewrite` (persistence).

**Pitfalls:**

- Logging the new value for a replace: a replace logs the **old** value.
- Logging when deleting from the modification log itself (`delete_raw` with `modified`).
- Letting the log grow without bound: it shares the capacity rule of `raw`.

Validate: `cargo test -p fastua --lib history::tests::updates_and_deletes` and `cargo test -p fastua --test history update_delete_paging_and_at_time`

### Exercise 11.6

**Stateless continuation points** · ★☆☆ · `history.rs`

Write `cp_encode(node, kind, r)` and `cp_decode(node, kind, b)`: 19 bytes, `"FH"`, the node hash (`node_hash`) as a little-endian u32, the kind byte, the timestamp (i64) and the skip count (u32).

**Why it matters.** A continuation point lets a client fetch the next page of a long history read. fastua encodes all it needs in the continuation point itself (19 bytes), so the server keeps no state per paged read and a client cannot make it allocate by starting reads it never finishes.

**Before you start**, read:

- §2.4 (continuation points);
- `node_hash` and the `Resume` struct (`ts`, `skip`).

**Pitfalls:**

- Accepting a continuation point for another node or another kind of read: check the hash and the kind byte.
- Decoding without checking the length: anything but exactly 19 bytes starting with `FH` is invalid.

Validate: `cargo test -p fastua --test history update_delete_paging_and_at_time` and `event_history_on_the_server_object`

### Exercise 11.7

**History files** · ★★☆ · `persist.rs`

Write `read_file(path, kind, key)` and `Persistence::write(h, path, key)`, following §2.6. `read_file` returns the values, the modifications, and whether the file must be rewritten: missing, another header (kind or key), or a torn last record (keep what was read before it). `write` encodes the records with `take_for_disk`; a rewrite goes through `path.with_extension("tmp")`, `sync_data` and `rename`; an append opens the file in append mode (creating it with its header if needed) and syncs it. Count the records per file and request a rewrite when there are more than `2 × capacity + 1024`.

**Why it matters.** With `--history-dir`, history survives a restart. The file format must survive a crash too: a record half-written when the power went off must not make the whole file unreadable, and a rewrite must never leave the file empty.

**Before you start**, read:

- §2.6 (persistence);
- `take_for_disk`, the record format in `persist.rs`, `File::sync_data`, `fs::rename`.

**Pitfalls:**

- Rewriting in place: a crash in the middle would lose everything; write a temporary file, sync it, then rename over.
- Treating a torn last record as an error: keep what was read before it and request a rewrite.
- Appending without syncing: the data might still be in the OS cache at a crash.

Validate: `cargo test -p fastua --lib persist::tests::file_round_trip_and_torn_record` and `cargo test -p fastua --test history history_survives_a_restart`

## Going further

- `drain` makes room "once" for a batch. What does `VecDeque::drain(..n)` cost compared with `n` calls to `pop_front`, and why does it matter at 32 values per batch?
- A writer that fills the staging buffer while a reader holds the mutex calls `flush`, which waits for the mutex. Is that a problem for the seqlock readers of the cell? (Where is the writer when it calls `flush`?)
- The file is synced after every append. On which file systems does a rename after `sync_data` of the new file still risk losing both versions, and what would fix it?
- Continuation points hold no state. What can a client do with a continuation point that it could not do with a stateful one, and is any of it a problem?
