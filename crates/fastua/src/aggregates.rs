//! Aggregates (Part 13): processed history (HistoryRead with
//! ReadProcessedDetails) and AggregateFilter on MonitoredItems.
//!
//! Every aggregate works on one interval `[start, end)` from the raw values
//! inside it and the raw values just before and after it (the bounds). The
//! computation is done on f64; results are converted back to the variable's
//! type where the aggregate returns a value of that type.

use crate::history::{CALCULATED, INTERPOLATED, MULTI_VALUE, PARTIAL};
use crate::types::*;
use crate::value::{self, Sample};

/// AggregateFunction node ids (namespace 0).
pub mod id {
    pub const INTERPOLATIVE: u32 = 2341;
    pub const AVERAGE: u32 = 2342;
    pub const TIME_AVERAGE: u32 = 2343;
    pub const TIME_AVERAGE2: u32 = 11285;
    pub const TOTAL: u32 = 2344;
    pub const TOTAL2: u32 = 11304;
    pub const MINIMUM: u32 = 2346;
    pub const MAXIMUM: u32 = 2347;
    pub const MINIMUM_ACTUAL_TIME: u32 = 2348;
    pub const MAXIMUM_ACTUAL_TIME: u32 = 2349;
    pub const RANGE: u32 = 2350;
    pub const MINIMUM2: u32 = 11286;
    pub const MAXIMUM2: u32 = 11287;
    pub const MINIMUM_ACTUAL_TIME2: u32 = 11305;
    pub const MAXIMUM_ACTUAL_TIME2: u32 = 11306;
    pub const RANGE2: u32 = 11288;
    pub const ANNOTATION_COUNT: u32 = 2351;
    pub const COUNT: u32 = 2352;
    pub const DURATION_IN_STATE_ZERO: u32 = 11307;
    pub const DURATION_IN_STATE_NON_ZERO: u32 = 11308;
    pub const NUMBER_OF_TRANSITIONS: u32 = 2355;
    pub const START: u32 = 2357;
    pub const END: u32 = 2358;
    pub const DELTA: u32 = 2359;
    pub const START_BOUND: u32 = 11505;
    pub const END_BOUND: u32 = 11506;
    pub const DELTA_BOUNDS: u32 = 11507;
    pub const DURATION_GOOD: u32 = 2360;
    pub const DURATION_BAD: u32 = 2361;
    pub const PERCENT_GOOD: u32 = 2362;
    pub const PERCENT_BAD: u32 = 2363;
    pub const WORST_QUALITY: u32 = 2364;
    pub const WORST_QUALITY2: u32 = 11292;
    pub const STANDARD_DEVIATION_SAMPLE: u32 = 11426;
    pub const STANDARD_DEVIATION_POPULATION: u32 = 11427;
    pub const VARIANCE_SAMPLE: u32 = 11428;
    pub const VARIANCE_POPULATION: u32 = 11429;
}

