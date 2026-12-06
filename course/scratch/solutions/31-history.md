# Solution — Step 31, history and persistence

[Statement](../steps/31-history.md) · Reference code: fastua's [`history.rs`](../../../crates/fastua/src/history.rs), [`persist.rs`](../../../crates/fastua/src/persist.rs), and the history hooks of [`value.rs`](../../../crates/fastua/src/value.rs). The quotes keep the one-line mentions of step 32 (`Details::Processed`, `read_processed`, `CP_PROCESSED`).

## Solution 31.1 — The history of a cell

[`History::stage`](../../../crates/fastua/src/history.rs#L443) · [`History::drain`](../../../crates/fastua/src/history.rs#L395) · [`ValueCell::set_history`](../../../crates/fastua/src/value.rs#L278) · [`ValueCell::stage_history`](../../../crates/fastua/src/value.rs#L508)

**Approach, step by step:**

1. The producer side, `stage`: called by the cell's writer while it holds the seqlock; four plain stores into the slot, then publish.
2. The consumer side, `drain`: called with the store's mutex held, by a writer that filled half the buffer or by any reader.
3. The cell: one bit of `hooks` says whether to stage; the `History` itself lives in the cell's extras, allocated once.

```rust
pub(crate) fn stage(&self, bits: u64, status: u32, source_ts: i64, server_ts: i64) -> bool {
    let t = self.stage.tail.load(Ordering::Relaxed);
    let mut used = t.wrapping_sub(self.stage.head.load(Ordering::Acquire)) as usize;
    if used >= STAGE {
        self.flush();
        used = 0;
    }
    // SAFETY: the slot at `tail` is free (head is less than STAGE
    // behind) and only this producer writes it.
    unsafe { *self.stage.slots[t as usize % STAGE].get() = Staged { bits, status, source_ts, server_ts } };
    self.stage.tail.store(t.wrapping_add(1), Ordering::Release);
    used + 1 >= STAGE / 2
}
```

```rust
fn drain(&self, st: &mut Store) {
    let h = self.stage.head.load(Ordering::Relaxed);
    let t = self.stage.tail.load(Ordering::Acquire);
    if h == t {
        return;
    }
    // SAFETY: slots in [head, tail) are published and not reused until
    // `head` moves past them.
    let slot = |i: u32| unsafe { *self.stage.slots[i as usize % STAGE].get() };
    let kind = self.kind;
    let sample = move |s: Staged| Sample {
        value: value::from_bits(kind, s.bits),
        status: s.status,
        source_ts: s.source_ts,
        server_ts: s.server_ts,
    };
    let n = t.wrapping_sub(h) as usize;
    // Usual case: timestamps in order after the newest value. Make room
    // once and append the batch.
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
        let skip = excess - keep_from; // more staged values than capacity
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

```rust
pub fn set_history(&self, capacity: Option<usize>) {
    match capacity {
        Some(cap) => {
            self.extras().history.get_or_init(|| History::new(self.kind, cap)).set_capacity(cap);
            self.hooks.fetch_or(HOOK_HISTORY, Ordering::Release);
        }
        None => {
            self.hooks.fetch_and(!HOOK_HISTORY, Ordering::Release);
        }
    }
}

fn stage_history(&self, bits: u64, status: u32, source_ts: i64, server_ts: i64) -> bool {
    match self.extras_get().and_then(|x| x.history.get()) {
        Some(h) => h.stage(bits, status, source_ts, server_ts),
        None => false,
    }
}
```

**How it works:** `stage` reads `head` with Acquire: the consumer's Release store of `head` guarantees that it has finished reading the slots it frees, so the producer may overwrite them. If the buffer is full (a reader has not drained for 64 writes) the producer flushes itself, under the mutex: it is the slow path, at most once per 64 writes. It returns true at half full so the writer flushes after releasing the cell (`run_inline_hooks` in step 15's `write`): the lock is never taken while the cell is held. `drain` checks whether the batch is in order after the newest stored value, which is the normal case for a live variable: then it drops the excess from the front once and extends the back once; out-of-order values (a client writing with old source timestamps) go through `push_new`, a binary search and an insert each. `set_history(None)` only clears the hook: the `History` stays in the `OnceLock`, so a reload that turns history off and on again keeps the data.

**Common mistakes:** a `Relaxed` store of `tail` (the consumer could see the new tail before the slot's contents); flushing inside `stage` whenever it returns true (the writer still holds the cell); allocating the `History` in `ValueCell::new` for every variable (a 64-slot stage is ~2 KB; with 100 000 variables that is 200 MB for nothing).

## Solution 31.2 — Raw, modified and at-time reads

[`Direction::of`](../../../crates/fastua/src/history.rs#L187) · [`History::read_raw_with`](../../../crates/fastua/src/history.rs#L561) · [`Page::emit`](../../../crates/fastua/src/history.rs#L329) · [`History::read_at_time`](../../../crates/fastua/src/history.rs#L604)

```rust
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
```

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
```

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
                    let value = match (
                        numeric && !stepped,
                        value::variant_as_f64(&p.value),
                        value::variant_as_f64(&n.value),
                    ) {
                        (true, Some(a), Some(b)) => {
                            let f = (t - p.source_ts) as f64 / (n.source_ts - p.source_ts) as f64;
                            value::variant_from_f64(self.kind, a + (b - a) * f).unwrap_or(Variant::Empty)
                        }
                        _ => p.value.clone(),
                    };
                    Sample { value, status: code | INTERPOLATED, source_ts: t, server_ts: t }
                }
                // After the last value: stepped extrapolation.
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

