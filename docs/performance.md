# Performance

## In short

The project's rule is that **every CPU cycle counts**. In practice:

- a one-value Read costs **34 ns** in the service layer (x86_64);
- a full loopback round trip takes **8.5 µs** (p50) with `--busy-poll`, **26 µs** without;
- SignAndEncrypt security adds only a few hundred nanoseconds per request;
- a feature you do not use (history, alarms, events, detailed diagnostics) costs nothing, or one bit test, to the requests that do not use it.

All numbers come from CI (GitHub runners) and can be reproduced with `cargo run --release --example bench`. They are loopback measurements on one machine; [Load testing](load-testing.md) has the tools for two machines over a network, endurance runs and constrained resources.

## Measurements

| Measure | x86_64 | aarch64 |
|---|---|---|
| Read of 1 value, service layer | 34 ns | 54 ns |
| Read of 100 values, per value | 11 ns | 19 ns |
| Loopback round trip p50 / p99, blocking | 26 / 56 µs | 25 / 30 µs |
| Loopback round trip p50 / p99, `--busy-poll` | 8.5 / 12 µs | 8.9 / 12 µs |
| Server crypto per Read, Sign (RSA) | ~290 ns | ~280 ns |
| Server crypto per Read, SignAndEncrypt (RSA) | ~410 ns | ~410 ns |
| Round trip p50, SignAndEncrypt, `--busy-poll` | 8.8 µs | 9.7 µs |
| Server crypto per Read, ECC_nistP256_AesGcm SignAndEncrypt | ~135 ns | ~200 ns |
| Server crypto per Read, ECC_nistP256_ChaChaPoly SignAndEncrypt | ~365 ns | ~540 ns |
| Sampling pass, unchanged value | 0.02 ns/item | 0.02 ns/item |
| Sampling pass, 1 % of values changed | 1.1 ns/item | 2.7 ns/item |
| Changed value (sample + queue + encode) | 22 ns/item | 26 ns/item |
| Write → notification p50 / p99, 1 ms intervals | 0.53 / 1.03 ms | 0.52 / 1.05 ms |
| Write → notification p50 / p99, 0.1 ms, `--busy-poll` | 64 / 114 µs | 64 / 113 µs |
| Server event → EventFieldList (where clause, 6 fields) | ~340 ns | ~490 ns |
| Write, variable without history | 8.1 ns | 12.7 ns |
| Write, historized variable | 17 ns | 18 ns |
| HistoryRead raw, 1 000 values, per value | 9.7 ns | 15.4 ns |
| Processed read, Average, 100 values per interval, per value | 4.8 ns | 3.7 ns |
| Processed read, TimeAverage, 100 values per interval, per value | 8.2 ns | 6.5 ns |
| One-value Read round trip, HTTPS against opc.tcp (dev VM) | 41 µs | — (34 µs over opc.tcp) |

### Windows

Since PR #28 the CI runs the same benchmark on Windows x86_64 (`windows-2022`) and Windows on ARM (`windows-11-arm`), next to the Linux jobs; each job writes its results in the run summary. One run (2026-11-30, PR #30, the four jobs of the same commit, on different runner hardware):

| Measure | Linux x86_64 | Windows x86_64 | Linux aarch64 | Windows aarch64 |
|---|---|---|---|---|
| Read of 1 value, service layer | 35 ns | 36 ns | 61 ns | 52 ns |
| Read of 100 values, per value | 10 ns | 9.9 ns | 16 ns | 17 ns |
| Server crypto per Read, Basic256Sha256 Sign | 287 ns | 280 ns | 282 ns | 264 ns |
| Server crypto per Read, Basic256Sha256 SignAndEncrypt | 417 ns | 427 ns | 428 ns | 403 ns |
| Wall clock read (precise / coarse) | 17 / 4.1 ns | 26 / 4.0 ns | 31 / 8.1 ns | 30 / 1.0 ns |

The loopback round trip varies more from run to run than the gap between the systems, so it is given over five CI runs of the same server code (2026-11-30 and 2026-12-01, the four jobs of each run together), as median (min to max):