/// The aggregates the server computes, with their browse names.
pub const FUNCTIONS: &[(u32, &str)] = &[
    (id::INTERPOLATIVE, "Interpolative"),
    (id::AVERAGE, "Average"),
    (id::TIME_AVERAGE, "TimeAverage"),
    (id::TIME_AVERAGE2, "TimeAverage2"),
    (id::TOTAL, "Total"),
    (id::TOTAL2, "Total2"),
    (id::MINIMUM, "Minimum"),
    (id::MAXIMUM, "Maximum"),
    (id::MINIMUM_ACTUAL_TIME, "MinimumActualTime"),
    (id::MAXIMUM_ACTUAL_TIME, "MaximumActualTime"),
    (id::RANGE, "Range"),
    (id::MINIMUM2, "Minimum2"),
    (id::MAXIMUM2, "Maximum2"),
    (id::MINIMUM_ACTUAL_TIME2, "MinimumActualTime2"),
    (id::MAXIMUM_ACTUAL_TIME2, "MaximumActualTime2"),
    (id::RANGE2, "Range2"),
    (id::ANNOTATION_COUNT, "AnnotationCount"),
    (id::COUNT, "Count"),
    (id::DURATION_IN_STATE_ZERO, "DurationInStateZero"),
    (id::DURATION_IN_STATE_NON_ZERO, "DurationInStateNonZero"),
    (id::NUMBER_OF_TRANSITIONS, "NumberOfTransitions"),
    (id::START, "Start"),
    (id::END, "End"),
    (id::DELTA, "Delta"),
    (id::START_BOUND, "StartBound"),
    (id::END_BOUND, "EndBound"),
    (id::DELTA_BOUNDS, "DeltaBounds"),
    (id::DURATION_GOOD, "DurationGood"),
    (id::DURATION_BAD, "DurationBad"),
    (id::PERCENT_GOOD, "PercentGood"),
    (id::PERCENT_BAD, "PercentBad"),
    (id::WORST_QUALITY, "WorstQuality"),
    (id::WORST_QUALITY2, "WorstQuality2"),
    (id::STANDARD_DEVIATION_SAMPLE, "StandardDeviationSample"),
    (id::STANDARD_DEVIATION_POPULATION, "StandardDeviationPopulation"),
    (id::VARIANCE_SAMPLE, "VarianceSample"),
    (id::VARIANCE_POPULATION, "VariancePopulation"),
];

pub const AGGREGATE_FUNCTION_TYPE: u32 = 2340;

/// An aggregate the server computes.
pub fn supported(id: &NodeId) -> Option<u32> {
    let n = id.as_ns0()?;
    FUNCTIONS.iter().any(|f| f.0 == n).then_some(n)
}

/// Aggregates that need numeric values.
fn numeric_only(agg: u32) -> bool {
    !matches!(
        agg,
        id::INTERPOLATIVE
            | id::ANNOTATION_COUNT
            | id::COUNT
            | id::NUMBER_OF_TRANSITIONS
            | id::START
            | id::END
            | id::START_BOUND
            | id::END_BOUND
            | id::DURATION_GOOD
            | id::DURATION_BAD
            | id::PERCENT_GOOD
            | id::PERCENT_BAD
            | id::WORST_QUALITY
            | id::WORST_QUALITY2
    )
}

/// Whether `agg` accepts values of `kind`.
pub fn accepts(agg: u32, kind: u8) -> bool {
    let numeric = value::bits_as_f64(kind, 0).is_some() || kind == builtin::BOOLEAN;
    numeric || !numeric_only(agg) && !matches!(agg, id::DURATION_IN_STATE_ZERO | id::DURATION_IN_STATE_NON_ZERO)
}

/// AggregateConfiguration (Part 13 §4.2.1.2).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Config {
    pub use_server_defaults: bool,
    pub treat_uncertain_as_bad: bool,
    pub percent_bad: u8,
    pub percent_good: u8,
    pub sloped_extrapolation: bool,
}

impl Default for Config {
    fn default() -> Self {
        Config {
            use_server_defaults: true,
            treat_uncertain_as_bad: true,
            percent_bad: 100,
            percent_good: 100,
            sloped_extrapolation: false,
        }
    }
}

impl Config {
    /// The configuration in effect, or BadAggregateConfigurationRejected.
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

    /// Decodes an AggregateConfiguration.
    pub fn decode(r: &mut crate::codec::Reader) -> crate::codec::DResult<Config> {
        Ok(Config {
            use_server_defaults: r.bool()?,
            treat_uncertain_as_bad: r.bool()?,
            percent_bad: r.u8()?,
            percent_good: r.u8()?,
            sloped_extrapolation: r.bool()?,
        })
    }

    /// Encodes an AggregateConfiguration.
    pub fn encode(&self, w: &mut crate::codec::Writer) {
        w.bool(self.use_server_defaults);
        w.bool(self.treat_uncertain_as_bad);
        w.u8(self.percent_bad);
        w.u8(self.percent_good);
        w.bool(self.sloped_extrapolation);
    }
}

