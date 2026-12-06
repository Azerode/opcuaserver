# Solution — Step 32, aggregates

[Statement](../steps/32-aggregates.md) · Reference code: fastua's [`aggregates.rs`](../../../crates/fastua/src/aggregates.rs), `read_processed` in [`history.rs`](../../../crates/fastua/src/history.rs), the aggregate items of [`subscription/item.rs`](../../../crates/fastua/src/subscription/item.rs) and [`subscription/mod.rs`](../../../crates/fastua/src/subscription/mod.rs).

## Solution 32.1 — Intervals, configuration, the list of functions

[`intervals`](../../../crates/fastua/src/aggregates.rs#L201) · [`Config::revise`](../../../crates/fastua/src/aggregates.rs#L154) · [`accepts`](../../../crates/fastua/src/aggregates.rs#L125)

```rust
pub fn intervals(start: i64, end: i64, interval_ms: f64) -> impl Iterator<Item = (i64, i64, bool, i64)> {
    let (lo, hi, reverse) = if start <= end { (start, end, false) } else { (end, start, true) };
    let span = hi - lo;
    let step = (interval_ms * 10_000.0) as i64;
    let step = if step <= 0 || step >= span { span.max(1) } else { step };
    let count = if span == 0 { 0 } else { (span + step - 1) / step };
    (0..count).map(move |k| {
        if reverse {
            // Intervals start at StartTime and go back in time.
            let e = hi - k * step;
            let s = (e - step).max(lo);
            (s, e, e - s < step, e)
        } else {
            let s = lo + k * step;
            let e = (s + step).min(hi);
            (s, e, e - s < step, s)
        }
    })
}
```

```rust
pub fn revise(self) -> Result<Config, u32> {
    if self.use_server_defaults {
        return Ok(Config::default());
    }
    if self.percent_bad > 100
        || self.percent_good > 100
        || (self.percent_good as u16 + self.percent_bad as u16) < 100
    {
        return Err(status::BAD_AGGREGATE_CONFIGURATION_REJECTED);
    }
    Ok(self)
}

pub fn accepts(agg: u32, kind: u8) -> bool {
    let numeric = value::bits_as_f64(kind, 0).is_some() || kind == builtin::BOOLEAN;
    numeric || !numeric_only(agg) && !matches!(agg, id::DURATION_IN_STATE_ZERO | id::DURATION_IN_STATE_NON_ZERO)
}
```

**How it works:** `intervals` works in ticks (100 ns): the step is `interval_ms * 10_000`, rounded down, and a step of 0 or larger than the span gives one interval. The iterator is lazy and `Copy`-cheap: a processed read skips the intervals of earlier pages with `skip(from)` without computing them. In reverse, interval `k` ends at `start − k × step`, the last one is clipped at the end time, and the timestamp of each result is its end, the side nearer to the requested start. `revise` replaces the client's configuration by the server's when it asks for the defaults, whatever else it sent.

**Common mistakes:** counting intervals with a float division (`(span as f64 / step as f64).ceil()` can be off by one at exact multiples); timestamping reverse intervals at their start.

## Solution 32.2 — Values at a time and quality

[`Calc::at`](../../../crates/fastua/src/aggregates.rs#L646) · [`Calc::share_status`](../../../crates/fastua/src/aggregates.rs#L628) · [`Calc::good_values`](../../../crates/fastua/src/aggregates.rs#L597)

```rust
fn at(&self, t: i64) -> Option<(Variant, u32, bool)> {
    // before, values, after: sorted by time; binary search, then walk
    // to the nearest good values.
    let w = self.w;
    let b = w.before.is_some() as usize;
    let n = b + w.values.len() + w.after.is_some() as usize;
    let get = |i: usize| -> &Sample {
        if i < b {
            w.before.unwrap()
        } else if i - b < w.values.len() {
            &w.values[i - b]
        } else {
            w.after.unwrap()
        }
    };
    let (mut lo, mut hi) = (0, n);
    while lo < hi {
        let mid = (lo + hi) / 2;
        if get(mid).source_ts < t {
            lo = mid + 1;
        } else {
            hi = mid;
        }
    }
    let mut j = lo;
    while j < n && get(j).source_ts == t {
        let s = get(j);
        if self.counts_as_good(s.status) {
            return Some((s.value.clone(), s.status, true));
        }
        j += 1;
    }
    let good = |i: &usize| self.counts_as_good(get(*i).status);
    let next = (j..n).find(good).map(get);
    let mut before_t = (0..j).rev().filter(good).map(get);
    let prev = before_t.next();
    let prev2 = before_t.next();
    let p = prev?;
    let pf = value::variant_as_f64(&p.value);
    match next {
        Some(n) if !self.stepped => {
            let (a, b) = (pf?, value::variant_as_f64(&n.value)?);
            let f = (t - p.source_ts) as f64 / (n.source_ts - p.source_ts) as f64;
            let v = value::variant_from_f64(self.kind, a + (b - a) * f)?;
            Some((v, worse(p.status, n.status) & 0xFFFF_0000, false))
        }
        Some(_) => Some((p.value.clone(), p.status & 0xFFFF_0000, false)),
        None => {
            // Extrapolation past the last value.
            let v = match (self.cfg.sloped_extrapolation && !self.stepped, prev2) {
                (true, Some(q)) => {
                    let (a, b) = (value::variant_as_f64(&q.value)?, pf?);
                    let f = (t - q.source_ts) as f64 / (p.source_ts - q.source_ts) as f64;
                    value::variant_from_f64(self.kind, a + (b - a) * f)?
                }
                _ => p.value.clone(),
            };
            Some((v, status::UNCERTAIN_DATA_SUB_NORMAL, false))
        }
    }
}
```

```rust
fn good_values(&self) -> impl Iterator<Item = (i64, f64, u32)> + Clone + '_ {
    self.w.values.iter().filter(|s| self.counts_as_good(s.status)).filter_map(|s| {
        let f = value::variant_as_f64(&s.value).or(if let Variant::Boolean(b) = s.value {
            Some(b as u8 as f64)
        } else {
            None
        })?;
        Some((s.source_ts, f, s.status))
    })
}

fn share_status(&self, good: f64, total: f64) -> u32 {
    if total <= 0.0 {
        return status::GOOD;
    }
    let pct_good = 100.0 * good / total;
    if pct_good >= self.cfg.percent_good as f64 {
        status::GOOD
    } else if 100.0 - pct_good >= self.cfg.percent_bad as f64 {
        0x8000_0000 // Bad
    } else {
        status::UNCERTAIN_DATA_SUB_NORMAL
    }
}
```

**How it works:** `at` treats `before`, `values` and `after` as one sorted sequence through the `get` closure, so the binary search and the walks to the nearest good values do not build a `Vec`. An exact good raw value wins; otherwise the nearest good values on each side give a sloped interpolation for numbers, a stepped one otherwise; the result's status is the worse of the two neighbours, with the info bits cleared (`& 0xFFFF_0000`). After the last good value, the value is extrapolated (held, or along the last two values with `sloped_extrapolation`) and Uncertain. `good_values` turns Booleans into 0 and 1 so that Average, Minimum and DurationInState work on them. `share_status` implements §1.4: Good, Bad (`0x8000_0000`, the generic Bad), or UncertainDataSubNormal.

**Common mistakes:** binary searching `values` only (a time before the first value of the interval must still find `before`); keeping the Interpolated bit of a neighbour in the result's status.

## Solution 32.3 — The aggregate families

[`compute`](../../../crates/fastua/src/aggregates.rs#L245) · [`Calc::extreme`](../../../crates/fastua/src/aggregates.rs#L517) · [`Calc::area`](../../../crates/fastua/src/aggregates.rs#L712) · [`Calc::statistics`](../../../crates/fastua/src/aggregates.rs#L457)

```rust
pub fn compute(agg: u32, kind: u8, stepped: bool, cfg: &Config, iv: Interval, w: &Window) -> Sample {
    let stepped = stepped || value::bits_as_f64(kind, 0).is_none();
    let c = Calc { kind, stepped, cfg, start: iv.start, end: iv.end, w };
    let o = Out { kind, ts: iv.ts, partial_bit: if iv.partial { PARTIAL } else { 0 } };
    match agg {
        id::INTERPOLATIVE => o.bound(c.at(iv.start)),
        id::AVERAGE => c.average(&o),
        id::TIME_AVERAGE | id::TOTAL | id::TIME_AVERAGE2 | id::TOTAL2 => c.time_average_or_total(agg, &o),
        id::MINIMUM
        | id::MAXIMUM
        | id::MINIMUM_ACTUAL_TIME
        | id::MAXIMUM_ACTUAL_TIME
        | id::RANGE
        | id::MINIMUM2
        | id::MAXIMUM2
        | id::MINIMUM_ACTUAL_TIME2
        | id::MAXIMUM_ACTUAL_TIME2
        | id::RANGE2 => c.minimum_maximum_range(agg, &o),
        id::ANNOTATION_COUNT => o.calculated(Variant::Int32(0), status::GOOD),
        id::COUNT => c.count(&o),
        id::DURATION_IN_STATE_ZERO | id::DURATION_IN_STATE_NON_ZERO => c.duration_in_state(agg, &o),
        id::NUMBER_OF_TRANSITIONS => c.number_of_transitions(&o),
        id::START | id::END => c.start_or_end(agg, &o),
        id::DELTA => c.delta(&o),
        id::START_BOUND => o.bound(c.at(iv.start)),
        id::END_BOUND => o.bound(c.at(iv.end)),
        id::DELTA_BOUNDS => c.delta_bounds(&o),
        id::DURATION_GOOD..=id::PERCENT_BAD => c.quality_duration(agg, &o),
        id::WORST_QUALITY | id::WORST_QUALITY2 => c.worst_quality(agg, &o),
        id::STANDARD_DEVIATION_SAMPLE..=id::VARIANCE_POPULATION => c.statistics(agg, &o),
        _ => o.with_status(Variant::Empty, status::BAD_AGGREGATE_NOT_SUPPORTED),
    }
}
```

```rust
fn extreme(&self, agg: u32) -> Option<Extreme> {
    let range = matches!(agg, id::RANGE | id::RANGE2);
    let minimum = matches!(agg, id::MINIMUM | id::MINIMUM_ACTUAL_TIME | id::MINIMUM2 | id::MINIMUM_ACTUAL_TIME2);
    let actual = matches!(
        agg,
        id::MINIMUM_ACTUAL_TIME | id::MAXIMUM_ACTUAL_TIME | id::MINIMUM_ACTUAL_TIME2 | id::MAXIMUM_ACTUAL_TIME2
    );
    let with_bounds = matches!(
        agg,
        id::MINIMUM2 | id::MAXIMUM2 | id::MINIMUM_ACTUAL_TIME2 | id::MAXIMUM_ACTUAL_TIME2 | id::RANGE2
    );
    if !with_bounds {
        // One pass, no allocation: extremes, first time and count of each.
        // NaN has no order: it is left out (all NaN is BadNoData).
        let mut it = self.good_values().filter(|v| !v.1.is_nan());
        let (t0, f0, _) = it.next()?;
        let (mut min, mut tmin, mut nmin, mut max, mut tmax, mut nmax) = (f0, t0, 1, f0, t0, 1);
        for (t, f, _) in it {
            if f < min {
                (min, tmin, nmin) = (f, t, 1);
            } else if f == min {
                nmin += 1;
            }
            if f > max {
                (max, tmax, nmax) = (f, t, 1);
            } else if f == max {
                nmax += 1;
            }
        }
        if range {
            return Some(Extreme { value: max - min, at: None, multi: false });
        }
        let (value, at, hits) = if minimum { (min, tmin, nmin) } else { (max, tmax, nmax) };
        return Some(Extreme { value, at: actual.then_some(at), multi: hits > 1 });
    }
    let mut pts = self.points_with_bounds();
    pts.retain(|p| !p.1.is_nan());
    if pts.is_empty() {
        return None;
    }
    let min = pts.iter().map(|p| p.1).fold(f64::INFINITY, f64::min);
    let max = pts.iter().map(|p| p.1).fold(f64::NEG_INFINITY, f64::max);
    if range {
        return Some(Extreme { value: max - min, at: None, multi: false });
    }
    let value = if minimum { min } else { max };
    let hits: Vec<i64> = pts.iter().filter(|p| p.1 == value).map(|p| p.0).collect();
    Some(Extreme { value, at: actual.then(|| hits[0]), multi: hits.len() > 1 })
}
```

```rust
fn area(&self, only_good: bool) -> Option<(f64, f64, u32)> {
    let first = match self.at(self.start) {
        Some((v, st, _)) => Some((self.start, value::variant_as_f64(&v)?, self.counts_as_good(st))),
        None => None,
    };
    let last = match self.at(self.end) {
        Some((v, st, _)) => Some((self.end, value::variant_as_f64(&v)?, self.counts_as_good(st))),
        None => None,
    };
    let inner = self.w.values.iter().filter_map(|s| {
        let good = self.counts_as_good(s.status);
        if !good && !only_good {
            return None;
        }
        match value::variant_as_f64(&s.value) {
            Some(f) => Some((s.source_ts, f, good)),
            None if !good => Some((s.source_ts, 0.0, false)),
            None => None,
        }
    });
    // Trapezoids between consecutive points, without collecting them.
    let (mut area, mut dur, mut count) = (0.0, 0.0, 0usize);
    let mut prev: Option<(i64, f64, bool)> = None;
    for b in first.into_iter().chain(inner).chain(last) {
        count += 1;
        if let Some(a) = prev {
            let dt = (b.0 - a.0) as f64 / 10_000_000.0;
            if dt > 0.0 && !(only_good && !a.2) {
                let h = if self.stepped || (only_good && !b.2) { a.1 } else { (a.1 + b.1) / 2.0 };
                area += h * dt;
                dur += dt;
            }
        }
        prev = Some(b);
    }
    if count < 2 {
        return None;
    }
    let total = self.span_s();
    let (good_ms, _) = self.quality_durations();
    let st = self.share_status(good_ms, total * 1000.0);
    Some((area, if only_good { dur } else { total }, st))
}
```

```rust
fn statistics(&self, agg: u32, o: &Out) -> Sample {
    let good = self.good_values();
    let sample = matches!(agg, id::STANDARD_DEVIATION_SAMPLE | id::VARIANCE_SAMPLE);
    let (sum, n) = good.clone().fold((0.0, 0usize), |(s, n), v| (s + v.1, n + 1));
    if n == 0 || (sample && n < 2) {
        return o.no_data();
    }
    let mean = sum / n as f64;
    let ss: f64 = good.map(|s| (s.1 - mean).powi(2)).sum();
    let var = ss / if sample { (n - 1) as f64 } else { n as f64 };
    let v = if matches!(agg, id::STANDARD_DEVIATION_SAMPLE | id::STANDARD_DEVIATION_POPULATION) {
        var.sqrt()
    } else {
        var
    };
    o.calculated(Variant::Double(v), self.count_status())
}
```

**How it works:** `compute` is a table: one arm per family, ranges of ids where they are contiguous. `extreme` without bounds is one fold that keeps both extremes, their first times and their counts: Minimum, Maximum, their ActualTime versions, Range and MultiValue all come from it. `area` walks the points (the value at the start, the good raw values, the value at the end) as one chained iterator and sums trapezoids (or rectangles when stepped) without collecting them; for TimeAverage it divides by the whole interval, bad periods being bridged by the interpolation between good values; TimeAverage2 skips the segments that start on a bad value and divides by the good duration only. `statistics` clones the `good_values` iterator for its second pass.

**Common mistakes:** using `Iterator::min_by` with `partial_cmp().unwrap()` (panics on NaN); computing Total as TimeAverage × good duration (Total covers the whole interval, Total2 the good part).

## Solution 32.4 — ReadProcessedDetails

[`read_processed`](../../../crates/fastua/src/history.rs#L1126)

```rust
fn read_processed(
    hist: &History,
    q: &ProcessedQuery,
    resume: Option<Resume>,
    node: &NodeToRead,
    ts: (bool, bool),
    body: &mut Vec<u8>,
) -> Result<Option<Resume>, u32> {
    use crate::aggregates as agg;
    let a = agg::supported(&q.aggregates[node.index]).ok_or(status::BAD_AGGREGATE_NOT_SUPPORTED)?;
    if !agg::accepts(a, hist.kind()) {
        return Err(status::BAD_AGGREGATE_INVALID_INPUTS);
    }
    let total = agg::interval_count(q.start, q.end, q.interval_ms);
    let from = resume.map_or(0, |r| r.skip as usize).min(total);
    let to = (from + MAX_RETURN_VALUES).min(total);
    body.clear();
    let mut wb = Writer::new(body);
    wb.i32((to - from) as i32);
    hist.window_with(q.start.min(q.end), q.start.max(q.end), |all| {
        let values = all.values;
        for (s, e, partial, t) in agg::intervals(q.start, q.end, q.interval_ms).skip(from).take(to - from) {
            let a_ = values.partition_point(|x| x.source_ts < s);
            let b_ = values.partition_point(|x| x.source_ts < e);
            let window = agg::Window {
                before: if a_ > 0 { values.get(a_ - 1) } else { all.before },
                values: &values[a_..b_],
                after: values.get(b_).or(all.after),
            };
            let out = agg::compute(
                a,
                hist.kind(),
                false,
                &q.config,
                agg::Interval { start: s, end: e, partial, ts: t },
                &window,
            );
            write_sample(&mut wb, &out, ts, node.range);
        }
    });
    Ok((to < total).then_some(Resume { ts: 0, skip: to as u32 }))
}
```

**How it works:** the aggregate of the node is the one at the same index in the details (`node.index`). One `window_with` covers the whole range; for each interval, two `partition_point`s cut the sub-slice, and the bounds are the neighbouring values inside the window, or the window's own bounds at its edges. `compute` returns a `Sample` that `write_sample` (step 31) encodes with the timestamps the client asked for. A page holds at most `MAX_RETURN_VALUES` intervals; the continuation point stores the index of the next one (`Resume { ts: 0, skip }`), so the next call skips straight to it.

**Common mistakes:** checking `accepts` after taking the lock (it depends only on the variable's type: check first and answer without locking); returning Good_NoData for a read whose intervals are all Bad_NoData (each interval has its result; the node's status stays Good).

## Solution 32.5 — Aggregate monitored items

[`AggState::compute`](../../../crates/fastua/src/subscription/item.rs#L58) · [`Subscription::aggregate_state`](../../../crates/fastua/src/subscription/mod.rs#L475) · [`Subscription::create_aggregate_item`](../../../crates/fastua/src/subscription/mod.rs#L431)

```rust
pub(super) fn compute(&self) -> crate::value::Sample {
    let (s, e) = (self.next_end - self.interval, self.next_end);
    let Some(h) = self.cell.as_ref().and_then(|c| c.history()) else {
        return crate::value::Sample {
            value: Variant::Empty,
            status: status::BAD_NODE_ID_UNKNOWN,
            source_ts: s,
            server_ts: e,
        };
    };
    h.window_with(s, e, |w| {
        crate::aggregates::compute(
            self.aggregate,
            h.kind(),
            false,
            &self.config,
            crate::aggregates::Interval { start: s, end: e, partial: false, ts: s },
            w,
        )
    })
}
```

```rust
fn aggregate_state(
    &self,
    l: &Limits,
    space: &AddressSpace,
    node: &NodeId,
    attribute: u32,
    p: &ItemParams,
    spec: &AggSpec,
) -> Result<(AggState, ItemParams, AggRevised), u32> {
    use crate::aggregates as agg;
    if attribute != crate::services::attr::VALUE {
        return Err(BAD_FILTER_NOT_ALLOWED);
    }
    let (source, kind, _) = resolve(space, node, attribute, true)?;
    let Source::Cell(cell) = source else { return Err(BAD_MONITORED_ITEM_FILTER_UNSUPPORTED) };
    if cell.history().is_none() {
        return Err(BAD_MONITORED_ITEM_FILTER_UNSUPPORTED);
    }
    let aggregate = agg::supported(&NodeId::ns0(spec.aggregate)).ok_or(status::BAD_AGGREGATE_NOT_SUPPORTED)?;
    if !agg::accepts(aggregate, kind) {
        return Err(status::BAD_AGGREGATE_INVALID_INPUTS);
    }
    let config = spec.config.revise()?;
    let interval_ms = if spec.interval_ms.is_finite() && spec.interval_ms > 0.0 {
        spec.interval_ms.max(l.min_sampling_interval_ms)
    } else {
        self.params.interval_ms
    };
    let interval = (interval_ms * 10_000.0) as i64;
    let now = now_ticks();
    let start = if spec.start > 0 { spec.start } else { now };
    let next_end = if start >= now { start + interval } else { start + ((now - start) / interval + 1) * interval };
    // Sample ten times per interval: a result leaves at most a tenth of
    // an interval after its end.
    let p2 = ItemParams {
        client_handle: p.client_handle,
        sampling_ms: (interval_ms / 10.0).max(l.min_sampling_interval_ms),
        filter: Filter { trigger: TRIGGER_STATUS_VALUE_TIMESTAMP, deadband: 0.0 },
        percent_deadband: false,
        filter_present: true,
        queue_size: p.queue_size,
        discard_oldest: p.discard_oldest,
    };
    let state = AggState { cell: Some(cell), aggregate, interval, next_end, config };
    Ok((state, p2, (start, interval_ms, config)))
}

pub fn create_aggregate_item(
    &mut self,
    l: &Limits,
    space: &AddressSpace,
    item: NewItem,
    p: &ItemParams,
    spec: &AggSpec,
    now: u64,
) -> Result<((u32, f64, u32), AggRevised), u32> {
    let mode = item.mode;
    let (state, p2, revised) = self.aggregate_state(l, space, &item.node, item.attribute, p, spec)?;
    let r = self.create_item(l, space, NewItem { mode: MODE_DISABLED, ..item }, &p2, now)?;
    self.set_aggregate(r.0, state);
    if mode != MODE_DISABLED {
        self.set_mode(r.0, mode, space)?;
    }
    Ok((r, revised))
}
```

The `Source::Aggregate` arm of `Item::sample_other`:

```rust
Source::Aggregate(_) => {
    // Every interval completed since the last pass (at most a
    // queue's worth when the thread was held up).
    let now = now_ticks();
    let mut queued = false;
    let mut n = 0;
    while let Source::Aggregate(a) = &mut self.source {
        if a.next_end > now {
            break;
        }
        if n > self.queue_size {
            let behind = (now - a.next_end) / a.interval;
            a.next_end += behind * a.interval;
        }
        let out = a.compute();
        a.next_end += a.interval;
        n += 1;
        queued |= self.offer(out.value, out.status, out.source_ts, now);
    }
    queued
}
```

**How it works:** an aggregate item is a data item (step 27) whose source is the aggregate's state instead of the cell: creating it as a disabled data item first gives it its queue, its group and its timestamps for free; `set_aggregate` swaps the source, then the requested mode is applied. Its sampling interval is a tenth of the processing interval, so the item is visited ten times per interval; most visits find `next_end` in the future and return at once. When an interval has ended, `AggState::compute` reads its window from the history (the cell's writes keep feeding it) and the result is offered to the queue like any sample, with the trigger "status, value, timestamp" so that two equal averages in a row are both reported. `cell` is `None` after a reload removed the variable: the item reports Bad_NodeIdUnknown.

**Common mistakes:** a sampling interval equal to the processing interval (a result may then leave almost a whole interval late); forgetting the history requirement (without history, there is nothing to aggregate: Bad_MonitoredItemFilterUnsupported).

## When you are done — the answer

From 10:00 to 11:00 the window holds true at 10:00:00 and false at 10:20:00. **DurationInStateNonZero** is 1 200 000 ms (20 minutes true), Calculated and Good (all the time is covered by good values). **Count** is 2, Good. From 11:00 to 12:00 there is no raw value; the bound before is false at 10:20: DurationInStateNonZero is 0 ms, Good; Count is 0, Good (an empty interval is a valid count).

**TimeAverage** is the interesting one: fastua answers **Bad_NoData** for both hours. `area` converts values with `variant_as_f64`, which has no Boolean, while Average and DurationInState go through `good_values`, which maps Booleans to 0 and 1. Part 13 allows time-weighted aggregates on Booleans (as 0 and 1, stepped): a server following it would answer 0.333 for the first hour (20 minutes of 1 in 60) and 0 for the second, the second Uncertain because the value at its start is extrapolated from 10:20 past the last value. Run the computation on your own crate: this is a real gap in the reference, and a good first contribution (make `area` use the same conversion as `good_values`, then add the case to `quality_and_configuration`).

## Going further

- Main course: [module 12](../../modules/12-aggregates.md), exercises on `compute`, `extreme` and `area`.
- Read fastua's `processed_history_and_aggregate_functions` and `aggregate_filter_on_monitored_items` in [`tests/history.rs`](../../../crates/fastua/tests/history.rs).
- `points_with_bounds` allocates a `Vec` per interval for the `2` aggregates. Rewrite `extreme` with bounds as a fold over a chained iterator (start bound, values, end bound) and measure Minimum2 before and after.
