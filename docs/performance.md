# Performance

## In short

The project's rule is that **every CPU cycle counts**. In practice:

- a one-value Read costs **34 ns** in the service layer (x86_64);
- a full loopback round trip takes **8.5 µs** (p50) with `--busy-poll`, **26 µs** without;
- SignAndEncrypt security adds only a few hundred nanoseconds per request;
- a feature you do not use (history, alarms, events, detailed diagnostics) costs nothing, or one bit test, to the requests that do not use it.

All numbers come from CI (GitHub runners) and can be reproduced with `cargo run --release --example bench`.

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

Since PR #28 the CI runs the same benchmark on Windows x86_64 (`windows-2022`) and Windows on ARM (`windows-11-arm`), next to the Linux jobs; each job writes its results in the run summary. One run (2026-11-30, PR #29, the four jobs of the same commit, on different runner hardware):

| Measure | Linux x86_64 | Windows x86_64 | Linux aarch64 | Windows aarch64 |
|---|---|---|---|---|
| Read of 1 value, service layer | 39 ns | 52 ns | 60 ns | 52 ns |
| Read of 100 values, per value | 11 ns | 18 ns | 16 ns | 16 ns |
| Loopback round trip p50 / p99, blocking | 10 / 43 µs | 47 / 70 µs | 26 / 31 µs | 60 / 71 µs |
| Loopback round trip p50 / p99, server `--busy-poll` | 8.7 / 15 µs | 29 / 47 µs | 18 / 22 µs | 41 / 54 µs |
| Loopback round trip p50 / p99, both busy-poll | 7.4 / 10 µs | 15 / 19 µs | 9.0 / 11 µs | 29 / 42 µs |
| Server crypto per Read, Basic256Sha256 Sign | 309 ns | 396 ns | 282 ns | 265 ns |
| Server crypto per Read, Basic256Sha256 SignAndEncrypt | 445 ns | 581 ns | 423 ns | 401 ns |
| Wall clock read (precise / coarse) | 23 / 3.8 ns | 30 / 6.7 ns | 32 / 8.1 ns | 30 / 1.2 ns |

- The service layer is the same code: the gaps there come from the runner hardware and the MSVC toolchain, not from Windows.
- The network gap is Windows' loopback and wake-up path: a blocking round trip is 47 to 60 µs, and there is no `SO_BUSY_POLL`. With `--busy-poll` on both sides, x86_64 gets to 15 µs (Linux 7.4 µs).
- Message signing uses the ARMv8 SHA-2 instructions on Windows on ARM too. The `sha2` crate's own aarch64 backend is behind its `asm` feature, whose assembly does not build with MSVC, so fastua has its own intrinsics backend for that target (`crypto.rs`, `sha256_arm`), chosen at run time. Before PR #29 the portable code ran there: 1 120 ns per Read in Sign mode instead of 265 ns.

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

- a `fastua-load` thread reads the number of runnable threads (`/proc/loadavg`) every 2 ms and allows as many spinners as there are free cores, within `--busy-poll-threads` (default: cores − 1);
- a thread keeps its permit while requests keep arriving (no atomic operation per request) and gives it back when it sleeps or when the CPUs fill up.

Result: 16 clients on 4 cores went from 0.5 to about 0.95 times the blocking throughput, while single-client latency stays at about 7 µs. For best results, pin the server to dedicated cores (`taskset`, `isolcpus`).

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

## Rejected experiments

Attempts that did not improve the measurements are not kept, but their result is recorded here so they are not redone.

| Attempt | Result | Decision |
|---|---|---|
| io_uring with SQPOLL (shared submission thread) | p50 aarch64 9.8 µs against 8.7 µs with plain busy polling; x86_64 9.4 against 7.6 µs; slower without busy polling too | Not kept. With the kernel TCP stack, plain sockets + `--busy-poll` is the portable optimum. Only retry with a new angle (many connections per thread). |
| io_uring against blocking, without SQPOLL | Equal at 1 client, blocking better at a few clients, io_uring +10 to 20 % only at 64+ clients on x86 | Blocking kept. |
| Async runtime (Tokio) | Latency cost of a task scheduler | Ruled out at design time. |
| Restructured read loop (fewer instructions) | +10 ns per value despite fewer instructions measured by callgrind | Not kept: measure wall time, interleaved A/B, not instructions. |
| Kernel bypass (AF_XDP, DPDK + user-space TCP) | Estimated at 2 to 4 µs round trip on a real NIC, but a large effort | Not done. |

## How to measure

- `cargo run --release --example bench` prints the cost of a Read in the service layer, the loopback round-trip latency, the secure channel costs, the subscription engine cost per item and the write → notification latency. Each measure is the best of 7 runs.
- GitHub runners vary a lot from one job to another (x86 loopback round trip from 7.7 to 30 µs, service from 36 to 54 ns): only compare numbers from **one run**.
- Before keeping an optimisation, both binaries are compared in an interleaved A/B on the same machine.
- `cargo test --release --test https latency -- --ignored --nocapture` measures the HTTPS round trip.