/// Raw data around one interval.
pub struct Window<'a> {
    pub before: Option<&'a Sample>,
    pub values: &'a [Sample],
    pub after: Option<&'a Sample>,
}

fn is_uncertain(code: u32) -> bool {
    code & 0xC000_0000 == 0x4000_0000
}

/// Intervals of a processed read: `(start, end, partial, timestamp)` with
/// `start < end`, in the order the results are returned.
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

/// Number of intervals [`intervals`] yields.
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

/// The interval an aggregate is computed over: `[start, end)`, whether it
/// is shorter than the processing interval (`partial`) and the timestamp
/// of its results (`ts`).
#[derive(Clone, Copy, Debug)]
pub struct Interval {
    pub start: i64,
    pub end: i64,
    pub partial: bool,
    pub ts: i64,
}

/// Computes `agg` over the interval `iv`.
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

/// How the results of one interval are built.
struct Out {
    /// The variable's type, for the results of the same type.
    kind: u8,
    ts: i64,
    /// `PARTIAL` when the interval is partial.
    partial_bit: u32,
}

impl Out {
    /// A result at `ts`, with the partial bit.
    fn sample(&self, value: Variant, status: u32) -> Sample {
        Sample { value, status: status | self.partial_bit, source_ts: self.ts, server_ts: self.ts }
    }

    /// A computed result.
    fn calculated(&self, value: Variant, status: u32) -> Sample {
        self.sample(value, status | CALCULATED)
    }

    /// A status alone at `ts` (no partial bit): no data, unsupported.
    fn with_status(&self, value: Variant, status: u32) -> Sample {
        Sample { value, status, source_ts: self.ts, server_ts: self.ts }
    }

    fn no_data(&self) -> Sample {
        self.with_status(Variant::Empty, status::BAD_NO_DATA)
    }

    /// `f` in the variable's type, or a Double.
    fn same_type(&self, f: f64) -> Variant {
        value::variant_from_f64(self.kind, f).unwrap_or(Variant::Double(f))
    }

    /// Interpolative and the bounds: the value at a time, `INTERPOLATED`
    /// unless it is a raw value.
    fn bound(&self, at: Option<(Variant, u32, bool)>) -> Sample {
        match at {
            Some((v, st, exact)) => self.sample(v, if exact { st } else { st | INTERPOLATED }),
            None => self.no_data(),
        }
    }
}

/// The aggregate families, one method each.
impl Calc<'_> {
    fn average(&self, o: &Out) -> Sample {
        let (sum, n) = self.good_values().fold((0.0, 0usize), |(s, n), v| (s + v.1, n + 1));
        if n == 0 {
            return o.no_data();
        }
        o.calculated(Variant::Double(sum / n as f64), self.count_status())
    }

    /// TimeAverage and Total (and their `2` versions, which leave the bad
    /// periods out).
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

    /// Count looks at the raw values, not at their numeric form: it
    /// accepts every type (`accepts`).
    fn count(&self, o: &Out) -> Sample {
        let n = self.w.values.iter().filter(|s| self.counts_as_good(s.status)).count();
        o.calculated(Variant::Int32(n as i32), self.count_status_or_good())
    }

    fn duration_in_state(&self, agg: u32, o: &Out) -> Sample {
        let zero = agg == id::DURATION_IN_STATE_ZERO;
        let d = self.state_duration(|f| (f == 0.0) == zero);
        o.calculated(Variant::Double(d), self.duration_status())
    }

    /// Changes of value between consecutive good raw values, counting from
    /// the last good value before the interval. Any type, like Count.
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

    /// The first or last good raw value, with its own timestamp.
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

    /// The value at the end minus the value at the start, with the worse
    /// of their two statuses.
    fn delta_bounds(&self, o: &Out) -> Sample {
        let (Some((a, sa, _)), Some((b, sb, _))) = (self.at(self.start), self.at(self.end)) else {
            return o.no_data();
        };
        match (value::variant_as_f64(&a), value::variant_as_f64(&b)) {
            (Some(a), Some(b)) => o.calculated(o.same_type(b - a), worse(sa, sb) & 0xFFFF_0000),
            _ => o.no_data(),
        }
    }

    /// DurationGood, DurationBad (ms), PercentGood, PercentBad.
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

    /// The worst status of the raw values (WorstQuality2 also counts the
    /// value before the interval).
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

    /// Standard deviation and variance, of a sample (n - 1) or of the
    /// population (n).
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
}

