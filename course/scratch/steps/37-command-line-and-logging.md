# Step 37 — The command line and logging

Until now your server has been a library that tests start. An operator needs a **program**: one binary that reads its options, loads its configuration, creates its certificates on the first start, says what it is doing in a log file that does not fill the disk, and stops with a clear message when something is wrong. This step writes fastua's binary: `src/main.rs` (start-up), `src/cli.rs` (the options) and `src/logging.rs` (the log sink behind `log!`).

| | |
|---|---|
| **Specification** | none: this is the program around the protocol. Its options map to settings of earlier steps: the endpoints and their security policies (steps 23 and 25), user rights (step 19), sampling and publishing limits (step 27), HTTPS (step 35) |
| **You write** | `src/main.rs` (but the Windows service, step 38), `src/cli.rs`, `src/logging.rs` and the `log!` macro |
| **Tests** | [`tests/step37.rs`](../tests/step37.rs) · `cargo course scratch check 37` |
| **Benchmark** | [`bench/step37.rs`](../bench/step37.rs) · `cargo course scratch bench 37` |
| **Solution** | [solutions/37-command-line-and-logging.md](../solutions/37-command-line-and-logging.md) · reference code: fastua's [`main.rs`](../../../crates/fastua/src/main.rs), [`cli.rs`](../../../crates/fastua/src/cli.rs), [`logging.rs`](../../../crates/fastua/src/logging.rs) |
| **Prerequisite** | step 36 |
| **Main course** | [module 15](../../modules/15-performance-and-operations.md) |

## What you build

```sh
miniua --config config/machines --pki pki --listen 0.0.0.0:4840 \
       --endpoints none,ecc-nistp256-aesgcm-encrypt --anonymous write --log-file logs/miniua.log
echo 's3cret' | miniua hash-password      # the hash to put in a users file (step 19)
miniua --help
```

The binary is `src/main.rs` of your crate: Cargo builds it as `miniua` next to the library, and it uses the library as any other crate would (`use miniua::server::Server`). fastua's `main.rs` says `fastua::` where yours says `miniua::`.

## Learning goals

- **Operations:** defaults that work out of the box (a self-signed certificate created on the first start, every non-deprecated endpoint, anonymous read-only); options for what differs between sites; errors that name the problem and the file, then exit with a status a supervisor can see (2); a log with timestamps, the loaded namespaces, the endpoints and every session; a log file that rotates.
- **Rust:** a binary crate beside a library in the same package; `std::env::args`; a hand-written option parser (`match` on `&str`, a closure that takes the next value); functions returning `!` (`fail`, `invalid`); `std::process::exit`; a `macro_rules!` macro (`log!`) that takes `format!` arguments without allocating when it writes to stderr (`format_args!`); `OnceLock<Mutex<Sink>>` for a process-wide sink set once.
- **Performance:** logging is never on the request path (sessions, reloads, errors: not each Read); a log line costs a formatted string, a lock and a `write` system call, about 400 ns; the first start pays for RSA key generation (tens of milliseconds, and its time varies: generating an RSA key means searching for primes), later starts open the PKI in under a millisecond.

## Before you start

`cargo course scratch check 36` passes. Read fastua's [`docs/configuration.md`](../../../docs/configuration.md) (the options, in the order an operator meets them).

## 1. What the binary does

### 1.1 Start-up, in order

