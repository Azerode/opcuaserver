//! Benchmark of step 14: decoding a Read request and encoding its response,
//! for your crate (`miniua`) and for fastua. `cargo course scratch bench 14`.

mod common;

use common::{best_of, black_box, ns_per_op, report, Row};

macro_rules! measure {
    ($ua:ident) => {{
        use $ua::codec::{Reader, Writer};
        use $ua::types::*;
        // The body of a ReadRequest: MaxAge, TimestampsToReturn, then the
        // ReadValueIds (numeric NodeId, Value attribute, null IndexRange,
        // null DataEncoding), as clients send them.
        let request = |n: u32| {
            let mut buf = Vec::new();
            let mut w = Writer::new(&mut buf);
            w.f64(0.0);
            w.u32(2);
            w.i32(n as i32);
            for i in 0..n {
                w.node_id(&NodeId::Numeric(2, 1000 + i));
                w.u32(13);
                w.str(None);
                w.u16(0);
                w.str(None);
            }
            buf
        };
        // The general path: every field decoded.
        let decode = |buf: &[u8]| {
            let mut r = Reader::new(buf);
            r.f64().unwrap();
            r.u32().unwrap();
            let n = r.length(14).unwrap().unwrap_or(0);
            let mut sum = 0u32;
            for _ in 0..n {
                let id = r.node_id().unwrap();
                let attr = r.u32().unwrap();
                let range = r.str().unwrap();
                let (ns, name) = r.qualified_name_ref().unwrap();
                black_box((&id, range, ns, name));
                sum = sum.wrapping_add(attr);
            }
            sum
        };
        // The fast path, falling back to the general one.
        let decode_fast = |buf: &[u8]| {
            let mut r = Reader::new(buf);
            r.f64().unwrap();
            r.u32().unwrap();
            let n = r.length(14).unwrap().unwrap_or(0);
            let mut sum = 0u32;
            for _ in 0..n {
                let (id, attr) = match r.numeric_value_id(true) {
                    Some(x) => x,
                    None => {
                        let id = r.node_id().unwrap();
                        let attr = r.u32().unwrap();
                        r.str().unwrap();
                        r.qualified_name_ref().unwrap();
                        (id, attr)
                    }
                };
                black_box(&id);
                sum = sum.wrapping_add(attr);
            }
            sum
        };
        let one = request(1);
        let hundred = request(100);
        let dv = DataValue {
            value: Some(Variant::Double(21.5)),
            source_timestamp: Some(133_000_000_000_000_000),
            server_timestamp: Some(133_000_000_000_000_001),
            ..Default::default()
        };
        let mut reused = Vec::with_capacity(4096);
        [
            ns_per_op(2_000_000, || {
                black_box(decode(black_box(&one)));
            }),
            ns_per_op(50_000, || {
                black_box(decode(black_box(&hundred)));
            }),
            ns_per_op(50_000, || {
                black_box(decode_fast(black_box(&hundred)));
            }),
            ns_per_op(50_000, || {
                let mut buf = Vec::new();
                let mut w = Writer::new(&mut buf);
                for _ in 0..100 {
                    w.data_value(black_box(&dv));
                }
                black_box(buf);
            }),
            ns_per_op(50_000, || {
                reused.clear();
                let mut w = Writer::new(&mut reused);
                for _ in 0..100 {
                    w.data_value(black_box(&dv));
                }
                black_box(&reused);
            }),
            ns_per_op(2_000_000, || {
                let mut r = Reader::new(black_box(&[0x01u8, 0x02, 0xE8, 0x03][..]));
                black_box(r.node_id().unwrap());
            }),
        ]
    }};
}

fn main() {
    let (yours, fastua) = (measure!(miniua), measure!(fastua));
    let (yours, fastua) = (best_of(yours, measure!(miniua)), best_of(fastua, measure!(fastua)));
    let what = [
        ("decode ReadRequest x1", "ns"),
        ("decode ReadRequest x100, every field", "ns"),
        ("decode ReadRequest x100, numeric_value_id", "ns"),
        ("encode 100 DataValues, new Vec", "ns"),
        ("encode 100 DataValues, reused buffer", "ns"),
        ("decode one four-byte NodeId", "ns"),
    ];
    let rows: Vec<Row> = what
        .iter()
        .zip(yours.iter().zip(fastua))
        .map(|(&(what, unit), (&yours, fastua))| Row { what, unit, yours, fastua })
        .collect();
    report("Step 14: the codec on the hot path", &rows);
}