fn severity(code: u32) -> u32 {
    code >> 30
}

/// The worse of two status codes (Bad > Uncertain > Good).
fn worse(a: u32, b: u32) -> u32 {
    let rank = |c: u32| match severity(c) {
        0 => 0,
        1 => 1,
        _ => 2,
    };
    if rank(b) > rank(a) {
        b
    } else {
        a
    }
}

/// Result of the Minimum, Maximum and Range families.
struct Extreme {
    /// The extreme value (Range: maximum - minimum).
    value: f64,
    /// The *ActualTime aggregates: when the value first occurs.
    at: Option<i64>,
    /// The value occurs more than once (Range: never set).
    multi: bool,
}

struct Calc<'a> {
    kind: u8,
    stepped: bool,
    cfg: &'a Config,
    start: i64,
    end: i64,
    w: &'a Window<'a>,
}

impl Calc<'_> {
    /// Minimum, Maximum, their ActualTime variants and Range, over the good
    /// values; the `2` versions also include the interpolated bounds.
    #[inline]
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

    /// The good values and, when not exact, the good interpolated values at
    /// the interval's bounds, in time order.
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

    fn counts_as_good(&self, st: u32) -> bool {
        status::is_good(st) || (!self.cfg.treat_uncertain_as_bad && is_uncertain(st))
    }

    fn span_ms(&self) -> f64 {
        (self.end - self.start) as f64 / 10_000.0
    }

    fn span_s(&self) -> f64 {
        (self.end - self.start) as f64 / 10_000_000.0
    }

    /// Good numeric values in the interval: (time, value, status).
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

    /// Good / Uncertain / Bad from the share of good values (by count).
    fn count_status(&self) -> u32 {
        let total = self.w.values.len();
        let good = self.w.values.iter().filter(|s| self.counts_as_good(s.status)).count();
        self.share_status(good as f64, total as f64)
    }

    fn count_status_or_good(&self) -> u32 {
        if self.w.values.is_empty() {
            status::GOOD
        } else {
            self.count_status()
        }
    }

    fn duration_status(&self) -> u32 {
        let (good, _) = self.quality_durations();
        self.share_status(good, self.span_ms())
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

    /// Value at `t` from the raw data: (value, status, exact). Sloped
    /// interpolation between the neighbours for numbers, stepped otherwise;
    /// after the last value, stepped (or sloped) extrapolation as
    /// Uncertain.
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

    /// Time-weighted area (value × seconds) and the duration (seconds) it
    /// covers, with the status from the share of good time. `only_good`
    /// (the "2" variants) leaves bad periods out of both; otherwise bad
    /// periods are bridged by interpolation.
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

    /// Milliseconds of good and bad quality in the interval, the status of
    /// each raw value holding until the next one (before the first value:
    /// the status of the value before the interval, bad if none).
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

    /// Milliseconds during which the (stepped) value satisfies `pred`.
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
}

#[cfg(test)]
mod tests {
    use super::*;

    const S: i64 = 10_000_000;

    fn s(t: i64, v: f64, st: u32) -> Sample {
        Sample { value: Variant::Double(v), status: st, source_ts: t * S, server_ts: t * S }
    }

    fn run(agg: u32, data: &[Sample], start: i64, end: i64) -> Sample {
        let before = data.iter().rfind(|x| x.source_ts < start * S);
        let after = data.iter().find(|x| x.source_ts >= end * S);
        let values: Vec<Sample> =
            data.iter().filter(|x| x.source_ts >= start * S && x.source_ts < end * S).cloned().collect();
        let w = Window { before, values: &values, after };
        compute(
            agg,
            builtin::DOUBLE,
            false,
            &Config::default(),
            Interval { start: start * S, end: end * S, partial: false, ts: start * S },
            &w,
        )
    }

