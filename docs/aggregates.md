# Aggregates

## In short

An **aggregate** summarises a variable's history over time intervals: "the average level per 10-minute slice over the day", "the time spent stopped per hour", "the percentage of good-quality values". The server does the computation and returns one value per interval, which avoids transferring every raw value.

fastua implements **37 aggregate functions** of Part 13, usable in two ways:

- when reading history: HistoryRead with **ReadProcessedDetails**;
- live: a MonitoredItem with an **AggregateFilter** receives one aggregated value at the end of each interval.

Aggregates work on historized variables ([History](history.md)).

## What the specification says

| Topic | Specification |
|---|---|
| AggregateFunction objects, configuration | [Part 13 §4.2](https://reference.opcfoundation.org/Core/Part13/v105/docs/4.2), [§4.2.2](https://reference.opcfoundation.org/Core/Part13/v105/docs/4.2.2) |
| Use of the services (intervals, bounds, quality) | [Part 13 §5](https://reference.opcfoundation.org/Core/Part13/v105/docs/5) |
| Definition of each aggregate | [Part 13 §5.4.3](https://reference.opcfoundation.org/Core/Part13/v105/docs/5.4.3) (for example [Average §5.4.3.5](https://reference.opcfoundation.org/Core/Part13/v105/docs/5.4.3.5), [TimeAverage §5.4.3.6](https://reference.opcfoundation.org/Core/Part13/v105/docs/5.4.3.6), [Total §5.4.3.8](https://reference.opcfoundation.org/Core/Part13/v105/docs/5.4.3.8)) |
| AggregateFilter | [Part 4 §7.22](https://reference.opcfoundation.org/Core/Part4/v105/docs/7.22) |

## The functions

They are `AggregateFunctionType` objects under `Server/ServerCapabilities/AggregateFunctions` and `Server/ServerCapabilities/HistoryServerCapabilities/AggregateFunctions`: a client discovers what is supported by browsing these folders.

| Family | Functions | What for |
|---|---|---|
| Interpolation | Interpolative | Interpolated value at the start of each interval |
| Averages | Average, TimeAverage, TimeAverage2 | Plain average of the values, or time-weighted (2: counting only good data in the duration) |
| Totals | Total, Total2 | Integral over time (for example a flow into a volume) |
| Extremes | Minimum, Maximum, MinimumActualTime, MaximumActualTime, Range, and their 2 variants | Smallest and largest value, with or without their actual timestamp, and the spread (2: including the interpolated bounding values) |
| Counting | Count, AnnotationCount, NumberOfTransitions | Number of values, annotations, state changes |
| States | DurationInStateZero, DurationInStateNonZero | Time spent at 0 or not (run / stop) |
| Start and end | Start, End, Delta, StartBound, EndBound, DeltaBounds | First and last value of the interval and their difference, with or without the interpolated bounds |
| Quality | DurationGood, DurationBad, PercentGood, PercentBad, WorstQuality, WorstQuality2 | Time and percentage of good or bad data, worst status |
| Statistics | StandardDeviationSample, StandardDeviationPopulation, VarianceSample, VariancePopulation | Standard deviation and variance |

## Computing one interval

- **Intervals**: `[start, start + interval)`, the last one shorter (`Partial` bit) when the range is not a multiple of the interval. A processing interval of 0 gives one interval for the whole range. When the end is before the start, intervals go back in time from the start.
- **Bounds and interpolation**: each interval sees its raw values and the raw values just before and just after it. Values at the bounds are interpolated (sloped for numbers, stepped for Booleans and text), and extrapolated as Uncertain after the last value (`UseSlopedExtrapolation` picks sloped extrapolation).
- **Quality**: `TreatUncertainAsBad`, `PercentDataGood` and `PercentDataBad` (by count for counting aggregates, by duration for time-weighted ones) decide between Good, Uncertain (`UncertainDataSubNormal`) and Bad. An interval without data gives `BadNoData`.
- **Status bits**: results carry the Calculated or Interpolated historian bit, and MultiValue when a minimum or maximum occurs several times.
- **Server default configuration**: TreatUncertainAsBad, 100 % / 100 %, stepped extrapolation. A configuration with `PercentDataGood + PercentDataBad < 100` is rejected (`BadAggregateConfigurationRejected`).

## HistoryRead with ReadProcessedDetails

- One aggregate per requested node (`BadAggregateListMismatch` otherwise).
- Per node: `BadAggregateNotSupported` for an unknown function, `BadAggregateInvalidInputs` for a numeric aggregate on a String.
- At most 10 000 intervals per call, with continuation points for the rest.
- Any processing interval, forward or reverse, with an `AggregateConfiguration` chosen by the client or the server's.

## AggregateFilter on MonitoredItems

- The item must be on a **historized** variable (`BadMonitoredItemFilterUnsupported` otherwise), because the values come from its history: **every write counts**, not only the sampled values.
- Intervals are aligned on the requested `StartTime` (now when absent). A result is queued once its interval has ended.
- The item is sampled ten times per interval, so a result leaves at most a tenth of an interval late.
- The `AggregateFilterResult` returns the start time, interval and configuration in effect.

## How it works

[`aggregates.rs`](../crates/fastua/src/aggregates.rs):

- The computation runs **in place on the history ring**, under its lock: no copy of the window and no allocation per interval.
- Interpolation at the bounds of an interval is a binary search; time-weighted areas are summed on the fly.
- Computations are done in `f64`; results are converted back to the variable's type when the aggregate returns a value of that type (Minimum, Start…).
- Measured costs (x86_64, 100 values per interval): Average 4.8 ns per value, TimeAverage 8.2 ns per value.

## Tests

- Unit tests of [`aggregates.rs`](../crates/fastua/src/aggregates.rs) (interval splitting, basic and quality aggregates, configuration rules) and [`tests/history.rs`](../crates/fastua/tests/history.rs).
- In CI: asyncua (Average, Maximum), node-opcua (Maximum), the .NET stack (Count).
