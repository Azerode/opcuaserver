# Solution — Step 20, the receive path

[Statement](../steps/20-receive-path.md) · Reference code: fastua's [`net.rs`](../../../crates/fastua/src/net.rs), the receive half of [`channel.rs`](../../../crates/fastua/src/channel.rs), the busy-poll permits of [`server.rs`](../../../crates/fastua/src/server.rs). In fastua, `recv_with_timers` drives the subscription engine of part 4 (`next_deadline`, `tick`, `write_next`); yours drives your part 1 publishing code until then.

## Solution 20.1 — `net` on Unix

[`try_recv`](../../../crates/fastua/src/net.rs#L22) · [`recv_flags`](../../../crates/fastua/src/net.rs#L40) · [`wait_readable`](../../../crates/fastua/src/net.rs#L82) · [`set_kernel_busy_poll`](../../../crates/fastua/src/net.rs#L60) · [`set_timer_slack`](../../../crates/fastua/src/net.rs#L110)

```rust
#[inline]
pub fn try_recv(stream: &TcpStream, buf: &mut [u8]) -> io::Result<Option<usize>> {
    recv_flags(stream, buf, libc::MSG_DONTWAIT)
}

#[inline]
fn recv_flags(stream: &TcpStream, buf: &mut [u8], flags: libc::c_int) -> io::Result<Option<usize>> {
    loop {
        // SAFETY: `buf` is valid for `buf.len()` writable bytes.
        let n = unsafe { libc::recv(stream.as_raw_fd(), buf.as_mut_ptr().cast(), buf.len(), flags) };
        if n >= 0 {
            return Ok(Some(n as usize));
        }
        let e = io::Error::last_os_error();
        match e.kind() {
            io::ErrorKind::WouldBlock => return Ok(None),
            io::ErrorKind::Interrupted => continue,
            _ => return Err(e),
        }
    }
}

pub fn wait_readable(stream: &TcpStream, timeout_ns: u64) -> io::Result<bool> {
    let mut fd = libc::pollfd { fd: stream.as_raw_fd(), events: libc::POLLIN, revents: 0 };
    #[cfg(target_os = "linux")]
    let ts = libc::timespec {
        tv_sec: (timeout_ns / 1_000_000_000) as libc::time_t,
        tv_nsec: (timeout_ns % 1_000_000_000) as libc::c_long,
    };
    #[cfg(not(target_os = "linux"))]
    let ms = timeout_ns.div_ceil(1_000_000).min(i32::MAX as u64) as libc::c_int;
    loop {
        // SAFETY: one valid pollfd, valid timespec, no signal mask change.
        #[cfg(target_os = "linux")]
        let n = unsafe { libc::ppoll(&mut fd, 1, &ts, std::ptr::null()) };
        // SAFETY: one valid pollfd.
        #[cfg(not(target_os = "linux"))]
        let n = unsafe { libc::poll(&mut fd, 1, ms) };
        if n >= 0 {
            return Ok(n > 0);
        }
        let e = io::Error::last_os_error();
        if e.kind() != io::ErrorKind::Interrupted {
            return Err(e);
        }
    }
}
```

**How it works:**

- `MSG_DONTWAIT` makes this one call non-blocking without touching the socket's mode, which the blocking `read` of `recv_plain` relies on.
- One function with `#[cfg]` on single lines rather than two functions: the course's exercise 15.1 and the code links target one `wait_readable`, and the Linux and other-Unix versions differ only in the clock arithmetic and the call.
- `ppoll`'s last argument is a signal mask; `null` keeps the current one. The `timespec` is computed once outside the loop: after `EINTR` the full timeout restarts, which can only make the wait longer, never shorter.
- `set_kernel_busy_poll` and `set_timer_slack` are written so that every OS has both functions; outside Linux they do nothing, with the arguments named `_stream` / `let _ = ns;` to keep the compiler quiet.

**Common mistakes:** `n == 0` treated as "nothing waiting" (it is the end of the stream); building the `pollfd` with `POLLIN | POLLHUP` and then testing `revents` (`poll` returns `POLLHUP` without being asked; `n > 0` is all the caller needs).

## Solution 20.2 — `net` on Windows

[`available`](../../../crates/fastua/src/net.rs#L174) · [`try_peek`](../../../crates/fastua/src/net.rs#L150)

```rust
#[inline]
pub fn try_recv(stream: &TcpStream, buf: &mut [u8]) -> io::Result<Option<usize>> {
    if available(stream)? == 0 {
        return Ok(None);
    }
    recv_flags(stream, buf, 0).map(Some)
}

#[inline]
fn available(stream: &TcpStream) -> io::Result<u32> {
    let mut n = 0u32;
    // SAFETY: valid socket and output pointer.
    if unsafe { ws::ioctlsocket(stream.as_raw_socket() as ws::SOCKET, ws::FIONREAD, &mut n) } != 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(n)
}

pub fn wait_readable(stream: &TcpStream, timeout_ns: u64) -> io::Result<bool> {
    let ms = timeout_ns.div_ceil(1_000_000).min(i32::MAX as u64) as i32;
    poll(stream, ms)
}

pub fn set_timer_slack(_ns: u64) {
    static ONCE: std::sync::Once = std::sync::Once::new();
    // SAFETY: plain winmm call, balanced implicitly at process exit.
    ONCE.call_once(|| unsafe {
        windows_sys::Win32::Media::timeBeginPeriod(1);
    });
}
```

**How it works:** the two system calls of `try_recv` (FIONREAD, then `recv`) are still cheaper than one zero-timeout `WSAPoll` and, more importantly, see data sooner. A `recv` on a blocking socket that FIONREAD said has data returns at once. `Once` makes the timer resolution request a process-wide, one-time action, safe to call from every connection thread.

**Common mistakes:** switching the socket to non-blocking mode for the spin and back for the blocking read (two `ioctlsocket(FIONBIO)` per request).

## Solution 20.3 — Receive into a buffer

[`Connection::fill`](../../../crates/fastua/src/channel.rs#L225) · [`Connection::read_chunk`](../../../crates/fastua/src/channel.rs#L392)

```rust
fn fill(&mut self) -> Result<(), Fatal> {
    if self.in_start == self.in_end {
        self.in_start = 0;
        self.in_end = 0;
    } else if self.in_end == self.inbuf.len() {
        self.inbuf.copy_within(self.in_start..self.in_end, 0);
        self.in_end -= self.in_start;
        self.in_start = 0;
    }
    let n = if self.conn.sessions.is_empty() { self.recv_plain()? } else { self.recv_with_timers()? };
    if n == 0 {
        return Err(Fatal::Io(io::ErrorKind::UnexpectedEof.into()));
    }
    self.in_end += n;
    Ok(())
}

fn read_chunk(&mut self, limit: u32) -> Result<([u8; 3], u8), Fatal> {
    while self.in_end - self.in_start < 8 {
        self.fill()?;
    }
    self.hdr.copy_from_slice(&self.inbuf[self.in_start..self.in_start + 8]);
    self.in_start += 8;
    let size = u32::from_le_bytes(self.hdr[4..8].try_into().unwrap());
    if size < 8 {
        return Err(Fatal::Protocol(status::BAD_TCP_MESSAGE_TYPE_INVALID, "chunk too small"));
    }
    if size > limit {
        return Err(Fatal::Protocol(status::BAD_TCP_MESSAGE_TOO_LARGE, "chunk larger than receive buffer"));
    }
    let body = size as usize - 8;
    let have = body.min(self.in_end - self.in_start);
    self.rx.clear();
    self.rx.extend_from_slice(&self.inbuf[self.in_start..self.in_start + have]);
    self.in_start += have;
    if have < body {
        // The rest of a large chunk goes straight into `rx`.
        self.rx.resize(body, 0);
        self.stream.read_exact(&mut self.rx[have..])?;
    }
    let h = self.hdr;
    Ok(([h[0], h[1], h[2]], h[3]))
}
```

**How it works:**

- The buffer is only compacted when it is full to the end and not empty: in steady state with small requests, every request is consumed entirely and both indexes go back to 0 without a copy.
- The body is copied once from `inbuf` to `rx` because the channel decrypts and verifies it in place (step 21), and `inbuf` may already hold the next request.
- `limit` is the receive buffer size negotiated in the Hello (step 21): a chunk larger than what we said we accept is a protocol error, checked before any allocation.

**Common mistakes:** `while self.in_end - self.in_start < 8 { self.fill()? }` written as `if` (a header split over two segments); reading the body with `read_exact` even when it is already in `inbuf`.

## Solution 20.4 — Busy polling with permits

[`Server::acquire_spin`](../../../crates/fastua/src/server.rs#L411) · [`Server::spin_oversubscribed`](../../../crates/fastua/src/server.rs#L426) · [`Connection::may_spin`](../../../crates/fastua/src/channel.rs#L244) · [`Connection::recv_plain`](../../../crates/fastua/src/channel.rs#L264) · [`Server::spawn_connection`](../../../crates/fastua/src/server.rs#L786)

```rust
#[inline]
pub(crate) fn acquire_spin(&self) -> bool {
    let limit = self.spin_limit.load(Ordering::Relaxed);
    let mut n = self.spinners.load(Ordering::Relaxed);
    while n < limit {
        match self.spinners.compare_exchange_weak(n, n + 1, Ordering::Acquire, Ordering::Relaxed) {
            Ok(_) => return true,
            Err(now) => n = now,
        }
    }
    false
}

#[inline]
fn may_spin(&mut self) -> bool {
    if self.spinning {
        if self.server.spin_oversubscribed() {
            self.stop_spinning();
        }
    } else if !self.spin.is_zero() {
        self.spinning = self.server.acquire_spin();
    }
    self.spinning
}

fn recv_plain(&mut self) -> io::Result<usize> {
    if self.may_spin() {
        let deadline = std::time::Instant::now() + self.spin;
        loop {
            if let Some(n) = crate::net::try_recv(&self.stream, &mut self.inbuf[self.in_end..])? {
                return Ok(n);
            }
            std::hint::spin_loop();
            if std::time::Instant::now() >= deadline {
                break;
            }
        }
        self.stop_spinning();
    }
    std::io::Read::read(&mut self.stream, &mut self.inbuf[self.in_end..])
}
```

**How it works:**

- A connection that receives a request while spinning **keeps** its permit: the next `may_spin` costs two relaxed loads (`spin_oversubscribed`), not an atomic read-modify-write. Under a steady stream of requests the permit changes hands only when the connection goes idle for a whole spin period.
- The compare-exchange only increments when the count is below the limit, so the count never exceeds it because of a race; `compare_exchange_weak` may fail spuriously and the loop retries with the value it saw.
- `Instant::now()` inside the spin loop costs ~20 ns per iteration: negligible next to the `recv` system call of each `try_recv`, and the loop is not on the path of a request that arrives.

**Common mistakes:** spinning without a permit (16 clients on 4 cores: throughput below a server that never spins); holding the permit forever (one connection spins, idle, while another with traffic sleeps).

## Solution 20.5 — The load sampler

[`Server::sample_load`](../../../crates/fastua/src/server.rs#L435) · [`runnable_threads`](../../../crates/fastua/src/server.rs#L806)

```rust
#[cfg(not(windows))]
fn sample_load(&self) {
    let cores = std::thread::available_parallelism().map_or(1, |n| n.get()) as f64;
    let mut running = 0.0f64;
    let mut buf = [0u8; 128];
    let Ok(file) = std::fs::File::open("/proc/loadavg") else {
        return; // no /proc: keep the static ceiling
    };
    loop {
        std::thread::sleep(Duration::from_millis(2));
        let Some(now) = runnable_threads(&file, &mut buf) else {
            return; // no /proc: keep the static ceiling
        };
        // Without the sampler itself.
        running = 0.75 * running + 0.25 * (now.saturating_sub(1) as f64);
        let spinners = self.spinners.load(Ordering::Relaxed) as f64;
        let limit = (spinners + (cores - running).floor()).clamp(0.0, self.spin_cap as f64);
        self.spin_limit.store(limit as usize, Ordering::Relaxed);
    }
}

#[cfg(not(windows))]
fn runnable_threads(file: &std::fs::File, buf: &mut [u8; 128]) -> Option<usize> {
    let n = std::os::unix::fs::FileExt::read_at(file, buf, 0).ok()?;
    let text = std::str::from_utf8(&buf[..n]).ok()?;
    text.split(' ').nth(3)?.split('/').next()?.parse().ok()
}
```

The Windows version is the same loop around `GetSystemTimes` (quoted in the statement's task).

**How it works:**

- `/proc/loadavg`'s fourth field counts runnable threads now (`3/412`: 3 running or waiting for a CPU, of 412). Spinning threads are runnable, so `cores − running` is what remains for new spinners **besides** the current ones: hence `spinners +` in the limit.
- `read_at(0)` re-reads the same open file from the start: `/proc` regenerates it on each read, and the file stays open, so each sample is one system call.
- The smoothing (a quarter of the new sample) keeps the limit from flapping on a single busy sample; at 2 ms per sample it follows a change of load within ~10 ms.

**Common mistakes:** counting the cores with `num_cpus` from the cgroup (a container limited to 2 CPUs on a 64-core host must spin on 2, not 64: `available_parallelism` reads the cgroup quota on Linux).

## Solution 20.6 — Wait for data or the next timer

[`Connection::recv_with_timers`](../../../crates/fastua/src/channel.rs#L283) · [`mono_ns`](../../../crates/fastua/src/subscription/mod.rs#L55)

```rust
fn recv_with_timers(&mut self) -> Result<usize, Fatal> {
    if !self.slack_set {
        crate::net::set_timer_slack(1);
        self.slack_set = true;
    }
    loop {
        if self.conn.timers_dirty {
            self.recompute_deadline();
        }
        let mut now = mono_ns();
        if now >= self.deadline {
            self.run_timers(now)?;
            if self.conn.sessions.is_empty() {
                return Ok(self.recv_plain()?);
            }
            continue;
        }
        if self.may_spin() {
            let stop = self.deadline.min(now + self.spin.as_nanos() as u64);
            loop {
                if let Some(n) = crate::net::try_recv(&self.stream, &mut self.inbuf[self.in_end..])? {
                    return Ok(n);
                }
                std::hint::spin_loop();
                now = mono_ns();
                if now >= stop {
                    break;
                }
            }
            if now >= self.deadline {
                continue;
            }
            // Idle for a whole spin period: sleep, and let another
            // connection spin meanwhile.
            self.stop_spinning();
        }
        if crate::net::wait_readable(&self.stream, self.deadline - now)? {
            if let Some(n) = crate::net::recv_ready(&self.stream, &mut self.inbuf[self.in_end..])? {
                return Ok(n);
            }
        }
    }
}
```

**How it works:**

- The spin stops at the earlier of the deadline and the end of the spin period; reaching the deadline runs the timers and spins again with the permit kept.
- `wait_readable` returns false at the deadline: the loop goes round, finds `now >= deadline` and runs the timers.
- `recv_ready` may return `None` on Unix: `poll` is allowed to report a socket readable and then have nothing to read (a spurious wake-up). The loop just waits again.
- `run_timers` sends publish responses from inside the receive: it is the reason the receive and the send share one thread and one `tx` buffer.

**Common mistakes:** `wait_readable(self.deadline - now)` with `deadline == u64::MAX` and no subscriptions (an 18-billion-second wait is fine, but `fill` should not come here at all without sessions to drive: it calls `recv_plain`).

## When you are done — the answer

The spin is bounded by `busy_poll`: after at most that long the connection gives up its permit and calls a blocking `read`, which returns 0 at the end of the stream on every OS. So a closed connection is noticed at most one spin period late (typically 50-200 µs), and its thread then exits normally.

## Going further

- Main course: [module 15](../../modules/15-performance-and-operations.md), exercise 15.1 (`wait_readable`) and the busy-poll exercises.
- fastua's [`examples/win_wakeup.rs`](../../../crates/fastua/examples/win_wakeup.rs) measures the Windows wake-up paths (FIONREAD, `WSAPoll`, thread priority) on a real machine.
- Run `bench/step20.rs` with `taskset -c 0` (both threads on one core): what happens to the spinning ping-pong, and why does the permit system exist?
