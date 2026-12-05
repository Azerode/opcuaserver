# Solutions — Module 15, performance and operations

[Statements](../modules/15-performance-and-operations.md) · `cargo course solution <id>` prints the reference code.

## Solution 15.1

**Non-blocking receive and precise waits** · [`unix::recv_flags`](../../crates/fastua/src/net.rs#L40), [`unix::wait_readable`](../../crates/fastua/src/net.rs#L82)

**Approach, step by step:**

1. `recv_flags`: loop on `libc::recv(fd, buf, len, flags)`; `>= 0` is the byte count; on `-1`, retry on `Interrupted`, return `Ok(None)` on `WouldBlock`, else the error.
2. `wait_readable`: build a `pollfd` for `POLLIN` and a `timespec`; loop on `ppoll` retrying on `Interrupted`; return whether the socket became readable. `ppoll` is Linux only: on macOS and the BSDs the same loop calls `poll` with the timeout rounded up to the millisecond (a `cfg(target_os = "linux")` on each line that differs).

```rust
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

How it works:

- **Per-call non-blocking.** `MSG_DONTWAIT` makes this one `recv` return at once when nothing waits, while the socket stays in blocking mode for the plain `read` used when the thread decides to sleep. Switching the socket mode back and forth would cost two system calls per wait.
- **Three outcomes.** Data (`Some(n)`; `Some(0)` means the peer closed, which the caller turns into an end of stream), nothing yet (`None`, from `EWOULDBLOCK`/`EAGAIN`, which Rust maps to `WouldBlock`), or an error. `EINTR` (a signal arrived during the call) is not an error: the call is simply made again.
- **`ppoll` instead of `poll`.** `poll` takes milliseconds; the subscription deadlines are in nanoseconds, and a 1 ms rounding would make a 100 µs sampling interval impossible. `ppoll` takes a `timespec`. The null signal mask argument keeps the thread's mask unchanged. The return value is the number of ready descriptors: 0 is a timeout.
- **`unsafe`.** Both calls take raw pointers. The `SAFETY` comments state what makes them sound: the buffer is valid for its length, the `pollfd` and `timespec` live on the stack for the duration of the call.

**Common mistakes:**

- Calling `last_os_error` after another libc call: read `errno` right after the failing call.

## Solution 15.2

**Spin permits** · [`Server::acquire_spin`](../../crates/fastua/src/server.rs#L411), [`Server::spin_oversubscribed`](../../crates/fastua/src/server.rs#L426), [`Connection::may_spin`](../../crates/fastua/src/channel.rs#L244), [`Connection::stop_spinning`](../../crates/fastua/src/channel.rs#L256)

**Approach, step by step:**

1. `acquire_spin`: load `spinners`; if at the limit return false; `compare_exchange_weak(n, n + 1)`, retry on failure; true on success.
2. `spin_oversubscribed`: `spinners > spin_limit`.
3. `may_spin`: if the connection already holds a permit, give it back when the server is oversubscribed; otherwise, with a non-zero spin time, try to acquire one. Return whether it holds a permit now.
4. `stop_spinning`: release the permit if held.

```rust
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

pub(crate) fn spin_oversubscribed(&self) -> bool {
    self.spinners.load(Ordering::Relaxed) > self.spin_limit.load(Ordering::Relaxed)
}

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

fn stop_spinning(&mut self) {
    if self.spinning {
        self.spinning = false;
        self.server.release_spin();
    }
}
```

How it works:

- **Compare-and-swap, not `fetch_add`.** With `fetch_add` followed by a check, two connections racing for the last permit would both increment, one would see it went over and have to decrement again: the counter briefly exceeds the limit, and every loser writes the shared line twice. The CAS loop only increments from a value it has seen below the limit; on a race, `compare_exchange_weak` returns the current value and the loop re-checks it. `weak` may fail spuriously, which the loop absorbs, and can compile to a shorter sequence on load-linked/store-conditional architectures.
- **Orderings.** Acquire on taking a permit and Release on giving it back pair up like a lock; the loads are relaxed, since a stale value only delays a decision by one pass.
- **No atomic per request.** A connection that holds a permit keeps it: `may_spin` then only does two relaxed loads (`spin_oversubscribed`), which read cache lines that are rarely written (the sampler writes the limit every 2 ms). The steady state of a busy connection therefore writes no shared memory.
- **Giving back.** A permit is returned when the connection goes to sleep (it is no longer spinning), or when the sampler has lowered the limit below the number of spinners. `stop_spinning` checks the flag, so it can be called on any path without double releases.
- A connection with a zero spin time never asks for a permit: the default Linux configuration has no spinning at all. `pipelined_requests_and_busy_poll` runs once without spinning and once with 200 µs, pipelining up to 700 requests.

**Common mistakes:**

- Using `SeqCst` for every operation: these are counters, Relaxed or AcqRel is enough.

## Solution 15.3

**Receiving while running timers** · [`Connection::recv_plain`](../../crates/fastua/src/channel.rs#L264), [`Connection::recv_with_timers`](../../crates/fastua/src/channel.rs#L283), [`Connection::recompute_deadline`](../../crates/fastua/src/channel.rs#L327)

**Approach, step by step:**

1. `recv_plain`: spin with `try_recv` while allowed and within the spin time, then release the permit and block in `read`.
2. `recompute_deadline`: the minimum next deadline of the driven sessions.
3. `recv_with_timers`: set slack once; loop: if past the deadline run timers (and fall back to `recv_plain` if no session is left); else spin up to `min(spin end, deadline)`, then release and `wait_readable` until the deadline.

```rust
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

fn recompute_deadline(&mut self) {
    self.conn.timers_dirty = false;
    let mut d = u64::MAX;
    for s in &self.conn.sessions {
        d = d.min(s.subs.lock().unwrap_or_else(|e| e.into_inner()).next_deadline());
    }
    self.deadline = d;
}
```

How it works:

- **`recv_plain`.** Spin with `try_recv` and `spin_loop` (a hint that lowers the power and frees resources for the sibling hyper-thread) until data or the end of the spin time, then give the permit back and block. `Instant::now()` is read once per iteration: a spin loop that checks the clock too rarely overshoots, one that checks it too often wastes the time it is trying to save.
- **Who runs the timers.** A connection whose sessions have subscriptions drives them itself (module 9): there is no other thread to wake, and a Publish response leaves on the same thread that will read the next request. So the wait is "data or the next deadline, whichever first".
- **Deadline cache.** Recomputing the deadline takes every driven session's lock; it is done only when the session code has set `timers_dirty`, not on every pass.
- **Spinning against a deadline.** The spin stops at the deadline if that comes first, then the loop runs the timers. If the whole spin time passed without data, the connection is idle: it returns its permit before blocking in `wait_readable`, so that another connection can spin meanwhile.
- **Readable but empty.** If `wait_readable` reports readable but nothing can be read (a spurious wake-up), `recv_ready` returns `None` and the loop continues.
- **Timer slack.** The default Linux slack lets a timed wait end up to 50 µs late, which matters for 100 µs sampling intervals. It is set once per connection thread, the first time timers are run.
- `data_changes_keep_alive_ack_and_republish` exercises the timer path: it waits for data changes and keep-alives driven by this loop.

**Common mistakes:**

- Using wall-clock time: deadlines use the monotonic clock.

## Solution 15.4

**Diagnostics counters** · [`inc`](../../crates/fastua/src/diagnostics.rs#L98), [`dec`](../../crates/fastua/src/diagnostics.rs#L104), [`is_security_error`](../../crates/fastua/src/diagnostics.rs#L118), [`Diagnostics::summary`](../../crates/fastua/src/diagnostics.rs#L174), [`Diagnostics::rejected`](../../crates/fastua/src/diagnostics.rs#L224), [`Diagnostics::register`](../../crates/fastua/src/diagnostics.rs#L187), [`Diagnostics::live`](../../crates/fastua/src/diagnostics.rs#L193)

**Approach, step by step:**

1. `inc`: `fetch_add(1, Relaxed)`. `dec`: CAS loop from `n` to `n - 1` while `n > 0`.
2. `is_security_error`: match the listed codes and the certificate range.
3. `summary`: ExtensionObject header, then the twelve counters as `u32`.
4. `rejected`: increment the right counters by code and service kind.
5. `register`/`live`: push a `Weak` of the session, dropping dead or closed ones; `live` upgrades them.

```rust
pub fn inc(c: &AtomicU32) {
    c.fetch_add(1, Ordering::Relaxed);
}

pub fn dec(c: &AtomicU32) {
    // Never wraps below zero, even if a decrement races ahead.
    // (A plain CAS loop: `fetch_update` is deprecated on recent toolchains and
    // its replacement `try_update` is missing on older ones.)
    let mut v = c.load(Ordering::Relaxed);
    while v > 0 {
        match c.compare_exchange_weak(v, v - 1, Ordering::Relaxed, Ordering::Relaxed) {
            Ok(_) => return,
            Err(now) => v = now,
        }
    }
}

pub fn is_security_error(code: u32) -> bool {
    matches!(
        code & 0xFFFF_0000,
        // BadCertificate* (0x8012..0x801C) and BadSecurityChecksFailed (0x8013)
        0x8012_0000
            ..=0x801C_0000
            | status::BAD_USER_ACCESS_DENIED
            | status::BAD_IDENTITY_TOKEN_INVALID
            | status::BAD_IDENTITY_TOKEN_REJECTED
            | status::BAD_SECURE_CHANNEL_ID_INVALID
            | 0x8024_0000 // BadNonceInvalid
            | 0x8055_0000 // BadSecurityPolicyRejected
            | 0x8057_0000 // BadUserSignatureInvalid
            | 0x8058_0000 // BadApplicationSignatureInvalid
    )
}

pub fn summary(&self) -> Variant {
    let mut body = Vec::with_capacity(48);
    for i in 0..12 {
        body.extend_from_slice(&self.get(i).to_le_bytes());
    }
    Variant::ExtensionObject(Box::new(ExtensionObject {
        type_id: NodeId::ns0(SUMMARY_ENCODING),
        encoding: 1,
        body: body.into(),
    }))
}

pub fn rejected(&self, session_service: bool, code: u32) {
    let security = is_security_error(code);
    if session_service {
        inc(&self.rejected_sessions);
        if security {
            inc(&self.security_rejected_sessions);
        }
    } else {
        inc(&self.rejected_requests);
        if security {
            inc(&self.security_rejected_requests);
        }
    }
}

pub fn register(&self, s: &Arc<crate::server::Session>) {
    let mut v = self.sessions.lock().unwrap_or_else(|e| e.into_inner());
    v.retain(|w| w.upgrade().is_some_and(|s| !s.closed.load(Ordering::Relaxed)));
    v.push(Arc::downgrade(s));
}

fn live(&self) -> Vec<Arc<crate::server::Session>> {
    let v = self.sessions.lock().unwrap_or_else(|e| e.into_inner());
    v.iter().filter_map(Weak::upgrade).filter(|s| !s.closed.load(Ordering::Relaxed)).collect()
}
```

How it works:

- **Relaxed.** Each counter stands alone: no other memory is published through it, and a reader wants a recent value, not one consistent with the other counters. On x86 an atomic add is one locked instruction whatever the ordering; on ARM, relaxed avoids the barriers.
- **`dec` stops at zero.** The comment in `dec` guards against a decrement that races ahead of its increment. A plain `fetch_sub` would then wrap to 4 294 967 295 and report billions of sessions; the CAS loop refuses to go below zero. `summary_layout` decrements a zero counter and checks it stays 0.
- **Security classification** uses ranges and single codes on the code part (`& 0xFFFF_0000`), so the info bits do not matter. Rejections during CreateSession and ActivateSession count as rejected sessions, others as rejected requests, as the summary distinguishes them.
- **Encoded on read.** The summary is the twelve counters as 48 bytes, wrapped in an ExtensionObject with the binary encoding of ServerDiagnosticsSummaryDataType (861). `PublishingIntervalCount` (field 9) is derived: every live subscription has its own interval, so it equals the current subscription count. `server_diagnostics_summary` reads the summary and the single fields, checks a rejected request is counted, and that a session's subscriptions disappear from the count with the session.
- **Weak references.** The arrays need the live sessions, but the diagnostics must not keep a session in memory after it ends. `register` stores `Weak` pointers and prunes the dead and closed ones each time a session is added, so the list stays as long as the number of live sessions; `live` upgrades the remaining ones when a client reads an array.

**Common mistakes:**

- Holding the sessions lock while encoding the arrays: collect the live sessions first.

## Solution 15.5

**A rotating log file** · [`to_file`](../../crates/fastua/src/logging.rs#L25), [`line`](../../crates/fastua/src/logging.rs#L41)

**Approach, step by step:**

1. `to_file`: create the directory, open in append mode, remember the size.
2. `line`: format `[secs.millis] message\n`; if the file is non-empty and the line would pass the limit, rename to `.1` and reopen (keeping the old handle on failure); write; add to the size.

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

How it works:

- **Set once.** The sink is a `OnceLock`: the first `to_file` wins, later calls are ignored, and `line` checks it with a single atomic load. With no file, lines go to stderr without taking any lock.
- **Size tracked, not queried.** The size is read once from the file's metadata at open, then incremented by each line written, so rotation costs no system call per line.
- **Rotation.** When the next line would pass 10 MiB, the current file becomes `<name>.1` (an older `.1` is removed first) and a new file is opened. `s.size > 0` lets a line larger than the limit be written to an empty file instead of rotating forever. Failures (a read-only directory, a file held open by another program on Windows) are ignored and logging continues in the current file: a logger must not take the server down.
- **One `write_all` per line** under the mutex keeps lines from different threads whole.
- `rotates_the_file` writes eleven lines of 1 MiB (plus a timestamp each): the tenth would pass 10 MiB, so the first nine (more than 8 MiB) end up in `.1` and the last two in the current file, below the limit.

**Common mistakes:**

- Forgetting to reset the remembered size after rotation.
