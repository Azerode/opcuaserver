# Module 15 — Performance and operations

The project's rule is that every CPU cycle counts, and the hot paths of the previous modules were written for it. This last module looks at what surrounds them: how a connection waits for its next request (blocking, or busy-polling under a CPU budget), how the server counts what happens without slowing the requests down, how it logs to a file that does not grow forever, and how to measure any of it honestly.

| | |
|---|---|
| **Specification** | [Part 5](https://reference.opcfoundation.org/Core/Part5/v105/docs/) (ServerDiagnostics, ServerDiagnosticsSummaryDataType, SessionDiagnosticsDataType) |
| **Code** | [`net.rs`](../../crates/fastua/src/net.rs), [`channel.rs`](../../crates/fastua/src/channel.rs) (receive loops), [`server.rs`](../../crates/fastua/src/server.rs) (spin permits, load sampler), [`diagnostics.rs`](../../crates/fastua/src/diagnostics.rs), [`logging.rs`](../../crates/fastua/src/logging.rs), [`winservice.rs`](../../crates/fastua/src/winservice.rs), [`examples/bench.rs`](../../crates/fastua/examples/bench.rs) |
| **Documentation** | [Performance](../../docs/performance.md), [Architecture](../../docs/architecture.md), [Windows service](../../docs/windows-service.md) |
| **Exercises** | 15.1 to 15.5 · [solutions](../solutions/15-performance-and-operations.md) |
| **Prerequisite** | Module 3 (connections), module 9 (subscriptions) |

## Learning goals

- receive without blocking, and wait with nanosecond timeouts;
- understand where the latency of a loopback round trip goes, and what busy polling removes;
- share a CPU budget between connections without an atomic operation per request;
- drive subscription timers from a connection thread;
- keep counters that cost nothing on the request path;
- rotate a log file;
- measure a change in a way that can be trusted.

## 1. Background

### 1.1 Where a round trip goes

A client sends a request, the server answers, the client reads the answer. On loopback, the copy through the kernel is cheap; what costs is the **wake-up**: a thread blocked in `recv` sleeps in the kernel, and when the data arrives the scheduler must wake it, often from an idle CPU. That is on the order of ten microseconds, more than everything the server does for a Read. The [Performance](../../docs/performance.md) page measures about 26 µs per round trip blocking and 8.5 µs with busy polling on x86_64 Linux (CI runners, one run).

**Busy polling** removes the wake-up: instead of sleeping, the thread spins for a while, checking the socket without blocking. If the next request arrives within that time, it is seen at once. The price is a CPU core per spinning thread, which hurts when there are more active connections than cores: spinning threads then take time from the threads doing the work.

### 1.2 Diagnostics

Part 5 defines `Server.ServerDiagnostics`: a `ServerDiagnosticsSummary` structure (current and cumulated sessions, sessions rejected for security or other reasons, session timeouts and aborts, current and cumulated subscriptions, publishing intervals, rejected requests), an `EnabledFlag`, and arrays with one structure per session (`SessionDiagnosticsArray`, `SessionSecurityDiagnosticsArray`) and per subscription.

## 2. How fastua does it

### 2.1 Socket helpers

[`net.rs`](../../crates/fastua/src/net.rs) has the same functions for Unix and Windows. On Unix, [`unix::recv_flags`](../../crates/fastua/src/net.rs#L39) calls `recv` with `MSG_DONTWAIT` (non-blocking for this call only, the socket stays blocking) and maps `EWOULDBLOCK` to `Ok(None)` and `EINTR` to a retry; `try_recv` and `try_peek` use it. [`unix::wait_readable`](../../crates/fastua/src/net.rs#L74) waits with `ppoll`, whose timeout is a `timespec` (nanoseconds, where `poll` takes milliseconds). `set_timer_slack` lowers the thread's timer slack to 1 ns so that a timer wakes the thread on time (Linux allows 50 µs late by default), and `set_kernel_busy_poll` sets `SO_BUSY_POLL` for NIC-level polling. Windows has no `MSG_DONTWAIT`: there `try_recv` asks `ioctlsocket(FIONREAD)` how many bytes wait, and `wait_readable` uses `WSAPoll`.

### 2.2 The receive loops

A connection's `fill` (module 3) calls one of two loops:

- [`Connection::recv_plain`](../../crates/fastua/src/channel.rs#L264) when no session with subscriptions is driven by this connection: spin with `try_recv` until the spin time is over (if allowed), then block in `read`.
- [`Connection::recv_with_timers`](../../crates/fastua/src/channel.rs#L283) when it drives sessions: the connection thread also runs their subscriptions. It keeps the next deadline of those sessions ([`Connection::recompute_deadline`](../../crates/fastua/src/channel.rs#L327), when `timers_dirty` says it may have changed); past it, it runs the timers (`run_timers`: sample, publish, answer Publish requests) and loops; before it, it spins (up to the spin time, never past the deadline), then waits with `wait_readable` until data or the deadline.

### 2.3 Spin permits

Spinning is bounded by **permits**. [`Server::acquire_spin`](../../crates/fastua/src/server.rs#L411) takes one if fewer than `spin_limit` are held (a compare-and-swap loop on `spinners`); `release_spin` gives it back. A connection holds its permit across requests while they keep coming, which costs nothing per request ([`Connection::may_spin`](../../crates/fastua/src/channel.rs#L244)); it gives it back when it goes to sleep, or when [`Server::spin_oversubscribed`](../../crates/fastua/src/server.rs#L426) says more connections spin than allowed now ([`Connection::stop_spinning`](../../crates/fastua/src/channel.rs#L256)).

The limit moves: a `fastua-load` thread (`sample_load`) reads the number of runnable threads from `/proc/loadavg` every 2 ms, smooths it, and sets the limit to the current spinners plus the free cores, within the ceiling `--busy-poll-threads` (default: cores − 1). On Windows, it reads the idle share of the cores instead. The [Performance](../../docs/performance.md#adaptive-busy-polling) page shows the effect: without the sampler, 16 clients on 4 cores lost a third of the throughput to spinning; with it, none.

### 2.4 Diagnostics counters

[`Diagnostics`](../../crates/fastua/src/diagnostics.rs#L19) is a set of `AtomicU32` in the order of the ServerDiagnosticsSummaryDataType fields. They change only when a session or subscription is created or ends, and when a request is rejected; a successful Read, Write or Publish touches none of them. [`inc`](../../crates/fastua/src/diagnostics.rs#L98) and [`dec`](../../crates/fastua/src/diagnostics.rs#L104) use relaxed ordering (each counter is independent; readers want a recent value, not a consistent snapshot), and `dec` never goes below zero. [`Diagnostics::rejected`](../../crates/fastua/src/diagnostics.rs#L224) classifies a rejected request with [`is_security_error`](../../crates/fastua/src/diagnostics.rs#L118). The values are encoded only when a client reads them: [`Diagnostics::summary`](../../crates/fastua/src/diagnostics.rs#L174) builds the 48-byte structure, and the arrays are built from the live sessions ([`Diagnostics::register`](../../crates/fastua/src/diagnostics.rs#L187), [`Diagnostics::live`](../../crates/fastua/src/diagnostics.rs#L193)), which are kept as `Weak` references so the diagnostics never keep a session alive.

Per-session service counters (SessionDiagnostics) do cost an increment per request, so they are off unless `--session-diagnostics` turns them on (`EnabledFlag` then reads true).

### 2.5 Logging

`crate::log!` formats a line with a timestamp and sends it to stderr, or to a file with `--log-file` (always for the Windows service, which has no console). [`to_file`](../../crates/fastua/src/logging.rs#L25) opens the file in append mode (creating its directory) and remembers its size. [`line`](../../crates/fastua/src/logging.rs#L41) renames the file to `<name>.1` when the next line would take it past 10 MiB, dropping the previous `.1`, so the logs never take more than about 20 MiB. Logging happens on errors and life-cycle events, never on the request path.

### 2.6 Running as a service

On Windows, `fastua service install|uninstall|start|stop` registers the server with the Service Control Manager ([`winservice.rs`](../../crates/fastua/src/winservice.rs)): the service entry point reports its state to the SCM, runs the server, and stops it on request. The same binary runs in a console otherwise. CI builds and tests it on Windows runners; it has no exercise here because it cannot run on the Linux machines most readers use.

### 2.7 Measuring

`cargo run --release --example bench` measures the service layer, the loopback round trip, the secure channel, the subscription engine and the write-to-notification latency, each as the best of 7 runs. Two rules from the project's experience:

- **compare within one run**: CI machines vary a lot from job to job (loopback round trips from 7.7 to 30 µs on the same runner type);
- **measure time, not instructions**: a rewrite of the read loop with fewer instructions (counted by callgrind) was 10 ns slower per value. Before keeping an optimisation, both binaries are compared in an interleaved A/B on the same machine.

[`tests/no_alloc.rs`](../../crates/fastua/tests/no_alloc.rs) checks with a counting global allocator that the subscription hot path (sample, queue, encode a NotificationMessage, acknowledge) allocates nothing once warmed up.

## 3. Exercises

Start an exercise with `cargo course start <id>`; it replaces the listed functions with `todo!()`.

### Concepts and exercises

Each concept of this module and the exercises where you write its code.

| Concept | Section | Exercises |
|---|---|---|
| Where a round trip goes, measuring | §1.1, §2.7 | reading; the `Going further` section has measurements to make |
| Socket helpers, non-blocking receive | §2.1 | 15.1 |
| Receive loops and timers | §2.2 | 15.3 |
| Spin permits | §2.3 | 15.2 |
| Diagnostics counters | §1.2, §2.4 | 15.4, R.10 |
| Logging | §2.5 | 15.5 |
| Running as a service | §2.6 | reading; see the operations documentation |

### Exercise 15.1

**Non-blocking receive and precise waits** · ★☆☆ · `net.rs`

Write `unix::recv_flags(stream, buf, flags)` and `unix::wait_readable(stream, timeout_ns)`, following §2.1. Use `libc::recv` and `libc::ppoll` on `stream.as_raw_fd()`, and `io::Error::last_os_error()` for errors; retry on `Interrupted`.

**Why it matters.** fastua answers a request in a few microseconds, so the cost of waiting for the next one matters. A non-blocking `recv` lets a connection poll briefly instead of sleeping, and `ppoll` lets it sleep exactly until its next timer, in nanoseconds rather than poll's milliseconds.

**Before you start**, read:

- §2.1 (socket helpers);
- the man pages of `recv(2)` (`MSG_DONTWAIT`, `EWOULDBLOCK`, `EINTR`) and `ppoll(2)`, and `libc::timespec`.

**Pitfalls:**

- Treating `EWOULDBLOCK` as an error: it means "no data yet" (`Ok(None)`).
- Not retrying on `EINTR`: a signal would then look like a failure.
- Passing a negative or overflowing timespec: split nanoseconds into seconds and the remainder.

Validate: `cargo test -p fastua --test end_to_end pipelined_requests_and_busy_poll` and `cargo test -p fastua --test subscriptions data_changes_keep_alive_ack_and_republish`

### Exercise 15.2

**Spin permits** · ★★☆ · `server.rs`, `channel.rs`

Write `Server::acquire_spin()`, `Server::spin_oversubscribed()`, `Connection::may_spin()` and `Connection::stop_spinning()`, following §2.3. `spin_limit` and `spinners` are `AtomicUsize`; a connection with a zero spin time never asks for a permit.

**Why it matters.** Busy polling (spinning on a socket instead of sleeping) cuts latency, but each spinning connection uses a whole core. Permits cap how many connections spin at once, so a server with many clients does not burn all its cores waiting.

**Before you start**, read:

- §2.3 (spin permits);
- the `Server` fields `spin_limit`, `spinners`, and the connection fields `spin` and its permit flag.

**Pitfalls:**

- Incrementing `spinners` with a plain `fetch_add` then checking: two connections could both exceed the limit; use a compare-and-swap loop.
- Asking for a permit when the spin time is zero.
- Releasing a permit you do not hold.

Validate: `cargo test -p fastua --test end_to_end pipelined_requests_and_busy_poll`

### Exercise 15.3

**Receiving while running timers** · ★★★ · `channel.rs`

Write `Connection::recv_plain()`, `Connection::recv_with_timers()` and `Connection::recompute_deadline()`, following §2.2. Times are `mono_ns()` nanoseconds; `self.spin` is a `Duration`. In `recv_with_timers`, set the timer slack once per connection (`slack_set`); after running the timers, fall back to `recv_plain` if no session is driven here any more. Release the permit before blocking, so that another connection can spin.

**Why it matters.** A connection thread both receives requests and runs its sessions' subscription timers. The receive loop must wake up for whichever comes first, data or the next deadline, spinning briefly when allowed and sleeping precisely otherwise.

**Before you start**, read:

- §2.2 (the receive loops) and your 15.1 and 15.2 functions;
- `mono_ns`, `run_timers`, `timers_dirty`, `set_timer_slack`.

**Pitfalls:**

- Spinning past the next deadline: the timers would run late.
- Blocking while holding the spin permit: another connection could have used it.
- Recomputing the deadline on every loop: only when `timers_dirty`.

Validate: `cargo test -p fastua --test end_to_end pipelined_requests_and_busy_poll` and `cargo test -p fastua --test subscriptions data_changes_keep_alive_ack_and_republish`

### Exercise 15.4

**Diagnostics counters** · ★☆☆ · `diagnostics.rs`

Write `inc`, `dec`, `is_security_error`, `Diagnostics::summary`, `Diagnostics::rejected`, `Diagnostics::register` and `Diagnostics::live`, following §2.4. `dec` is a compare-and-swap loop that stops at zero. The security codes are the BadCertificate range `0x8012…0x801C`, BadUserAccessDenied, BadIdentityTokenInvalid / Rejected, BadSecureChannelIdInvalid, BadNonceInvalid (`0x8024`), BadSecurityPolicyRejected (`0x8055`), BadUserSignatureInvalid (`0x8057`) and BadApplicationSignatureInvalid (`0x8058`). The summary is an ExtensionObject with encoding `SUMMARY_ENCODING` and the twelve values (`self.get(i)`) as little-endian `u32`. `register` also drops sessions that are gone or closed.

**Why it matters.** ServerDiagnosticsSummary tells operators how the server is doing: sessions, subscriptions, rejected requests, security rejections. The counters must never go below zero, and must be readable by clients as one standard structure.

**Before you start**, read:

- §1.2 and §2.4 (diagnostics counters);
- the `Diagnostics` struct (R.10 used its session counters), `SUMMARY_ENCODING`.

**Pitfalls:**

- `fetch_sub` on a counter already at zero: it wraps to 4 billion; use a CAS loop that stops at 0.
- Counting a security rejection only in the security counter: it is also a rejected request.

Validate: `cargo test -p fastua --lib diagnostics::tests::summary_layout` and `cargo test -p fastua --test end_to_end server_diagnostics_summary` and `session_diagnostics_arrays`

### Exercise 15.5

**A rotating log file** · ★☆☆ · `logging.rs`

Write `to_file(path)` and `line(args)`, following §2.5. The timestamp is `[seconds.milliseconds]` since the Unix epoch. Rotate only when the file is not empty (a single line longer than the limit must still be written). If the rename or the reopen fails, keep writing to the current file.

**Why it matters.** A service runs for months. Its log must not fill the disk, and a log problem must never stop the server: rotation keeps at most two files, and every failure falls back to keeping the current file.

**Before you start**, read:

- §2.5 (logging);
- `OpenOptions::append`, `fs::rename`, `SystemTime::UNIX_EPOCH`.

**Pitfalls:**

- Rotating an empty file because one line is larger than the limit: that line could never be written.
- Panicking when the rename fails (a full disk, a locked file on Windows): keep writing to the current file.

Validate: `cargo test -p fastua --lib logging::tests::rotates_the_file`

## Going further

- Run `cargo run --release --example bench` twice on your machine and compare the numbers. How large is the noise between two runs? What does that mean for a 3 % optimisation?
- `acquire_spin` uses `compare_exchange_weak` in a loop where `fetch_add` followed by a check would be simpler. What goes wrong with `fetch_add` when two connections race for the last permit?
- The load sampler reads `/proc/loadavg` with `read_at` on a file opened once. Why not `std::fs::read_to_string` every 2 ms?
- `dec` cannot go below zero. Which sequence of events could make a decrement arrive before its increment?
- The [rejected experiments](../../docs/performance.md#rejected-experiments) table lists io_uring and an async runtime. Pick one and explain, with the numbers of §1.1, why it does not help a server whose cost is dominated by wake-ups.
