//! Endurance (soak) test: sustained load on an OPC UA server for minutes or
//! hours, with latency, throughput, errors and the server's memory and
//! handles sampled over time (docs/load-testing.md).
//!
//!   soak run <host:port> [options]      load + sampling, summary and checks
//!   soak monitor <pid> [options]        process sampling only, on the server host
//!   soak limit <pid> [--cpus N] [--memory-mb M]   confine a running process
//!   soak hog <threads> [--duration T]   burn CPU (noisy neighbours)
//!
//! The load mixes long-lived and short-lived clients:
//! - readers: one session each, Read of 1 value in a loop (`--rate` per reader,
//!   0 = as fast as possible);
//! - a writer: one Write of the 100 variables every `--write-ms`;
//! - subscribers: one subscription each on the 100 variables, Publish in a
//!   loop; a gap in the sequence numbers counts as a lost notification;
//! - churn: connect + session + Read + close every `--churn-ms`, and every
//!   10th time the TCP connection is dropped without closing (abort).
//!
//! Long-lived clients renew their secure channel every 5 minutes and
//! reconnect after an error. Every `--interval` a line is printed and written
//! to the CSV file: request rates, Read latency percentiles over the
//! interval, error counters, the server's ServerDiagnosticsSummary counters
//! and, with `--server-pid` (same machine), its memory, handles and CPU.
//! At the end the first and last parts of the run are compared; `--check`
//! turns the comparison into a pass / fail exit code.
#[path = "load_common/mod.rs"]
mod load_common;

use fastua::client::{Client, MonitorSpec};
use fastua::types::{NodeId, Variant};
use load_common::{host_name, Sec, Target};
use std::io::{self, Write};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering::Relaxed};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

