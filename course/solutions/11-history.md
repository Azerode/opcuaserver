# Solutions — Module 11, historical data and persistence

[Statements](../modules/11-history.md) · `cargo course solution <id>` prints the reference code.

## Solution 11.1

**A sorted, bounded ring** · [`lower`](../../crates/fastua/src/history.rs#L108), [`upper`](../../crates/fastua/src/history.rs#L113), [`Store::insert`](../../crates/fastua/src/history.rs#L118)

**Approach, step by step:**

1. `lower`: `raw.partition_point(|s| s.source_ts < ts)`. `upper`: `partition_point(|s| s.source_ts <= ts)`.
2. `insert`: if full, pop the oldest; if the new value is not older than the last, push it at the back; otherwise insert at `upper(ts)`.

```rust
fn lower(raw: &VecDeque<Sample>, ts: i64) -> usize {
    raw.partition_point(|s| s.source_ts < ts)
}

fn upper(raw: &VecDeque<Sample>, ts: i64) -> usize {
    raw.partition_point(|s| s.source_ts <= ts)
}

fn insert(&mut self, s: Sample) {
    if self.raw.len() >= self.cap {
        self.raw.pop_front();
    }
    if self.raw.back().is_none_or(|b| b.source_ts <= s.source_ts) {
        self.raw.push_back(s);
    } else {
        let at = upper(&self.raw, s.source_ts);
        self.raw.insert(at, s);
    }
}
```

How it works:

- `partition_point` is a binary search on a predicate that is true for a prefix and false after it. `lower` returns the first value at `ts` or later, `upper` the first value strictly after `ts`; `[lower, upper)` holds exactly the values at `ts`. `VecDeque` supports it although its storage may wrap.
- **The usual case** is a write newer than every stored value: one comparison with the back and a `push_back`. A value with an earlier timestamp (a device that reports late, a HistoryUpdate) is inserted at `upper`, after the values with the same timestamp, so equal timestamps keep their arrival order.
- **Eviction first.** When full, the oldest value goes, even if the new one is older still: the ring keeps the most recent `cap` **arrivals** in time order. `ring_keeps_order_and_capacity` writes 10, 30, 20, 40 into a capacity of 3 and reads 20, 30, 40.
- A `VecDeque` allocated once to its capacity never reallocates: `pop_front` plus `push_back` reuses the freed slot.

**Common mistakes:**

- Evicting the newest value when full: the oldest goes.

## Solution 11.2

**Staging and draining** · [`History::stage`](../../crates/fastua/src/history.rs#L443), [`History::drain`](../../crates/fastua/src/history.rs#L395)

**Approach, step by step:**

1. `stage`: if the ring is full, flush first; write the slot with plain stores; move `tail` with Release; return whether half the ring is in use.
2. `drain`: load `tail` (Acquire); convert slots `head..tail` to samples; if they are in order after the newest stored value, evict once, append (skipping the oldest beyond capacity), copy to the journal; else insert each with `push_new`; store `head` (Release).

```rust
pub(crate) fn stage(&self, bits: u64, status: u32, source_ts: i64, server_ts: i64) -> bool {
    let t = self.stage.tail.load(Ordering::Relaxed);
    let mut used = t.wrapping_sub(self.stage.head.load(Ordering::Acquire)) as usize;
    if used >= STAGE {
        self.flush();
        used = 0;
    }
    // SAFETY: the slot at `tail` is free (head is less than STAGE behind) and only this producer writes it.
    unsafe { *self.stage.slots[t as usize % STAGE].get() = Staged { bits, status, source_ts, server_ts } };
    self.stage.tail.store(t.wrapping_add(1), Ordering::Release);
    used + 1 >= STAGE / 2
}

fn drain(&self, st: &mut Store) {
    let h = self.stage.head.load(Ordering::Relaxed);
    let t = self.stage.tail.load(Ordering::Acquire);
    if h == t {
        return;
    }
    // SAFETY: slots in [head, tail) are published and not reused until `head` moves past them.
    let slot = |i: u32| unsafe { *self.stage.slots[i as usize % STAGE].get() };
    let kind = self.kind;
    let sample = move |s: Staged| Sample {
        value: value::from_bits(kind, s.bits),
        status: s.status,
        source_ts: s.source_ts,
        server_ts: s.server_ts,
    };
    let n = t.wrapping_sub(h) as usize;
    let mut prev = st.raw.back().map_or(i64::MIN, |b| b.source_ts);
    let in_order = (0..n as u32).all(|k| {
        let ts = slot(h.wrapping_add(k)).source_ts;
        let ok = ts >= prev;
        prev = ts;
        ok
    });
    if in_order {
        let excess = (st.raw.len() + n).saturating_sub(st.cap);
        let keep_from = excess.min(st.raw.len());
        st.raw.drain(..keep_from);
        let skip = excess - keep_from;
        st.raw.extend((skip as u32..n as u32).map(|k| sample(slot(h.wrapping_add(k)))));
        if let Some(j) = &mut st.journal {
            j.extend((0..n as u32).map(|k| sample(slot(h.wrapping_add(k)))));
        }
    } else {
        for k in 0..n as u32 {
            st.push_new(sample(slot(h.wrapping_add(k))));
        }
    }
    self.stage.head.store(t, Ordering::Release);
}
```

How it works:

- **Single producer, single consumer.** The producer is whoever holds the cell's seqlock (module 4, `ValueCell::write`), so there is never more than one. The consumer is whoever holds the store mutex. Each side owns one index: the producer writes `tail`, the consumer writes `head`. That is the classic SPSC ring, without compare-and-swap.
- **Publication.** The producer fills the slot, then stores `tail + 1` with Release; the consumer loads `tail` with Acquire, so it sees the slot contents. In the other direction, the consumer stores `head` with Release after copying the slots out, and the producer loads `head` with Acquire before reusing a slot. `UnsafeCell` plus `unsafe impl Sync` is what lets two threads touch the slots, and the comment states the invariant that makes it sound.
- **Indices that wrap.** `head` and `tail` are free-running `u32`s; `tail − head` with `wrapping_sub` is the number of used slots even after they wrap, and `% STAGE` (a power of two) picks the slot.
- **Half full, then flush.** `stage` returns true at 32 used slots; the writer flushes after releasing the cell, so the readers of the cell never wait for the history mutex. A full buffer (64) can only happen if flushes are delayed (the mutex is held by a long HistoryRead); the writer then flushes inline rather than overwrite a slot.
- **Batch append.** Values usually arrive in time order. Checking that first lets the drain evict `excess` values in one `drain(..)` and append the batch with one `extend`: one reservation, no binary search. If more values were staged than the ring can hold, the oldest staged ones are skipped (`skip`). The journal gets all of them: it is what goes to disk, in arrival order.
- **Out of order** falls back to `push_new` (which journals and inserts each value).
- **Cost.** A historized write stages its value with plain stores: about 17 ns instead of 8 ns for a write without history, against about 36 ns when every write took the mutex ([Performance](../../docs/performance.md)).
- `concurrent_history_writes` (in `value.rs`) runs four writers on one historized cell and checks that all 80 000 values are recorded once, in timestamp order: it fails if a slot is overwritten, read twice, or read before it is published.

**Common mistakes:**

- Leaving `head` unchanged when the batch path is taken: the same values would be drained again.

## Solution 11.3

**Raw reads with bounds and paging** · [`History::read_raw_with`](../../crates/fastua/src/history.rs#L561), [`Direction::of`](../../crates/fastua/src/history.rs#L187), [`Rows::new`](../../crates/fastua/src/history.rs#L211), [`Rows::sample`](../../crates/fastua/src/history.rs#L232), [`Rows::modification`](../../crates/fastua/src/history.rs#L247), [`Rows::partition_point`](../../crates/fastua/src/history.rs#L256), [`Rows::index_range`](../../crates/fastua/src/history.rs#L272), [`Rows::start_bound`](../../crates/fastua/src/history.rs#L292), [`Page::emit`](../../crates/fastua/src/history.rs#L329)

**Approach, step by step:**

1. `Direction::of`: validate the times and choose the direction.
2. Lock, and build the `Rows` view (raw, or modified through a sorted index vector): `sample(i)` and `modification(i)` hide the difference.
3. `Rows::index_range`: compute `[lo, hi)` with `partition_point`, from the resume point when there is one.
4. Emit the start bound (`Rows::start_bound`), the values (skipping `resume.skip` duplicates), then the end bound, each through `Page::emit`, which stops at `max` and records the resume point.

```rust
    pub fn read_raw_with(
        &self,
        q: &RawQuery,
        resume: Option<Resume>,
        f: impl FnMut(&Sample, Option<(i64, u32, &Arc<str>)>),
    ) -> Result<Option<Resume>, u32> {
        let dir = Direction::of(q)?;
        let st = self.lock();
        let rows = Rows::new(&st, q.modified);
        // The first timestamp in reading order (inclusive).
        let first = resume.map_or(if dir.start_set { q.start } else { q.end }, |r| r.ts);
        let (lo, hi) = rows.index_range(q, dir, first);
        let bounds = q.bounds && !q.modified;
        let max = if q.max == 0 { MAX_RETURN_VALUES } else { q.max.min(MAX_RETURN_VALUES) };
        let mut page = Page { rows: &rows, end: q.end, resume, max, n: 0, run_ts: i64::MIN, run: 0, more: None, f };

        if bounds && resume.is_none() && dir.start_set {
            if let Some(i) = rows.start_bound(q.start, dir.forward, lo, hi) {
                page.emit(i, i.map_or(q.start, |i| rows.ts(i)), false);
            }
        }
        // On a resumed page, the values at `first` already returned.
        let skip = resume.map_or(0, |r| r.skip as usize);
        let mut skipped = 0;
        let mut value = |i: usize| -> bool {
            let ts = rows.ts(i);
            if skipped < skip && ts == first {
                skipped += 1;
                return false;
            }
            page.emit(Some(i), ts, true)
        };
        let stopped = if dir.forward { (lo..hi).any(&mut value) } else { (lo..hi).rev().any(&mut value) };
        if !stopped && bounds && dir.end_set && dir.start_set && q.start != q.end {
            // End bound: the value just outside the range on the end side.
            let i = if dir.forward { (hi < rows.len()).then_some(hi) } else { lo.checked_sub(1) };
            page.emit(i, i.map_or(q.end, |i| rows.ts(i)), false);
        }
        Ok(page.more)
    }

    fn of(q: &RawQuery) -> Result<Self, u32> {
        let (start_set, end_set) = (q.start != 0, q.end != 0);
        if !start_set && !end_set {
            return Err(status::BAD_INVALID_TIMESTAMP_ARGUMENT);
        }
        if (!start_set || !end_set) && q.max == 0 {
            return Err(status::BAD_INVALID_TIMESTAMP_ARGUMENT);
        }
        let forward = if start_set && end_set { q.start <= q.end } else { start_set };
        Ok(Direction { start_set, end_set, forward })
    }

    fn new(st: &'a Store, modified: bool) -> Self {
        let order = if modified {
            let mut o: Vec<usize> = (0..st.modified.len()).collect();
            o.sort_by_key(|&i| st.modified[i].sample.source_ts);
            o
        } else {
            Vec::new()
        };
        Rows { st, modified, order }
    }

    fn sample(&self, i: usize) -> &'a Sample {
        if self.modified {
            &self.st.modified[self.order[i]].sample
        } else {
            &self.st.raw[i]
        }
    }

    fn modification(&self, i: usize) -> Option<(i64, u32, &'a Arc<str>)> {
        self.modified.then(|| {
            let m = &self.st.modified[self.order[i]];
            (m.time, m.kind, &m.user)
        })
    }

    fn partition_point(&self, pred: impl Fn(i64) -> bool) -> usize {
        let (mut a, mut b) = (0, self.len());
        while a < b {
            let m = (a + b) / 2;
            if pred(self.ts(m)) {
                a = m + 1;
            } else {
                b = m;
            }
        }
        a
    }

    fn index_range(&self, q: &RawQuery, dir: Direction, first: i64) -> (usize, usize) {
        if dir.forward {
            let lo = self.partition_point(|t| t < first);
            let hi = match (dir.end_set, q.start == q.end) {
                (false, _) => self.len(),
                (true, true) => self.partition_point(|t| t <= q.end),
                (true, false) => self.partition_point(|t| t < q.end),
            };
            (lo, hi.max(lo))
        } else {
            let hi = self.partition_point(|t| t <= first);
            let lo = if dir.start_set && dir.end_set { self.partition_point(|t| t <= q.end) } else { 0 };
            (lo.min(hi), hi)
        }
    }

    fn start_bound(&self, start: i64, forward: bool, lo: usize, hi: usize) -> Option<Option<usize>> {
        if forward {
            if lo < self.len() && self.ts(lo) == start {
                None
            } else {
                Some(lo.checked_sub(1))
            }
        } else if hi > 0 && self.ts(hi - 1) == start {
            None
        } else {
            Some((hi < self.len()).then_some(hi))
        }
    }

    fn emit(&mut self, e: Option<usize>, ts: i64, is_value: bool) -> bool {
        if self.n == self.max {
            self.more = Some(if is_value {
                // Values with this timestamp already returned, on this
                // page and (when it started on that timestamp) before.
                let here = if self.run_ts == ts { self.run } else { 0 };
                let before = match self.resume {
                    Some(r) if r.ts == ts => r.skip as usize,
                    _ => 0,
                };
                Resume { ts, skip: (here + before) as u32 }
            } else {
                // Only the end bound is left: an empty range at the end.
                Resume { ts: self.end, skip: 0 }
            });
            return true;
        }
        self.n += 1;
        if is_value {
            if self.run_ts == ts {
                self.run += 1;
            } else {
                (self.run_ts, self.run) = (ts, 1);
            }
        }
        match e {
            Some(i) => (self.f)(self.rows.sample(i), self.rows.modification(i)),
            None => (self.f)(&bound_missing(ts), None),
        }
        false
    }

Explanation: course/solutions/11-history.md
```

How it works:

- **Validation.** Both times unspecified is an error; only one of them is allowed only with a `max`, otherwise "everything after start" would be unbounded.
- **Direction and range.** Forward reads `[start, end)` (or `[start, start]` when equal, or everything from start); reverse reads from `start` down to `end` exclusive (`(end, start]`), or everything up to `end` when only the end is set. The index range `[lo, hi)` is computed once with binary searches, and the walk is `lo..hi` or its reverse. `Rows::partition_point` takes its predicate as a generic `impl Fn`, not `&dyn Fn`, and the helpers of the read are `#[inline(always)]`: with a dynamic call at each step of the binary search, an empty read took 60 % longer. `raw_ranges_bounds_and_paging` covers each shape.
- **Resuming** replaces the first timestamp with the resume timestamp. The values at that timestamp that were already returned (`skip`) are skipped. `paging_over_equal_timestamps` stores three values at the same time and reads one per page: with a timestamp alone the second page would return the first value again, forever.
- **Counting the run.** `Page`'s `run_ts`/`run` count the values with the timestamp of the last one returned. When the page is full, the resume position is the timestamp of the next value and the number already returned with it: on this page (`here`) and, if this page itself started on that timestamp, on the previous pages too (`before`).
- **Bounds.** The start bound is the value just outside the range on the start side (before it when forward, after it when reverse), unless a value is exactly at the start time; it is emitted only on the first page. The end bound is the value just outside the other end. A missing bound is a placeholder with `BadBoundNotFound` at the bound's time. Bounds count towards `max`; a page that fills up just before the end bound resumes with an empty range at the end time, which emits only that bound.
- **Modified reads** use the same machinery over an index vector sorted by source timestamp (the log is in modification order), and pass the modification info to `f`. Bounds do not apply.
- **No copy.** `f` is called under the lock with references into the ring; `history_read` encodes each value directly into the response (about 10 ns per value for a raw read of 1 000 values, [History](../../docs/history.md)).

**Common mistakes:**

- Counting bounds in `skip`: the next page would skip a real value.
- Emitting the start bound again on a resumed page.

## Solution 11.4

**Values at given times** · [`History::read_at_time`](../../crates/fastua/src/history.rs#L604)

**Approach, step by step:**

1. Lock once; for each requested time, find the neighbours with `lower`.
2. Exact hit: return it. After the last value (no next neighbour): the last value, UncertainDataSubNormal with `INTERPOLATED` (stepped extrapolation). Before the first value: `BadNoData`.
3. Otherwise compute the value (sloped or stepped) and the status, adding `INTERPOLATED`.

```rust
pub fn read_at_time(&self, times: &[i64], stepped: bool) -> Vec<Sample> {
    let st = self.lock();
    let numeric = value::bits_as_f64(self.kind, 0).is_some();
    times
        .iter()
        .map(|&t| {
            let i = lower(&st.raw, t);
            if i < st.raw.len() && st.raw[i].source_ts == t {
                return st.raw[i].clone();
            }
            let prev = i.checked_sub(1).map(|p| &st.raw[p]);
            let next = st.raw.get(i);
            match (prev, next) {
                (Some(p), Some(n)) => {
                    let good = status::is_good(p.status) && status::is_good(n.status);
                    let code = if good { status::GOOD } else { status::UNCERTAIN_DATA_SUB_NORMAL };
                    let value = match (numeric && !stepped, value::variant_as_f64(&p.value), value::variant_as_f64(&n.value)) {
                        (true, Some(a), Some(b)) => {
                            let f = (t - p.source_ts) as f64 / (n.source_ts - p.source_ts) as f64;
                            value::variant_from_f64(self.kind, a + (b - a) * f).unwrap_or(Variant::Empty)
                        }
                        _ => p.value.clone(),
                    };
                    Sample { value, status: code | INTERPOLATED, source_ts: t, server_ts: t }
                }
                (Some(p), None) => Sample {
                    value: p.value.clone(),
                    status: status::UNCERTAIN_DATA_SUB_NORMAL | INTERPOLATED,
                    source_ts: t,
                    server_ts: t,
                },
                _ => Sample { value: Variant::Empty, status: status::BAD_NO_DATA, source_ts: t, server_ts: t },
            }
        })
        .collect()
}
```

How it works:

- **Exact hit**: `lower` finds the first value at `t` or later; if it is at `t`, it is returned as stored (with its own status, no Interpolated bit).
- **Between two values**: linear interpolation `a + (b − a) × (t − t₀) / (t₁ − t₀)`. `p.source_ts < t < n.source_ts`, so the division is never by zero. The result is converted back to the variable's type (`variant_from_f64` rounds integers). Non-numeric types repeat the previous value (stepped).
- **Status**: Good only if both neighbours are Good; a Bad or Uncertain neighbour makes the interpolated value `UncertainDataSubNormal`. `INTERPOLATED` (`0x0402`: InfoType DataValue and the Interpolated bit) tells the client the value was computed. The integration test checks the raw status `0x0402` for an interpolated Good value.
- **After the end**: the last value, Uncertain and Interpolated (stepped extrapolation). **Before the start**: `BadNoData`, since there is nothing to extrapolate from.
- One lock for all the times of the request; each time costs one binary search.

**Common mistakes:**

- Using the server timestamp for interpolation: history is ordered by source timestamp.

## Solution 11.5

**Updates, deletes and the modification log** · [`Store::log`](../../crates/fastua/src/history.rs#L138), [`History::update`](../../crates/fastua/src/history.rs#L672), [`History::delete_raw`](../../crates/fastua/src/history.rs#L695), [`History::delete_at`](../../crates/fastua/src/history.rs#L715)

**Approach, step by step:**

1. `log`: push the entry, evicting the oldest when full; set `rewrite` when persisting.
2. `update`: per value, find an existing value with the same timestamp; replace (log old) or insert (log new) according to the requested mode, with the right per-value status.
3. `delete_raw`: remove the range, logging each deleted value, or remove log entries when `modified`.
4. `delete_at`: remove the values at the given times, one status each.

```rust
fn log(&mut self, sample: Sample, kind: u32, user: &Arc<str>, now: i64) {
    self.rewrite |= self.journal.is_some();
    if self.modified.len() >= self.cap.max(1) {
        self.modified.pop_front();
    }
    self.modified.push_back(Modified { sample, time: now, kind, user: user.clone() });
}

pub fn update(&self, mode: u32, s: Sample, user: &Arc<str>, now: i64) -> u32 {
    let mut st = self.lock();
    let at = lower(&st.raw, s.source_ts);
    let exists = at < st.raw.len() && st.raw[at].source_ts == s.source_ts;
    match (mode, exists) {
        (UPDATE_INSERT, true) => status::BAD_ENTRY_EXISTS,
        (UPDATE_REPLACE, false) => status::BAD_NO_ENTRY_EXISTS,
        (UPDATE_REPLACE | UPDATE_UPDATE, true) => {
            let old = std::mem::replace(&mut st.raw[at], s);
            st.log(old, UPDATE_REPLACE, user, now);
            status::GOOD_ENTRY_REPLACED
        }
        (UPDATE_INSERT | UPDATE_UPDATE, false) => {
            st.log(s.clone(), UPDATE_INSERT, user, now);
            st.insert(s);
            status::GOOD_ENTRY_INSERTED
        }
        _ => status::BAD_HISTORY_OPERATION_INVALID,
    }
}

pub fn delete_raw(&self, modified: bool, start: i64, end: i64, user: &Arc<str>, now: i64) -> usize {
    let (a, b) = (start.min(end), start.max(end));
    let inside = |t: i64| if a == b { t == a } else { t >= a && t < b };
    let mut st = self.lock();
    if modified {
        let before = st.modified.len();
        st.modified.retain(|m| !inside(m.sample.source_ts));
        return before - st.modified.len();
    }
    let lo = lower(&st.raw, a);
    let hi = if a == b { upper(&st.raw, b) } else { lower(&st.raw, b) };
    let gone: Vec<Sample> = st.raw.drain(lo..hi).collect();
    let n = gone.len();
    for s in gone {
        st.log(s, UPDATE_DELETE, user, now);
    }
    n
}

pub fn delete_at(&self, ts: i64, user: &Arc<str>, now: i64) -> u32 {
    let mut st = self.lock();
    let at = lower(&st.raw, ts);
    if at < st.raw.len() && st.raw[at].source_ts == ts {
        let s = st.raw.remove(at).unwrap();
        st.log(s, UPDATE_DELETE, user, now);
        status::GOOD
    } else {
        status::BAD_NO_ENTRY_EXISTS
    }
}
```

How it works:

- **A table of four cases.** Matching on `(mode, exists)` writes the specification's rules as data: Insert needs a free timestamp, Replace an existing one, Update takes either. An unknown mode reaches the last arm.
- **What the log keeps.** For a replace, the value **before** the change, so that "read modified" can show what was overwritten; for an insert, the inserted value; for a delete, the deleted value. With the time of the change (`now`), its type and the user, that is the content of a HistoryModifiedData. `updates_and_deletes` reads the log back and finds the old value 2.0 of the replaced entry with `(2, UPDATE_REPLACE, "bob")`.
- **Timestamps** are matched on the source timestamp: "the value at T" in HistoryUpdate means the value whose SourceTimestamp is T.
- **Range deletion** uses the read conventions: `[start, end)`, or the values at exactly `start` when the two are equal; the order of the arguments does not matter. `drain(lo..hi)` removes the range in one operation; the deleted values are collected first because `st.log` needs `&mut st` too.
- **Deleting modified values** removes log entries; it is not itself logged.
- **Persistence.** `log` sets `rewrite` when the history is persisted: the file only appends values, so a change in the past is written by rewriting it on the next pass.
- **Audit.** `history_update` raises an AuditHistoryUpdate event for each operation (module 10), with the same user.

**Common mistakes:**

- Forgetting `rewrite`: the file on disk would still hold the old values after a restart.

## Solution 11.6

**Stateless continuation points** · [`cp_encode`](../../crates/fastua/src/history.rs#L733), [`cp_decode`](../../crates/fastua/src/history.rs#L743)

**Approach, step by step:**

1. `cp_encode`: `FH`, node hash (u32 LE), kind byte, `ts` (i64 LE), `skip` (u32 LE).
2. `cp_decode`: check length, prefix, hash and kind; read `ts` and `skip`.

```rust
fn cp_encode(node: &NodeId, kind: u8, r: Resume) -> Vec<u8> {
    let mut v = Vec::with_capacity(19);
    v.extend_from_slice(b"FH");
    v.extend_from_slice(&node_hash(node).to_le_bytes());
    v.push(kind);
    v.extend_from_slice(&r.ts.to_le_bytes());
    v.extend_from_slice(&r.skip.to_le_bytes());
    v
}

fn cp_decode(node: &NodeId, kind: u8, b: &[u8]) -> Result<Resume, u32> {
    let bad = status::BAD_CONTINUATION_POINT_INVALID;
    if b.len() != 19 || &b[..2] != b"FH" || b[2..6] != node_hash(node).to_le_bytes() || b[6] != kind {
        return Err(bad);
    }
    Ok(Resume {
        ts: i64::from_le_bytes(b[7..15].try_into().unwrap()),
        skip: u32::from_le_bytes(b[15..19].try_into().unwrap()),
    })
}
```

How it works:

- **The position is the state.** A raw read resumes from a timestamp and a skip count; a ring position would be invalidated by every write, a timestamp is not. So the whole state fits in the continuation point, and the server stores nothing: no per-session table, no limit to enforce (`MaxHistoryContinuationPoints` is advertised as 0, no limit), no timeout, and `releaseContinuationPoints` is a no-op that answers Good.
- **Binding.** The node hash and the kind of read (raw, modified, at time, processed, events) are checked, so a continuation point cannot be replayed on another node or for another kind of read: the integration test presents one for another variable and gets `BadContinuationPointInvalid`. The hash is not a security measure: a client can forge any position, which only lets it read what it could read anyway.
- **Values can change between pages.** A write between two pages is either after the resume timestamp (it is returned on a later page) or before it (it is not); paging never returns a value twice or loops.
- The event history (module 10) uses the same encoding with a sequence number in place of the timestamp (`CP_EVENTS`).

**Common mistakes:**

- Using big-endian for some fields: the whole format is little-endian.

## Solution 11.7

**History files** · [`read_file`](../../crates/fastua/src/persist.rs#L166), [`Persistence::write`](../../crates/fastua/src/persist.rs#L73)

**Approach, step by step:**

1. `read_file`: open (missing means rewrite); check the header (kind and key); read records until the end or a torn one; return values, modifications and the rewrite flag.
2. `write`: get the records with `take_for_disk`; for a rewrite, write header and all records to `.tmp`, sync, rename; for an append, open in append mode (header if new), write, sync; count records and request a rewrite past `2 × capacity + 1024`.

```rust
fn read_file(path: &Path, kind: u8, key: &str) -> (Vec<Sample>, Vec<Modified>, bool) {
    let Ok(data) = std::fs::read(path) else { return (Vec::new(), Vec::new(), true) };
    let head = header(kind, key);
    if !data.starts_with(&head) {
        if !data.is_empty() {
            crate::log!("history persistence: {} is not the history of {key}, replaced", path.display());
        }
        return (Vec::new(), Vec::new(), true);
    }
    let mut r = Reader::new(&data[head.len()..]);
    let (mut out, mut mods) = (Vec::new(), Vec::new());
    while r.remaining() > 0 {
        let rec = (|| {
            let tag = r.u8()?;
            let m = match tag {
                0 => None,
                1 => Some((r.i64()?, r.u32()?, r.str()?.unwrap_or("").into())),
                _ => return Err(crate::codec::DecodeError),
            };
            let s = Sample { source_ts: r.i64()?, server_ts: r.i64()?, status: r.u32()?, value: r.variant()? };
            Ok::<_, crate::codec::DecodeError>((s, m))
        })();
        match rec {
            Ok((s, None)) => out.push(s),
            Ok((sample, Some((time, kind, user)))) => mods.push(Modified { sample, time, kind, user }),
            Err(_) => {
                crate::log!("history persistence: {} ends with a torn record, dropped", path.display());
                return (out, mods, true);
            }
        }
    }
    (out, mods, false)
}
```

`write`:

```rust
self.buf.clear();
let mut w = Writer::new(&mut self.buf);
let mut n = 0usize;
let rewrite = h.take_for_disk(|s, m| {
    n += 1;
    match m {
        None => w.u8(0),
        Some(m) => {
            w.u8(1);
            w.i64(m.time);
            w.u32(m.kind);
            w.str(Some(&m.user));
        }
    }
    w.i64(s.source_ts);
    w.i64(s.server_ts);
    w.u32(s.status);
    w.variant(&s.value);
});
let records = self.records.entry(key.into()).or_default();
if rewrite {
    let mut head = header(h.kind(), key);
    head.extend_from_slice(&self.buf);
    let tmp = path.with_extension("tmp");
    let mut f = std::fs::File::create(&tmp)?;
    f.write_all(&head)?;
    f.sync_data()?;
    std::fs::rename(&tmp, path)?;
    *records = n;
} else if n > 0 {
    let mut f = std::fs::OpenOptions::new().append(true).open(path).or_else(|_| {
        let mut f = std::fs::File::create(path)?;
        f.write_all(&header(h.kind(), key))?;
        Ok::<_, std::io::Error>(f)
    })?;
    f.write_all(&self.buf)?;
    f.sync_data()?;
    *records += n;
}
if *records > 2 * h.capacity() + 1024 {
    h.request_rewrite();
}
Ok(())
```

How it works:

- **Format.** A header (`FUAH`, version, value kind, the key as a UA String), then records encoded with the UA Binary codec of module 1: no new serialisation format to get wrong. The header must match exactly: a file for another kind (the variable's type changed in the configuration) or another key (a hash collision) is ignored and replaced.
- **Torn records.** A crash in the middle of an append leaves a partial last record. Decoding stops at the first record that does not decode, keeps everything before it, and asks for a rewrite, which removes the torn bytes. Only that record is lost.
- **Append or rewrite.** Values only ever get appended, so the normal pass writes the journal at the end of the file: cost proportional to the new values. A HistoryUpdate changes the past, and the file is rewritten from the in-memory ring and log. The rewrite goes to a temporary file, synced, then renamed over the old one: at every moment, the path holds either the complete old file or the complete new one.
- **Compaction.** The ring evicts old values, but the file keeps them. When the file holds more than twice the capacity (plus a margin), the next pass rewrites it with only what is in memory.
- **Errors.** If writing fails (disk full), the values taken from the journal may be missing from the file; `pass` then requests a rewrite, which writes everything once the disk works again.
- **Encoding under the lock.** `take_for_disk` runs the closure under the history lock and empties the journal; the I/O happens after the lock is released, from `self.buf`, so writers never wait for the disk.
- `file_round_trip_and_torn_record` builds a file by hand (three values and a modification), reads it back, checks that another kind or key is refused, and cuts the last 3 bytes to check the torn-record recovery. `history_survives_a_restart` writes values, stops the server, starts another on the same directory and reads them back.

**Common mistakes:**

- Forgetting the header when creating the file in append mode.
