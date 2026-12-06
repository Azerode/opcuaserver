//! Benchmark of step 32: aggregates, in process. Four aggregate functions
//! over one interval of 1 000 raw values (per value), and a processed read
//! of 100 000 historized values in 100 intervals, computed in place over
//! the history's window as `read_processed` does (per value). For your
//! crate (`miniua`) and for fastua. `cargo course scratch bench 32`.

mod common;

use common::{best_of, black_box, ns_per_op, report, Row};

const S: i64 = 10_000_000;

macro_rules! measure {
    ($ua:ident) => {{
        use $ua::aggregates::{compute, id, intervals, Config, Interval, Window};
        use $ua::history::History;
        use $ua::types::{builtin, status, Variant};
        use $ua::value::Sample;
        let sample = |i: i64| Sample {
            value: Variant::Double((i % 97) as f64 * 0.5),
            status: status::GOOD,
            source_ts: i * S / 100,
            server_ts: i * S / 100,
        };
        // One interval of 1 000 values, every 10 ms, with its bounds.
        let values: Vec<Sample> = (1..=1000).map(sample).collect();
        let (before, after) = (sample(0), sample(1001));
        let w = Window { before: Some(&before), values: &values, after: Some(&after) };
        let iv = Interval { start: 0, end: 1001 * S / 100, partial: false, ts: 0 };
        let cfg = Config::default();
        let per_value = |agg: u32| {
            ns_per_op(2_000, || {
                black_box(compute(black_box(agg), builtin::DOUBLE, false, &cfg, iv, &w));
            }) / 1000.0
        };
        let average = per_value(id::AVERAGE);
        let time_average = per_value(id::TIME_AVERAGE);
        let minimum = per_value(id::MINIMUM);
        let deviation = per_value(id::STANDARD_DEVIATION_SAMPLE);
        // A processed read: 100 000 values, 100 intervals of 10 s.
        let h = History::new(builtin::DOUBLE, 100_000);
        for i in 0..100_000 {
            h.record(sample(i));
        }
        let (start, end) = (0, 100_000 * S / 100);
        let processed = ns_per_op(20, || {
            h.window_with(start, end, |all| {
                for (s, e, partial, t) in intervals(start, end, 10_000.0) {
                    let a = all.values.partition_point(|x| x.source_ts < s);
                    let b = all.values.partition_point(|x| x.source_ts < e);
                    let window = Window {
                        before: if a > 0 { all.values.get(a - 1) } else { all.before },
                        values: &all.values[a..b],
                        after: all.values.get(b).or(all.after),
                    };
                    let iv = Interval { start: s, end: e, partial, ts: t };
                    black_box(compute(id::AVERAGE, builtin::DOUBLE, false, &cfg, iv, &window));
                }
            })
        }) / 100_000.0;
        [average, time_average, minimum, deviation, processed]
    }};
}

fn main() {
    let (yours, fastua) = (measure!(miniua), measure!(fastua));
    let (yours, fastua) = (best_of(yours, measure!(miniua)), best_of(fastua, measure!(fastua)));
    let what = [
        ("Average, per value", "ns"),
        ("TimeAverage, per value", "ns"),
        ("Minimum, per value", "ns"),
        ("StandardDeviationSample, per value", "ns"),
        ("Processed read (Average), per value", "ns"),
    ];
    let rows: Vec<Row> = what
        .iter()
        .zip(yours.iter().zip(fastua))
        .map(|(&(what, unit), (&yours, fastua))| Row { what, unit, yours, fastua })
        .collect();
    report("Step 32: aggregates, in process", &rows);
}