const USAGE: &str = "usage: soak run <host:port> [options]
       soak monitor <pid> [--interval T] [--duration T] [--out FILE]
       soak limit <pid> [--cpus N] [--memory-mb M]
       soak hog <threads> [--duration T]

  --duration T        length of the run: 90s, 30m, 8h... (default: 10m)
  --interval T        sampling interval (default: 10s)
  --warmup T          start of the run left out of the comparison
                      (default: 10 % of the duration, at least 60 s)
  --endpoint URL      endpoint URL sent in Hello (default: opc.tcp://<host:port>)
  --ns N              namespace index of the 100 variables (default: 2)
  --security MODE     none, rsa or ecc, for every client (default: none)
  --readers N         reader sessions (default: 4)
  --rate R            Read requests per second per reader, 0 = no limit (default: 0)
  --write-ms MS       one Write of the 100 variables every MS (default: 10, 0 = off)
  --subscribers N     subscriptions on the 100 variables (default: 2)
  --publish-ms MS     publishing interval and sampling interval (default: 50)
  --churn-ms MS       one short session every MS (default: 200, 0 = off)
  --server-pid PID    sample this local process (memory, handles, threads, CPU)
  --out FILE          CSV file of the samples (default: soak.csv)
  --label NAME        name of the run in the --report table
  --report FILE       append one Markdown table row with the run's summary
  --check             exit with status 1 if a check fails (see the summary)
  --max-rss-growth-mb N     check: server memory growth after warm-up (default: 32)
  --max-handle-growth N     check: server handles / fds growth after warm-up (default: 64)
  --max-p99-ratio X         check: last p99 / first p99 (default: 4)
  --min-throughput-ratio X  check: last Read rate / first Read rate (default: 0.5)";

/// Renew the secure channel this often (the client asks for 10 minute tokens).
const RENEW: Duration = Duration::from_secs(300);

// ---------------------------------------------------------------- histogram

/// Log-linear latency histogram in nanoseconds: 16 sub-buckets per power of
/// two (about 4 % resolution), atomic so that every worker records into it.
struct Hist {
    buckets: Vec<AtomicU64>,
    max: AtomicU64,
}

impl Hist {
    fn new() -> Hist {
        Hist { buckets: (0..64 * 16).map(|_| AtomicU64::new(0)).collect(), max: AtomicU64::new(0) }
    }

    fn index(ns: u64) -> usize {
        if ns < 16 {
            return ns as usize;
        }
        let major = 63 - ns.leading_zeros() as usize; // >= 4
        let sub = ((ns >> (major - 4)) & 15) as usize;
        (major - 3) * 16 + sub
    }

    /// Middle of a bucket, in ns.
    fn value(i: usize) -> f64 {
        if i < 16 {
            return i as f64;
        }
        let (major, sub) = (i / 16 + 3, (i % 16) as u64);
        let low = (16 + sub) << (major - 4);
        low as f64 + (1u64 << (major - 4)) as f64 / 2.0
    }

    fn record(&self, d: Duration) {
        let ns = d.as_nanos() as u64;
        self.buckets[Self::index(ns)].fetch_add(1, Relaxed);
        self.max.fetch_max(ns, Relaxed);
    }

    /// Counts since the last call, reset; and the max.
    fn take(&self) -> (Vec<u64>, u64) {
        (self.buckets.iter().map(|b| b.swap(0, Relaxed)).collect(), self.max.swap(0, Relaxed))
    }
}

/// Quantile `q` (0..1) of histogram counts, in µs.
fn quantile(counts: &[u64], q: f64) -> f64 {
    let total: u64 = counts.iter().sum();
    if total == 0 {
        return f64::NAN;
    }
    let rank = ((total as f64 * q).ceil() as u64).max(1);
    let mut seen = 0;
    for (i, &c) in counts.iter().enumerate() {
        seen += c;
        if seen >= rank {
            return Hist::value(i) / 1000.0;
        }
    }
    f64::NAN
}

// ---------------------------------------------------------------- shared state

#[derive(Default)]
struct Counters {
    reads: AtomicU64,
    writes: AtomicU64,
    notifications: AtomicU64,
    churn: AtomicU64,
    errors: AtomicU64,
    reconnects: AtomicU64,
    lost: AtomicU64,
}

struct Shared {
    target: Target,
    sec: Sec,
    stop: AtomicBool,
    c: Counters,
    read_lat: Hist,
    /// First error messages, for the summary.
    first_errors: Mutex<Vec<String>>,
}

impl Shared {
    fn error(&self, who: &str, e: &io::Error) {
        self.c.errors.fetch_add(1, Relaxed);
        let mut v = self.first_errors.lock().unwrap();
        if v.len() < 20 {
            let msg = format!("{who}: {e}");
            eprintln!("error: {msg}");
            v.push(msg);
        }
    }

    fn stopped(&self) -> bool {
        self.stop.load(Relaxed)
    }

    /// Sleeps up to `d`, waking early when the run stops.
    fn sleep(&self, d: Duration) {
        let end = Instant::now() + d;
        while !self.stopped() {
            let now = Instant::now();
            if now >= end {
                break;
            }
            std::thread::sleep((end - now).min(Duration::from_millis(100)));
        }
    }
}

/// Runs `step` on a long-lived session until the run stops; reconnects
/// (after `setup`) when a step fails, and renews the channel every 5 minutes.
fn long_lived<S>(
    sh: &Shared,
    who: &str,
    mut setup: impl FnMut(&mut Client) -> io::Result<S>,
    mut step: impl FnMut(&mut Client, &mut S) -> io::Result<()>,
) {
    let mut failed = false;
    while !sh.stopped() {
        let session = sh.target.connect(sh.sec, false).and_then(|mut c| setup(&mut c).map(|s| (c, s)));
        let (mut c, mut s) = match session {
            Ok(x) => x,
            Err(e) => {
                sh.error(who, &e);
                sh.sleep(Duration::from_secs(1));
                continue;
            }
        };
        if failed {
            sh.c.reconnects.fetch_add(1, Relaxed);
        }
        let mut renewed = Instant::now();
        let r = loop {
            if sh.stopped() {
                break Ok(());
            }
            if renewed.elapsed() > RENEW {
                if let Err(e) = c.open(1) {
                    break Err(e);
                }
                renewed = Instant::now();
            }
            if let Err(e) = step(&mut c, &mut s) {
                break Err(e);
            }
        };
        match r {
            Ok(()) => {
                let _ = c.close();
            }
            Err(e) => {
                sh.error(who, &e);
                failed = true;
                sh.sleep(Duration::from_millis(200));
            }
        }
    }
}

fn reader(sh: &Shared, rate: f64) {
    let one = sh.target.items(1);
    let period = (rate > 0.0).then(|| Duration::from_secs_f64(1.0 / rate));
    let mut next = Instant::now();
    long_lived(
        sh,
        "reader",
        |_| Ok(()),
        |c, _| {
            let s = Instant::now();
            let v = c.read(&one)?;
            sh.read_lat.record(s.elapsed());
            if v.first().and_then(|d| d.status).unwrap_or(0) >= 0x8000_0000 {
                return Err(io::Error::other(format!("Read status {:08X}", v[0].status.unwrap())));
            }
            sh.c.reads.fetch_add(1, Relaxed);
            if let Some(p) = period {
                next += p;
                let now = Instant::now();
                if next > now {
                    std::thread::sleep(next - now);
                } else {
                    next = now; // late: no burst to catch up
                }
            }
            Ok(())
        },
    );
}

fn writer(sh: &Shared, every: Duration) {
    let nodes: Vec<NodeId> = sh.target.items(100).into_iter().map(|(n, _)| n).collect();
    let mut i = 0i32;
    long_lived(
        sh,
        "writer",
        |_| Ok(()),
        |c, _| {
            i = i.wrapping_add(1);
            let items: Vec<(NodeId, Variant)> = nodes.iter().map(|n| (n.clone(), Variant::Int32(i))).collect();
            let r = c.write(&items)?;
            if let Some(bad) = r.iter().find(|&&s| s >= 0x8000_0000) {
                return Err(io::Error::other(format!("Write status {bad:08X}")));
            }
            sh.c.writes.fetch_add(1, Relaxed);
            sh.sleep(every);
            Ok(())
        },
    );
}

fn subscriber(sh: &Shared, publish_ms: f64) {
    // (subscription id, last data sequence number, acknowledgement to send)
    long_lived(
        sh,
        "subscriber",
        |c| {
            let (sub, _, _, _) = c.create_subscription(publish_ms, 300, 10)?;
            let specs: Vec<MonitorSpec> = sh
                .target
                .items(100)
                .into_iter()
                .enumerate()
                .map(|(i, (n, _))| MonitorSpec { sampling_ms: publish_ms, ..MonitorSpec::value(n, i as u32) })
                .collect();
            let r = c.monitor(sub, &specs)?;
            if let Some(bad) = r.iter().find(|m| m.0 >= 0x8000_0000) {
                return Err(io::Error::other(format!("CreateMonitoredItems status {:08X}", bad.0)));
            }
            Ok((sub, 0u32, Vec::<(u32, u32)>::new()))
        },
        |c, (sub, last, acks)| {
            let p = c.publish(acks)?;
            acks.clear();
            if p.fault != 0 {
                return Err(io::Error::other(format!("Publish fault {:08X}", p.fault)));
            }
            let m = &p.message;
            if !m.data.is_empty() || m.status_change.is_some() {
                if *last != 0 && m.seq != last.wrapping_add(1) {
                    sh.c.lost.fetch_add(m.seq.wrapping_sub(*last).wrapping_sub(1) as u64, Relaxed);
                }
                *last = m.seq;
                acks.push((*sub, m.seq));
                sh.c.notifications.fetch_add(m.data.len() as u64, Relaxed);
            }
            Ok(())
        },
    );
}

fn churn(sh: &Shared, every: Duration) {
    let one = sh.target.items(1);
    let mut n = 0u64;
    while !sh.stopped() {
        let r = sh.target.connect(sh.sec, false).and_then(|mut c| {
            c.read(&one)?;
            n += 1;
            if n % 10 == 0 {
                drop(c); // abort: no CloseSession, the session times out on the server
                Ok(())
            } else {
                c.close()
            }
        });
        match r {
            Ok(()) => drop(sh.c.churn.fetch_add(1, Relaxed)),
            Err(e) => sh.error("churn", &e),
        }
        sh.sleep(every);
    }
}

// ---------------------------------------------------------------- process sampling

/// One sample of a process: resident memory (MB), handles or fds, threads,
/// CPU time (s). NaN when unknown.
#[derive(Clone, Copy)]
struct ProcSample {
    rss_mb: f64,
    handles: f64,
    threads: f64,
    cpu_s: f64,
}

impl ProcSample {
    const NONE: ProcSample = ProcSample { rss_mb: f64::NAN, handles: f64::NAN, threads: f64::NAN, cpu_s: f64::NAN };
}

#[cfg(target_os = "linux")]
fn proc_sample(pid: u32) -> Option<ProcSample> {
    let status = std::fs::read_to_string(format!("/proc/{pid}/status")).ok()?;
    let field = |name: &str| {
        status.lines().find_map(|l| l.strip_prefix(name)).and_then(|v| v.split_whitespace().next()?.parse::<f64>().ok())
    };
    let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    // Fields after the command name (which may hold spaces): utime is the 12th.
    let rest: Vec<&str> = stat[stat.rfind(')')? + 2..].split_whitespace().collect();
    let ticks = unsafe { libc::sysconf(libc::_SC_CLK_TCK) } as f64;
    let cpu = (rest.get(11)?.parse::<f64>().ok()? + rest.get(12)?.parse::<f64>().ok()?) / ticks;
    let fds = std::fs::read_dir(format!("/proc/{pid}/fd")).map_or(f64::NAN, |d| d.count() as f64);
    Some(ProcSample {
        rss_mb: field("VmRSS:").map_or(f64::NAN, |kb| kb / 1024.0),
        handles: fds,
        threads: field("Threads:").unwrap_or(f64::NAN),
        cpu_s: cpu,
    })
}

#[cfg(windows)]
fn proc_sample(pid: u32) -> Option<ProcSample> {
    use windows_sys::Win32::Foundation::{CloseHandle, FILETIME};
    use windows_sys::Win32::System::ProcessStatus::{K32GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS};
    use windows_sys::Win32::System::Threading::{
        GetProcessHandleCount, GetProcessTimes, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION,
    };
    unsafe {
        let h = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
        if h.is_null() {
            return None;
        }
        let mut mem: PROCESS_MEMORY_COUNTERS = std::mem::zeroed();
        mem.cb = std::mem::size_of::<PROCESS_MEMORY_COUNTERS>() as u32;
        let rss = if K32GetProcessMemoryInfo(h, &mut mem, mem.cb) != 0 {
            mem.WorkingSetSize as f64 / (1024.0 * 1024.0)
        } else {
            f64::NAN
        };
        let mut handles = 0u32;
        let handles = if GetProcessHandleCount(h, &mut handles) != 0 { handles as f64 } else { f64::NAN };
        let z = FILETIME { dwLowDateTime: 0, dwHighDateTime: 0 };
        let (mut c, mut e, mut k, mut u) = (z, z, z, z);
        let ft = |f: FILETIME| ((f.dwHighDateTime as u64) << 32 | f.dwLowDateTime as u64) as f64 / 1e7;
        let cpu = if GetProcessTimes(h, &mut c, &mut e, &mut k, &mut u) != 0 { ft(k) + ft(u) } else { f64::NAN };
        // A process that has exited still answers until its handle closes.
        let mut code = 0u32;
        let alive = windows_sys::Win32::System::Threading::GetExitCodeProcess(h, &mut code) != 0 && code == 259;
        CloseHandle(h);
        alive.then_some(ProcSample { rss_mb: rss, handles, threads: f64::NAN, cpu_s: cpu })
    }
}

#[cfg(not(any(target_os = "linux", windows)))]
fn proc_sample(_pid: u32) -> Option<ProcSample> {
    None
}

// ---------------------------------------------------------------- options

fn parse_duration(s: &str) -> Option<Duration> {
    let s = s.trim();
    let (num, unit) = match s.find(|c: char| c.is_ascii_alphabetic()) {
        Some(i) => s.split_at(i),
        None => (s, "s"),
    };
    let mult = match unit {
        "ms" => 0.001,
        "s" => 1.0,
        "m" | "min" => 60.0,
        "h" => 3600.0,
        _ => return None,
    };
    let v: f64 = num.parse().ok()?;
    (v >= 0.0).then(|| Duration::from_secs_f64(v * mult))
}

struct Opts {
    addr: String,
    endpoint: String,
    ns: u16,
    sec: Sec,
    duration: Duration,
    interval: Duration,
    warmup: Option<Duration>,
    readers: usize,
    rate: f64,
    write_ms: f64,
    subscribers: usize,
    publish_ms: f64,
    churn_ms: f64,
    server_pid: Option<u32>,
    out: String,
    label: String,
    report: Option<String>,
    check: bool,
    max_rss_growth_mb: f64,
    max_handle_growth: f64,
    max_p99_ratio: f64,
    min_throughput_ratio: f64,
}

fn fail(m: String) -> ! {
    eprintln!("{m}\n\n{USAGE}");
    std::process::exit(2)
}

fn parse(target: &str, args: &[String]) -> Opts {
    let mut o = Opts {
        addr: target.to_string(),
        endpoint: format!("opc.tcp://{target}"),
        ns: 2,
        sec: Sec::None,
        duration: Duration::from_secs(600),
        interval: Duration::from_secs(10),
        warmup: None,
        readers: 4,
        rate: 0.0,
        write_ms: 10.0,
        subscribers: 2,
        publish_ms: 50.0,
        churn_ms: 200.0,
        server_pid: None,
        out: "soak.csv".into(),
        label: String::new(),
        report: None,
        check: false,
        max_rss_growth_mb: 32.0,
        max_handle_growth: 64.0,
        max_p99_ratio: 4.0,
        min_throughput_ratio: 0.5,
    };
    let mut it = args.iter();
    while let Some(a) = it.next() {
        let mut v = || it.next().cloned().unwrap_or_else(|| fail(format!("missing value for {a}")));
        let num = |s: String| -> f64 { s.parse().unwrap_or_else(|_| fail(format!("bad value '{s}' for {a}"))) };
        let dur = |s: String| parse_duration(&s).unwrap_or_else(|| fail(format!("bad duration '{s}' for {a}")));
        match a.as_str() {
            "--duration" => o.duration = dur(v()),
            "--interval" => o.interval = dur(v()).max(Duration::from_millis(100)),
            "--warmup" => o.warmup = Some(dur(v())),
            "--endpoint" => o.endpoint = v(),
            "--ns" => o.ns = num(v()) as u16,
            "--security" => o.sec = Sec::parse(&v()).unwrap_or_else(|| fail("--security: none, rsa or ecc".into())),
            "--readers" => o.readers = num(v()) as usize,
            "--rate" => o.rate = num(v()),
            "--write-ms" => o.write_ms = num(v()),
            "--subscribers" => o.subscribers = num(v()) as usize,
            "--publish-ms" => o.publish_ms = num(v()),
            "--churn-ms" => o.churn_ms = num(v()),
            "--server-pid" => o.server_pid = Some(num(v()) as u32),
            "--out" => o.out = v(),
            "--label" => o.label = v(),
            "--report" => o.report = Some(v()),
            "--check" => o.check = true,
            "--max-rss-growth-mb" => o.max_rss_growth_mb = num(v()),
            "--max-handle-growth" => o.max_handle_growth = num(v()),
            "--max-p99-ratio" => o.max_p99_ratio = num(v()),
            "--min-throughput-ratio" => o.min_throughput_ratio = num(v()),
            _ => fail(format!("unknown option '{a}'")),
        }
    }
    o
}

// ---------------------------------------------------------------- run

/// Columns of the CSV file, in order.
const COLUMNS: [&str; 21] = [
    "time_s",
    "reads_per_s",
    "read_p50_us",
    "read_p99_us",
    "read_p999_us",
    "read_max_us",
    "writes_per_s",
    "notifications_per_s",
    "churn_per_s",
    "errors",
    "reconnects",
    "lost_notifications",
    "server_sessions",
    "server_subscriptions",
    "session_timeouts",
    "session_aborts",
    "rejected_requests",
    "rss_mb",
    "handles",
    "threads",
    "cpu_pct",
];
const C_READS: usize = 1;
const C_P50: usize = 2;
const C_P99: usize = 3;
const C_P999: usize = 4;
const C_MAX: usize = 5;
const C_NOTIF: usize = 7;
const C_SESSIONS: usize = 12;
const C_RSS: usize = 17;
const C_HANDLES: usize = 18;
const C_THREADS: usize = 19;
const C_CPU: usize = 20;

/// ServerDiagnosticsSummary: CurrentSessionCount, CurrentSubscriptionCount,
/// SessionTimeoutCount, SessionAbortCount, RejectedRequestsCount.
const DIAG_NODES: [u32; 5] = [2277, 2285, 2281, 2282, 2288];

fn diag(c: &mut Option<Client>, t: &Target) -> [f64; 5] {
    let items: Vec<(NodeId, u32)> = DIAG_NODES.iter().map(|&i| (NodeId::ns0(i), 13)).collect();
    if c.is_none() {
        *c = t.connect(Sec::None, false).ok();
    }
    let vals = c.as_mut().and_then(|cl| cl.read(&items).ok());
    let Some(vals) = vals else {
        *c = None;
        return [f64::NAN; 5];
    };
    let mut out = [f64::NAN; 5];
    for (o, v) in out.iter_mut().zip(vals) {
        if let Some(Variant::UInt32(n)) = v.value {
            *o = n as f64;
        }
    }
    out
}

fn csv_row(row: &[f64]) -> String {
    row.iter().map(|v| if v.is_nan() { String::new() } else { format!("{v:.2}") }).collect::<Vec<_>>().join(",")
}

fn run(o: Opts) {
    let target = Target::new(&o.addr, &o.endpoint, o.ns)
        .unwrap_or_else(|e| fail(format!("cannot reach {} (GetEndpoints): {e}", o.addr)));
    if !target.offers(o.sec) {
        fail(format!("the server does not offer {}", o.sec.name()));
    }
    let sh = Arc::new(Shared {
        target,
        sec: o.sec,
        stop: AtomicBool::new(false),
        c: Counters::default(),
        read_lat: Hist::new(),
        first_errors: Mutex::new(Vec::new()),
    });
    print_banner(&o);
    let threads = start_load(&sh, &o);

    let mut csv = std::fs::File::create(&o.out).unwrap_or_else(|e| fail(format!("{}: {e}", o.out)));
    writeln!(csv, "{}", COLUMNS.join(",")).unwrap();
    print_header();

    let start = Instant::now();
    let mut sampler = Sampler::new(&sh, &o);
    let mut rows: Vec<Vec<f64>> = Vec::new();
    let mut server_gone = false;
    while start.elapsed() < o.duration {
        let next = start + o.interval * (rows.len() as u32 + 1);
        let wait = next.saturating_duration_since(Instant::now());
        std::thread::sleep(wait.min(o.duration.saturating_sub(start.elapsed())));
        let row;
        (row, server_gone) = sampler.row(&sh, &o, start);
        print_row(&row);
        writeln!(csv, "{}", csv_row(&row)).unwrap();
        csv.flush().unwrap();
        rows.push(row);
        if server_gone {
            eprintln!("server process {} is gone", o.server_pid.unwrap());
            break;
        }
    }
    sh.stop.store(true, Relaxed);
    for t in threads {
        let _ = t.join();
    }
    verdict(&sh, &o, &rows, server_gone);
}

fn print_banner(o: &Opts) {
    println!(
        "soak: client {} ({} {}) -> server {} ({}), {} s, {} readers (rate {}), writer every {} ms, \
         {} subscribers at {} ms, churn every {} ms",
        host_name(),
        std::env::consts::OS,
        std::env::consts::ARCH,
        o.addr,
        o.sec.name(),
        o.duration.as_secs(),
        o.readers,
        if o.rate > 0.0 { format!("{}/s", o.rate) } else { "max".into() },
        o.write_ms,
        o.subscribers,
        o.publish_ms,
        o.churn_ms
    );
}

/// One thread per reader and subscriber, plus the writer and the churn
/// thread when they are enabled.
fn start_load(sh: &Arc<Shared>, o: &Opts) -> Vec<std::thread::JoinHandle<()>> {
    let mut threads = Vec::new();
    for _ in 0..o.readers {
        let (sh, rate) = (sh.clone(), o.rate);
        threads.push(std::thread::spawn(move || reader(&sh, rate)));
    }
    if o.write_ms > 0.0 {
        let (sh, d) = (sh.clone(), Duration::from_secs_f64(o.write_ms / 1000.0));
        threads.push(std::thread::spawn(move || writer(&sh, d)));
    }
    for _ in 0..o.subscribers {
        let (sh, ms) = (sh.clone(), o.publish_ms);
        threads.push(std::thread::spawn(move || subscriber(&sh, ms)));
    }
    if o.churn_ms > 0.0 {
        let (sh, d) = (sh.clone(), Duration::from_secs_f64(o.churn_ms / 1000.0));
        threads.push(std::thread::spawn(move || churn(&sh, d)));
    }
    threads
}

fn print_header() {
    println!(
        "{:>7} {:>9} {:>8} {:>8} {:>9} {:>8} {:>9} {:>6} {:>6} {:>5} {:>8} {:>8} {:>7} {:>6}",
        "time_s",
        "reads/s",
        "p50_us",
        "p99_us",
        "max_us",
        "writes/s",
        "notif/s",
        "churn",
        "errors",
        "lost",
        "sessions",
        "rss_mb",
        "handles",
        "cpu%"
    );
}

/// The columns of a row shown on the console (the CSV has them all).
fn print_row(row: &[f64]) {
    println!(
        "{:>7.0} {:>9.0} {:>8.1} {:>8.1} {:>9.0} {:>8.0} {:>9.0} {:>6.1} {:>6} {:>5} {:>8} {:>8.1} {:>7} {:>6.0}",
        row[0],
        row[1],
        row[2],
        row[3],
        row[5],
        row[6],
        row[7],
        row[8],
        row[9],
        row[11],
        row[12],
        row[17],
        row[18],
        row[20]
    );
}

/// Takes one row of measures per interval: rates since the last row,
/// read latency quantiles, server diagnostics and process figures.
struct Sampler {
    diag_client: Option<Client>,
    prev_cpu: f64,
    last: Instant,
}

impl Sampler {
    /// Starts the counters from zero.
    fn new(sh: &Shared, o: &Opts) -> Sampler {
        sh.read_lat.take();
        for k in [&sh.c.reads, &sh.c.writes, &sh.c.notifications, &sh.c.churn] {
            take(k);
        }
        let prev_cpu = o.server_pid.and_then(proc_sample).map_or(f64::NAN, |p| p.cpu_s);
        Sampler { diag_client: None, prev_cpu, last: Instant::now() }
    }

    /// The row (see `COLUMNS`), and whether the server process is gone.
    fn row(&mut self, sh: &Shared, o: &Opts, start: Instant) -> (Vec<f64>, bool) {
        let dt = self.last.elapsed().as_secs_f64();
        self.last = Instant::now();
        let (counts, max) = sh.read_lat.take();
        let d = diag(&mut self.diag_client, &sh.target);
        let mut server_gone = false;
        let p = match o.server_pid {
            Some(pid) => proc_sample(pid).unwrap_or_else(|| {
                server_gone = true;
                ProcSample::NONE
            }),
            None => ProcSample::NONE,
        };
        let cpu_pct = (p.cpu_s - self.prev_cpu) / dt * 100.0;
        self.prev_cpu = p.cpu_s;
        let row = vec![
            start.elapsed().as_secs_f64(),
            take(&sh.c.reads) / dt,
            quantile(&counts, 0.5),
            quantile(&counts, 0.99),
            quantile(&counts, 0.999),
            if max > 0 { max as f64 / 1000.0 } else { f64::NAN },
            take(&sh.c.writes) / dt,
            take(&sh.c.notifications) / dt,
            take(&sh.c.churn) / dt,
            sh.c.errors.load(Relaxed) as f64,
            sh.c.reconnects.load(Relaxed) as f64,
            sh.c.lost.load(Relaxed) as f64,
            d[0],
            d[1],
            d[2],
            d[3],
            d[4],
            p.rss_mb,
            p.handles,
            p.threads,
            cpu_pct,
        ];
        (row, server_gone)
    }
}

/// Counter value since the last call.
fn take(c: &AtomicU64) -> f64 {
    c.swap(0, Relaxed) as f64
}

/// The summary against the thresholds, then the exit status.
fn verdict(sh: &Shared, o: &Opts, rows: &[Vec<f64>], server_gone: bool) {
    let warmup = o.warmup.unwrap_or_else(|| (o.duration / 10).max(Duration::from_secs(60)));
    let errors = sh.c.errors.load(Relaxed);
    let lost = sh.c.lost.load(Relaxed);
    let mut failures = summary(rows, warmup, o);
    if errors > 0 {
        failures.push(format!("{errors} errors"));
        println!("first errors:");
        for e in sh.first_errors.lock().unwrap().iter() {
            println!("  {e}");
        }
    }
    if lost > 0 {
        failures.push(format!("{lost} lost notifications"));
    }
    if server_gone {
        failures.push("the server process exited".into());
    }
    if let Some(path) = &o.report {
        report_row(path, o, rows, warmup, errors, lost, &failures);
    }
    finish(failures, o.check, &o.out);
}

fn mean(v: &[f64]) -> f64 {
    let v: Vec<f64> = v.iter().copied().filter(|x| !x.is_nan()).collect();
    if v.is_empty() {
        f64::NAN
    } else {
        v.iter().sum::<f64>() / v.len() as f64
    }
}

fn median(v: &[f64]) -> f64 {
    let mut v: Vec<f64> = v.iter().copied().filter(|x| !x.is_nan()).collect();
    if v.is_empty() {
        return f64::NAN;
    }
    v.sort_by(f64::total_cmp);
    v[v.len() / 2]
}

/// Least-squares slope of (t, y) per hour.
fn slope_per_hour(pts: &[(f64, f64)]) -> f64 {
    let pts: Vec<_> = pts.iter().copied().filter(|p| !p.1.is_nan()).collect();
    if pts.len() < 3 {
        return f64::NAN;
    }
    let n = pts.len() as f64;
    let (mt, my) = (pts.iter().map(|p| p.0).sum::<f64>() / n, pts.iter().map(|p| p.1).sum::<f64>() / n);
    let num: f64 = pts.iter().map(|p| (p.0 - mt) * (p.1 - my)).sum();
    let den: f64 = pts.iter().map(|p| (p.0 - mt).powi(2)).sum();
    if den == 0.0 {
        f64::NAN
    } else {
        num / den * 3600.0
    }
}

/// Compares the first and last tenth of the samples after warm-up; returns
/// the failed checks.
fn summary(rows: &[Vec<f64>], warmup: Duration, o: &Opts) -> Vec<String> {
    let mut failures = Vec::new();
    let steady: Vec<&Vec<f64>> = rows.iter().filter(|r| r[0] > warmup.as_secs_f64()).collect();
    println!("\nsummary ({} samples, {} after the {} s warm-up)", rows.len(), steady.len(), warmup.as_secs());
    if steady.len() < 2 {
        println!("  run too short to compare the start and the end: use a longer --duration or a shorter --warmup");
        return failures;
    }
    let w = (steady.len() / 10).max(1);
    let (first, last) = (&steady[..w], &steady[steady.len() - w..]);
    let col = |rs: &[&Vec<f64>], c: usize| rs.iter().map(|r| r[c]).collect::<Vec<f64>>();
    let pts = |c: usize| steady.iter().map(|r| (r[0], r[c])).collect::<Vec<_>>();
    println!("  {:<28} {:>12} {:>12} {:>14}", "", "start", "end", "trend per hour");
    // The trend (least-squares slope) is shown for the resources only.
    let line = |name: &str, c: usize, agg: fn(&[f64]) -> f64, trend: bool| {
        let (a, b) = (agg(&col(first, c)), agg(&col(last, c)));
        let t = if trend { format!("{:+.1}", slope_per_hour(&pts(c))) } else { String::new() };
        println!("  {name:<28} {a:>12.1} {b:>12.1} {t:>14}");
        (a, b)
    };
    let reads = line("reads/s", C_READS, mean, false);
    line("read p50 (us)", C_P50, median, false);
    let p99 = line("read p99 (us)", C_P99, median, false);
    line("server CPU (%)", C_CPU, mean, false);
    line("server sessions", C_SESSIONS, median, true);
    let rss = line("server memory (MB)", C_RSS, mean, true);
    let handles = line("server handles / fds", C_HANDLES, mean, true);
    line("server threads", C_THREADS, mean, true);

    let mut check = |ok: bool, what: String| {
        println!("  [{}] {what}", if ok { "ok" } else { "FAIL" });
        if !ok {
            failures.push(what);
        }
    };
    if !reads.0.is_nan() && o.readers > 0 {
        let r = reads.1 / reads.0;
        check(r >= o.min_throughput_ratio, format!("Read rate end / start = {r:.2} (min {})", o.min_throughput_ratio));
        let r = p99.1 / p99.0;
        check(r <= o.max_p99_ratio, format!("Read p99 end / start = {r:.2} (max {})", o.max_p99_ratio));
    }
    // Growth: from the lowest sample after warm-up to the last one.
    let growth = |c: usize| {
        let base = steady.iter().map(|r| r[c]).filter(|v| !v.is_nan()).fold(f64::INFINITY, f64::min);
        steady.last().map_or(f64::NAN, |r| r[c] - base)
    };
    if !rss.0.is_nan() {
        let g = growth(C_RSS);
        check(g <= o.max_rss_growth_mb, format!("server memory growth {g:.1} MB (max {})", o.max_rss_growth_mb));
    }
    if !handles.0.is_nan() {
        let g = growth(C_HANDLES);
        check(g <= o.max_handle_growth, format!("server handle growth {g:.0} (max {})", o.max_handle_growth));
    }
    failures
}

/// Appends the run's summary to a Markdown table (header if the file is new).
fn report_row(path: &str, o: &Opts, rows: &[Vec<f64>], warmup: Duration, errors: u64, lost: u64, failures: &[String]) {
    let steady: Vec<&Vec<f64>> = rows.iter().filter(|r| r[0] > warmup.as_secs_f64()).collect();
    let steady = if steady.is_empty() { rows.iter().collect() } else { steady };
    let col = |c: usize| steady.iter().map(|r| r[c]).collect::<Vec<f64>>();
    let max = |c: usize| col(c).into_iter().filter(|v| !v.is_nan()).fold(f64::NAN, f64::max);
    let fmt = |v: f64, d: usize| if v.is_nan() { "-".to_string() } else { format!("{v:.d$}") };
    let new = std::fs::metadata(path).map_or(true, |m| m.len() == 0);
    let mut f = std::fs::OpenOptions::new().create(true).append(true).open(path).expect("report file");
    if new {
        writeln!(
            f,
            "| Run | Reads/s | p50 µs | p99 µs | p99.9 µs | max µs | Notif./s | Errors | Lost | Server MB (max) | Server CPU % | Result |\n\
             |---|---|---|---|---|---|---|---|---|---|---|---|"
        )
        .unwrap();
    }
    let result = if failures.is_empty() { "pass".to_string() } else { format!("FAIL: {}", failures.join("; ")) };
    writeln!(
        f,
        "| {} | {} | {} | {} | {} | {} | {} | {errors} | {lost} | {} | {} | {result} |",
        if o.label.is_empty() { &o.addr } else { &o.label },
        fmt(mean(&col(C_READS)), 0),
        fmt(median(&col(C_P50)), 1),
        fmt(median(&col(C_P99)), 1),
        fmt(median(&col(C_P999)), 0),
        fmt(max(C_MAX), 0),
        fmt(mean(&col(C_NOTIF)), 0),
        fmt(max(C_RSS), 1),
        fmt(mean(&col(C_CPU)), 0),
    )
    .unwrap();
}

fn finish(failures: Vec<String>, check: bool, out: &str) {
    println!("samples written to {out}");
    if failures.is_empty() {
        println!("result: PASS");
    } else {
        println!("result: FAIL ({})", failures.join("; "));
        if check {
            std::process::exit(1);
        }
    }
}

// ---------------------------------------------------------------- limit, hog

/// Confines process `pid`: at most `cpus` cores of CPU time, at most
/// `memory_mb` of memory. Linux: a new cgroup (v2, or v1 cpu + memory),
/// needs root. Windows: a job object (CPU rate hard cap, process memory
/// limit = committed memory).
fn limit(pid: &str, args: &[String]) {
    let pid: u32 = pid.parse().unwrap_or_else(|_| fail(format!("bad pid '{pid}'")));
    let (mut cpus, mut memory_mb) = (None, None);
    let mut it = args.iter();
    while let Some(a) = it.next() {
        let v: f64 = it
            .next()
            .and_then(|v| v.parse().ok())
            .filter(|v: &f64| *v > 0.0)
            .unwrap_or_else(|| fail(format!("missing or bad value for {a}")));
        match a.as_str() {
            "--cpus" => cpus = Some(v),
            "--memory-mb" => memory_mb = Some(v),
            _ => fail(format!("unknown option '{a}'")),
        }
    }
    if cpus.is_none() && memory_mb.is_none() {
        fail("limit: give --cpus and / or --memory-mb".into());
    }
    match apply_limit(pid, cpus, memory_mb) {
        Ok(what) => println!("process {pid}: {what}"),
        Err(e) => {
            eprintln!("cannot limit process {pid}: {e}");
            std::process::exit(1);
        }
    }
}

#[cfg(target_os = "linux")]
fn apply_limit(pid: u32, cpus: Option<f64>, memory_mb: Option<f64>) -> io::Result<String> {
    use std::fs::{create_dir_all, write};
    use std::path::Path;
    const PERIOD: u64 = 100_000;
    let name = format!("fastua-limit-{pid}");
    let root = Path::new("/sys/fs/cgroup");
    let mut done = Vec::new();
    if root.join("cgroup.controllers").exists() {
        // cgroup v2: enable the controllers below the root, then one group.
        let _ = write(root.join("cgroup.subtree_control"), "+cpu +memory");
        let g = root.join(&name);
        create_dir_all(&g)?;
        if let Some(c) = cpus {
            write(g.join("cpu.max"), format!("{} {PERIOD}", (c * PERIOD as f64) as u64))?;
        }
        if let Some(m) = memory_mb {
            write(g.join("memory.max"), format!("{}", (m * 1048576.0) as u64))?;
            let _ = write(g.join("memory.swap.max"), "0");
        }
        write(g.join("cgroup.procs"), pid.to_string())?;
        done.push(format!("cgroup v2 {}", g.display()));
    } else {
        // cgroup v1: one group per controller.
        if let Some(c) = cpus {
            let g = root.join("cpu").join(&name);
            create_dir_all(&g)?;
            write(g.join("cpu.cfs_period_us"), PERIOD.to_string())?;
            write(g.join("cpu.cfs_quota_us"), ((c * PERIOD as f64) as u64).to_string())?;
            write(g.join("cgroup.procs"), pid.to_string())?;
            done.push(format!("cgroup v1 {}", g.display()));
        }
        if let Some(m) = memory_mb {
            let g = root.join("memory").join(&name);
            create_dir_all(&g)?;
            let bytes = ((m * 1048576.0) as u64).to_string();
            write(g.join("memory.limit_in_bytes"), &bytes)?;
            let _ = write(g.join("memory.memsw.limit_in_bytes"), &bytes);
            write(g.join("cgroup.procs"), pid.to_string())?;
            done.push(format!("cgroup v1 {}", g.display()));
        }
    }
    Ok(format!(
        "limited to {} CPU, {} MB ({}); remove the group(s) with rmdir once the process has exited",
        cpus.map_or("unlimited".into(), |c| format!("{c} cores of")),
        memory_mb.map_or("unlimited".into(), |m| m.to_string()),
        done.join(", ")
    ))
}

#[cfg(windows)]
fn apply_limit(pid: u32, cpus: Option<f64>, memory_mb: Option<f64>) -> io::Result<String> {
    use windows_sys::Win32::Foundation::CloseHandle;
    use windows_sys::Win32::System::JobObjects::*;
    use windows_sys::Win32::System::Threading::{OpenProcess, PROCESS_SET_QUOTA, PROCESS_TERMINATE};
    let cores = std::thread::available_parallelism().map_or(1, |n| n.get()) as f64;
    unsafe {
        let job = CreateJobObjectW(std::ptr::null(), std::ptr::null());
        if job.is_null() {
            return Err(io::Error::last_os_error());
        }
        let set = |class, info: *const core::ffi::c_void, len: usize| {
            if SetInformationJobObject(job, class, info, len as u32) == 0 {
                Err(io::Error::last_os_error())
            } else {
                Ok(())
            }
        };
        if let Some(c) = cpus {
            // Hundredths of a percent of all the processors together.
            let rate = ((c / cores * 10_000.0) as u32).clamp(1, 10_000);
            let mut info: JOBOBJECT_CPU_RATE_CONTROL_INFORMATION = std::mem::zeroed();
            info.ControlFlags = JOB_OBJECT_CPU_RATE_CONTROL_ENABLE | JOB_OBJECT_CPU_RATE_CONTROL_HARD_CAP;
            info.Anonymous.CpuRate = rate;
            set(JobObjectCpuRateControlInformation, &info as *const _ as _, std::mem::size_of_val(&info))?;
        }
        if let Some(m) = memory_mb {
            let mut info: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = std::mem::zeroed();
            info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_PROCESS_MEMORY;
            info.ProcessMemoryLimit = (m * 1048576.0) as usize;
            set(JobObjectExtendedLimitInformation, &info as *const _ as _, std::mem::size_of_val(&info))?;
        }
        let p = OpenProcess(PROCESS_SET_QUOTA | PROCESS_TERMINATE, 0, pid);
        if p.is_null() {
            return Err(io::Error::last_os_error());
        }
        let ok = AssignProcessToJobObject(job, p) != 0;
        let err = io::Error::last_os_error();
        CloseHandle(p);
        // The job lives on while the process does.
        CloseHandle(job);
        if !ok {
            return Err(err);
        }
    }
    Ok(format!(
        "job object: CPU {}, committed memory {}",
        cpus.map_or("unlimited".into(), |c| format!("{c} cores ({:.2} % of the machine)", c / cores * 100.0)),
        memory_mb.map_or("unlimited".into(), |m| format!("{m} MB"))
    ))
}

#[cfg(not(any(target_os = "linux", windows)))]
fn apply_limit(_pid: u32, _cpus: Option<f64>, _memory_mb: Option<f64>) -> io::Result<String> {
    Err(io::Error::other("only on Linux and Windows"))
}

/// `threads` threads spinning for `--duration` (default: until killed).
fn hog(threads: &str, args: &[String]) {
    let n: usize = threads.parse().unwrap_or_else(|_| fail(format!("bad thread count '{threads}'")));
    let duration = match args {
        [] => None,
        [o, v] if o == "--duration" => Some(parse_duration(v).unwrap_or_else(|| fail("bad --duration".into()))),
        _ => fail("hog <threads> [--duration T]".into()),
    };
    println!("{n} threads burning CPU{}", duration.map_or(String::new(), |d| format!(" for {} s", d.as_secs())));
    let end = duration.map(|d| Instant::now() + d);
    let hs: Vec<_> = (0..n)
        .map(|_| {
            std::thread::spawn(move || {
                let mut x = 0u64;
                while end.is_none_or(|e| Instant::now() < e) {
                    for _ in 0..100_000 {
                        x = std::hint::black_box(x.wrapping_mul(6364136223846793005).wrapping_add(1));
                    }
                }
            })
        })
        .collect();
    for h in hs {
        let _ = h.join();
    }
}

// ---------------------------------------------------------------- monitor

fn monitor(pid: &str, args: &[String]) {
    let pid: u32 = pid.parse().unwrap_or_else(|_| fail(format!("bad pid '{pid}'")));
    let (mut interval, mut duration, mut out) = (Duration::from_secs(10), None, "server.csv".to_string());
    let mut it = args.iter();
    while let Some(a) = it.next() {
        let mut v = || it.next().cloned().unwrap_or_else(|| fail(format!("missing value for {a}")));
        match a.as_str() {
            "--interval" => interval = parse_duration(&v()).unwrap_or_else(|| fail("bad --interval".into())),
            "--duration" => duration = Some(parse_duration(&v()).unwrap_or_else(|| fail("bad --duration".into()))),
            "--out" => out = v(),
            _ => fail(format!("unknown option '{a}'")),
        }
    }
    let Some(mut prev) = proc_sample(pid) else { fail(format!("cannot read process {pid}")) };
    let mut csv = std::fs::File::create(&out).unwrap_or_else(|e| fail(format!("{out}: {e}")));
    writeln!(csv, "time_s,rss_mb,handles,threads,cpu_pct").unwrap();
    println!(
        "monitoring process {pid} every {} s, until it exits{}",
        interval.as_secs_f64(),
        match duration {
            Some(d) => format!(" or {} s pass", d.as_secs()),
            None => String::new(),
        }
    );
    println!("{:>8} {:>9} {:>8} {:>8} {:>6}", "time_s", "rss_mb", "handles", "threads", "cpu%");
    let start = Instant::now();
    let mut rows: Vec<(f64, ProcSample)> = Vec::new();
    while duration.is_none_or(|d| start.elapsed() < d) {
        std::thread::sleep(interval);
        let Some(p) = proc_sample(pid) else {
            println!("process {pid} exited");
            break;
        };
        let t = start.elapsed().as_secs_f64();
        let cpu = (p.cpu_s - prev.cpu_s) / interval.as_secs_f64() * 100.0;
        prev = p;
        println!("{t:>8.0} {:>9.1} {:>8} {:>8} {cpu:>6.0}", p.rss_mb, p.handles, p.threads);
        writeln!(csv, "{}", csv_row(&[t, p.rss_mb, p.handles, p.threads, cpu])).unwrap();
        csv.flush().unwrap();
        rows.push((t, p));
    }
    if rows.len() >= 3 {
        let skip = rows.len() / 10;
        let steady = &rows[skip..];
        let rss: Vec<_> = steady.iter().map(|(t, p)| (*t, p.rss_mb)).collect();
        let h: Vec<_> = steady.iter().map(|(t, p)| (*t, p.handles)).collect();
        println!(
            "\nmemory {:.1} -> {:.1} MB ({:+.1} MB/h), handles {} -> {} ({:+.0}/h), first tenth left out",
            steady[0].1.rss_mb,
            steady[steady.len() - 1].1.rss_mb,
            slope_per_hour(&rss),
            steady[0].1.handles,
            steady[steady.len() - 1].1.handles,
            slope_per_hour(&h)
        );
    }
    println!("samples written to {out}");
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match (args.first().map(String::as_str), args.get(1)) {
        (Some("run"), Some(t)) => run(parse(t, &args[2..])),
        (Some("monitor"), Some(pid)) => monitor(pid, &args[2..]),
        (Some("limit"), Some(pid)) => limit(pid, &args[2..]),
        (Some("hog"), Some(n)) => hog(n, &args[2..]),
        _ => {
            eprintln!("{USAGE}");
            std::process::exit(2);
        }
    }
}