    fn val(s: &Sample) -> f64 {
        value::variant_as_f64(&s.value).unwrap()
    }

    #[test]
    fn intervals_cover_the_range() {
        let v: Vec<_> = intervals(0, 25 * S, 10_000.0).collect();
        assert_eq!(v, vec![(0, 10 * S, false, 0), (10 * S, 20 * S, false, 10 * S), (20 * S, 25 * S, true, 20 * S)]);
        let r: Vec<_> = intervals(25 * S, 0, 10_000.0).collect();
        assert_eq!(r[0], (15 * S, 25 * S, false, 25 * S));
        assert_eq!(r[2], (0, 5 * S, true, 5 * S));
        assert_eq!(intervals(0, 25 * S, 0.0).count(), 1);
        assert_eq!(interval_count(0, 25 * S, 10_000.0), 3);
    }

    #[test]
    fn basic_aggregates() {
        let g = status::GOOD;
        let d = [s(0, 0.0, g), s(2, 10.0, g), s(4, 20.0, g), s(6, 20.0, g), s(10, 40.0, g)];
        assert_eq!(val(&run(id::AVERAGE, &d, 0, 10)), 12.5); // Average of 0, 10, 20, 20
        assert_eq!(val(&run(id::MINIMUM, &d, 0, 10)), 0.0);
        let max = run(id::MAXIMUM, &d, 0, 10);
        assert_eq!(val(&max), 20.0);
        assert_eq!(max.status & MULTI_VALUE, MULTI_VALUE);
        let at = run(id::MAXIMUM_ACTUAL_TIME, &d, 0, 10);
        assert_eq!(at.source_ts, 4 * S);
        assert_eq!(val(&run(id::RANGE, &d, 0, 10)), 20.0);
        assert_eq!(run(id::COUNT, &d, 0, 10).value, Variant::Int32(4));
        assert_eq!(val(&run(id::START, &d, 1, 10)), 10.0);
        assert_eq!(val(&run(id::END, &d, 0, 10)), 20.0);
        assert_eq!(val(&run(id::DELTA, &d, 0, 10)), 20.0);
        assert_eq!(run(id::NUMBER_OF_TRANSITIONS, &d, 0, 10).value, Variant::Int32(2));
        // Interpolative at t = 1: between 0 and 10.
        let i = run(id::INTERPOLATIVE, &d, 1, 10);
        assert_eq!((val(&i), i.status), (5.0, INTERPOLATED));
        // TimeAverage over [0, 10): trapezoids 10 + 30 + 40 + 120 = 200 → 20.
        assert_eq!(val(&run(id::TIME_AVERAGE, &d, 0, 10)), 20.0);
        assert_eq!(val(&run(id::TOTAL, &d, 0, 10)), 200.0);
        assert_eq!(val(&run(id::TIME_AVERAGE2, &d, 0, 10)), 20.0);
        // Bounds.
        assert_eq!(val(&run(id::START_BOUND, &d, 1, 5)), 5.0);
        assert_eq!(val(&run(id::END_BOUND, &d, 1, 5)), 20.0);
        assert_eq!(val(&run(id::DELTA_BOUNDS, &d, 1, 5)), 15.0);
        assert_eq!(val(&run(id::MINIMUM2, &d, 1, 5)), 5.0);
        // Statistics: population variance of 0, 10, 20, 20 = 68.75.
        assert_eq!(val(&run(id::VARIANCE_POPULATION, &d, 0, 10)), 68.75);
        assert_eq!(run(id::AVERAGE, &d, 20, 30).status, status::BAD_NO_DATA);
    }

