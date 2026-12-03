# Module 12 — Aggregates

Raw history answers "what were the values?". Aggregates answer "what was the average, the minimum, the time spent in bad quality, every 5 seconds?". Part 13 defines these functions and how they treat interpolation, bounds and quality. fastua uses them in two places: HistoryRead with `ReadProcessedDetails` (over stored history), and the `AggregateFilter` of a MonitoredItem (over live values, one result per interval). This module builds the interval arithmetic, the configuration rules, interpolation, the time-weighted area, the quality durations, the dispatch over 37 functions, and the monitored-item side.

| | |
|---|---|
| **Specification** | [Part 13 §4.2](https://reference.opcfoundation.org/Core/Part13/v105/docs/4.2) (AggregateFunction objects, configuration), [§5](https://reference.opcfoundation.org/Core/Part13/v105/docs/5) (intervals, bounds, quality), [§5.4.3](https://reference.opcfoundation.org/Core/Part13/v105/docs/5.4.3) (each aggregate), [Part 4 §7.22](https://reference.opcfoundation.org/Core/Part4/v105/docs/7.22) (MonitoringFilter, AggregateFilter) |
| **Code** | [`aggregates.rs`](../../crates/fastua/src/aggregates.rs), [`history.rs`](../../crates/fastua/src/history.rs) (processed read), [`subscription/`](../../crates/fastua/src/subscription/mod.rs) (aggregate items) |
| **Documentation** | [Aggregates](../../docs/aggregates.md) |
| **Exercises** | 12.1 to 12.7 · [solutions](../solutions/12-aggregates.md) |
| **Prerequisite** | Module 9 (monitored items), module 11 (history, `window_with`) |

## Learning goals

- cut a time range into processing intervals, forward and backward, and mark the partial one;
- validate an AggregateConfiguration;
- find the value at any time from raw data: exact, interpolated, or extrapolated;
- compute a time-weighted integral with trapezoids, with and without bad periods;
- measure how long a value was good, bad, zero or non-zero;
- turn the share of good data into a Good / Uncertain / Bad result;
- turn a MonitoredItem into a stream of one aggregate per interval.

## 1. What the specification says

### 1.1 Intervals

A processed read gives `startTime`, `endTime`, `processingInterval` (milliseconds), one aggregate per node and an `AggregateConfiguration`. The range is cut into intervals of `processingInterval`, each including its start and excluding its end. When the range is not a multiple of the interval, the last interval is shorter and its result carries the **Partial** bit. A `processingInterval` of 0, or one at least as long as the range, means a single interval over the whole range.

When `startTime > endTime`, time runs backward: the first interval ends at `startTime` and they go back towards `endTime`. The timestamp of each result is the start of the interval in the direction of the read, so in reverse it is the later end.

### 1.2 Configuration

`AggregateConfiguration` has five fields: `useServerCapabilitiesDefaults`, `treatUncertainAsBad`, `percentDataBad`, `percentDataGood` and `useSlopedExtrapolation`. With the first one set, the server's defaults apply and the other fields are ignored. Otherwise both percentages are between 0 and 100 and `percentDataGood + percentDataBad ≥ 100`; a configuration breaking these rules is rejected with `BadAggregateConfigurationRejected`.

### 1.3 Quality of a result

Every aggregate looks at the **good** raw values; with `treatUncertainAsBad = false`, Uncertain values count as good too. The result's quality comes from the share of good data in the interval, by count or by duration depending on the aggregate:

- share of good ≥ `percentDataGood`: Good;
- share of bad ≥ `percentDataBad`: Bad;
- otherwise Uncertain.

Computed results carry the **Calculated** bit; values found by interpolation carry **Interpolated**; and when the minimum or maximum occurs more than once, **MultipleValues**. An interval with nothing to compute from returns `BadNoData`.

### 1.4 Bounds, interpolation and extrapolation

Many aggregates need the value at the interval's start or end, where there is usually no raw value. The **simple bounds** are found from the raw values around that time: the exact value if one is there, otherwise sloped interpolation between the previous and the next good values (stepped, that is "the previous value holds", for non-numeric types). After the last value there is nothing to interpolate towards: the server extrapolates, stepped by default, sloped from the last two values with `useSlopedExtrapolation`, and the result is Uncertain.

### 1.5 The families

| Family | Aggregates | Computed from |
|---|---|---|
| Interpolative and bounds | Interpolative, StartBound, EndBound, DeltaBounds | the value at the interval's start or end |
| Simple statistics | Average, Count, Minimum, Maximum, Range, Start, End, Delta, the standard deviations and variances | the good raw values in the interval (by count) |
| Time-weighted | TimeAverage, Total and their "2" variants | the area under the curve |
| Extremes with bounds | Minimum2, Maximum2, Range2 and the "ActualTime2" variants | the raw values plus the interpolated bounds |
| Quality | DurationGood, DurationBad, PercentGood, PercentBad, WorstQuality, WorstQuality2 | the status of each value, held until the next one |
| State | DurationInStateZero, DurationInStateNonZero, NumberOfTransitions | the value, held until the next one |

`AnnotationCount` is listed too. Each function is an Object of type `AggregateFunctionType` in namespace 0, referenced from `ServerCapabilities.AggregateFunctions` and `HistoryServerCapabilities.AggregateFunctions`.

### 1.6 AggregateFilter

A MonitoredItem on the Value attribute may carry an `AggregateFilter` (`startTime`, `aggregateType`, `processingInterval`, `aggregateConfiguration`). Instead of each change, the item then reports one aggregate per interval. The server answers with an `AggregateFilterResult`: revised start time, revised interval and revised configuration.

## 2. How fastua does it

### 2.1 Intervals and the window

[`intervals`](../../crates/fastua/src/aggregates.rs#L201) yields `(start, end, partial, timestamp)` tuples with `start < end` always, in the order of the results; times are in 100 ns ticks, so the step is `interval_ms × 10 000`. [`interval_count`](../../crates/fastua/src/aggregates.rs#L222) gives their number without iterating, for paging: the processed read in [`history.rs`](../../crates/fastua/src/history.rs) returns at most `MAX_RETURN_VALUES` results per call and puts the number already returned in a continuation point, then resumes with `intervals(..).skip(from)`.

Each interval is computed from a [`Window`](../../crates/fastua/src/aggregates.rs#L189): the raw values inside `[start, end)` (a slice), the value just before (`before`) and the one just after (`after`). The history takes its lock once for the whole read (`window_with`) and the processed read cuts the windows out of the same slice with `partition_point`.

### 2.2 Configuration and inputs

[`Config`](../../crates/fastua/src/aggregates.rs#L132) mirrors the structure; [`Config::revise`](../../crates/fastua/src/aggregates.rs#L154) returns the configuration in effect (the defaults when `use_server_defaults`: uncertain is bad, 100 / 100, stepped extrapolation) or the rejection code.

[`accepts`](../../crates/fastua/src/aggregates.rs#L125) says whether an aggregate can work on a type: numbers and Booleans go everywhere; other types only to the aggregates that do not compute with the value (Interpolative, Count, Start, End, the quality family…), and never to the two DurationInState aggregates, which need a number to compare with zero. A refusal is `BadAggregateInvalidInputs`.

### 2.3 The calculator

[`compute`](../../crates/fastua/src/aggregates.rs#L245) builds a `Calc` (type, stepped or not, configuration, interval, window) and dispatches on the aggregate id. The helpers on `Calc`:

- `counts_as_good(status)`: Good, or Uncertain when uncertain is not treated as bad.
- `good_values()`: an iterator over `(time, f64, status)` of the good values (Booleans as 0 / 1).
- `count_status()` (share of good values by count), `duration_status()` (share of good time), both through `share_status(good, total)`, which applies the rule of §1.3. An empty total is Good.
- [`Calc::at`](../../crates/fastua/src/aggregates.rs#L646)`(t)`: the value at `t` with its status and whether it was exact.
- [`Calc::area`](../../crates/fastua/src/aggregates.rs#L712)`(only_good)`: the time-weighted integral.
- [`Calc::quality_durations`](../../crates/fastua/src/aggregates.rs#L759) and [`Calc::state_duration`](../../crates/fastua/src/aggregates.rs#L777): milliseconds of good / bad quality, and milliseconds during which a predicate held.

`stepped` is forced for types that are not numbers. The services always pass `stepped = false`: numeric values are interpolated with slopes.

### 2.4 Finding the value at a time

`at(t)` sees `before`, the values and `after` as one sorted sequence of length `n`, with an index function instead of a copied vector. A binary search finds the first sample at or after `t`. If a good sample sits exactly at `t`, it is returned as exact. Otherwise it looks for the next good sample after `t` and the previous good one (and the one before that, for sloped extrapolation):

- previous and next exist, sloped: linear interpolation, converted back to the variable's type, with the worse of the two statuses (only the top 16 bits, the code without info bits);
- previous and next exist, stepped: the previous value;
- only previous: extrapolation, stepped or sloped from the last two, with `UncertainDataSubNormal`;
- no previous: nothing (`None`).

### 2.5 The area

TimeAverage is the area under the curve divided by the duration; Total is the area itself (value × seconds). `area` walks the points `at(start)`, the raw values, `at(end)` and adds a trapezoid between each pair (a rectangle with the first height when stepped). Without `only_good` (TimeAverage, Total), bad values are skipped, which bridges bad periods by interpolation, and the duration is the whole interval. With `only_good` (TimeAverage2, Total2), bad values stay in the walk as markers: a segment starting at a bad point adds nothing, a segment ending at one is a rectangle with the good height, and the duration is the sum of the good segments. Fewer than two points: `None`. The status comes from the share of good time.

### 2.6 Durations

`quality_durations` holds the status of each value until the next one. Before the first value in the interval, the status of `before` holds; with no `before`, that time counts as bad. `state_duration(pred)` does the same with the values (good ones only), adding the time during which `pred(value)` is true.

### 2.7 Aggregate items

[`Subscription::aggregate_state`](../../crates/fastua/src/subscription/mod.rs#L475) checks the filter when an item is created or modified: Value attribute only (`BadFilterNotAllowed`), a variable with history (`BadMonitoredItemFilterUnsupported`, since the item reads the stored history of the interval), a supported aggregate that accepts the type, a valid configuration. It then revises the interval (at least the minimum sampling interval, the publishing interval when absent) and finds the end of the next interval: the first `start + k × interval` after now, so results stay aligned on the requested start.

The item does not sample values itself: its source becomes `Source::Aggregate`. It is polled ten times per interval, so a result leaves at most a tenth of an interval after its end. Each poll computes every interval that has ended since ([`AggState::compute`](../../crates/fastua/src/subscription/item.rs#L58) over `[next_end - interval, next_end)`), skipping ahead if the thread fell more than a queue behind.

## 3. Exercises

Start an exercise with `cargo course start <id>`; it replaces the listed functions with `todo!()`.

### Concepts and exercises

Each concept of this module and the exercises where you write its code.

| Concept | Section | Exercises |
|---|---|---|
| Processing intervals | §1.1, §2.1 | 12.1 |
| Configuration and inputs | §1.2, §2.2 | 12.2, R.4 |
| Quality of a result | §1.3, §2.6 | 12.5 |
| Bounds, interpolation, extrapolation | §1.4, §2.4 | 12.3 |
| Time-weighted area | §2.5 | 12.4 |
| The families and the calculator | §1.5, §2.3 | 12.6, R.11 |
| AggregateFilter and aggregate items | §1.6, §2.7 | 12.7 |

### Exercise 12.1

**Processing intervals** · ★☆☆ · `aggregates.rs`

Write `intervals(start, end, interval_ms)` and `interval_count(start, end, interval_ms)`, following §1.1 and §2.1. Work on `lo = min`, `hi = max`; a step of 0 or less, or at least the span, becomes the span (at least 1 tick); an empty span has no interval. Forward, interval `k` starts at `lo + k × step` and is reported at its start; in reverse, it ends at `hi - k × step` and is reported at its end. The last interval is clipped to the range and marked partial.

**Why it matters.** Every aggregate is computed per processing interval: "the average of each hour between 8:00 and 18:00". The intervals must tile the requested range exactly, in the requested direction, with the last one clipped and marked partial so the client knows it covers less time.

**Before you start**, read:

- §1.1 (intervals) and §2.1;
- the return type of `intervals` (start, end, reported time, partial flag) in `aggregates.rs`.

**Pitfalls:**

- Producing an interval past the end when the span is not a multiple of the step: clip it and mark it partial.
- Reporting a reverse interval at its start: in reverse, it is reported at its end.
- Dividing by zero with a step of 0: replace it by the span (at least 1 tick).

Validate: `cargo test -p fastua --lib aggregates::tests::intervals_cover_the_range` and `cargo test -p fastua --test history processed_history_and_aggregate_functions`

### Exercise 12.2

**Configuration and inputs** · ★☆☆ · `aggregates.rs`

Write `Config::revise(self)` and `accepts(agg, kind)`, following §1.2 and §2.2. `value::bits_as_f64(kind, 0).is_some()` tells whether a type is numeric; `numeric_only(agg)` lists the aggregates that compute with the value.

**Why it matters.** A client can override how aggregates judge quality. The server must reject inconsistent settings (percentages that do not add up) instead of computing nonsense, and refuse to average a String variable at item creation instead of returning errors forever after.

**Before you start**, read:

- §1.2 (configuration) and §2.2;
- `numeric_only(agg)` and `value::bits_as_f64`.

**Pitfalls:**

- Checking the percentages when `useServerCapabilitiesDefaults` is set: the other fields are then ignored.
- Refusing Count or Start on a String variable: only the aggregates that compute with the value need a number.
- Treating Boolean as non-numeric: for aggregates a Boolean counts as 0 or 1, so it is accepted. DurationInStateZero and DurationInStateNonZero (11307, 11308) need a numeric (or Boolean) value too, although they are not in `numeric_only`.

Validate: `cargo test -p fastua --lib aggregates::tests::config_rules`

### Exercise 12.3

**The value at a time** · ★★★ · `aggregates.rs`

Write `Calc::at(t)`, following §1.4 and §2.4. Do not build a vector: index `before`, `values`, `after` through a closure. Use `value::variant_as_f64` and `value::variant_from_f64(self.kind, f)` for the arithmetic, `worse` for the status, and `self.cfg.sloped_extrapolation` for extrapolation.

**Why it matters.** Half the aggregates need the value at an exact time (the interval's start or end) where there is usually no raw value. `at` is the single place that interpolates or extrapolates, so every aggregate that uses a bound agrees with every other.

**Before you start**, read:

- §1.4 and §2.4 (the four cases);
- the `Window` struct (`before`, `values`, `after`), `value::variant_as_f64`, `variant_from_f64`, `worse`, and `counts_as_good`.

**Pitfalls:**

- Copying `before`, `values` and `after` into a vector: the statement asks for an index closure.
- Interpolating from a bad neighbour: only good samples are used as neighbours.
- Keeping info bits in the status: take only the top 16 bits.

Validate: `cargo test -p fastua --lib aggregates::tests::basic_aggregates`

### Exercise 12.4

**Time-weighted area** · ★★☆ · `aggregates.rs`

Write `Calc::area(only_good)`, returning `(area in value × seconds, duration in seconds, status)`, following §2.5. Chain the points without collecting them. A bad raw value whose value is not a number still marks a bad point (value 0) in the `only_good` walk.

**Why it matters.** Time-weighted averages are what engineers expect from a sensor: a value held for 50 minutes weighs more than one held for 10. The area under the curve gives that, and how bad values are treated is exactly the difference between TimeAverage and TimeAverage2.

**Before you start**, read:

- §2.5 (the area, and the two treatments of bad values);
- your `at` (12.3), and the duration units (ticks to seconds).

**Pitfalls:**

- Skipping bad values in the `only_good` walk: they must stay as markers that cut the area.
- Using trapezoids for a stepped variable: use rectangles with the first height.
- Returning a result with fewer than two points: return `None`.

Validate: `cargo test -p fastua --lib aggregates::tests::basic_aggregates`

### Exercise 12.5

**Quality and state durations** · ★★☆ · `aggregates.rs`

Write `Calc::share_status(good, total)`, `Calc::quality_durations()` and `Calc::state_duration(pred)`, following §1.3 and §2.6. Durations are in milliseconds (ticks / 10 000). Bad is `0x8000_0000`, Uncertain `status::UNCERTAIN_DATA_SUB_NORMAL`. In `quality_durations`, a value with a timestamp before the current position (it cannot happen with a sorted window, but be safe) adds nothing.

**Why it matters.** Quality aggregates (DurationGood, PercentBad, WorstQuality) are how plants measure sensor reliability. Their only difficulty is time: a status holds from its value's timestamp until the next value, and the time before the first value inherits the status of the value before the interval.

**Before you start**, read:

- §1.3 (quality of a result) and §2.6 (durations).

**Pitfalls:**

- Treating the time before the first value as good when there is no `before`: it counts as bad.
- Working in ticks when the result is in milliseconds (divide by 10 000).

Validate: `cargo test -p fastua --lib aggregates::tests::quality_aggregates`

### Exercise 12.6

**The dispatch** · ★★★ · `aggregates.rs`

Write `compute(agg, kind, stepped, cfg, iv, w)`, the match over the 37 aggregate ids of `FUNCTIONS`, and the `Calc` method of each family it calls (`average`, `time_average_or_total`, `minimum_maximum_range`, `count`, `duration_in_state`, `number_of_transitions`, `start_or_end`, `delta`, `delta_bounds`, `quality_duration`, `worst_quality`, `statistics`). `iv` is an [`Interval`](../../crates/fastua/src/aggregates.rs#L237) (`start`, `end`, `partial`, `ts`). The small `Out` helpers build the results and are given: `sample`, `calculated` (adds `CALCULATED`), `no_data`, `with_status`, `same_type` and `bound` (Interpolative and the bounds). Every result has the timestamp `ts` (except the ActualTime variants, which report the time of the extreme, and Start / End, which report the time of the raw value) and the `PARTIAL` bit when `partial`. Results of computations carry `CALCULATED`; Interpolative and the bounds carry `INTERPOLATED` unless exact. Results of the variable's type (Minimum, Maximum, Range, Delta…) go through `value::variant_from_f64(kind, f)`; averages, totals, durations and statistics are Double; Count and NumberOfTransitions are Int32; WorstQuality is a StatusCode. Write `Calc::extreme(agg)` for the Minimum/Maximum/Range family: one pass, no allocation, returning the value, the time of its first occurrence and whether it occurs more than once. NaN has no order: leave it out (an interval with only NaN is `BadNoData`). Minimum2 and friends look in `Calc::points_with_bounds()`, which adds the interpolated bounds (only when not exact and good). An unknown id returns `BadAggregateNotSupported`.

**The 37 aggregates by family.** Build `let c = Calc { … }` first (a variable whose type has no numeric value is always `stepped`) and an `Out` with the timestamp and the `PARTIAL` bit. Then write the match, and one family method at a time.

| Ids | Aggregates | Result | Calc helpers | Status |
|---|---|---|---|---|
| 2341 | Interpolative | value at `start` | `at` | the value's, `INTERPOLATED` unless exact |
| 2342 | Average | Double, mean of the good values | `good_values` | `count_status` + `CALCULATED` |
| 2343, 2344, 11285, 11304 | TimeAverage, Total, TimeAverage2, Total2 | Double. `area` returns (area, duration, status): the averages are area ÷ duration; Total is the average × the whole interval in seconds (`span_s`), Total2 the average × the duration, which is the area itself. A duration of 0 is `BadNoData` | `area`, `span_s` | from `area` + `CALCULATED` |
| 2346–2350 | Minimum, Maximum, …ActualTime, Range | the variable's type | `good_values`, one pass | `count_status` + `CALCULATED`; Minimum and Maximum (and their ActualTime) add `MULTI_VALUE` when the extreme occurs more than once, Range does not. ActualTime reports the first occurrence |
| 11286–11288, 11305, 11306 | the same "2" variants | the variable's type | `good_values` plus the interpolated bounds (`at`) | same |
| 2351 | AnnotationCount | Int32 0 | | Good + `CALCULATED` |
| 2352 | Count | Int32, the number of good raw values of any type (not `good_values`, which drops non-numeric values: Count is accepted on strings) | `c.w.values`, `counts_as_good` | `count_status_or_good` + `CALCULATED` |
| 11307, 11308 | DurationInStateZero / NonZero | Double, ms | `state_duration` | `duration_status` + `CALCULATED` |
| 2355 | NumberOfTransitions | Int32, changes of value between consecutive good raw values (compare the `Variant`s: strings are accepted too), counting from the last good value before the interval (`c.w.before`) | `c.w.values`, `counts_as_good` | `count_status_or_good` + `CALCULATED` |
| 2357, 2358 | Start, End | first or last good raw value, with **its** timestamp | `c.w.values`, `counts_as_good` | the raw value's |
| 2359 | Delta | last − first good value | `good_values` | `count_status` + `CALCULATED` |
| 11505–11507 | StartBound, EndBound, DeltaBounds | value at `start`, at `end`, or their difference | `at` | Bound: like Interpolative; DeltaBounds: the worse of the two (`worse`), `CALCULATED` |
| 2360–2363 | DurationGood, DurationBad, PercentGood, PercentBad | Double (ms, or %) | `quality_durations`, `span_ms` | Good + `CALCULATED` |
| 2364, 11292 | WorstQuality, WorstQuality2 (also counts the bound before) | StatusCode, severity and sub-code only | `worse` | Good + `CALCULATED` |
| 11426–11429 | StandardDeviation / Variance, Sample / Population | Double; a sample needs two values | `good_values` (it is `Clone`: two passes) | `count_status` + `CALCULATED` |

"The variable's type" means `value::variant_from_f64(kind, f)`, falling back to a Double. A result has `source_ts` and `server_ts` both set to `ts`, except where the table says otherwise (then both take the raw value's time). When there is nothing to compute from (no good value for an average, an extreme, Start, End, Delta or a statistic; no value at all for WorstQuality; `at` returning `None` for Interpolative and the bounds), the result is `Variant::Empty` with `BadNoData`. An id that is not in the table: `Variant::Empty` with `BadAggregateNotSupported`.

**How to proceed:** write the families in the order of the table and run `cargo test -p fastua --lib aggregates::tests::basic_aggregates` after each: it checks one or two aggregates of nearly every family on five values, with the expected numbers in comments. `quality_aggregates` checks the quality family. The two `--test history` tests then go through the HistoryRead service and the monitored items.

Hint: for Minimum and Maximum, track in the same pass the extreme, the time it first occurs and how many times it occurs; the "2" variants are rare enough to collect into a `Vec`.

**Why it matters.** The dispatch is the catalogue of OPC UA aggregates: 37 functions, each with its own result type and status rules. The table in the statement is the specification; the code is mostly applying the helpers of the previous exercises to it.

Validate: `cargo test -p fastua --lib aggregates::tests`, `cargo test -p fastua --test history processed_history_and_aggregate_functions` and `aggregate_filter_on_monitored_items`

### Exercise 12.7

**Aggregate items** · ★★☆ · `subscription.rs`

Write `Subscription::aggregate_state(l, space, node, attribute, p, spec)`, following §1.6 and §2.7. It returns the `AggState`, the item parameters the item really runs with (sampling a tenth of the interval, not below the minimum; trigger `TRIGGER_STATUS_VALUE_TIMESTAMP`; the client's handle, queue size and discard policy) and the revised `(start, interval_ms, config)`. A `start` of 0 means now. Use `resolve(space, node, attribute, true)` to find the cell.

**Why it matters.** An AggregateFilter on a monitored item turns a subscription into a live aggregate: the client receives the average of each minute instead of every raw value. The server must revise the request into parameters it can run, and tell the client what it chose.

**Before you start**, read:

- §1.6 (AggregateFilter) and §2.7;
- `resolve`, `Config::revise` and `accepts` (12.2), and the `AggState` struct.

**Pitfalls:**

- Sampling at the processing interval: sample at a tenth of it (not below the minimum), so the aggregate sees enough raw values.
- Ignoring a `start` of 0: it means now.

Validate: `cargo test -p fastua --test history aggregate_filter_on_monitored_items`

## Going further

- `at` is called twice per interval by `area` and by the bounds aggregates, each time with a binary search. With intervals much shorter than the gaps between values, which part of a processed read dominates, and how would you share the work between neighbouring intervals?
- `quality_durations` treats the time before the first value as bad when there is no `before`. Part 13 is more detailed about bounds that are not found. Which aggregates would change if the server used the "simple bounds" status for that period?
- The aggregate item reads the stored history of the interval. What happens to its results if the history capacity is smaller than the number of values written in one interval?
- `compute` does its arithmetic on f64. Which values of an Int64 or UInt64 variable lose precision, and which aggregates would return a wrong Minimum or Maximum for them?
