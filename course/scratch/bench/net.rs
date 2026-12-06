//! The network benchmark of the course: times a running server through the
//! network with fastua's test client, whatever its code looks like inside.
//! Run it before a step and again after it: each run prints the previous
//! one next to it.
//!
//! `cargo course scratch bench net [ADDR] [DIR]` copies this file into
//! `examples/` of your crate and runs it with the address (default
//! 127.0.0.1:4840) and a history file in your crate's target directory.
//! Start your server first, in release mode: `cargo run --release`.
//!
//! Environment variables: `BENCH_READ` (the node read, default `i=2259`,
//! Server.ServerStatus.State, which every step has), `BENCH_WRITE` (a
//! writable Double variable, default `ns=1;s=Demo.Setpoint` (part 1's demo
//! node) or else `ns=2;s=Demo.Setpoint` (the same variable in the course's
//! configuration file, from step 18 on); the Write line is left out if the
//! write fails).

mod common;

use fastua::client::Client;
use fastua::types::{NodeId, Variant};
use std::collections::BTreeMap;
use std::time::Instant;

const VALUE: u32 = 13;

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let addr = args.get(1).map(String::as_str).unwrap_or("127.0.0.1:4840");
    let history = args.get(2).cloned();
    let read = node(&std::env::var("BENCH_READ").unwrap_or_else(|_| "i=2259".into()));
    let writes: Vec<NodeId> = match std::env::var("BENCH_WRITE") {
        Ok(id) => vec![node(&id)],
        Err(_) => vec![node("ns=1;s=Demo.Setpoint"), node("ns=2;s=Demo.Setpoint")],
    };
    let endpoint = format!("opc.tcp://{addr}");

    let mut results: Vec<(&str, &str, f64)> = Vec::new();

    // Connection, secure channel and session: what a client pays once.
    let mut setup = Vec::new();
    for _ in 0..20 {
        let t = Instant::now();
        let mut c = Client::connect(addr, &endpoint).unwrap_or_else(|e| stop(addr, e));
        c.create_session("bench").unwrap_or_else(|e| stop(addr, e));
        setup.push(t.elapsed().as_nanos() as f64 / 1000.0);
        let _ = c.close();
    }
    results.push(("connect + session (median)", "us", median(&mut setup)));

    let mut c = Client::connect(addr, &endpoint).unwrap_or_else(|e| stop(addr, e));
    c.create_session("bench").unwrap_or_else(|e| stop(addr, e));
    let one = [(read.clone(), VALUE)];
    let hundred: Vec<_> = (0..100).map(|_| (read.clone(), VALUE)).collect();

    let mut t = round_trips(5000, || {
        c.read(&one).unwrap();
    });
    results.push(("Read x1 round trip p50", "us", percentile(&mut t, 0.50)));
    results.push(("Read x1 round trip p99", "us", percentile(&mut t, 0.99)));
    let mut t = round_trips(1000, || {
        c.read(&hundred).unwrap();
    });
    results.push(("Read x100 round trip p50", "us", percentile(&mut t, 0.50)));

    let writable = writes.into_iter().find(|w| c.write(&[(w.clone(), Variant::Double(1.0))]).is_ok_and(|s| s == [0]));
    let written = writable.as_ref().map_or_else(|| "none".to_string(), |w| w.to_string());
    if let Some(write) = writable {
        let mut i = 0.0;
        let mut t = round_trips(2000, || {
            i += 1.0;
            c.write(&[(write.clone(), Variant::Double(i))]).unwrap();
        });
        results.push(("Write x1 round trip p50", "us", percentile(&mut t, 0.50)));
    }

    let objects = NodeId::ns0(85);
    let mut t = round_trips(2000, || {
        c.browse(&objects, 0).unwrap();
    });
    results.push(("Browse Objects round trip p50", "us", percentile(&mut t, 0.50)));

    // Many requests in flight: the server's own cost per request shows,
    // with less of the network wake-ups.
    let n = 64;
    let rounds = 200;
    let start = Instant::now();
    for _ in 0..rounds {
        c.read_pipelined(&one, n).unwrap();
    }
    let rate = (n * rounds) as f64 / start.elapsed().as_secs_f64();
    results.push(("Read x1, 64 in flight", "k req/s", rate / 1000.0));
    let _ = c.close();

    let previous = history.as_deref().map(load).unwrap_or_default();
    println!("\nNetwork benchmark of {addr} (read {read}, write {written})\n");
    println!("{:<34} {:>18} {:>18} {:>8}", "", "previous run", "this run", "change");
    for (what, unit, v) in &results {
        match previous.get(*what) {
            Some(p) => {
                let change = (v - p) / p * 100.0;
                println!("{what:<34} {p:>10.1} {unit:<7} {v:>10.1} {unit:<7} {change:>+7.1}%");
            }
            None => println!("{what:<34} {:>18} {v:>10.1} {unit:<7}", "-"),
        }
    }
    println!("\nLower is better, except req/s. Loopback latencies move by 10-30 % between runs:");
    println!("run it two or three times before drawing a conclusion.");
    if let Some(h) = history {
        save(&h, &results);
    }
}

fn node(text: &str) -> NodeId {
    NodeId::parse(text).unwrap_or_else(|e| panic!("{e}"))
}

fn stop(addr: &str, e: std::io::Error) -> ! {
    eprintln!("cannot talk to a server at {addr}: {e}");
    eprintln!("start yours first, in another terminal: cargo run --release");
    std::process::exit(1)
}

/// Microseconds of each of `n` calls of `f`.
fn round_trips(n: usize, mut f: impl FnMut()) -> Vec<f64> {
    for _ in 0..n / 10 {
        f();
    }
    (0..n)
        .map(|_| {
            let t = Instant::now();
            f();
            t.elapsed().as_nanos() as f64 / 1000.0
        })
        .collect()
}

fn percentile(v: &mut [f64], p: f64) -> f64 {
    v.sort_by(|a, b| a.total_cmp(b));
    v[((v.len() - 1) as f64 * p).round() as usize]
}

fn median(v: &mut [f64]) -> f64 {
    percentile(v, 0.5)
}

/// `what<TAB>value` lines.
fn load(path: &str) -> BTreeMap<String, f64> {
    let text = std::fs::read_to_string(path).unwrap_or_default();
    text.lines()
        .filter_map(|l| l.split_once('\t'))
        .filter_map(|(k, v)| Some((k.to_string(), v.parse().ok()?)))
        .collect()
}

fn save(path: &str, results: &[(&str, &str, f64)]) {
    if let Some(dir) = std::path::Path::new(path).parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    let text: String = results.iter().map(|(k, _, v)| format!("{k}\t{v}\n")).collect();
    if let Err(e) = std::fs::write(path, text) {
        eprintln!("{path}: {e}");
    }
}
