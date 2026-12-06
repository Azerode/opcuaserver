# Step 32 — Aggregates

Raw history answers "what were the values?". Most questions are about intervals instead: the average temperature of each hour of a batch, the time a pump ran per shift, the worst status of a sensor this week, how many times a valve opened. Sending a million raw values so that the client can compute 24 averages wastes the network and the client's time. OPC UA Part 13 defines **aggregates**: functions the server computes per **processing interval**, over the raw values of the interval and the values around it. They serve two services: HistoryRead with **ReadProcessedDetails** (the past, interval by interval) and monitored items with an **AggregateFilter** (live: one value per interval as time goes by). This step builds fastua's 37 aggregate functions and both uses.

| | |
|---|---|
| **Specification** | [Part 13 §4](https://reference.opcfoundation.org/Core/Part13/v105/docs/4) (concepts: intervals, bounds, interpolation, status and the AggregateConfiguration), [§5](https://reference.opcfoundation.org/Core/Part13/v105/docs/5) (each aggregate), [Part 11 §6.4.4](https://reference.opcfoundation.org/Core/Part11/v105/docs/6.4.4) (ReadProcessedDetails), [Part 4 §7.22.4](https://reference.opcfoundation.org/Core/Part4/v105/docs/7.22.4) (AggregateFilter and its result), [Part 5 §6.3.7](https://reference.opcfoundation.org/Core/Part5/v105/docs/6.3.7) (ServerCapabilities.AggregateFunctions) |
| **You write** | `src/aggregates.rs`; `read_processed` and `Details::Processed` in `src/history.rs`; the aggregate items of `src/subscription/` (`Source::Aggregate`, `AggSpec`, `AggState`, `create_aggregate_item`, `modify_aggregate_item`); `Special::Aggregate` and the AggregateFilterResult in `src/services/subscription.rs`; the AggregateFunctions folders and AggregateFunctionType in `src/address_space.rs` |
| **Tests** | [`tests/step32.rs`](../tests/step32.rs) · `cargo course scratch check 32` |
| **Benchmark** | [`bench/step32.rs`](../bench/step32.rs) · `cargo course scratch bench 32` |
| **Solution** | [solutions/32-aggregates.md](../solutions/32-aggregates.md) · reference code: fastua's [`aggregates.rs`](../../../crates/fastua/src/aggregates.rs) |
| **Prerequisite** | step 31 |
| **Main course** | [module 12](../../modules/12-aggregates.md) |

## What you build

`aggregates::compute(agg, kind, stepped, config, interval, window)`: one aggregate over one interval, from a `Window` that borrows the raw values of the interval and the values just before and after it. HistoryRead with ReadProcessedDetails cuts the requested range into intervals and computes them in place over the history (no value copied), at most 10 000 per call, with a continuation point. A monitored item with an AggregateFilter on a historized variable reports the aggregate of each processing interval as soon as the interval ends.

## Learning goals

- **OPC UA:** processing intervals, partial intervals and the direction of a read; bounding values and interpolation (sloped, stepped, extrapolated); simple versus time-weighted aggregates; how the quality of the raw data decides the status of the result (PercentGood / PercentBad, TreatUncertainAsBad); the info bits Calculated, Interpolated, Partial, MultiValue; why the `2` versions (Minimum2, TimeAverage2...) exist; the AggregateFilter and its revised values.
- **Rust:** a `Window<'a>` of borrowed slices and the lifetimes that tie it to the history's lock; iterators that are `Clone` (`impl Iterator + Clone + '_`) to walk the same filtered values twice without collecting them; one-pass folds with tuple accumulators; `f64` and NaN (no total order: `partial_cmp`, `f64::min`, filtering NaN out); a `match` on ranges of constants (`id::DURATION_GOOD..=id::PERCENT_BAD`).
- **Performance:** computing in place over the history's ring (`window_with`) instead of cloning a window per interval (measured at fastua's PR #15: 16.9 → 4.5 ns per value for Average); binary search per interval (`partition_point`) over one window for the whole read; no allocation in the common aggregates; aggregate items that compute only when an interval ends.

## Before you start

`cargo course scratch check 31` passes. Read Part 13 §4.2 (the "bounding values", "interpolated" and "data quality" paragraphs) and §5.4.3.2-§5.4.3.5 (Average, TimeAverage, Total, Minimum).

## 1. OPC UA: the rules

### 1.1 Intervals

A ReadProcessedDetails has a start time, an end time, a **processing interval** (ms) and a list of aggregate ids, **one per node** of the request (a mismatch is the fault Bad_AggregateListMismatch), and an AggregateConfiguration. The range `[start, end)` is cut into intervals of the processing interval, starting at the start time; the last one may be shorter (**partial**, the Partial bit 0x04 of the info bits). When the start is after the end, intervals go back in time from the start, and each result is timestamped with its interval's end... which is the time nearer to the start. An interval of 0, or longer than the range, is one interval for the whole range. A start equal to the end, or a 0 time, is Bad_InvalidTimestampArgument (a fault in fastua: the details are wrong for every node).

### 1.2 The window and the bounds

An aggregate sees the raw values inside its interval, plus the last value **before** it and the first value **after** it: the bounding values. They are what lets TimeAverage know the value at the start of the interval, Interpolative compute the value at the start time, NumberOfTransitions count a change that happened right at the start, DurationInStateZero know the state before the first value.

The value **at** a time (`Calc::at`): a raw good value at that exact time; otherwise interpolated between the good values around it, linearly for numbers (**sloped**) or holding the previous value for other types and when the variable is stepped (**stepped**); after the last value, the last value held (or extrapolated along the last two with `useSlopedExtrapolation`), Uncertain; before the first, nothing.

### 1.3 The functions

| Family | Aggregates | Result |
|---|---|---|
| Interpolative and bounds | Interpolative, StartBound, EndBound, DeltaBounds | the value at the interval's start / end (Interpolated unless raw) |
| Simple | Average, Count, Minimum, Maximum, Range, MinimumActualTime, MaximumActualTime, Start, End, Delta, NumberOfTransitions, AnnotationCount | over the good raw values; ActualTime: at the first occurrence's time; MultiValue when the extreme occurs more than once |
| With bounds | Minimum2, Maximum2, Range2, MinimumActualTime2, MaximumActualTime2 | the same, including the interpolated values at the bounds |
| Time-weighted | TimeAverage, Total, TimeAverage2, Total2 | the area under the curve (trapezoids, or steps when stepped) over the interval, ÷ the duration for the averages; the `2` versions leave bad periods out instead of bridging them |
| Duration | DurationInStateZero, DurationInStateNonZero, DurationGood, DurationBad, PercentGood, PercentBad | milliseconds, or percent of the interval |
| Quality | WorstQuality, WorstQuality2 | the worst status code (WorstQuality2 includes the bound before) |
| Statistics | StandardDeviationSample, StandardDeviationPopulation, VarianceSample, VariancePopulation | over the good values (sample: n − 1) |

Most results are **Calculated** (bit 0x01); Start, End and the bounds keep the raw value's status. A numeric result that has the variable's meaning (Minimum, Maximum, Delta, Range) is converted back to the variable's type; averages, durations and statistics are Doubles; counts are Int32. Aggregates that need numbers refuse Strings (Bad_AggregateInvalidInputs); Count, NumberOfTransitions, Start, End, the bounds and the quality aggregates take any type. An unknown aggregate is Bad_AggregateNotSupported, **per node**.

### 1.4 Quality and the configuration

The **AggregateConfiguration**: `useServerCapabilitiesDefaults`, `treatUncertainAsBad`, `percentDataBad`, `percentDataGood`, `useSlopedExtrapolation`. fastua's defaults: uncertain counts as bad, 100 / 100, stepped extrapolation. With the client's own configuration, `percentDataGood + percentDataBad` must be at least 100 (Bad_AggregateConfigurationRejected otherwise).

The status of a result: if the share of good data (by count for simple aggregates, by time for time-weighted ones) is at least PercentDataGood, Good; if the share of bad data is at least PercentDataBad, Bad; otherwise UncertainDataSubNormal. An interval with no data: Bad_NoData.

### 1.5 Aggregate monitored items

A MonitoredItemCreateRequest with an **AggregateFilter** (start time, aggregate id, processing interval, configuration) on the Value of a historized variable. Errors: another attribute is Bad_FilterNotAllowed; a variable without history Bad_MonitoredItemFilterUnsupported; then the aggregate's own errors. The server returns an **AggregateFilterResult** with the revised start time (now when 0), the revised processing interval (at least the minimum sampling interval; the subscription's publishing interval when 0) and the revised configuration. The item reports one value per interval, timestamped at its start, once the interval has ended; fastua samples it ten times per interval, so a result leaves at most a tenth of an interval late.

## 2. The Rust you need

### 2.1 A window of borrowed slices

```rust
pub struct Window<'a> { pub before: Option<&'a Sample>, pub values: &'a [Sample], pub after: Option<&'a Sample> }
pub fn window_with<R>(&self, start: i64, end: i64, f: impl FnOnce(&Window) -> R) -> R
```

`window_with` (step 31) locks the history, finds the range with two binary searches, makes the ring contiguous only if the range straddles its two halves, and calls `f` with a `Window` borrowing the ring. The borrow ends when `f` returns: the lock is released after, never before. A processed read takes one window for the whole range and sub-slices it per interval (`partition_point`), so all intervals are computed under one lock with no copy.

### 2.2 Iterators you can walk twice

```rust
fn good_values(&self) -> impl Iterator<Item = (i64, f64, u32)> + Clone + '_
```

The statistics need the mean first, then the squared deviations: two passes. `+ Clone` lets the caller clone the iterator (a few pointers) instead of collecting the values into a `Vec`.

### 2.3 Floats

`f64` is `PartialOrd`, not `Ord`: `NaN < x`, `NaN > x` and `NaN == x` are all false. A loop `if f < min { min = f }` that starts from a NaN never moves; fastua filters NaN out before looking for extremes, and reports Bad_NoData when nothing is left.

## 3. Performance: what to expect

| Measure (`bench/step32.rs`, in process) | fastua, dev VM |
|---|---|
| Average, per value | ~2.5 ns |
| TimeAverage, per value | ~4 ns |
| Minimum, per value | ~3.7 ns |
| StandardDeviationSample, per value | ~4.5 ns |
| Processed read (Average, 100 intervals of 1 000), per value | ~3 ns |

**A few nanoseconds per value** is reading a `Sample` (40 bytes: the `Variant`, the status, two timestamps), testing its status, converting its value to `f64` and adding. The first version of fastua cloned the window of each interval into a `Vec<Sample>` before computing: ~10 ns more per value, and an allocation per interval. **Minimum** does one pass for the minimum, the maximum, their first times and their counts, so MinimumActualTime and MultiValue cost nothing more. The `2` versions are rarer: they collect the points with the interpolated bounds into a `Vec` (an allocation per interval) and are not on this table.

## 4. The public items

```rust
// src/aggregates.rs
pub mod id { pub const AVERAGE: u32 = 2342; /* ... 37 aggregates */ }
pub const FUNCTIONS: &[(u32, &str)];                 // (id, browse name)
pub const AGGREGATE_FUNCTION_TYPE: u32 = 2340;
pub fn supported(id: &NodeId) -> Option<u32>;
pub fn accepts(agg: u32, kind: u8) -> bool;
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Config { pub use_server_defaults: bool, pub treat_uncertain_as_bad: bool,
                    pub percent_bad: u8, pub percent_good: u8, pub sloped_extrapolation: bool }
