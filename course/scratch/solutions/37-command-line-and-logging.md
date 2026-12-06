# Solution — Step 37, the command line and logging

[Statement](../steps/37-command-line-and-logging.md) · Reference code: fastua's [`main.rs`](../../../crates/fastua/src/main.rs), [`cli.rs`](../../../crates/fastua/src/cli.rs), [`logging.rs`](../../../crates/fastua/src/logging.rs).

## Solution 37.1 — The log sink

[`to_file`](../../../crates/fastua/src/logging.rs#L25) · [`line`](../../../crates/fastua/src/logging.rs#L41)

**Approach, step by step:**

1. Keep the sink in a `OnceLock`: set once at start-up, read by every thread afterwards without initialisation checks of your own.
2. Without a sink, print to stderr; with one, format the whole line first, then take the lock.
3. Under the lock, rotate if the line would pass the limit, then write and count.

```rust
pub fn to_file(path: &Path) -> std::io::Result<()> {
    if let Some(dir) = path.parent().filter(|d| !d.as_os_str().is_empty()) {
        std::fs::create_dir_all(dir)?;
    }
    let file = OpenOptions::new().create(true).append(true).open(path)?;
    let size = file.metadata().map(|m| m.len()).unwrap_or(0);
    let _ = FILE.set(Mutex::new(Sink { path: path.to_path_buf(), file, size }));
    Ok(())
}

pub fn line(args: std::fmt::Arguments) {
    let d = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default();
    let Some(sink) = FILE.get() else {
        eprintln!("[{}.{:03}] {}", d.as_secs(), d.subsec_millis(), args);
        return;
    };
    let text = format!("[{}.{:03}] {}\n", d.as_secs(), d.subsec_millis(), args);
    let mut s = sink.lock().unwrap_or_else(|e| e.into_inner());
    if s.size + text.len() as u64 > ROTATE_BYTES && s.size > 0 {
        let mut old = s.path.clone().into_os_string();
        old.push(".1");
        let _ = std::fs::remove_file(&old);
        let _ = std::fs::rename(&s.path, &old);
        if let Ok(f) = OpenOptions::new().create(true).append(true).open(&s.path) {
            s.file = f;
            s.size = 0;
        }
    }
    if s.file.write_all(text.as_bytes()).is_ok() {
        s.size += text.len() as u64;
    }
}
```

The macro, in `lib.rs`:

```rust
#[macro_export]
macro_rules! log {
    ($($arg:tt)*) => {
        $crate::logging::line(format_args!($($arg)*))
    };
}
```

**How it works:** the line is formatted before the lock is taken, so the lock covers only the size check, a possible rename and one `write_all`: threads that log at the same moment wait for a system call, not for each other's formatting. The rotation keeps one old file: the disk use is bounded by twice `ROTATE_BYTES`. `s.size > 0` avoids rotating an empty file when one line alone is larger than the limit. Writes are not buffered: the last lines before a crash are the ones an operator needs.

**Common mistakes:** `static mut` for the sink (undefined behaviour with threads; `OnceLock` is the safe version); a `BufWriter` (lines stay in memory until the buffer fills, and are lost on a crash or a kill).

## Solution 37.2 — The options

[`Options::parse`](../../../crates/fastua/src/cli.rs#L111) · [`parse_endpoint`](../../../crates/fastua/src/cli.rs#L197) · [`parse_ecc_endpoint`](../../../crates/fastua/src/cli.rs#L212) · [`fail`](../../../crates/fastua/src/cli.rs#L180)

```rust
pub fn parse(args: Vec<String>) -> Option<Options> {
    let mut o = Options::default();
    let mut args = args.into_iter();
    while let Some(a) = args.next() {
        let mut value =
            |name: &str| args.next().unwrap_or_else(|| fail(format!("missing value for {name}\n\n{USAGE}")));
        match a.as_str() {
            "--config" => o.config_dir = PathBuf::from(value("--config")),
            "--pki" => o.pki_dir = PathBuf::from(value("--pki")),
            "--listen" => o.listen = value("--listen"),
            "--endpoint" => o.endpoint = Some(value("--endpoint")),
            "--application-uri" => o.app_uri = Some(value("--application-uri")),
            "--endpoints" => o.endpoints = Some(parse_endpoints(&value("--endpoints"))),
            "--users" => o.users_file = Some(PathBuf::from(value("--users"))),
            "--anonymous" => o.anonymous = parse_access(&value("--anonymous"), true),
            "--x509-users" => o.x509_users = parse_access(&value("--x509-users"), false).unwrap(),
            "--trust-all-clients" => o.trust_all = true,
            "--busy-poll" => {
                let v = value("--busy-poll");
                let us = v.parse().unwrap_or_else(|_| invalid("--busy-poll", &v));
                o.busy_poll = Duration::from_micros(us);
            }
            "--busy-poll-threads" => {
                let v = value("--busy-poll-threads");
                o.busy_poll_threads =
                    v.parse().ok().filter(|n: &usize| *n > 0).unwrap_or_else(|| invalid("--busy-poll-threads", &v));
            }
            "--min-publishing-interval" => o.min_publishing = Some(parse_interval(&a, &value(&a))),
            "--min-sampling-interval" => o.min_sampling = Some(parse_interval(&a, &value(&a))),
            "--https-listen" => o.https_listen = Some(value("--https-listen")),
            "--https-endpoint" => o.https_endpoint = Some(value("--https-endpoint")),
            "--https-client-certs" => {
                o.https_clients = match value("--https-client-certs").as_str() {
                    "off" => ClientAuth::Off,
                    "optional" => ClientAuth::Optional,
                    "required" => ClientAuth::Required,
                    v => invalid("--https-client-certs", v),
                }
            }
            "--history-dir" => o.history_dir = Some(PathBuf::from(value("--history-dir"))),
            "--event-history" => {
                let v = value("--event-history");
                o.event_history = v.parse().unwrap_or_else(|_| invalid("--event-history", &v));
            }
            "--session-diagnostics" => o.session_diagnostics = true,
            "--log-file" => o.log_file = Some(PathBuf::from(value("--log-file"))),
            "-h" | "--help" => {
                println!("{USAGE}");
                return None;
            }
            other => fail(format!("unknown argument '{other}'\n\n{USAGE}")),
        }
    }
    Some(o)
}
```

```rust
fn parse_endpoint(name: &str) -> (Policy, Mode) {
    match name {
        "none" => (Policy::None, Mode::None),
        "basic256sha256-sign" => (Policy::Basic256Sha256, Mode::Sign),
        "basic256sha256-encrypt" => (Policy::Basic256Sha256, Mode::SignAndEncrypt),
        "aes128-sign" => (Policy::Aes128Sha256RsaOaep, Mode::Sign),
        "aes128-encrypt" => (Policy::Aes128Sha256RsaOaep, Mode::SignAndEncrypt),
        "aes256-sign" => (Policy::Aes256Sha256RsaPss, Mode::Sign),
        "aes256-encrypt" => (Policy::Aes256Sha256RsaPss, Mode::SignAndEncrypt),
        other => parse_ecc_endpoint(other).unwrap_or_else(|| fail(format!("unknown endpoint '{other}'\n\n{USAGE}"))),
    }
}

fn parse_ecc_endpoint(name: &str) -> Option<(Policy, Mode)> {
    let rest = name.strip_prefix("ecc-")?;
    let (suite, mode) = rest.rsplit_once('-')?;
    let mode = match mode {
        "sign" => Mode::Sign,
        "encrypt" => Mode::SignAndEncrypt,
        _ => return None,
    };
    let suite = fastua::ecc::Suite::every().find(|s| {
        let uri = s.uri().rsplit_once("#ECC_").map(|(_, n)| n.to_ascii_lowercase().replace('_', "-"));
        uri.as_deref() == Some(suite)
    })?;
    Some((Policy::Ecc(suite), mode))
}
```

```rust
pub fn fail(msg: String) -> ! {
    if fastua::logging::is_file() {
        fastua::log!("{msg}");
    }
    eprintln!("{msg}");
    std::process::exit(2)
}
```

**How it works:** `value` is a closure that borrows the argument iterator mutably and returns the next argument or fails with "missing value for ...": every option that takes a value is one line. A `match` on `a.as_str()` with string patterns compiles to comparisons; no parsing library is needed for twenty options. The ECC endpoint names are not listed by hand: `parse_ecc_endpoint` lowercases the end of each suite's URI (`...#ECC_nistP256_AesGcm` → `nistp256-aesgcm`), so a new suite of step 25 gets its option for free. `fail` writes to the log file too, so that a service without a console (step 38) leaves its reason somewhere.

**Common mistakes:** parsing `--busy-poll` as `u32` microseconds and multiplying into nanoseconds (overflow past 4 seconds: fastua parses a `u64` and uses `Duration::from_micros`); a `--help` that exits with status 2 (asking for help is not an error).

## Solution 37.3 — Start-up

[`run`](../../../crates/fastua/src/main.rs#L39) · [`open_store`](../../../crates/fastua/src/main.rs#L116)

```rust
fn main() {
    let mut args = std::env::args().skip(1).peekable();
    match args.peek().map(String::as_str) {
        Some("hash-password") => {
            let mut line = String::new();
            std::io::stdin().read_line(&mut line).expect("cannot read stdin");
            println!("{}", hash_password(line.trim_end_matches(['\r', '\n'])));
        }
        Some("service") => {
            args.next();
            #[cfg(windows)]
            winservice::command(args.collect());
            #[cfg(not(windows))]
            fail("'fastua service' manages a Windows service; on Linux use systemd or Docker".into());
        }
        _ => run(args.collect(), false),
    }
}
```

```rust
fn run(args: Vec<String>, check_only: bool) {
    let Some(o) = Options::parse(args) else { return };
    if check_only {
        return;
    }
    if let Some(f) = &o.log_file {
        fastua::logging::to_file(f).unwrap_or_else(|e| fail(format!("cannot open log file {}: {e}", f.display())));
    }

    let hostname = hostname();
    let port = o.listen.rsplit(':').next().unwrap_or("4840");
    let endpoint = o.endpoint.clone().unwrap_or_else(|| format!("opc.tcp://{hostname}:{port}"));
    let limits = limits(&o);
    let info = ServerInfo {
        application_uri: o.app_uri.clone().unwrap_or_else(|| format!("urn:{hostname}:fastua")),
        limits: limits.clone(),
        ..ServerInfo::default()
    };

    let pki = Pki::open(&o.pki_dir, &info.application_uri, &hostname, o.trust_all)
        .unwrap_or_else(|e| fail(format!("cannot open PKI: {e}")));
    if o.trust_all {
        fastua::log!("WARNING: --trust-all-clients accepts any client certificate");
    }
    let users = match &o.users_file {
        Some(f) => Users::load(f).unwrap_or_else(|e| fail(format!("cannot load users: {e}"))),
        None => Users::default(),
    };

    let store = open_store(&o.config_dir, info);
    if let Some(dir) = &o.history_dir {
        persist_history(dir, &store);
    }
    if let Err(e) = store.watch() {
        fail(format!("cannot watch {}: {e}", o.config_dir.display()));
    }

    let listener = TcpListener::bind(&o.listen).unwrap_or_else(|e| fail(format!("cannot listen on {}: {e}", o.listen)));
    let mut config = server_config(&o, &endpoint, limits);
    let https = o.https_listen.as_ref().map(|addr| Https::bind(&o, addr, &hostname, &pki, &mut config));
    if !o.busy_poll.is_zero() {
        fastua::log!("busy-polling connections for {} us before sleeping", o.busy_poll.as_micros());
    }
    for (p, m) in &config.endpoints {
        fastua::log!("endpoint {endpoint} {p:?} {m:?}");
    }
    fastua::log!("listening on {}", o.listen);
    let server = Server::new(store, config, pki, users);
    if let Some(https) = https {
        https.spawn(&server);
    }
    if let Err(e) = server.serve(listener) {
        fail(format!("server stopped: {e}"));
    }
}
```

```rust
fn open_store(config_dir: &Path, info: ServerInfo) -> Arc<Store> {
    let store = Store::open(config_dir, info).unwrap_or_else(|e| fail(format!("cannot load configuration: {e}")));
    let s = store.load();
    fastua::log!("loaded {} nodes in {} namespaces from {}", s.len(), s.namespaces.len(), config_dir.display());
    for (i, ns) in s.namespaces.iter().enumerate() {
        fastua::log!("  ns={i} {ns}");
    }
    store
}
```

**How it works:** `run` takes `check_only` so that `service install` (step 38) can validate the options it will store before installing anything. Each step of §1.1 either succeeds or calls `fail`: no half-started server. The listener is bound last, after everything that can fail, so a client that connects finds a complete server. The log lines are the ones an operator needs to answer "what is this server serving?": the namespaces with their indexes, each endpoint, the listening addresses.

**Common mistakes:** `unwrap()` on start-up errors (the operator gets a panic message with a source line of your code instead of the file and the reason); logging the users file's content (the hashes are secrets too).

## When you are done — the answer

With fastua, the server exits at start-up with status 2 and a last line such as `cannot load configuration: config/machines/press.json: expected value at line 3 column 12`, on stderr (collected by systemd's journal or `docker logs`) and in the log file. The supervisor restarts it, it fails again: systemd shows the unit in a restart loop (then `failed` once its start limit is reached), Docker shows a container that keeps restarting. The operator looks at the log, sees the file and the line, fixes the typo. The clients cannot connect meanwhile, which their own monitoring reports at once.

If the server started anyway with an empty address space, everything would look healthy: the process runs, clients connect, sessions work. But every node of the broken file would be missing: monitored items get Bad_NodeIdUnknown, a historian stores nothing, alarms on those variables never fire. The failure becomes silent data loss found hours later. (A **reload** is different, step 36: there the server already serves a good configuration and keeps it, and the rejection is reported as an event and a log line.)

## Going further

- Main course: [module 15](../../modules/15-performance-and-operations.md).
- Add a `--check` option that loads the configuration and the users file, reports what it would serve and exits 0 or 2, for a deployment pipeline to run before restarting the real server.
- The log has no levels. Read how `RUST_LOG`-style filters work (the `log` and `tracing` crates) and decide whether fastua's handful of lines per hour needs them.