**How it works:** `Rows` hides whether the read walks the raw values or the modified log: both are sorted by source timestamp, so the same binary searches (`index_range`, `start_bound`) and the same `Page` serve both. The page counts what it returned and, when it is full, records where the next page starts: the timestamp of the first entry it could not return, and how many values with that timestamp were already returned (on this page and on the pages before, when the run of equal timestamps started earlier). A missing bound is a synthetic sample (`bound_missing`) with Bad_BoundNotFound at the bound's time. `read_at_time` uses the same `lower` search per requested time; `variant_from_f64` (step 15) turns the interpolated `f64` back into the variable's type.

**Common mistakes:** taking the end bound from `hi` in a reverse read (in reverse, the value outside the range on the end side is the one before `lo`); interpolating Booleans or Strings (stepped: the previous value).

## Solution 31.3 — The HistoryRead service

[`history_read`](../../../crates/fastua/src/history.rs#L927) · [`read_node`](../../../crates/fastua/src/history.rs#L1027) · [`cp_encode`](../../../crates/fastua/src/history.rs#L733) · [`write_events`](../../../crates/fastua/src/history.rs#L1216)

```rust
pub(crate) fn history_read(ctx: &mut Ctx, h: &RequestHeader, r: &mut Reader, w: &mut Writer) -> SResult {
    let _session = session(ctx, h, true)?;
    let (type_id, _enc, body) = r.extension_object_raw().map_err(decode_err)?;
    let ts = match r.u32().map_err(decode_err)? {
        0 => (true, false),
        1 => (false, true),
        2 => (true, true),
        _ => return Err(status::BAD_TIMESTAMPS_TO_RETURN_INVALID),
    };
    let release = r.bool().map_err(decode_err)?;
    // NodeId (2) + range (4) + encoding (6) + continuation point (4).
    let n = r.length(16).map_err(decode_err)?.unwrap_or(0);
    if n == 0 {
        return Err(status::BAD_NOTHING_TO_DO);
    }
    check_count(ctx, n)?;
    let details = parse_details(&type_id, body)?;
    if let Details::Processed(q) = &details {
        if q.aggregates.len() != n {
            return Err(status::BAD_AGGREGATE_LIST_MISMATCH);
        }
    }
    let space = ctx.server.store.cached(ctx.space);
    let params = ReadParams { details: &details, ts, release };
    begin(w, ids::HISTORY_READ_RESPONSE, h);
    w.i32(n as i32);
    let mut buf = Buffers::default();
    for node_index in 0..n {
        let id = r.node_id().map_err(decode_err)?;
        let range = r.str().map_err(decode_err)?;
        let (_, encoding) = r.qualified_name_ref().map_err(decode_err)?;
        let cp = r.bytes().map_err(decode_err)?.filter(|b| !b.is_empty());
        let range = match range.filter(|x| !x.is_empty()).map(crate::services::parse_range) {
            None => None,
            Some(Ok(r)) => Some(r),
            Some(Err(true)) => {
                write_node_result(w, Err(status::BAD_INDEX_RANGE_INVALID), &buf.body);
                continue;
            }
            Some(Err(false)) => Some((usize::MAX, usize::MAX)),
        };
        let node = NodeToRead { index: node_index, id: &id, range, encoding, cp };
        let result = read_node(space, &params, &node, &mut buf);
        write_node_result(w, result, &buf.body);
    }
    w.empty_array(); // diagnosticInfos
    Ok(())
}
```

```rust
fn read_node(
    space: &crate::address_space::AddressSpace,
    p: &ReadParams,
    node: &NodeToRead,
    buf: &mut Buffers,
) -> Result<NodeResult, u32> {
    if let Details::Events(q) = p.details {
        return read_events(space, node.id, q, node.cp, p.release, &mut buf.body);
    }
    let hist = history_of(space, node.id, ACCESS_HISTORY_READ)?;
    if node.encoding.is_some_and(|e| !e.is_empty()) {
        return Err(status::BAD_DATA_ENCODING_UNSUPPORTED);
    }
    let kind = match p.details {
        Details::Raw(q) if q.modified => CP_MODIFIED,
        Details::Raw(_) => CP_RAW,
        Details::AtTime { .. } => CP_AT_TIME,
        Details::Processed(_) => CP_PROCESSED,
        Details::Events(_) => CP_EVENTS,
    };
    let resume = node.cp.map(|b| cp_decode(node.id, kind, b)).transpose()?;
    if p.release {
        return Ok((status::GOOD, None, None));
    }
    let more = match p.details {
        Details::Raw(q) => return read_raw(hist, q, resume, node, p.ts, buf),
        Details::AtTime { times, stepped } => read_at_time(hist, times, *stepped, resume, node, p.ts, &mut buf.body),
        Details::Processed(q) => read_processed(hist, q, resume, node, p.ts, &mut buf.body)?,
        Details::Events(_) => unreachable!(),
    };
    Ok((status::GOOD, more.map(|m| cp_encode(node.id, kind, m)), Some(ids::HISTORY_DATA_ENCODING)))
}
```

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
```

```rust
fn write_events(
    h: &crate::events::EventHistory,
    q: &EventQuery,
    resume: Option<Resume>,
    w: &mut Writer,
    count: &mut usize,
) -> Option<u64> {
    let max = if q.max == 0 { MAX_RETURN_VALUES } else { q.max.min(MAX_RETURN_VALUES) };
    let reverse = q.reverse();
    let (first, next) = (h.first(), h.next);
    // Events dropped from the history since the continuation point was
    // handed out are skipped.
    let mut seq = match resume {
        Some(r) => (r.ts as u64).clamp(first, next),
        None if reverse => next,
        None => first,
    };
    loop {
        let ev = if reverse {
            if seq == first {
                return None;
            }
            seq -= 1;
            &h.events[(seq - first) as usize]
        } else {
            if seq == next {
                return None;
            }
            seq += 1;
            &h.events[(seq - 1 - first) as usize]
        };
        if q.in_range(event_time(ev)) && q.filter.matches(ev) {
            q.filter.write_fields(ev, w);
            *count += 1;
            if *count == max {
                // The last one returned: resume after it.
                let at_end = if reverse { seq == first } else { seq == next };
                let limited = q.max != 0 && q.max <= MAX_RETURN_VALUES && (q.start == 0 || q.end == 0);
                return (!at_end && !limited).then_some(seq);
            }
        }
    }
}
```

**How it works:** the details are parsed once per request; the nodes are read one by one into reused buffers (`Buffers`), and each result is written as soon as it is known. `write_node_result` wraps the body in an ExtensionObject whose type is the result's encoding (HistoryData, HistoryModifiedData or HistoryEvent). A continuation point is 19 bytes: a tag, a hash of the node, the kind of read, the resume timestamp and the skip count; `cp_decode` refuses any other shape, so a client cannot make the server read at an arbitrary position of another node. The event history is a `VecDeque<Arc<Event>>` with a running sequence number (`next`): a continuation point is a sequence number, clamped to what is still kept when it comes back.

**Common mistakes:** answering the whole request with a fault for one bad node (per node errors are per node, §1.2); reading the event history without the bus's history lock (`history_with` holds it for the whole page).

## Solution 31.4 — HistoryUpdate

[`history_update`](../../../crates/fastua/src/history.rs#L1281) · [`Updater::update_data`](../../../crates/fastua/src/history.rs#L1344) · [`History::update`](../../../crates/fastua/src/history.rs#L672) · [`audit_history_update`](../../../crates/fastua/src/history.rs#L1425)

```rust
fn update_data(&self, b: &mut Reader, report: &mut Option<AuditReport>) -> Result<(u32, Vec<u32>), u32> {
    let bad = |_| status::BAD_HISTORY_OPERATION_INVALID;
    let id = b.node_id().map_err(bad)?;
    let mode = b.u32().map_err(bad)?;
    let values = b.array(1, |r| r.data_value()).map_err(bad)?;
    if self.audit {
        let fields = vec![
            (HISTORY_VALUE_UPDATED_NODE, Variant::NodeId(Box::new(id.clone()))),
            (HISTORY_PERFORM_INSERT_REPLACE, Variant::Int32(mode as i32)),
        ];
        *report = Some((AUDIT_HISTORY_VALUE_UPDATE_EVENT_TYPE, id.clone(), fields));
    }
    let hist = check_update(self.space, &id, self.can_write)?;
    if !(UPDATE_INSERT..=UPDATE_UPDATE).contains(&mode) {
        return Err(status::BAD_HISTORY_OPERATION_INVALID);
    }
    let ops = values
        .into_iter()
        .map(|dv| {
            let Some(src) = dv.source_timestamp else {
                return status::BAD_INVALID_TIMESTAMP_ARGUMENT;
            };
            let value = dv.value.unwrap_or_default();
            if value.type_id() != hist.kind() && !matches!(value, Variant::Empty) {
                return status::BAD_TYPE_MISMATCH;
            }
            let sample = Sample {
                value,
                status: dv.status.unwrap_or(status::GOOD),
                source_ts: src,
                server_ts: dv.server_timestamp.unwrap_or(self.now),
            };
            hist.update(mode, sample, &self.user, self.now)
        })
        .collect();
    Ok((status::GOOD, ops))
}
```

```rust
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
```

```rust
fn audit_history_update(
    server: &crate::server::Server,
    s: &Arc<crate::server::Session>,
    space: &crate::address_space::AddressSpace,
    type_id: &NodeId,
    (ty, node, fields): AuditReport,
    code: u32,
    ops: &[u32],
) {
    let ok = status::is_good(code) && ops.iter().all(|&c| status::is_good(c));
    let name = space.get(&node).map_or_else(|| node.to_string(), |n| n.browse_name.name.to_string());
    let message = format!("History update of {name}{}", if ok { "" } else { " failed" });
    // The DataType of the details: its binary encoding id minus 2
    // (UpdateDataDetails 680/682, DeleteRawModifiedDetails 686/688, ...).
    let param = Variant::NodeId(Box::new(NodeId::ns0(type_id.as_ns0().unwrap_or(2) - 2)));
    server.audit_event(ty, s, (node, &name), &message, ok, |mut e| {
        e = e.with(HISTORY_PARAMETER_DATA_TYPE_ID, param);
        for (decl, v) in fields {
            e = e.with(decl, v);
        }
        e
    });
}
```

**How it works:** `Updater` gathers what every details structure of the request shares: the snapshot, the session's write right, its user name (without the `user:` prefix of step 26's identities), whether to audit (decided once), the time. The audit report is filled **before** `check_update`, so a refused update still raises its event with Status false. `update` finds the position with one binary search and decides with a `match` on (mode, exists) that mirrors §1.3's table; the modified log records the old sample for a replace. `audit_history_update` derives ParameterDataTypeId from the details' encoding id (DataType id = binary encoding id − 2 for these types).

**Common mistakes:** checking the type with `value.type_id() != kind` for an empty value (a DataValue without a value is a valid "no value" sample: let `Variant::Empty` through); taking the history's lock once per value of an UpdateDataDetails *and* holding a reference into it across values.

## Solution 31.5 — Persistence

[`Persistence::pass`](../../../crates/fastua/src/persist.rs#L52) · [`Persistence::write`](../../../crates/fastua/src/persist.rs#L73) · [`read_file`](../../../crates/fastua/src/persist.rs#L166)

```rust
pub fn pass(&mut self, space: &AddressSpace) {
    for node in &space.nodes {
        let crate::address_space::NodeKind::Variable { value: ValueSource::Cell(cell), .. } = &node.kind else {
            continue;
        };
        let Some(h) = cell.history() else { continue };
        let key = key(space, &node.id);
        let path = self.dir.join(format!("{:016x}.fh", fnv1a(key.as_bytes())));
        if !h.persisting() {
            let (restored, modified, rewrite) = read_file(&path, h.kind(), &key);
            self.records.insert(key.clone().into(), restored.len() + modified.len());
            h.start_persisting(restored, modified, rewrite);
        }
        if let Err(e) = self.write(h, &path, &key) {
            crate::log!("history persistence: {}: {e}", path.display());
            // What was taken may be missing from the file.
            h.request_rewrite();
        }
    }
}
```

```rust
fn write(&mut self, h: &History, path: &Path, key: &str) -> std::io::Result<()> {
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
    // Evicted values pile up in the file: compact it next pass.
    if *records > 2 * h.capacity() + 1024 {
        h.request_rewrite();
    }
    Ok(())
}
```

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

**How it works:** `pass` walks the snapshot's nodes; the first time it meets a historized cell, it restores the file into it (`start_persisting` turns the journal on). Each pass then calls `take_for_disk`, which encodes, under the history's lock, either the journal (new values since the last pass) or everything (when a rewrite is due), into `self.buf`; the file I/O happens after the lock is released. An append opens the file in append mode and syncs its data; a rewrite writes a temporary file, syncs it and renames it over the old one. `records` counts what each file holds: values that the ring evicted are still in the file, so after twice the capacity the next pass compacts it. `read_file` decodes record by record; the first one that does not decode ends the file, and the history is marked for a rewrite.

**Common mistakes:** restoring a file into a variable whose type changed in the configuration (the header holds the kind: a mismatch starts empty); calling `sync_all` per record (one sync per pass is what makes a pass cost ~85 ns per value and not milliseconds).

## When you are done — the answer

fastua's continuation point says "resume at 10:00:10, after 0 values with that timestamp" (the timestamp of the first value of the next page). The second call searches the ring again for that timestamp: values dropped from the front of the ring or deleted at 10:00:05 do not matter, they were before; new values recorded after 11:00 are outside the range. The client gets the next ten values from 10:00:10 on, exactly as if nothing had happened, as long as 10:00:10 is still in the ring. A continuation point that held an index into the ring would point ten positions further than it should once the ring dropped values at its front (a full ring drops one per new value): the second page would skip values, or after the delete, shift by one and skip a value; it could even point past the end. Positions in a changing collection are not stable; keys (here timestamps, with a skip count for duplicates) are.

## Going further

- Main course: [module 11](../../modules/11-history.md), exercises on `read_raw_with`, `drain` and `update`.
- Read fastua's [`tests/history.rs`](../../../crates/fastua/tests/history.rs): the same scenarios, with the processed reads of step 32.
- The persistence pass syncs each file. With 10 000 historized variables, that is 10 000 `fsync`s per pass. How would you batch them (one log file for all variables, compacted per variable)? What would a crash then cost, and what would a restart have to read?