    #[test]
    fn quality_aggregates() {
        let (g, b) = (status::GOOD, 0x8000_0000);
        let d = [s(0, 1.0, g), s(4, 2.0, b), s(6, 3.0, g)];
        assert_eq!(val(&run(id::DURATION_GOOD, &d, 0, 10)), 8000.0);
        assert_eq!(val(&run(id::DURATION_BAD, &d, 0, 10)), 2000.0);
        assert_eq!(val(&run(id::PERCENT_GOOD, &d, 0, 10)), 80.0);
        assert_eq!(run(id::WORST_QUALITY, &d, 0, 10).value, Variant::StatusCode(b));
        // One bad value of three: Uncertain with the default 100 / 100.
        assert_eq!(run(id::AVERAGE, &d, 0, 10).status & 0xFFFF_0000, status::UNCERTAIN_DATA_SUB_NORMAL);
        let zero = [s(0, 0.0, g), s(3, 1.0, g), s(5, 0.0, g)];
        assert_eq!(val(&run(id::DURATION_IN_STATE_ZERO, &zero, 0, 10)), 8000.0);
        assert_eq!(val(&run(id::DURATION_IN_STATE_NON_ZERO, &zero, 0, 10)), 2000.0);
    }

    /// Count and NumberOfTransitions accept strings (`accepts`).
    #[test]
    fn count_and_transitions_on_strings() {
        let st = |t: i64, v: &str| Sample {
            value: Variant::string(v),
            status: status::GOOD,
            source_ts: t * S,
            server_ts: t * S,
        };
        let values = [st(1, "on"), st(2, "on"), st(3, "off"), st(4, "on")];
        let before = st(0, "off");
        let w = Window { before: Some(&before), values: &values, after: None };
        let run = |agg| {
            compute(
                agg,
                builtin::STRING,
                true,
                &Config::default(),
                Interval { start: 0, end: 10 * S, partial: false, ts: 0 },
                &w,
            )
        };
        assert_eq!(run(id::COUNT).value, Variant::Int32(4));
        // off -> on, on -> off, off -> on.
        assert_eq!(run(id::NUMBER_OF_TRANSITIONS).value, Variant::Int32(3));
    }

    #[test]
    fn extremes_leave_nan_out() {
        let dv = |t: i64, f: f64| Sample {
            value: Variant::Double(f),
            status: status::GOOD,
            source_ts: t * S,
            server_ts: t * S,
        };
        let run = |agg, values: &[Sample]| {
            let w = Window { before: None, values, after: None };
            compute(
                agg,
                builtin::DOUBLE,
                false,
                &Config::default(),
                Interval { start: 0, end: 10 * S, partial: false, ts: 0 },
                &w,
            )
        };
        let all_nan = [dv(1, f64::NAN), dv(2, f64::NAN)];
        for agg in [id::MINIMUM, id::MAXIMUM_ACTUAL_TIME, id::RANGE, id::MINIMUM_ACTUAL_TIME2, id::MAXIMUM2] {
            assert_eq!(run(agg, &all_nan).status & 0xFFFF_0000, status::BAD_NO_DATA, "aggregate {agg}");
        }
        // A NaN first does not hide the real extremes.
        let mixed = [dv(1, f64::NAN), dv(2, 5.0), dv(3, 2.0)];
        assert_eq!(run(id::MINIMUM, &mixed).value, Variant::Double(2.0));
        assert_eq!(run(id::MAXIMUM, &mixed).value, Variant::Double(5.0));
        assert_eq!(run(id::MINIMUM_ACTUAL_TIME2, &mixed).value, Variant::Double(2.0));
    }

    #[test]
    fn config_rules() {
        assert!(Config { use_server_defaults: false, percent_bad: 40, percent_good: 50, ..Config::default() }
            .revise()
            .is_err());
        let c = Config { use_server_defaults: false, percent_bad: 50, percent_good: 60, ..Config::default() };
        assert_eq!(c.revise(), Ok(c));
        assert!(accepts(id::AVERAGE, builtin::DOUBLE));
        assert!(!accepts(id::AVERAGE, builtin::STRING));
        assert!(accepts(id::COUNT, builtin::STRING));
    }
}
