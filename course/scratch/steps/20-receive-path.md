# Step 20 — The receive path: one `recv` per request, precise waits, busy polling

On loopback, fastua answers a one-value Read in ~70 ns of its own work, and the client sees the answer ~25 µs after sending the request. Almost all of the difference is waiting: the request sits in the kernel until the server thread is scheduled again, and the same on the way back. This step attacks that part. It reads the socket with as few system calls as possible, waits with a timeout precise enough to drive subscription timers from the same thread, and, when the configuration asks for it, does not sleep at all for a while: it polls the socket in a loop, which brings a round trip from ~25 µs to ~5 µs, at the price of a busy core. A server with more clients than cores must not let all of them spin: the server hands out a limited number of permits and adjusts it to the load.

| | |
|---|---|
| **Specification** | [Part 6 §7.1.2](https://reference.opcfoundation.org/Core/Part6/v105/docs/7.1.2) (UA TCP message header: how a receiver finds message boundaries in a byte stream), [Part 4 §5.14](https://reference.opcfoundation.org/Core/Part4/v105/docs/5.14) (publishing intervals the connection must keep while it waits); system interfaces: [`recv(2)`](https://man7.org/linux/man-pages/man2/recv.2.html), [`ppoll(2)`](https://man7.org/linux/man-pages/man2/poll.2.html), [`socket(7)` SO_BUSY_POLL](https://man7.org/linux/man-pages/man7/socket.7.html), [`prctl(2)` PR_SET_TIMERSLACK](https://man7.org/linux/man-pages/man2/prctl.2.html), [WSAPoll](https://learn.microsoft.com/en-us/windows/win32/api/winsock2/nf-winsock2-wsapoll), [ioctlsocket FIONREAD](https://learn.microsoft.com/en-us/windows/win32/api/winsock/nf-winsock-ioctlsocket) |
| **You write** | `src/net.rs`; in `src/channel.rs`, the receive part of the connection (`fill`, `read_chunk`, `recv_plain`, `recv_with_timers`, the spin permit); in `src/server.rs`, the busy-poll permits and the load sampler |
| **Tests** | [`tests/step20.rs`](../tests/step20.rs) · `cargo course scratch check 20` |
| **Benchmark** | [`bench/step20.rs`](../bench/step20.rs) · `cargo course scratch bench 20`; network: `cargo course scratch bench net` |
| **Solution** | [solutions/20-receive-path.md](../solutions/20-receive-path.md) · reference code: fastua's [`net.rs`](../../../crates/fastua/src/net.rs), [`channel.rs`](../../../crates/fastua/src/channel.rs) (`Connection::fill` to `read_chunk`), [`server.rs`](../../../crates/fastua/src/server.rs) (`acquire_spin`, `sample_load`) |
| **Prerequisite** | step 19 |
| **Main course** | [module 2](../../modules/02-ua-tcp.md), [module 15](../../modules/15-performance-and-operations.md) |

## What you build

`net`: four functions with the same contract on Linux, macOS and Windows: `try_recv` (receive what is there, `None` if nothing, never block), `try_peek` (the same without consuming), `wait_readable(stream, timeout_ns)` (sleep until data, end of stream or the timeout, never returning early) and `recv_ready` (receive after `wait_readable` said yes), plus two tuning calls. Your connection reads into a buffer of its own and cuts chunks out of it, so that one `recv` serves several pipelined requests. While its sessions have subscriptions, it waits for "data or the next timer, whichever comes first" in one call. With `config.busy_poll` set, it polls the socket for that long before sleeping, if the server grants it a permit.

## Learning goals

- **OPC UA:** a UA TCP connection is a byte stream: message boundaries come from the 8-byte header, not from `recv`; a client may pipeline requests; publishing intervals keep running while a connection waits for requests.
- **Rust:** calling the C library through `libc` and `windows-sys` with `unsafe` blocks and their `SAFETY` comments; `io::Result<Option<usize>>` for "error / nothing yet / something"; `ErrorKind::WouldBlock` and `Interrupted`; `#[cfg]` modules with the same public functions and `pub use`; `std::hint::spin_loop`; `Drop` to give back a resource on every exit path; compare-exchange loops.
- **Performance:** system calls per request; the cost of a wake-up (~10 µs each way on loopback) against spinning; why `ppoll`'s nanoseconds matter for 1 ms publishing intervals and `poll`'s milliseconds are rounded up; FIONREAD against a zero-timeout `WSAPoll` on Windows; busy polling only pays when a core is free.

## Before you start

Your part 1 connection probably reads a header with `read_exact(8)` then the body with `read_exact(n)`: two system calls per request, and two more for the response if it writes header and body separately. Look at it before you start: this step replaces the receive half; the send half is step 21.

## 1. OPC UA: what the stream looks like

### 1.1 Boundaries come from the header

Every UA TCP message starts with 8 bytes ([Part 6 §7.1.2](https://reference.opcfoundation.org/Core/Part6/v105/docs/7.1.2)): a 3-byte type (`HEL`, `OPN`, `MSG`, `CLO`, `ERR`...), one chunk byte, and a UInt32 size of the whole chunk, header included. TCP delivers bytes, not messages: one `recv` may return half a header, or three requests and the beginning of a fourth. The receiver must keep what it did not use and cut the next chunk out of it.

### 1.2 Pipelining

Nothing obliges a client to wait for a response before sending the next request: each carries its RequestHandle and its request id, and the server answers them in order. A client that reads 64 values with 64 requests in flight, or a gateway forwarding many clients' requests, sends them back to back. A server that reads exactly one request per `recv` makes those requests wait for system calls; a server that receives into a buffer gets them all with one.

### 1.3 Timers while waiting

A connection whose sessions have subscriptions must publish at their intervals even if the client sends nothing (it has Publish requests queued, step 10). In fastua the connection's thread does it: it waits for data **or** the next sampling or publishing deadline, whichever comes first. A wait that returns 1 ms late makes a 1 ms publishing interval 2 ms; a wait that returns early wastes a wake-up and, worse, may fire a timer before its time. Hence a wait in nanoseconds where the system has one (`ppoll` on Linux) and a timeout rounded **up** where it only has milliseconds (`poll` on macOS, `WSAPoll` on Windows).

## 2. The Rust you need

### 2.1 Three outcomes in one type

`io::Result<Option<usize>>`: `Err(e)` for a real error (reset by peer), `Ok(None)` for "nothing waiting", `Ok(Some(0))` for the end of the stream, `Ok(Some(n))` for `n` bytes. The caller's loop reads naturally: `if let Some(n) = net::try_recv(&s, buf)? { ... }`.

### 2.2 The C library, safely

`std` has no "receive without blocking just this once" on a blocking socket: `set_nonblocking` changes the socket's mode, a system call each way. On Unix, `recv(fd, buf, len, MSG_DONTWAIT)` does it per call:

```rust
// SAFETY: `buf` is valid for `buf.len()` writable bytes.
let n = unsafe { libc::recv(stream.as_raw_fd(), buf.as_mut_ptr().cast(), buf.len(), flags) };
if n >= 0 { return Ok(Some(n as usize)); }
let e = io::Error::last_os_error();
match e.kind() {
    io::ErrorKind::WouldBlock => return Ok(None),     // EAGAIN: nothing waiting
    io::ErrorKind::Interrupted => continue,           // EINTR: a signal arrived, retry
    _ => return Err(e),
}
```

Every `unsafe` block gets a `// SAFETY:` comment saying why the call is sound: here, that the pointer and length describe memory we own and may write. `as_raw_fd` borrows the descriptor; the `TcpStream` still owns and closes it.

### 2.3 One module per OS, one interface

```rust
#[cfg(unix)]
pub use unix::*;
#[cfg(windows)]
pub use windows::*;

#[cfg(unix)]
mod unix { pub fn try_recv(...) { ... } ... }
#[cfg(windows)]
mod windows { pub fn try_recv(...) { ... } ... }
```

The callers write `net::try_recv` and never see a `cfg`. Inside `unix`, the remaining differences (Linux has `ppoll`, `SO_BUSY_POLL` and `PR_SET_TIMERSLACK`; macOS and the BSDs do not) are `#[cfg(target_os = "linux")]` lines. Check the constants you use exist on each target: `libc` does not define `SO_BUSY_POLL` on macOS, so code that names it outside a Linux `cfg` does not compile there.

### 2.4 `Drop` gives the permit back

A connection that holds a busy-poll permit must return it however it ends: a clean close, an error, a panic in a service. `impl Drop for Connection { fn drop(&mut self) { self.stop_spinning(); } }` covers all of them.

### 2.5 `spin_loop`

`std::hint::spin_loop()` compiles to `pause` on x86 and `isb`/`yield` on ARM: it tells the core that this is a busy wait, which saves power and lets a hyper-threaded sibling run. It does not yield to the scheduler.

## 3. Performance: what costs here

`bench/step20.rs` on a 4-core x86-64 VM:

| | fastua |
|---|---|
| `try_recv()` on an empty socket | ~120 ns |
| `wait_readable(0)` | ~170 ns |
| loopback ping-pong, both ends in a blocking `read` | ~27 µs |
| the same with `wait_readable` + `recv_ready` | ~28 µs |
| the same, both ends spinning on `try_recv` | ~5 µs |

**A wake-up costs more than all the rest.** A sleeping thread woken by incoming data is put back on a run queue, maybe on another core, and starts with cold caches: ~10 µs each way on these VMs. Spinning removes both wake-ups. The price is one core at 100 % while the client is idle, for as long as `busy_poll` says (50-200 µs is typical), after which the thread sleeps as before. CI measured fastua's Read round trip at 27 → 19.7 µs (server spins) → 8.9 µs (both spin) on aarch64.

**Spinning needs a free core.** A spinning thread that has no core to itself steals time from the threads doing real work. fastua lets at most `busy_poll_threads` connections spin (default: cores − 1), and with `adaptive_busy_poll` a sampler thread reads the system's run queue every 2 ms (`/proc/loadavg` on Linux, the idle time from `GetSystemTimes` on Windows) and lowers the number of permits when threads are waiting for a CPU. Measured with 16 clients on 4 cores against open62541: 0.73x its throughput with static spinning, 1.80x with the sampler.

**System calls per request.** Receiving into a 64 KB buffer and cutting chunks out of it costs one `recv` for any number of pipelined requests (and one for a single small request, against two with `read_exact` of header then body). A large chunk that does not fit what was received is completed with one `read_exact` straight into its destination, without a second copy.

**Windows.** Winsock has no per-call "don't wait" flag. A zero-timeout `WSAPoll` costs ~1.1 µs and, in measurements on CI runners, made a spinning receiver see data several microseconds late; `ioctlsocket(FIONREAD)` asks how many bytes are waiting in ~0.3 µs. fastua's Windows `try_recv` asks FIONREAD, then does a plain `recv`, which returns at once since data is there. FIONREAD reports a closed peer as "no data": the spinning loop is bounded, and the blocking `recv` after it returns the end of stream.

**Timer slack.** Linux lets a sleeping thread's timeout fire up to 50 µs late by default, to group wake-ups. A connection that drives 1 ms subscriptions sets its own slack to 1 ns (`PR_SET_TIMERSLACK`). Windows has no per-thread slack; its timer resolution is 15.6 ms unless a program asks for 1 ms (`timeBeginPeriod(1)`), which fastua does once.

## 4. The public items

```rust
// src/net.rs, the same on every OS
pub fn try_recv(stream: &TcpStream, buf: &mut [u8]) -> io::Result<Option<usize>>;
pub fn try_peek(stream: &TcpStream, buf: &mut [u8]) -> io::Result<Option<usize>>;
pub fn recv_ready(stream: &TcpStream, buf: &mut [u8]) -> io::Result<Option<usize>>;
pub fn wait_readable(stream: &TcpStream, timeout_ns: u64) -> io::Result<bool>;
pub fn set_kernel_busy_poll(stream: &TcpStream, spin: Duration);
pub fn set_timer_slack(ns: u64);
```

The rest is private to your crate: the server's `acquire_spin`, `spin_oversubscribed` and `release_spin` (`pub(crate)`), its `sample_load`, and the connection's receive methods.

## 5. Tasks

### Task 20.1 — `net` on Unix ★★☆

**How to proceed:**

1. `recv_flags(stream, buf, flags)`: the loop of §2.2. `try_recv` passes `MSG_DONTWAIT`, `try_peek` `MSG_DONTWAIT | MSG_PEEK`; `recv_ready` is `try_recv`.
2. `wait_readable(stream, timeout_ns)`: one `pollfd` with `POLLIN`; on Linux `ppoll` with a `timespec` built from the nanoseconds, elsewhere `poll` with `timeout_ns.div_ceil(1_000_000)` milliseconds (capped to `i32::MAX`); retry on `EINTR`; return `n > 0`.
3. `set_kernel_busy_poll`: on Linux `setsockopt(SOL_SOCKET, SO_BUSY_POLL, microseconds)`, ignoring failure (raising it needs CAP_NET_ADMIN, and only real NICs with NAPI benefit); elsewhere nothing. `set_timer_slack`: `prctl(PR_SET_TIMERSLACK, ns)` on Linux, nothing elsewhere.

**Pitfalls:** `timeout_ns / 1_000_000` (rounds a 0.5 ms wait down to 0: a busy loop that never sleeps); forgetting `EINTR` (a debugger attaching, or a profiler's signal, closes connections).

### Task 20.2 — `net` on Windows ★★☆

**How to proceed:** `available(stream)`: `ioctlsocket(socket, FIONREAD, &mut n)`. `try_recv`: if nothing is available, `None`, else a plain `recv` (the socket stays in blocking mode; it returns at once). `try_peek`: the same with `MSG_PEEK`, and one call in 64 that finds nothing also asks `WSAPoll(0)`, which reports a closed peer as readable, so that an unbounded peeking loop (the test client's) still sees the end of the stream. `wait_readable`: `WSAPoll` with `POLLRDNORM` and the timeout rounded up to milliseconds; `recv_ready`: a plain `recv`. `set_kernel_busy_poll` does nothing; `set_timer_slack` calls `timeBeginPeriod(1)` once (`std::sync::Once`). Dependencies: `windows-sys` with the features `Win32_Networking_WinSock` and `Win32_Media`, under `[target.'cfg(windows)'.dependencies]`; `libc` under `cfg(unix)`.

**Pitfalls:** a `thread_local!` counter for the "one in 64" is fine (each connection is a thread); a `static` without atomics is not.

### Task 20.3 — Receive into a buffer ★★☆

**Why it matters:** this is what makes pipelined requests cost one system call.

**How to proceed:** the connection gets `inbuf: Box<[u8]>` (the receive buffer size, at least 8 KB), `in_start` and `in_end`. `fill()`: if the buffer is empty, reset both to 0; if it is full to the end, move the unread bytes to the front (`copy_within`); then receive into `inbuf[in_end..]`; 0 bytes is the end of stream. `read_chunk(limit)`: `fill` until 8 bytes are there; take the header; check the size (at least 8, at most `limit`: Bad_TcpMessageTypeInvalid, Bad_TcpMessageTooLarge); copy what is already in `inbuf` of the body into `rx`, and `read_exact` the rest straight into `rx`. Your message loop now calls `read_chunk` instead of its two `read_exact`.

**Pitfalls:** compacting on every `fill` (a copy per request for nothing); trusting the size before checking it against the limit (a client sends 4 GB as a size and the server allocates it).

### Task 20.4 — Busy polling with permits ★★★

**How to proceed:**

1. In `Server`: `spinners: AtomicUsize` (connections spinning now), `spin_limit: AtomicUsize` (how many may), `spin_cap` (the ceiling: `busy_poll_threads`, or cores − 1 when it is 0). `acquire_spin`: a compare-exchange loop that increments `spinners` only while it is below `spin_limit`. `release_spin`: `fetch_sub(1)`. `spin_oversubscribed`: `spinners > spin_limit`.
2. In the connection: `spinning: bool`. `may_spin()`: if spinning, give the permit back when the server is oversubscribed; if not spinning and `busy_poll` is set, try to acquire one. `stop_spinning()` releases it if held; `Drop` calls it (§2.4).
3. `recv_plain()`: if `may_spin()`, loop on `try_recv` with `spin_loop()` until data or until `busy_poll` has elapsed since the start; then `stop_spinning()` and a blocking `read`.
4. `spawn_connection`: `set_kernel_busy_poll` when `busy_poll` is set.

**Pitfalls:** keeping the permit while sleeping in `read` (the other connections cannot spin, and nobody is using the core); `fetch_add` then checking the limit and undoing (two atomics on the shared line per attempt, and a moment where the count is wrong).

### Task 20.5 — The load sampler ★★☆

**How to proceed:** `sample_load`, started by `serve` in a thread `fastua-load` when `busy_poll` is set and `adaptive_busy_poll` is true. Unix: open `/proc/loadavg` once (none on macOS: return, the static ceiling stays); every 2 ms, read it with `read_at(0)` into a stack buffer and parse the fourth field's first number (runnable threads, `1/123`), minus the sampler itself; smooth it (`running = 0.75 * running + 0.25 * now`); set `spin_limit` to the current spinners plus the free cores `floor(cores − running)`, within `[0, spin_cap]`. Windows: `GetSystemTimes` every 2 ms; the idle share of the interval times the number of cores is the free cores; smooth it the same way; under a quarter of a free core, shed one spinner per sample.

**Pitfalls:** reopening the file every 2 ms (a syscall more than needed); a limit below the current spinners (that is how they learn to stop: `spin_oversubscribed`).

### Task 20.6 — Wait for data or the next timer ★★☆

**How to proceed:** `fill` calls `recv_with_timers` when the connection drives subscriptions, `recv_plain` otherwise. `recv_with_timers`: set the timer slack once; then loop: recompute the next deadline if the subscriptions changed; if it has passed, run the timers (your part 1 publishing code) and continue; if `may_spin()`, spin until data, the deadline or the end of the spin period; otherwise `wait_readable(deadline − now)` and, if readable, `recv_ready`. The clock is a monotonic nanosecond clock (`mono_ns`: `clock_gettime(CLOCK_MONOTONIC)` on Unix, `QueryPerformanceCounter` scaled on Windows).

**Pitfalls:** waiting the whole publishing interval after a request arrived in the middle of it (recompute the deadline from the subscriptions, not from "now + interval"); `Instant` for deadlines stored as integers (fine, but you need a single clock for "now" and "deadline": pick one).

### Validate

```sh
cargo course scratch check 20
```

### Measure

`cargo course scratch bench 20`, then the network bench twice, with your server started normally and then with `--busy-poll 100` (add the option to your `main` if you have not: `ServerConfig::busy_poll`):

```sh
cargo run --release -- --busy-poll 100
cargo course scratch bench net
```

Read x1 should drop by a third to a half with the server spinning. The 64-in-flight line should rise from the buffered receive alone, spinning or not.

### When you are done

`recv_plain` spins on `try_recv` and then calls a blocking `read`. On Windows, `try_recv` cannot see that the peer closed the connection. Why does the connection still notice it, and how long can it take at most? (Answer in the solution.)

## 6. Next

Step 21 completes the channel: messages of several chunks in both directions, the limits a client announced in its Hello, token renewal with the previous token still accepted, sequence numbers, and a response built in place in the transmit buffer.
