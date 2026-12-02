//! Network benchmark client: latency and throughput of an OPC UA server on
//! another machine (docs/load-testing.md).
//!
//!   netbench run <host:port> [options]
//!
//! The server holds writable Int32 variables `ns=<ns>;i=1..100`, like
//! `tests/compare/config` (start it with `tests/load/server.sh` or
//! `server.ps1`). The secure modes use the certificates the server returns in
//! GetEndpoints, so the server must accept the client's self-signed
//! certificate (`--trust-all-clients`).
//!
//! Each measure is printed and, with `--out`, written as a
//! `metric<TAB>value` line: `compare report a=x.tsv b=y.tsv` puts several runs
//! side by side (loopback against network, Linux against Windows...).
#[path = "load_common/mod.rs"]
mod load_common;

use fastua::types::Variant;
use load_common::{host_name, Sec, Target};
use std::io::Write;
use std::net::TcpStream;
use std::time::{Duration, Instant};

const USAGE: &str = "usage: netbench run <host:port> [options]

  --endpoint URL      endpoint URL sent in Hello (default: opc.tcp://<host:port>)
  --ns N              namespace index of the variables (default: 2)
  --security LIST     none,rsa,ecc (default: all three; rsa and ecc are skipped
                      if the server does not offer them)
  --samples N         timed requests per latency measure (default: 20000)
  --duration S        seconds per throughput measure (default: 5)
  --clients LIST      concurrent client counts (default: 1,4,16,64)
  --out FILE          also write the results as metric<TAB>value lines";

struct Opts {
    addr: String,
    endpoint: String,
    ns: u16,
    security: Vec<Sec>,
    samples: usize,
    duration: Duration,
    clients: Vec<usize>,
    out: Option<String>,
}

/// Latency distribution of `n` timed calls of `f` (after `n / 10` warm-up
/// calls), in µs: p50, p90, p99, p99.9, max.
fn latency(n: usize, mut f: impl FnMut(usize)) -> [f64; 5] {
    for i in 0..n / 10 {
        f(i);
    }
    let mut t = Vec::with_capacity(n);
    for i in 0..n {
        let s = Instant::now();
        f(i);
        t.push(s.elapsed().as_nanos() as u64);
    }
    percentiles(&mut t)
}

fn percentiles(t: &mut [u64]) -> [f64; 5] {
    if t.is_empty() {
        return [f64::NAN; 5];
    }
    t.sort_unstable();
    let n = t.len();
    let at = |q: usize| t[(n * q / 1000).min(n - 1)] as f64 / 1000.0;
    [at(500), at(900), at(990), at(999), t[n - 1] as f64 / 1000.0]
}

const QUANTILES: [&str; 5] = ["p50", "p90", "p99", "p99.9", "max"];

/// Results, in order: (metric, value).
struct Report(Vec<(String, f64)>);

impl Report {
    fn put(&mut self, k: String, v: f64) {
        println!("{k:<64} {v:>12.1}");
        self.0.push((k, v));
    }

    fn lat(&mut self, k: &str, q: [f64; 5]) {
        for (name, v) in QUANTILES.iter().zip(q) {
            self.put(format!("{k}, {name} (us)"), v);
        }
    }
}

fn parse(args: &[String]) -> Opts {
    let Some(addr) = args.first().filter(|a| !a.starts_with('-')) else {
        eprintln!("{USAGE}");
        std::process::exit(2);
    };
    let mut o = Opts {
        addr: addr.clone(),
        endpoint: format!("opc.tcp://{addr}"),
        ns: 2,
        security: vec![Sec::None, Sec::Rsa, Sec::Ecc],
        samples: 20_000,
        duration: Duration::from_secs(5),
        clients: vec![1, 4, 16, 64],
        out: None,
    };
    let mut it = args[1..].iter();
    let fail = |m: String| -> ! {
        eprintln!("{m}\n\n{USAGE}");
        std::process::exit(2)
    };
    while let Some(a) = it.next() {
        let mut v = || it.next().cloned().unwrap_or_else(|| fail(format!("missing value for {a}")));
        match a.as_str() {
            "--endpoint" => o.endpoint = v(),
            "--ns" => o.ns = v().parse().unwrap_or_else(|_| fail("bad --ns".into())),
            "--samples" => o.samples = v().parse().unwrap_or_else(|_| fail("bad --samples".into())),
            "--duration" => {
                o.duration = Duration::from_secs_f64(v().parse().unwrap_or_else(|_| fail("bad --duration".into())))
            }
            "--clients" => {
                o.clients =
                    v().split(',').map(|n| n.trim().parse().unwrap_or_else(|_| fail("bad --clients".into()))).collect()
            }
            "--security" => {
                o.security = v()
                    .split(',')
                    .map(|s| Sec::parse(s).unwrap_or_else(|| fail(format!("unknown security mode '{s}'"))))
                    .collect()
            }
            "--out" => o.out = Some(v()),
            _ => fail(format!("unknown option '{a}'")),
        }
    }
    o.samples = o.samples.max(100);
    o
}

fn run(opts: Opts) {
    let t = Target::new(&opts.addr, &opts.endpoint, opts.ns)
        .unwrap_or_else(|e| panic!("cannot reach {} (GetEndpoints): {e}", opts.addr));
    let o = &opts;
    let mut rep = Report(Vec::new());
    println!(
        "netbench: client {} ({} {}, {} cores) -> server {}",
        host_name(),
        std::env::consts::OS,
        std::env::consts::ARCH,
        std::thread::available_parallelism().map_or(0, |n| n.get()),
        o.addr
    );

    // Bare network round trip: a TCP handshake is one SYN / SYN-ACK exchange.
    let q = latency(200, |_| {
        let s = TcpStream::connect(&o.addr).expect("tcp connect");
        drop(s);
    });
    rep.put("TCP connect (network round trip), p50 (us)".into(), q[0]);
    rep.put("TCP connect (network round trip), p99 (us)".into(), q[2]);

    for &sec in &o.security {
        if t.offers(sec) {
            measure_policy(&t, o, sec, &mut rep);
        } else {
            println!("{}: not offered by the server, skipped", sec.name());
        }
    }
    // Several clients at once, one connection + session each, blocking.
    for &clients in &o.clients {
        measure_clients(&t, o, clients, &mut rep);
    }
    if let Some(out) = &o.out {
        let mut f = std::fs::File::create(out).expect("output file");
        for (k, v) in rep.0 {
            writeln!(f, "{k}\t{v}").unwrap();
        }
        println!("written to {out}");
    }
}

/// One security mode: connection cost, then Read and Write latencies with
/// a blocking and a busy-polling client, and pipelined Reads.
fn measure_policy(t: &Target, o: &Opts, sec: Sec, rep: &mut Report) {
    let s = sec.name();
    let q = latency(20, |_| t.connect(sec, false).unwrap().close().unwrap());
    rep.put(format!("{s} | connect + session, p50 (us)"), q[0]);
    for spin in [false, true] {
        let mode = if spin { "busy-poll client" } else { "blocking client" };
        let mut c = t.connect(sec, spin).unwrap();
        let one = t.items(1);
        let v = c.read(&one).unwrap();
        assert!(
            v[0].value.is_some() && v[0].status.unwrap_or(0) < 0x8000_0000,
            "{s}: bad read of ns={};i=1: {v:?} (wrong --ns?)",
            o.ns
        );
        rep.lat(&format!("{s} | Read 1 value, {mode}"), latency(o.samples, |_| drop(c.read(&one).unwrap())));
        if !spin {
            continue;
        }
        for n in [100, 1000] {
            let items = t.items(n);
            let q = latency((o.samples / 4).max(100), |_| drop(c.read(&items).unwrap()));
            rep.put(format!("{s} | Read {n} values, p50 (us)"), q[0]);
            rep.put(format!("{s} | Read {n} values, p99 (us)"), q[2]);
        }
        let node = one[0].0.clone();
        let q = latency(o.samples, |i| {
            let r = c.write(&[(node.clone(), Variant::Int32(i as i32))]).unwrap();
            assert_eq!(r[0], 0, "{s}: write failed");
        });
        rep.put(format!("{s} | Write 1 value, p50 (us)"), q[0]);
        rep.put(format!("{s} | Write 1 value, p99 (us)"), q[2]);
        // 64 Read requests in flight: hides the network round trip.
        let start = Instant::now();
        let mut n = 0;
        while start.elapsed() < o.duration {
            c.read_pipelined(&one, 64).unwrap();
            n += 64;
        }
        rep.put(format!("{s} | Read 1 value, 64 pipelined (req/s)"), n as f64 / start.elapsed().as_secs_f64());
        c.close().unwrap();
    }
}

/// `clients` blocking clients reading one value each for `o.duration`.
fn measure_clients(t: &Target, o: &Opts, clients: usize, rep: &mut Report) {
    let mut all: Vec<u64> = Vec::new();
    let (start, end) = (Instant::now(), Instant::now() + o.duration);
    std::thread::scope(|sc| {
        let hs: Vec<_> = (0..clients)
            .map(|_| {
                sc.spawn(move || {
                    let one = t.items(1);
                    let mut c = t.connect(Sec::None, false).unwrap();
                    let mut lat = Vec::with_capacity(1 << 16);
                    loop {
                        let s = Instant::now();
                        if s >= end {
                            break;
                        }
                        c.read(&one).unwrap();
                        lat.push(s.elapsed().as_nanos() as u64);
                    }
                    let _ = c.close();
                    lat
                })
            })
            .collect();
        for h in hs {
            all.extend(h.join().unwrap());
        }
    });
    let secs = start.elapsed().as_secs_f64();
    rep.put(format!("None | {clients} clients, Read 1 value (req/s)"), all.len() as f64 / secs);
    let q = percentiles(&mut all);
    rep.put(format!("None | {clients} clients, Read 1 value, p50 (us)"), q[0]);
    rep.put(format!("None | {clients} clients, Read 1 value, p99 (us)"), q[2]);
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match args.first().map(String::as_str) {
        Some("run") => run(parse(&args[1..])),
        _ => {
            eprintln!("{USAGE}");
            std::process::exit(2);
        }
    }
}
