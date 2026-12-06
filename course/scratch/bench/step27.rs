//! Benchmark of step 27: the subscription engine, without the network, on
//! 10 000 Double variables each monitored by one item (1 ms sampling, one
//! subscription): creating the items, a sampling pass when nothing changed,
//! a pass where 1 % changed, and a pass where everything changed (sample,
//! queue, encode the NotificationMessage, keep it for Republish), for your
//! crate (`miniua`) and for fastua. `cargo course scratch bench 27`.

mod common;

use common::{best_of, black_box, report, Row};
use std::time::Instant;

const N: u32 = 10_000;

/// A configuration directory with `N` Double variables, ns=2;i=1..=N.
fn config() -> std::path::PathBuf {
    let dir = std::env::temp_dir().join(format!("course-bench27-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let items: Vec<String> =
        (1..=N).map(|i| format!(r#"{{ "Name": "V{i}", "NodeId": "i={i}", "Type": "Double" }}"#)).collect();
    let text = format!(
        r#"{{ "Name": "Bench", "Namespace": "urn:bench", "Subscriptions": [ {{ "Name": "All", "Items": [ {} ] }} ] }}"#,
        items.join(",\n")
    );
    std::fs::write(dir.join("bench.json"), text).unwrap();
    dir
}

macro_rules! measure {
    ($ua:ident, $dir:expr) => {{
        use $ua::address_space::{NodeKind, ServerInfo, ValueSource};
        use $ua::codec::Writer;
        use $ua::server::Limits;
        use $ua::subscription::{ItemParams, NewItem, PublishRequest, SessionSubs, SubParams, Subscription};
        use $ua::types::{status, NodeId, Variant};
        let store = $ua::reload::Store::open($dir, ServerInfo::default()).unwrap();
        let space = store.load_full();
        let l = Limits::default();
        let cells: Vec<_> = (1..=N)
            .map(|i| match &space.get(&NodeId::Numeric(2, i)).unwrap().kind {
                NodeKind::Variable { value: ValueSource::Cell(c), .. } => c.clone(),
                _ => unreachable!(),
            })
            .collect();
        let params = |i: u32| ItemParams {
            client_handle: i,
            sampling_ms: 1.0,
            filter: Default::default(),
            percent_deadband: false,
            filter_present: false,
            queue_size: 1,
            discard_oldest: true,
        };
        let item = |i: u32| NewItem {
            node: NodeId::Numeric(2, i),
            attribute: 13,
            range: None,
            mode: 2,
            ts: (true, true),
            can_write: true,
        };
        // Creating the items (best of 5 subscriptions).
        let mut create = f64::MAX;
        let mut kept = None;
        for _ in 0..5 {
            let mut sub = Subscription::new(1, SubParams::revise(&l, 1.0, 1_000_000, 10, 0, 0), true, 0);
            let t = Instant::now();
            for i in 1..=N {
                black_box(sub.create_item(&l, &space, item(i), &params(i), 0).unwrap());
            }
            create = create.min(t.elapsed().as_nanos() as f64 / N as f64);
            kept = Some(sub);
        }
        let mut st = SessionSubs::default();
        st.subs.push(kept.unwrap());
        let mut out = Vec::with_capacity(1 << 20);
        let mut now = 0u64;
        let mut seq = None;
        // One publishing cycle; `every`: write one value in `every` (0 = none).
        let mut cycle = |st: &mut SessionSubs, every: usize, round: u64| -> u64 {
            if every > 0 {
                for c in cells.iter().skip(round as usize % every).step_by(every) {
                    c.write(&Variant::Double(round as f64), status::GOOD, 1, 2);
                }
            }
            let mut acks = st.ack_buffer();
            if let Some(q) = seq.take() {
                acks.push(st.acknowledge(1, q));
            }
            let _ = st.queue(&l, PublishRequest { request_id: 1, channel_id: 1, handle: 1, deadline: u64::MAX, acks });
            now += 1_000_000;
            let t = Instant::now();
            st.tick(now, &space);
            out.clear();
            st.write_next(&l, now, 1, 64 << 20, &mut Writer::new(&mut out), true);
            let kept = st.keep_sent(&mut out, true);
            let ns = t.elapsed().as_nanos() as u64;
            if kept {
                seq = Some(st.subs[0].sequence().wrapping_sub(1));
            }
            ns
        };
        let mut results = vec![create];
        for every in [0, 100, 1] {
            let mut best = u64::MAX;
            for round in 0..200 {
                best = best.min(cycle(&mut st, every, round + 1));
            }
            // The pass over unchanged values is too fast to show per item.
            results.push(if every == 0 { best as f64 } else { best as f64 / N as f64 });
        }
        <[f64; 4]>::try_from(results).unwrap()
    }};
}

fn main() {
    let dir = config();
    let (yours, fastua) = (measure!(miniua, &dir), measure!(fastua, &dir));
    let (yours, fastua) = (best_of(yours, measure!(miniua, &dir)), best_of(fastua, measure!(fastua, &dir)));
    let what = [
        ("CreateMonitoredItems, per item", "ns"),
        ("Sampling pass, nothing changed, all items", "ns"),
        ("Publishing cycle, 1 % changed, per item", "ns"),
        ("Publishing cycle, all changed, per item", "ns"),
    ];
    let rows: Vec<Row> = what
        .iter()
        .zip(yours.iter().zip(fastua))
        .map(|(&(what, unit), (&yours, fastua))| Row { what, unit, yours, fastua })
        .collect();
    report("Step 27: the subscription engine, 10 000 items, in process", &rows);
}