| Loopback round trip | Linux x86_64 | Windows x86_64 | Linux aarch64 | Windows aarch64 |
|---|---|---|---|---|
| p50, blocking | 21.6 µs (7.6 to 32) | 26.9 µs (24.5 to 48) | 25.4 µs (23.7 to 26.6) | 59.8 µs (57 to 68) |
| p50, server `--busy-poll` | 14.7 µs (8.7 to 21) | 15.4 µs (12.2 to 26) | 17.3 µs (15.4 to 18.1) | 37.8 µs (37 to 40) |
| p50, both busy-poll | 9.5 µs (7.7 to 12.5) | 8.3 µs (6.6 to 11.3) | 9.1 µs (8.9 to 9.6) | 25.4 µs (24.9 to 26.7) |
| p99, blocking | 41.5 µs | 52.5 µs | 29.8 µs | 83.0 µs |
| p99, server `--busy-poll` | 21.4 µs | 38.7 µs | 20.2 µs | 51.1 µs |
| p99, both busy-poll | 13.3 µs | 27.9 µs | 11.8 µs | 36.5 µs |

The "blocking" rows use the library default (no spin) on both sides; the `fastua` command busy-polls for 50 µs by default on Windows, which gives the "server `--busy-poll`" row to a client that blocks.

- The service layer is the same code: the gaps there come from the runner hardware and the MSVC toolchain, not from Windows.
- The network gap is the wake-up of a thread blocked on a socket, and there is no `SO_BUSY_POLL` ([Windows wake-up](#windows-wake-up) below). Since PR #30 the spin loop checks the socket with `ioctlsocket(FIONREAD)` instead of `WSAPoll`: with busy-polling on both sides, x86_64 is at the Linux level (median p50 8.3 µs against 9.5 µs on Linux; 15 µs in the PR #29 run). The Windows ARM runner stays slower on every loopback measure, spinning or not.
- **Linux x86_64 is not slower than Windows.** In a single run the Windows x86_64 p50 can come out 1 to 4 µs lower, and in another run it is the other way round: the two jobs run on different machines and these gaps are within the run-to-run spread. Two things do not change between runs: Linux has a tail half as long (p99 13 µs against 28 µs with both sides spinning), and with 4 or 16 clients it serves 4 to 6 times as many requests per second ([Adaptive busy polling](#adaptive-busy-polling)). Some Linux x86_64 runners even wake a blocked thread almost at once (7.6 µs blocking, the same as spinning), most likely because of the host hardware.
- Windows busy-polls by default only to make up for its slower wake-up; on Linux the same gain is one option away (`--busy-poll 50`), and spinning costs CPU, so Linux keeps it opt-in.
- Message signing uses the ARMv8 SHA-2 instructions on Windows on ARM too. The `sha2` crate's own aarch64 backend is behind its `asm` feature, whose assembly does not build with MSVC, so fastua has its own intrinsics backend for that target (`crypto.rs`, `sha256_arm`), chosen at run time. Before PR #29 the portable code ran there: 1 120 ns per Read in Sign mode instead of 265 ns.

### Windows wake-up

`examples/win_wakeup.rs` measures the bare socket and scheduler cost on Windows: a 64-byte ping-pong between two threads over loopback, with each way of waiting for data. The CI Windows jobs run it twice, the second time with the processor idle states disabled (`powercfg ... IDLEDISABLE 1`), and write both results in the run summary. One run (2026-11-30, the two jobs of the same commit), p50:

| Variant | Windows x86_64 | Windows aarch64 |
|---|---|---|
| Cost of one check: zero-timeout `WSAPoll` | 1 100 ns | 1 200 ns |
| Cost of one check: `ioctlsocket(FIONREAD)` / non-blocking `recv` | 320 / 340 ns | 400 / 400 ns |
| Blocking `recv` on both sides | 21.6 µs | 47.0 µs |
| Same, `SIO_LOOPBACK_FAST_PATH` / thread priority `HIGHEST` / IOCP / `WSAPoll(-1)` | within 10 % | within 10 % |
| Same, processor idle states disabled | 8.2 µs | 28.8 µs |
| Server spins 50 µs on `WSAPoll`, client blocks | 12.2 µs | 34.7 µs |
| Server spins 50 µs on `FIONREAD`, client blocks | 5.4 µs | 32.2 µs |
| Both spin on `WSAPoll` | 7.5 µs | 23.2 µs |
| Both spin on `FIONREAD` | 4.7 µs | 18.0 µs |

What this means for fastua:

- **The wake-up is the cost.** Loopback TCP itself is cheap: two threads that spin exchange a message in under 5 µs on x86_64. A thread blocked in `recv` is woken 10 to 25 µs after the data arrives, and most of that is the idle processor coming back (disabling the idle states saves 10 to 18 µs per round trip). Thread priority, I/O completion ports and the loopback fast path (deprecated by Microsoft) do not change it.
- **Spin with `FIONREAD`, not `WSAPoll`.** Winsock has no `MSG_DONTWAIT`. Until PR #30 the spin loop asked a zero-timeout `WSAPoll` before each `recv`: 1.1 µs per check, and the spinning side saw the data several microseconds late. `ioctlsocket(FIONREAD)` costs a third and keeps the socket in blocking mode (switching to non-blocking mode for each wait, two `FIONBIO` calls, was slower on x86_64). In the OPC UA benchmark (`examples/bench`), both sides busy-polling went from 15 µs (PR #29) to 6.7 µs on x86_64, the Linux level, and from 29 to 24.5 µs on ARM64 (different runners between the runs; the A/B above is within one run).
- **Busy-poll is on by default on Windows: 50 µs.** A client that sends its next request within 50 µs of a response finds the server spinning, which removes the server's wake-up from its round trip. The cost is at most 50 µs of CPU per wait, for at most cores − 1 connections at once (`--busy-poll-threads`); `--busy-poll 0` restores the plain blocking behaviour. Linux keeps busy-polling opt-in.
- **Deployment tip.** On a dedicated machine, disabling the processor idle states (elevated prompt: `powercfg /setacvalueindex scheme_current sub_processor IDLEDISABLE 1` then `powercfg /setactive scheme_current`) halves the blocking round trip for every client, at the cost of power and heat. It is a machine setting, fastua does not change it.

### Windows on ARM: the TCP/IP stack

The Windows ARM64 runner stays at 18 to 25 µs per loopback round trip even when both sides spin, against 5 to 7 µs on Windows x86_64 and 9 µs on Linux aarch64. `win_wakeup` also runs transport probes (both sides spin on a non-blocking `recv`, so no wake-up is involved, and the `send` call is timed alone). One run (2026-11-30), p50:

| Probe | Windows x86_64 | Windows aarch64 |
|---|---|---|
| Atomic flag bounced between two threads (cache line round trip) | 57 ns | 230 ns |
| TCP 64 B round trip / one `send` call | 5.1 µs / 4.3 µs | 21 µs / 14 µs |
| TCP 1 B, 1 KiB, 8 KiB round trip | 5.3, 5.4, 7.5 µs | 21, 21, 25 µs |
| TCP 64 B with `SO_SNDBUF` 0 / with `SIO_LOOPBACK_FAST_PATH` | 5.9 / 5.2 µs | 22 / 21 µs |
| UDP 64 B round trip / one `send` call | 4.6 µs / 2.6 µs | 18 µs / 9.6 µs |
| AF_UNIX stream 64 B round trip / one `send` call | 2.7 µs / 1.0 µs | 5.2 µs / 1.7 µs |
| TCP 64 B, firewall and Defender real-time protection off | 6.1 µs (no change) | 19 µs (no change) |

- The time goes into **one `send` on a TCP or UDP socket: 13 to 14 µs on ARM64**, three times x86_64. AF_UNIX sockets, which take the same system call and Winsock path but not the IP stack, cost 1.7 µs. The cross-core handoff (230 ns) and the message size do not explain it, and neither do the packet filters: switching off the firewall and Defender changes nothing.
- So the cost is in the Windows IP stack (`tcpip.sys`) on this ARM64 machine. Linux on the same kind of runner does a spinning round trip in 9 µs.
- Nothing in fastua can remove it: the server already sends each response with a single `send`, and OPC UA has no transport over AF_UNIX that clients would use. On Windows ARM64, expect about 20 µs per round trip with busy polling and 35 to 60 µs without. For the lowest latency, use x86_64 Windows or Linux.

## Comparison with open62541

CI runs the same load client ([`examples/compare.rs`](../crates/fastua/examples/compare.rs)) against fastua and against the open62541 server (same machine, same 100 variables, in None, Basic256Sha256 SignAndEncrypt and ECC_nistP256_AesGcm SignAndEncrypt) and publishes the report in the job summary. Method and commands: [`tests/compare/README.md`](../crates/fastua/tests/compare/README.md).

Observed results:

- with `--busy-poll`, Read and Write latency **1.5 to 3 times lower**, 100-value Read **2.4 to 3.6 times** faster, pipelined throughput **1.3 to 1.6 times** higher;
- ECC session setup **4 to 5 times** faster; RSA setup equal (dominated by the RSA operation itself);
- blocking fastua matches open62541 for one-value latency: the kernel wake-up dominates;
- at 16 clients on 4 cores, after adding adaptive busy polling: 1.80 times open62541's throughput on aarch64, 2.57 times on x86_64.

## Techniques

### Threads and I/O

- One blocking thread per connection, no async runtime ([Architecture](architecture.md#why-one-thread-per-connection-without-tokio)).
- `TCP_NODELAY`, buffers allocated once per connection, response built in place and sent with one system call.
- Buffered receive: one `recv` brings a whole request, and the following ones when the client pipelines them.

### Adaptive busy polling

Without busy polling, a thread waiting for a request sleeps in the kernel; when a packet arrives, the scheduler must wake it, which costs about ten microseconds. With `--busy-poll US`, the thread spins on its socket for `US` µs before sleeping, which removes that wake-up (loopback round trip: about 30 µs → 7 µs when the client spins too). The option also sets `SO_BUSY_POLL` for NIC-level polling (above `net.core.busy_read` it needs `CAP_NET_ADMIN`).

The risk: with more active clients than cores, spinning threads take CPU from the threads doing the work. fastua bounds this with **permits**:

- a `fastua-load` thread reads the number of runnable threads (`/proc/loadavg`) every 2 ms and allows as many spinners as there are free cores, within `--busy-poll-threads` (default: cores − 1). Windows has no cheap run-queue length: there the thread reads the idle share of all cores (`GetSystemTimes`) and allows the current spinners plus the idle cores; with less than a quarter of a core idle it sheds one spinner per sample (since PR #31);
- a thread keeps its permit while requests keep arriving (no atomic operation per request) and gives it back when it sleeps or when the CPUs fill up.

Result: 16 clients on 4 cores went from 0.5 to about 0.95 times the blocking throughput, while single-client latency stays at about 7 µs. The benchmark measures it with blocking clients against three servers: blocking, `--busy-poll 50` with the static limit only (`ServerConfig::adaptive_busy_poll = false`), and `--busy-poll 50` adaptive. One CI run (2026-11-30, 4 cores, Read requests per second, all clients together):

| Clients | Server | Linux x86_64 | Windows x86_64 | Linux aarch64 | Windows aarch64 |
|---|---|---|---|---|---|
| 4 | blocking | 448 k | 108 k | 433 k | 72 k |
| 4 | busy-poll, static limit | 341 k | 90 k | 311 k | 64 k |
| 4 | busy-poll, adaptive | 448 k | 108 k | 436 k | 69 k |
| 16 | blocking | 405 k | 128 k | 396 k | 74 k |
| 16 | busy-poll, static limit | 262 k | 78 k | 252 k | 70 k |
| 16 | busy-poll, adaptive | 407 k | 128 k | 396 k | 74 k |

With the sampler, busy polling no longer costs throughput when every core is taken, on either system. This matters most on Windows, where busy polling is on by default. For best results, pin the server to dedicated cores (`taskset`, `isolcpus`).

### Lookups and decoding

- Values in seqlocks: wait-free reads with no shared writes.
- Numeric NodeIds of dense namespaces found through a direct table, others through FxHash; references resolved to dense indexes at build time.
- RequestHeader and ReadValueId decoded through fixed-layout fast paths.
- **One coarse clock read per request**: `CLOCK_REALTIME_COARSE` (1 to 4 ms resolution) for response timestamps; session activity is a flag converted every second. A precise clock cost 24 ns (x86) to 31 ns (arm64), more than the rest of a Read: it was the main lever that took the Read from 255 to 72 ns.

### Security

- HMAC-SHA256 states precomputed per channel key and hardware SHA instructions: 270 → 160 ns per message.
- ECC policies: each chunk sealed and opened in place with one AEAD call, no padding.

### Subscriptions, events, history

- Change stamp per block of 64 cells: a sampling pass skips an unchanged block with one load (1.2 → 0.03 ns per unchanged item).
- NotificationMessage encoded in place and buffer kept for Republish without a copy.
- No allocation in steady state (checked by [`tests/no_alloc.rs`](../crates/fastua/tests/no_alloc.rs)).
- Events pulled from a shared ring only when the subscription is serviced; raising one without subscribers costs one atomic load.
- History: lock-free staging buffer, mutex once every 32 writes (historized write 36 → 18 ns); aggregates computed in place without copying the window (Average 16.9 → 4.5 ns per value).

### Build

Release profile with full LTO (`lto = "fat"`), one codegen unit, `panic = "abort"`, stripped symbols ([`Cargo.toml`](../Cargo.toml)). `RUSTFLAGS="-C target-cpu=native"` tunes for the target CPU.

**Profile-guided optimisation (PGO).** The Linux binaries of the CI (artifacts `fastua-linux-*`) and the Docker image are built twice: [`tools/pgo.sh`](../crates/fastua/tools/pgo.sh) runs an instrumented build of the benchmark, then the release build uses that profile to lay out and inline the hot paths. The profile covers the round trips (bench), the in-process hot operations (`icount` measures, ten times their usual count, so subscriptions weigh as much as the round trips) and, on x86, the software SHA-256 that CPUs without SHA-NI use (run under valgrind, which hides SHA-NI). Without that last pass the PGO build made the RSA policies ~20 % slower on those CPUs. The CI job `pgo-*` compares the plain and the PGO build on each pull request (bench A/B and instruction counts).

Instruction counts, plain → PGO, x86_64 (dev VM): Read x1 644 → 538 (−16 %), Write −8 %, subscription changed −8 %, historized write −22 %, loopback None round trip −23 %, ECC round trips −8 to −13 %, RSA round trips −2 to −3 %.

## Rejected experiments

Attempts that did not improve the measurements are not kept, but their result is recorded here so they are not redone.

| Attempt | Result | Decision |
|---|---|---|
| io_uring with SQPOLL (shared submission thread) | p50 aarch64 9.8 µs against 8.7 µs with plain busy polling; x86_64 9.4 against 7.6 µs; slower without busy polling too | Not kept. With the kernel TCP stack, plain sockets + `--busy-poll` is the portable optimum. Only retry with a new angle (many connections per thread). |
| io_uring against blocking, without SQPOLL | Equal at 1 client, blocking better at a few clients, io_uring +10 to 20 % only at 64+ clients on x86 | Blocking kept. |
| Async runtime (Tokio) | Latency cost of a task scheduler | Ruled out at design time. |
| `-C target-cpu=x86-64-v3` (AVX2) for the release build | AES-CBC encryption −9 %, but Read x1 +5 % and ECC Sign +6 % (bench A/B, dev VM, 2026-12-16) | Not kept as a default; `TARGET_CPU` stays an opt-in. |
| PGO trained on the bench only | Read −13 to −18 %, but on x86 RSA Sign +10 %, events +7 %, subscription changed +1.5 % (software SHA-256 never trained, `build_message` inlined into `write_next`, subscriptions lukewarm in the profile) | Training completed (see Build) and `build_message` kept out of line. |
| Restructured read loop (fewer instructions) | +10 ns per value despite fewer instructions measured by callgrind | Not kept: measure wall time, interleaved A/B, not instructions. |
| Kernel bypass (AF_XDP, DPDK + user-space TCP) | Estimated at 2 to 4 µs round trip on a real NIC, but a large effort | Not done. |

## How to measure

- `cargo run --release --example bench` prints the cost of a Read in the service layer, the loopback round-trip latency, the secure channel costs, the subscription engine cost per item and the write → notification latency. Each measure is the best of 7 runs.
- GitHub runners vary a lot from one job to another (x86 loopback round trip from 7.7 to 30 µs, service from 36 to 54 ns): only compare numbers from **one run**.
- Before keeping an optimisation, both binaries are compared in an interleaved A/B on the same machine. `python3 crates/fastua/tools/bench_ab.py BASE_BENCH HEAD_BENCH` runs two `bench` binaries alternately, keeps the best of each measure and flags CPU measures that moved by more than 5 %. `crates/fastua/tools/asm_diff.sh BASE HEAD` says whether two builds have the same machine code, addresses ignored: a purely structural change (renames, moved functions, named constants) gives identical code. The CI job `bench-ab` runs both on every pull request (base branch against the PR, x86_64 and aarch64) and puts the results in the job summary. Its timings move by several percent on shared runners, so the blocking check is the `icount` job: instruction counts of the hot paths under callgrind, deterministic, failing above +0.1 % (see [Quality checks](quality.md#performance-regressions)).
- `cargo test --release --test https latency -- --ignored --nocapture` measures the HTTPS round trip.
- Every number above is loopback on one machine. For a real network (client and server on two machines), for hours of sustained load, or with limited CPU and memory, see [Load testing](load-testing.md).