impl Default for Config;
impl Config { pub fn revise(self) -> Result<Config, u32>; pub fn decode(r: &mut Reader) -> DResult<Config>; pub fn encode(&self, w: &mut Writer); }
pub struct Window<'a> { /* §2.1 */ }
pub fn intervals(start: i64, end: i64, interval_ms: f64) -> impl Iterator<Item = (i64, i64, bool, i64)>; // (start, end, partial, timestamp)
pub fn interval_count(start: i64, end: i64, interval_ms: f64) -> usize;
#[derive(Clone, Copy, Debug)] pub struct Interval { pub start: i64, pub end: i64, pub partial: bool, pub ts: i64 }
pub fn compute(agg: u32, kind: u8, stepped: bool, cfg: &Config, iv: Interval, w: &Window) -> Sample;
// src/history.rs
pub const CALCULATED: u32; pub const PARTIAL: u32; pub const EXTRA_DATA: u32; pub const MULTI_VALUE: u32;
// src/subscription/
pub struct AggSpec { pub start: i64, pub aggregate: u32, pub interval_ms: f64, pub config: Config }
pub type AggRevised = (i64, f64, Config);
```

## 5. Tasks

### Task 32.1 — Intervals, configuration, the list of functions ★☆☆

**How to proceed:** `mod id`, `FUNCTIONS`, `supported`, `numeric_only`, `accepts`; `Config` with `Default`, `revise`, `decode`, `encode`; `intervals` (§1.1: forward from the start, or backward with the timestamp at the interval's end) and `interval_count`. In `address_space.rs`, AggregateFunctionType, the AggregateFunctions folders of ServerCapabilities (`i=2997`) and HistoryServerCapabilities (`i=11201`), one object per function organised by both.

**Pitfalls:** a processing interval converted with integer milliseconds (0.5 ms intervals become 0: use `interval_ms * 10_000.0` ticks); a last interval that overshoots the end time.

### Task 32.2 — Values at a time and quality ★★☆

**How to proceed:** `Calc { kind, stepped, cfg, start, end, w }`, `Out` (the result's timestamp, the partial bit, `calculated`, `no_data`, `same_type`, `bound`); `counts_as_good`, `good_values`, `count_status`, `duration_status`, `share_status` (§1.4); `at` (§1.2: a binary search over before + values + after as one virtual sequence, then the nearest good neighbours); `worse`.

**Pitfalls:** interpolating with a bad neighbour (look for the nearest **good** values on each side); putting the partial bit on Bad_NoData (fastua does not: `with_status` has no partial bit).

### Task 32.3 — The aggregate families ★★★

**How to proceed:** `compute` dispatches on the id to one method per family: `average`, `time_average_or_total` (with `area`: trapezoids from the value at the start to the value at the end through the good raw values; the `2` versions skip bad periods), `minimum_maximum_range` (with `extreme`: one pass without bounds, `points_with_bounds` with them), `count`, `duration_in_state` (`state_duration`), `number_of_transitions`, `start_or_end`, `delta`, `delta_bounds`, `quality_duration` (`quality_durations`), `worst_quality`, `statistics`.

**Pitfalls:** TimeAverage divided by the duration of the good data for TimeAverage (only TimeAverage2 does that; TimeAverage bridges bad data and divides by the whole interval); the population variance with `n − 1`; Count of a String variable refused (Count looks at the raw values, not their numeric form).

### Task 32.4 — ReadProcessedDetails ★★☆

**How to proceed:** in `history.rs`, `Details::Processed(ProcessedQuery)` in `parse_details` (decode, `config.revise()`, the timestamp and interval checks), Bad_AggregateListMismatch in `history_read`, `read_processed`: the node's aggregate (`node.index`), `accepts`, the page of intervals (`from`, at most `MAX_RETURN_VALUES`), one `window_with` over the whole range, per interval a sub-window (`partition_point` twice; the bounds come from the neighbouring values, or the window's bounds at the edges), `compute`, `write_sample`. The continuation point holds the index of the next interval.

**Pitfalls:** a `window_with` per interval (one lock and two binary searches over the whole ring each time); the window's own `before` used as the bound of every interval (only the first interval's bound is before the whole range).

### Task 32.5 — Aggregate monitored items ★★☆

**How to proceed:** `AggSpec`, `AggState { cell, aggregate, interval, next_end, config }`, `AggState::compute` (the window of `[next_end − interval, next_end)` of the cell's history), `Source::Aggregate` in `sample_other`: every interval that ended since the last pass, at most a queue's worth after a long stall. `aggregate_state` (§1.5's checks and revisions, sampling at a tenth of the interval), `create_aggregate_item` (a data item created disabled, its source replaced, then its mode set), `modify_aggregate_item`, `is_aggregate_item`. In `services/subscription.rs`: `read_aggregate_filter`, `Special::Aggregate`, `write_aggregate_result`; ModifyMonitoredItems must keep the item's kind (Bad_FilterNotAllowed when a modify changes it).

**Pitfalls:** computing the interval that has not ended yet (the client gets a partial average labelled as the whole interval); catching up thousands of intervals after the thread was suspended (skip ahead: a queue's worth is all the client can receive).

### Validate

```sh
cargo course scratch check 32
```

### Measure

`cargo course scratch bench 32`. Then make `read_processed` call `hist.window(s, e)` (which clones) for each interval and measure the last line again.

### When you are done

A pump's Running variable (Boolean) is written true at 10:00:00, false at 10:20:00, and the server receives nothing else until 11:30. A client asks DurationInStateNonZero, TimeAverage and Count per hour from 10:00 to 12:00. What does each return for each hour, with which status? (Answer in the solution.)

## 6. Next

Step 33: alarms and conditions. A variable's value raises an alarm, the alarm is an event (step 30) that the operator acknowledges, confirms, shelves, through methods of the condition (Call, step 29).
