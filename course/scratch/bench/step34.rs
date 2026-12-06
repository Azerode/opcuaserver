//! Benchmark of step 34: the JSON encoding, in process. A ReadRequest of
//! one value and of 100 values transcoded from JSON to binary, and the
//! matching ReadResponses from binary to JSON (per message, and per value
//! for the large ones). For your crate (`miniua`) and for fastua.
//! `cargo course scratch bench 34`.

mod common;

use common::{best_of, black_box, ns_per_op, report, Row};

/// A ReadRequest of `n` values of namespace 1, as a client sends it.
fn read_request(n: usize) -> String {
    let nodes: Vec<String> = (0..n).map(|i| format!(r#"{{"NodeId":"nsu=urn:a;i={i}","AttributeId":13}}"#)).collect();
    format!(
        r#"{{"TypeId":"i=629","Body":{{"RequestHeader":{{"AuthenticationToken":"b=AAECAwQFBgc=","RequestHandle":7}},
        "TimestampsToReturn":2,"NodesToRead":[{}]}}}}"#,
        nodes.join(",")
    )
}

/// The ReadResponse of `n` Doubles, as JSON (made binary by the transcoder).
fn read_response(n: usize) -> String {
    let values: Vec<String> = (0..n)
        .map(|i| format!(r#"{{"UaType":11,"Value":{i}.5,"ServerTimestamp":"2026-01-01T00:00:00.1234567Z"}}"#))
        .collect();
    format!(
        r#"{{"TypeId":"i=632","Body":{{"ResponseHeader":{{"Timestamp":"2026-01-01T00:00:00Z","RequestHandle":7}},
        "Results":[{}]}}}}"#,
        values.join(",")
    )
}

macro_rules! measure {
    ($ua:ident) => {{
        use $ua::json::Transcoder;
        let ns: Vec<std::sync::Arc<str>> = vec!["http://opcfoundation.org/UA/".into(), "urn:a".into()];
        let t = Transcoder::new(&ns);
        let mut out = Vec::with_capacity(64 * 1024);
        let mut to_binary = |json: &str, iters: u64| {
            ns_per_op(iters, || {
                out.clear();
                t.message_to_binary(black_box(json.as_bytes()), &mut out).unwrap();
            })
        };
        let (one, hundred) = (read_request(1), read_request(100));
        let req1 = to_binary(&one, 100_000);
        let req100 = to_binary(&hundred, 2_000) / 100.0;
        let binary = |json: &str| {
            let mut b = Vec::new();
            t.message_to_binary(json.as_bytes(), &mut b).unwrap();
            b
        };
        let (one, hundred) = (binary(&read_response(1)), binary(&read_response(100)));
        let to_json = |bin: &[u8], iters: u64| {
            ns_per_op(iters, || {
                black_box(t.message_to_json(black_box(bin)).unwrap());
            })
        };
        let resp1 = to_json(&one, 100_000);
        let resp100 = to_json(&hundred, 2_000) / 100.0;
        [req1, req100, resp1, resp100]
    }};
}

fn main() {
    let (yours, fastua) = (measure!(miniua), measure!(fastua));
    let (yours, fastua) = (best_of(yours, measure!(miniua)), best_of(fastua, measure!(fastua)));
    let what = [
        ("ReadRequest JSON -> binary, 1 value", "ns"),
        ("ReadRequest JSON -> binary, per value of 100", "ns"),
        ("ReadResponse binary -> JSON, 1 value", "ns"),
        ("ReadResponse binary -> JSON, per value of 100", "ns"),
    ];
    let rows: Vec<Row> = what
        .iter()
        .zip(yours.iter().zip(fastua))
        .map(|(&(what, unit), (&yours, fastua))| Row { what, unit, yours, fastua })
        .collect();
    report("Step 34: the JSON encoding, in process", &rows);
}