1. Parse the options; `--help` prints the usage and exits 0; an invalid option prints the reason and the usage on stderr and exits 2.
2. Open the log file if `--log-file` is given (its directory is created).
3. Open the PKI (`--pki`): load the server's certificates, or create self-signed ones (RSA and the three ECC curves, step 25) for `--application-uri` (default `urn:<hostname>:fastua`) and the host name.
4. Load the users file (`--users`) if given.
5. Open the configuration directory (`--config`, step 18) and log what it loaded: the number of nodes and each namespace with its index. Restore the history (`--history-dir`, step 31). Start the watcher (step 36).
6. Bind `--listen`, and `--https-listen` if given (step 35, the TLS key is the PKI's).
7. Log each endpoint and the listening address, build the `Server` and serve forever.

Any failure on the way is `fail("cannot ... : <reason>")`: the message on stderr (and in the log file if there is one), exit status 2. A server that starts half-configured is worse than one that does not start.

### 1.2 The options

`--endpoints` takes a list: `none`, `basic256sha256-sign`, ..., `ecc-nistp256-aesgcm-encrypt`, and `default` for the default list. Rights are `off`, `read` or `write`. Intervals are milliseconds with a floor (0.05 ms). Every option that takes a value fails when the value is missing or invalid; an unknown option fails too (a typo like `--endpoint=...` must not be silently ignored).

### 1.3 The log

`log!("listening on {}", addr)` writes `[1765043200.123] listening on 0.0.0.0:4840`: seconds and milliseconds since the Unix epoch, then the message. Without `--log-file` it goes to stderr (Docker and systemd collect stderr, step 38). With it, lines are appended to the file; when the file would pass 10 MB it is renamed to `<file>.1` (the previous `.1` is dropped) and a new file starts: at most 20 MB of logs, whatever happens.

## 2. The Rust you need

### 2.1 A binary beside the library

```text
miniua/
  Cargo.toml        [package] name = "miniua"
  src/lib.rs        the library: cargo test, other crates and the binary use it
  src/main.rs       the binary `miniua`: fn main() { ... use miniua::... }
  src/cli.rs        a module of the binary only (mod cli; in main.rs)
```

The tests of this step run the binary through `env!("CARGO_BIN_EXE_miniua")`, the path Cargo gives integration tests of a package with that binary.

### 2.2 Functions that never return

```rust
pub fn fail(msg: String) -> ! { eprintln!("{msg}"); std::process::exit(2) }
let us = v.parse().unwrap_or_else(|_| invalid("--busy-poll", &v));
```

`!` (never) coerces to any type, so `fail` and `invalid` fit wherever a value is expected, without `unwrap`.

### 2.3 A log macro

```rust
#[macro_export]
macro_rules! log { ($($t:tt)*) => { $crate::logging::line(format_args!($($t)*)) } }
```

`format_args!` builds a `fmt::Arguments` on the stack; `line` prints it straight to stderr, or formats it once into the file's line. `$crate` makes the macro work from the binary and from other crates.

## 3. Performance: what to expect

| Measure (`bench/step37.rs`) | fastua, dev VM |
|---|---|
| a log line to the log file | ~400 ns |
| start-up: open the PKI (certificates exist) | ~0.7 ms |
| first start: create the PKI (RSA + 3 ECC) | 30 to 60 ms (RSA prime search: it varies) |

A log line is a `format!`, a mutex and a `write` system call (no buffering: a line must reach the file before a crash). At 400 ns, logging each Read of a server doing a million reads per second would cost 40 % of a core: that is why fastua logs events of the server's life, never per request.

## 4. The public items

```rust
// src/logging.rs (library)
pub const ROTATE_BYTES: u64 = 10 * 1024 * 1024;
pub fn to_file(path: &Path) -> std::io::Result<()>;   // only the first call takes effect
pub fn is_file() -> bool;
pub fn line(args: std::fmt::Arguments);
// src/lib.rs
#[macro_export] macro_rules! log { ... }
// src/cli.rs (binary)
pub const USAGE: &str;
pub struct Options { pub config_dir: PathBuf, pub pki_dir: PathBuf, pub listen: String, /* ... */ }
impl Default for Options;
impl Options { pub fn parse(args: Vec<String>) -> Option<Options>; }
pub fn fail(msg: String) -> !;
```

## 5. Tasks

### Task 37.1 — The log sink ★☆☆

**How to proceed:** `Sink { path, file, size }`, a `static FILE: OnceLock<Mutex<Sink>>`; `to_file` (create the parent directory, open in append mode, start from the file's current size); `is_file`; `line` (stderr without a sink; otherwise the timestamp, the rotation check, `write_all`); the `log!` macro in `lib.rs`. Replace your `eprintln!` calls of earlier steps with `log!`.

**Pitfalls:** rotating with `copy` and truncate (a line written in between is lost: rename, then open a new file); counting the size from 0 at start-up (a server restarted ten times would grow its file past the limit: start from the file's length).

### Task 37.2 — The options ★☆☆

**How to proceed:** `USAGE`, `Options` and its `Default`, `parse` (a `while let` over the arguments, a `value` closure for the next one, `-h`/`--help`), `invalid`, `parse_interval`, `fail` (to the log too when there is a file), `parse_endpoints` and `parse_endpoint` (the names of §1.2; `parse_ecc_endpoint` derives the ECC names from `Suite::every()` and their URIs), `parse_access`.

**Pitfalls:** a default list of endpoints that includes the deprecated policies (Basic128Rsa15, Basic256: refused by modern clients and weak); accepting `--anonymous off` for X.509 users (a trusted certificate always gets at least read access: `allow_off` is false there).

### Task 37.3 — Start-up ★★☆

**How to proceed:** `main` (the `hash-password` and `service` sub-commands, then `run`), `run` in the order of §1.1, `hostname` (Linux `/proc/sys/kernel/hostname`, else `HOSTNAME` or `COMPUTERNAME`), `limits`, `open_store` (with its log lines), `persist_history`, `server_config`, `Https::bind` and `spawn`.

**Pitfalls:** binding the port before loading the configuration (a client could connect to a server that then exits); reading the password for `hash-password` with its line ending (`\r\n` on Windows: trim it, or the hash is of `s3cret\r`).

### Validate

```sh
cargo course scratch check 37
```

### Measure

`cargo course scratch bench 37`. Then add a `log!` to your Read service, run the Read bench of step 22 again, and remove it.

### When you are done

A supervisor (systemd, Docker, the Windows service manager) restarts the server whenever it exits. The configuration has a typo. What does the operator see with fastua, and what would they see if the server started anyway with an empty address space? (Answer in the solution.)

## 6. Next

Step 38: running as a service. The Windows service (`miniua service install`), a Docker image and a systemd unit.
