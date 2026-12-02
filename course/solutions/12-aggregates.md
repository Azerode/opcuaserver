# Solutions — Module 12, aggregates

[Statements](../modules/12-aggregates.md) · `cargo course solution <id>` prints the reference code.

## Solution 12.1

**Processing intervals** · [`intervals`](../../crates/fastua/src/aggregates.rs#L199), [`interval_count`](../../crates/fastua/src/aggregates.rs#L220)

**Approach, step by step:**

1. Compute `lo`, `hi` and the step in ticks (with the rules for 0 or too large).
2. `interval_count`: the span divided by the step, rounded up; 0 for an empty span.
3. `intervals`: for each `k`, compute the bounds forward from `lo` or backward from `hi`, clip at the other end, and mark the clipped one partial.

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

pub fn interval_count(start: i64, end: i64, interval_ms: f64) -> usize {
    let span = (end - start).abs();
    let step = (interval_ms * 10_000.0) as i64;
    let step = if step <= 0 || step >= span { span.max(1) } else { step };
    if span == 0 {
        0
    } else {
        ((span + step - 1) / step) as usize
    }
}
```

How it works:

- **One shape for both directions.** The function always works on `lo ≤ hi`, so every interval has `s < e` and the callers never deal with negative spans. Only the order and the reported timestamp depend on the direction: forward, interval `k` is `[lo + k·step, …)` reported at its start; in reverse, it is `[…, hi - k·step)` reported at its end, which is "the start in the direction of the read".
- **The partial interval** is the one that `.min(hi)` (or `.max(lo)`) clipped: its length is below `step`. Forward, it is the last one; in reverse, it is also the last one returned, the one closest to `endTime`. `intervals_cover_the_range` checks both: 0 to 25 s by 10 s gives `[0,10) [10,20) [20,25)` with the last partial, and 25 s to 0 gives `[15,25)` first, reported at 25 s, and `[0,5)` last, partial, reported at 5 s.
- **Degenerate steps.** A step of 0 (or negative, or NaN, since `as i64` turns NaN into 0) and a step at least the span both become the span: one interval. `span.max(1)` avoids a division by zero when the span is 0; that case has no interval anyway.
- **Ceiling division.** `(span + step - 1) / step` counts the partial interval. `interval_count` repeats the computation instead of calling `intervals(..).count()`, so paging knows the total without iterating; both must agree, which the test checks on one case.
- **Lazy.** The function returns an iterator: the processed read takes `skip(from).take(to - from)` of it for the current page, without building a vector of intervals for a long range.

**Common mistakes:**

- Converting the step from ms to ticks after using it: work in ticks (× 10 000) from the start.

## Solution 12.2

**Configuration and inputs** · [`Config::revise`](../../crates/fastua/src/aggregates.rs#L154), [`accepts`](../../crates/fastua/src/aggregates.rs#L125)

**Approach, step by step:**

1. `revise`: with server defaults, return the defaults; else check both percentages ≤ 100 and their sum ≥ 100, or return `BadAggregateConfigurationRejected`.
2. `accepts`: a type is usable as a number when `bits_as_f64` knows it or it is Boolean; a non-numeric type is refused for the numeric-only aggregates and for DurationInStateZero/NonZero (11307, 11308).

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
    numeric || !numeric_only(agg) && !matches!(agg, 11307 | 11308)
}
```

How it works:

- **Server defaults win.** When the client asks for the server's defaults, the other fields are ignored, whatever they hold, and the returned configuration has `use_server_defaults = true`, so the client can see in the revised configuration which values apply.
- **Why `good + bad ≥ 100`.** `share_status` (12.5) says Good when the good share reaches `percent_good` and Bad when the bad share reaches `percent_bad`. With a sum below 100, the two rules overlap: with `percent_good = 50` and `percent_bad = 40`, an interval with 55 % good data has 45 % bad data and would be both Good and Bad. With a sum of 100 or more they never overlap, and the gap between them (if any) is Uncertain. The sum is computed in `u16` because `u8 + u8` can overflow.
- **`accepts`.** A type is numeric when its value bits can be read as f64 (`bits_as_f64` returns `None` for strings, byte strings, node ids…); Booleans count as numbers (0 and 1). Non-numeric types are refused by the aggregates that compute with the value, and by DurationInStateZero / NonZero, which are not in `numeric_only` (they work on Booleans) but need a number to compare with zero. `config_rules` checks Average on Double (yes), Average on String (no) and Count on String (yes).
- The integration test `processed_history_and_aggregate_functions` sees the two errors through the service: an unknown aggregate on a Double node is `BadAggregateNotSupported`, Average on the String node `Mode` is `BadAggregateInvalidInputs`, while Count on it is Good.

**Common mistakes:**

- Accepting `percentDataGood + percentDataBad < 100`: a share could then be neither Good nor Bad nor in between.
- Adding the two `u8` percentages directly: 80 + 200 overflows; add them as `u16`.

## Solution 12.3

**The value at a time** · [`Calc::at`](../../crates/fastua/src/aggregates.rs#L644)

**Approach, step by step:**

1. Write `get(i)` over the three parts and `n`.
2. Binary search the first index with time ≥ `t`; if it is good and exactly at `t`, return it as exact.
3. Find the next good after `t` and the previous good (and the one before it for sloped extrapolation).
4. Apply the four cases of §2.4.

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

How it works:

- **A virtual array.** `before`, the slice and `after` are sorted by time, one after the other. The closure `get(i)` maps an index of the concatenation to the right sample, so the binary search works on the three without copying. `lo` ends on the first sample at or after `t`.
- **Exact hit.** Several samples can share a timestamp; the first good one among them is returned with its full status and `exact = true`. Interpolative and the bounds aggregates add `INTERPOLATED` only when `exact` is false.
- **Neighbours.** `next` is the first good sample after the equal ones; `prev` and `prev2` are the last two good samples before `t`, found by walking backwards with a filtered iterator (bad samples are skipped, not used). With no good sample before `t` there is nothing to interpolate from: `prev?` returns `None`, which becomes `BadNoData` for Interpolative.
- **Interpolation.** `a + (b - a) × f` with `f` the fraction of the way from `prev` to `next`. The result goes back to the variable's type with `variant_from_f64` (an Int32 variable gives an Int32). The status is the worse of the two neighbours, masked with `0xFFFF_0000` to keep the code and drop the info bits (such as an `Interpolated` bit already on a stored value). For a non-numeric type, `stepped` is true and the previous value is returned as is.
- **Extrapolation.** With no good sample after `t`, the last value holds (stepped) or the line through the last two continues (sloped, only when configured and both are numbers), and the status is always `UncertainDataSubNormal`: the server is guessing.
- In `basic_aggregates`, Interpolative at t = 1 s between 0 (t = 0) and 10 (t = 2 s) gives 5 with the `Interpolated` bit; StartBound at 1 s also gives 5, EndBound at 5 s gives 20 (between 20 at 4 s and 20 at 6 s).

**Common mistakes:**

- Searching the next good value starting before `t`: start at the found index.

## Solution 12.4

**Time-weighted area** · [`Calc::area`](../../crates/fastua/src/aggregates.rs#L710)

**Approach, step by step:**

1. Walk the points: `at(start)`, the raw values (skipping bad ones without `only_good`, marking them with `only_good`), `at(end)`.
2. For each consecutive pair, add the trapezoid or rectangle, or nothing for a segment starting at a bad point; track the good duration.
3. Return area, duration (whole interval or good segments) and the status from the share of good time.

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

How it works:

- **The points.** `first` and `last` are the values at the interval's bounds from `at`, tagged good or not; between them, the raw values. Without `only_good`, bad raw values are dropped from the walk, so the trapezoid jumps from the good value before to the good value after: the bad period is bridged. With `only_good`, bad values stay in the walk as markers (value 0 when their value is not a number, since it is never used).
- **The segments.** For each consecutive pair `(a, b)`, the width is in seconds. A segment that starts at a bad point is skipped in the `only_good` walk. The height is the average of the two ends (a trapezoid, the integral of the linear interpolation), or `a`'s value when stepped or when `b` is bad (the good value holds until the bad one arrives). Segments of zero width (equal timestamps) add nothing.
- **Duration.** TimeAverage divides by the whole interval; TimeAverage2 divides by the good time only, which is `dur`. `compute` then multiplies back for Total and Total2.
- **No allocation.** `first.into_iter().chain(inner).chain(last)` is an iterator over at most `values.len() + 2` points, and `prev` keeps the previous one: the walk is one pass, which matters for processed reads that compute thousands of intervals.
- **Status.** The share of good time over the interval (`quality_durations` in ms against the span in ms) decides Good / Uncertain / Bad.
- `basic_aggregates` on 0 (0 s), 10 (2 s), 20 (4 s), 20 (6 s), 40 (10 s) over `[0, 10)`: trapezoids 10 + 30 + 40 + 120 = 200 value·s, so Total = 200 and TimeAverage = 20. The end point is `at(10 s)`, the raw value 40 exactly.

**Common mistakes:**

- Counting the duration of a segment starting at a bad point in `only_good` mode.

## Solution 12.5

**Quality and state durations** · [`Calc::share_status`](../../crates/fastua/src/aggregates.rs#L626), [`Calc::quality_durations`](../../crates/fastua/src/aggregates.rs#L757), [`Calc::state_duration`](../../crates/fastua/src/aggregates.rs#L775)

**Approach, step by step:**

1. `share_status(good, total)`: compare the good and bad shares with the configured percentages.
2. `quality_durations`: walk from the interval start with the status of `before` (or bad), adding each segment to the good or bad total until the next value, then to the end.
3. `state_duration(pred)`: the same walk over good values, adding segments where `pred` holds.

```rust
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

fn quality_durations(&self) -> (f64, f64) {
    let mut t = self.start;
    let mut cur = self.w.before.map(|s| self.counts_as_good(s.status));
    let (mut good, mut bad) = (0i64, 0i64);
    let mut add = |from: i64, to: i64, g: Option<bool>| match g {
        Some(true) => good += to - from,
        _ => bad += to - from,
    };
    for s in self.w.values {
        add(t, s.source_ts.max(t), cur);
        t = s.source_ts.max(t);
        cur = Some(self.counts_as_good(s.status));
    }
    add(t, self.end, cur);
    (good as f64 / 10_000.0, bad as f64 / 10_000.0)
}

fn state_duration(&self, pred: impl Fn(f64) -> bool) -> f64 {
    let as_f = |s: &Sample| {
        value::variant_as_f64(&s.value).or(if let Variant::Boolean(b) = s.value {
            Some(b as u8 as f64)
        } else {
            None
        })
    };
    let mut t = self.start;
    let mut cur = self.w.before.filter(|s| self.counts_as_good(s.status)).and_then(as_f);
    let mut total = 0i64;
    for s in self.w.values.iter().filter(|s| self.counts_as_good(s.status)) {
        if cur.is_some_and(&pred) {
            total += s.source_ts - t;
        }
        t = s.source_ts;
        cur = as_f(s);
    }
    if cur.is_some_and(&pred) {
        total += self.end - t;
    }
    total as f64 / 10_000.0
}
```

How it works:

- **`share_status`.** The share of good data, in percent, against the two thresholds of the configuration. With the defaults (100 / 100), only an interval with all good data is Good and only one with all bad data is Bad; anything mixed is Uncertain. An empty total (no values for a count, a zero-length interval for a duration) is Good: there is nothing bad to report, and the aggregates that need data return `BadNoData` on their own.
- **`quality_durations`.** The status of a value holds until the next one: a walk from `start` over the values adds each stretch to good or bad according to the current status, then the last stretch up to `end`. Before the first value, the status of `before` holds; with no `before` (`cur = None`), the time counts as bad, since nothing is known about it. `max(t)` makes a sample before the current position add nothing instead of a negative duration. Ticks are converted to milliseconds at the end, so the sums stay integers.
- **`state_duration`.** The same walk on the values instead of the statuses, over good values only (a bad value neither starts nor ends a state), adding the stretches where `pred` holds. DurationInStateZero passes `f == 0.0`, NonZero `f != 0.0`, through one closure `(f == 0.0) == zero`.
- `quality_aggregates`: good at 0 s, bad at 4 s, good at 6 s over `[0, 10)` gives 8 000 ms good and 2 000 ms bad, so PercentGood = 80; Average over the three values is Uncertain (2 of 3 good with 100 / 100). The state test: 0 at 0 s, 1 at 3 s, 0 at 5 s gives 8 000 ms at zero and 2 000 ms non-zero.

**Common mistakes:**

- Comparing with `>` instead of `≥` for the percentages: the specification says at least.

## Solution 12.6

**The dispatch** · [`compute`](../../crates/fastua/src/aggregates.rs#L243), [`Calc::average`](../../crates/fastua/src/aggregates.rs#L323), [`Calc::time_average_or_total`](../../crates/fastua/src/aggregates.rs#L333), [`Calc::minimum_maximum_range`](../../crates/fastua/src/aggregates.rs#L348), [`Calc::count`](../../crates/fastua/src/aggregates.rs#L362), [`Calc::duration_in_state`](../../crates/fastua/src/aggregates.rs#L367), [`Calc::number_of_transitions`](../../crates/fastua/src/aggregates.rs#L375), [`Calc::start_or_end`](../../crates/fastua/src/aggregates.rs#L388), [`Calc::delta`](../../crates/fastua/src/aggregates.rs#L402), [`Calc::delta_bounds`](../../crates/fastua/src/aggregates.rs#L414), [`Calc::quality_duration`](../../crates/fastua/src/aggregates.rs#L425), [`Calc::worst_quality`](../../crates/fastua/src/aggregates.rs#L439), [`Calc::statistics`](../../crates/fastua/src/aggregates.rs#L455), [`Calc::extreme`](../../crates/fastua/src/aggregates.rs#L515), [`Calc::points_with_bounds`](../../crates/fastua/src/aggregates.rs#L567)

**Approach, step by step:**

1. Build `Calc` and the `Out` that stamps each result with `ts` and the partial bit.
2. Write the match, then each family method in turn, running `basic_aggregates` after each. For Minimum/Maximum/Range, write `Calc::extreme` (value, time and "several matches" flag) and `Calc::points_with_bounds` first.
3. Finish with `_ => BadAggregateNotSupported`.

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

    fn average(&self, o: &Out) -> Sample {
        let (sum, n) = self.good_values().fold((0.0, 0usize), |(s, n), v| (s + v.1, n + 1));
        if n == 0 {
            return o.no_data();
        }
        o.calculated(Variant::Double(sum / n as f64), self.count_status())
    }

    fn time_average_or_total(&self, agg: u32, o: &Out) -> Sample {
        let v2 = matches!(agg, id::TIME_AVERAGE2 | id::TOTAL2);
        let Some((area, duration, st)) = self.area(v2) else { return o.no_data() };
        if duration <= 0.0 {
            return o.no_data();
        }
        let avg = area / duration;
        let v = if matches!(agg, id::TIME_AVERAGE | id::TIME_AVERAGE2) {
            avg
        } else {
            avg * (if v2 { duration } else { self.span_s() })
        };
        o.calculated(Variant::Double(v), st)
    }

    fn minimum_maximum_range(&self, agg: u32, o: &Out) -> Sample {
        let st = self.count_status();
        let Some(e) = self.extreme(agg) else { return o.no_data() };
        let multi = if e.multi { MULTI_VALUE } else { 0 };
        let mut s = o.calculated(o.same_type(e.value), st | multi);
        if let Some(at) = e.at {
            s.source_ts = at;
            s.server_ts = at;
        }
        s
    }

    fn count(&self, o: &Out) -> Sample {
        let n = self.w.values.iter().filter(|s| self.counts_as_good(s.status)).count();
        o.calculated(Variant::Int32(n as i32), self.count_status_or_good())
    }

    fn duration_in_state(&self, agg: u32, o: &Out) -> Sample {
        let zero = agg == id::DURATION_IN_STATE_ZERO;
        let d = self.state_duration(|f| (f == 0.0) == zero);
        o.calculated(Variant::Double(d), self.duration_status())
    }

    fn number_of_transitions(&self, o: &Out) -> Sample {
        let mut last = self.w.before.filter(|s| self.counts_as_good(s.status)).map(|s| &s.value);
        let mut n = 0;
        for s in self.w.values.iter().filter(|s| self.counts_as_good(s.status)) {
            if last.is_some_and(|l| *l != s.value) {
                n += 1;
            }
            last = Some(&s.value);
        }
        o.calculated(Variant::Int32(n), self.count_status_or_good())
    }

    fn start_or_end(&self, agg: u32, o: &Out) -> Sample {
        let mut good = self.w.values.iter().filter(|s| self.counts_as_good(s.status));
        let s = if agg == id::START { good.next() } else { good.next_back() };
        match s {
            Some(s) => Sample {
                value: s.value.clone(),
                status: s.status | o.partial_bit,
                source_ts: s.source_ts,
                server_ts: s.source_ts,
            },
            None => o.no_data(),
        }
    }

    fn delta(&self, o: &Out) -> Sample {
        let mut good = self.good_values();
        let first = good.next();
        let last = good.last().or(first);
        match (first, last) {
            (Some(a), Some(b)) => o.calculated(o.same_type(b.1 - a.1), self.count_status()),
            _ => o.no_data(),
        }
    }

    fn delta_bounds(&self, o: &Out) -> Sample {
        let (Some((a, sa, _)), Some((b, sb, _))) = (self.at(self.start), self.at(self.end)) else {
            return o.no_data();
        };
        match (value::variant_as_f64(&a), value::variant_as_f64(&b)) {
            (Some(a), Some(b)) => o.calculated(o.same_type(b - a), worse(sa, sb) & 0xFFFF_0000),
            _ => o.no_data(),
        }
    }

    fn quality_duration(&self, agg: u32, o: &Out) -> Sample {
        let (good, bad) = self.quality_durations();
        let total = self.span_ms();
        let v = match agg {
            id::DURATION_GOOD => good,
            id::DURATION_BAD => bad,
            id::PERCENT_GOOD => 100.0 * good / total,
            _ => 100.0 * bad / total,
        };
        o.calculated(Variant::Double(v), status::GOOD)
    }

    fn worst_quality(&self, agg: u32, o: &Out) -> Sample {
        let mut worst = status::GOOD;
        let mut seen = 0;
        let bounds = if agg == id::WORST_QUALITY2 { self.w.before } else { None };
        for s in bounds.into_iter().chain(self.w.values.iter()) {
            worst = worse(worst, s.status);
            seen += 1;
        }
        if seen == 0 {
            return o.no_data();
        }
        o.calculated(Variant::StatusCode(worst & 0xFFFF_0000), status::GOOD)
    }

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

    fn points_with_bounds(&self) -> Vec<(i64, f64)> {
        let mut pts: Vec<(i64, f64)> = self.good_values().map(|(t, f, _)| (t, f)).collect();
        for t in [self.start, self.end] {
            if let Some((v, st, exact)) = self.at(t) {
                if !exact && self.counts_as_good(st) {
                    if let Some(f) = value::variant_as_f64(&v) {
                        pts.push((t, f));
                    }
                }
            }
        }
        pts.sort_by_key(|p| p.0);
        pts
    }

Explanation: course/solutions/12-aggregates.md
```

How it works:

- **One builder.** `out(value, status)` stamps every result with the interval's timestamp and the `PARTIAL` bit; `no_data()` is the `BadNoData` result; `same_type(f)` converts back to the variable's type (Double if impossible). Each arm only decides the value and the status.
- **Average and the statistics** use `good_values()` and the status by count. **Count** counts the good raw values directly, not `good_values()`, which keeps only values with a numeric form: Count is accepted on a String variable, and must count its values. Count of an empty interval is 0 and Good (`count_status_or_good`): zero is a real answer, unlike an average of nothing. (The course's dry run found that an earlier version counted through `good_values()` and returned 0 for strings; `count_and_transitions_on_strings` now checks it.) The sample variance needs two values, the population variance one; `good` is cloned to iterate twice (sum, then squares) without collecting.
- **Minimum and Maximum without bounds** scan once, keeping the extreme, its first time and how many times it occurs. `MULTI_VALUE` is set when the extreme occurs more than once; the ActualTime variants move the timestamps to the first occurrence. `basic_aggregates` checks Maximum = 20 (at 4 s and 6 s) with MultipleValues and MaximumActualTime at 4 s.
- **The "2" extremes** also consider the interpolated bound values, which only exist when not exact (an exact bound is already a raw value) and good. They collect a small vector because the bounds must be merged in time order; `Minimum2` over `[1, 5)` is 5, the interpolated start, below the raw 10 and 20.
- **Start / End** keep the raw value, its status and its time; **Delta** is last minus first good value; **NumberOfTransitions** counts changes, starting from the good value before the interval so a change right at the start counts. It compares the `Variant`s themselves, so it works on strings too.
- **Bounds.** StartBound and EndBound are `at(start)` and `at(end)`; DeltaBounds is their difference with the worse status.
- **Quality.** DurationGood / Bad are milliseconds; PercentGood / Bad divide by the interval in ms; their own status is Good, since they describe quality rather than depend on it. WorstQuality returns the worst status code as the value (WorstQuality2 includes the value before the interval).
- **AnnotationCount** is always 0: fastua stores no annotations.
- The integration test reads Average, Count and Maximum of 0 to 9 (one value per second) over two 5 s intervals: averages 2 and 7, counts 5 and 5, maxima 4 and 9, at the interval starts, with the `Calculated` status.

**Common mistakes:**

- Using `good_values` for Count or NumberOfTransitions: it drops non-numeric values (the bug found by the dry run).

## Solution 12.7

**Aggregate items** · [`Subscription::aggregate_state`](../../crates/fastua/src/subscription/mod.rs#L467)

**Approach, step by step:**

1. Resolve the node to its cell; refuse a non-numeric type for a numeric-only aggregate.
2. Revise the configuration and the interval.
3. Build the `AggState` and the item parameters described in the statement; return them with the revised filter.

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
```

How it works:

- **Checks in the order of the codes.** A filter on another attribute is `BadFilterNotAllowed`. The item computes from the variable's stored history (`window_with` in `AggState::compute`), so a variable without history, or a node that is not a value cell, gets `BadMonitoredItemFilterUnsupported` (`0x8044_0000`, the code `aggregate_filter_on_monitored_items` expects for the `Plain` variable). Then the aggregate must be known and accept the type, and the configuration must be valid.
- **The interval** is the requested one if it is a positive finite number, raised to the server's minimum sampling interval; otherwise the subscription's publishing interval. It is kept in ticks in the state and returned in ms in the revised filter.
- **Alignment.** `next_end` is the end of the first interval that ends after now, counted from the requested start: `start + (⌊(now - start) / interval⌋ + 1) × interval`. A start in the future gives `start + interval`. The test checks that the reported timestamps are exactly 200 ms apart.
- **Sampling.** The returned `ItemParams` are the ones the item runs with: sampled every tenth of an interval (not below the minimum), with a filter that reports every value (`TRIGGER_STATUS_VALUE_TIMESTAMP`, no deadband), since each poll's output is already one aggregate per interval. The client's handle and queue settings are kept. The test checks the revised sampling interval: 200 ms / 10 = 20 ms.
- The callers (`create_aggregate_item` and `modify_aggregate_item`) then turn the item's source into `Source::Aggregate` and return `(start, interval_ms, config)` as the `AggregateFilterResult`.

**Common mistakes:**

- Returning the client's configuration instead of the revised one in the filter result.
