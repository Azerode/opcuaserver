# Load testing: network, endurance, constrained resources

The numbers in [Performance](performance.md) come from one machine: client and server talk over loopback on GitHub runners. This page gives the tools to answer three other questions on your own hardware:

| Question | Tool | Where |
|---|---|---|
| What latency and throughput does a client get **over a real network**? | `netbench` | client on one machine, server on another |
| Does the server **hold over hours**: no leak, no drift, no error? | `soak run` | one or two machines |
| How does it behave with **little CPU, little memory, or busy neighbours**? | `tests/load/constrained.sh` / `constrained.ps1` | one machine |

All of it runs on Linux and Windows (x86_64 and ARM64). The CI runs a short version of each on every push ([below](#in-ci)).

## Getting the tools

The tools are two examples of the `fastua` crate, built on its own client library:

```sh
cargo build --release --bin fastua --example netbench --example soak
# target/release/fastua, target/release/examples/netbench, target/release/examples/soak (.exe on Windows)
```

Without a Rust toolchain on the test machines, download the CI artifacts of a run: `fastua-<os>-<arch>` (the server) and `fastua-load-tools-<os>-<arch>` (`netbench` and `soak`). The scripts are in [`crates/fastua/tests/load`](../crates/fastua/tests/load) and use the variables of [`tests/compare/config`](../crates/fastua/tests/compare/config), so copy the `tests/load` and `tests/compare` folders too (or clone the repository).

The test server holds 100 writable `Int32` variables (`ns=2;i=1..100`), offers None, Basic256Sha256 SignAndEncrypt and ECC_nistP256_AesGcm SignAndEncrypt, accepts any client certificate (`--trust-all-clients`) and lets anonymous users write. **It is a test setup: do not expose it on a production network.**

## Network benchmark (two machines)

### 1. Start the server

On the server machine (open TCP port 4840 in its firewall):

```sh
# Linux
crates/fastua/tests/load/server.sh target/release/fastua blocking 4840
crates/fastua/tests/load/server.sh target/release/fastua busy-poll 4840     # --busy-poll 50
```

```powershell
# Windows (allow the port once, elevated:
#   New-NetFirewallRule -DisplayName fastua -Direction Inbound -Protocol TCP -LocalPort 4840 -Action Allow)
.\crates\fastua\tests\load\server.ps1 -Fastua target\release\fastua.exe -Mode blocking -Port 4840
```

`blocking` passes `--busy-poll 0` on both systems (the Windows command otherwise busy-polls 50 µs by default), so the two modes mean the same thing everywhere.

### 2. Run the client

On the client machine:

```sh
target/release/examples/netbench run server-host:4840 --out lan-blocking.tsv
```

Options: `--security none,rsa,ecc` (default all three), `--samples N` timed requests per latency measure (20 000), `--duration S` per throughput measure (5), `--clients 1,4,16,64` concurrent clients, `--ns`, `--endpoint`. The secure modes take the server certificates from GetEndpoints: nothing to copy by hand.

It measures, in this order:

| Measure | What it tells |
|---|---|
| TCP connect p50 / p99 | The bare network round trip (one SYN / SYN-ACK exchange): the floor under every OPC UA round trip. |
| Connect + session, per security mode | Time to open a connection, secure channel and session (dominated by RSA or ECC key operations). |
| Read 1 value, blocking and busy-poll client: p50, p90, p99, p99.9, max | Request latency. Subtract the TCP connect p50 to see what the two stacks and the server add. |
| Read 100 and 1 000 values, Write 1 value | Larger messages (a 1 000-value response is about 17 kB: several TCP segments on a 1 500-byte MTU). |
| 64 pipelined Reads (req/s) | Throughput when the client does not wait: the network round trip is hidden. |
| N clients, Read 1 value: req/s, p50, p99 | Throughput and latency under concurrency. |

### 3. Compare runs

Each `--out` file holds `metric<TAB>value` lines, the format of the [comparison with open62541](performance.md#comparison-with-open62541). Put runs side by side with the `compare` example:

```sh
cargo run --release --example compare -- report lan=lan-blocking.tsv loopback=lo-blocking.tsv
```

Useful pairs: the same server over loopback (`netbench run 127.0.0.1:4840` on the server machine) and over the network; blocking against busy-poll; a Linux server against a Windows server on the same hardware; None against SignAndEncrypt.

### Getting meaningful numbers

- **Run each configuration several times** and keep the median: a single run can mislead by 20 % or more (see the Windows section of [Performance](performance.md#windows)).
- Use a **wired** link; Wi-Fi adds milliseconds of jitter. Note the NIC, switch and cable in the results.
- Expect the network round trip to dominate: on a 1 Gbit/s LAN, 50 to 150 µs per round trip against about 7 µs over loopback. Busy-poll removes the server's wake-up (10 to 25 µs) from each round trip; on Linux, `--busy-poll` also sets `SO_BUSY_POLL`, which polls the NIC queue directly (raise `net.core.busy_read` or run with `CAP_NET_ADMIN` to allow it beyond the system limit).
- Pin the server to dedicated cores for the lowest jitter (`taskset -c 2,3` on Linux, `start /affinity C` on Windows), and see the Windows power tip in [Performance](performance.md#windows-wake-up).

## Endurance test (soak)

`soak run` keeps a sustained, mixed load on the server and samples it at regular intervals:

| Client | What it does | What it checks |
|---|---|---|
| Readers (`--readers 4`) | One session each, Read of 1 value in a loop, `--rate R` requests/s each (0 = as fast as possible) | Read latency per interval (p50, p99, p99.9, max) and throughput |
| Writer | Write of the 100 variables every `--write-ms 10` | Write errors |
| Subscribers (`--subscribers 2`) | A subscription on the 100 variables, sampling and publishing every `--publish-ms 50`, Publish in a loop | Notifications per second; a gap in the sequence numbers counts as a **lost** notification |
| Churn | A short session every `--churn-ms 200`: connect, Read, close; every 10th one drops the TCP connection without closing | Session clean-up: the server must close aborted sessions after their 60 s timeout, not keep them |

The long-lived clients renew their secure channel every 5 minutes (as a real client must) and reconnect after an error; every error is counted. `--security rsa` or `ecc` runs every client over SignAndEncrypt.

Every `--interval` (10 s) it reads the server's `ServerDiagnosticsSummary` over OPC UA (current sessions and subscriptions, session timeouts and aborts, rejected requests) and, with `--server-pid PID` when the server runs on the same machine, its **resident memory, open handles or file descriptors, threads and CPU**. Each sample is a line on screen and a row in the CSV file (`--out soak.csv`), flushed as it is written: a run stopped with Ctrl-C keeps its data.

### One machine

```sh
target/release/fastua --config crates/fastua/tests/compare/config --anonymous write &
target/release/examples/soak run 127.0.0.1:4840 --duration 8h --server-pid $! --rate 2000 --out soak-8h.csv
```

### Two machines

Start the server with a monitor, which samples the server process on its own machine:

```sh
crates/fastua/tests/load/server.sh target/release/fastua blocking 4840 server-8h.csv      # Linux
.\crates\fastua\tests\load\server.ps1 -Fastua target\release\fastua.exe -Monitor server-8h.csv   # Windows
```

then on the client machine:

```sh
target/release/examples/soak run server-host:4840 --duration 8h --rate 2000 --out client-8h.csv
```

`soak monitor <pid> [--interval 10s] [--duration T] [--out FILE]` can also watch any running server (a Windows service, a Docker container's process) and prints the memory and handle trend when it stops.

### Reading the result

At the end the first tenth of the run after warm-up (`--warmup`, default 10 % of the run, at least 60 s) is compared with the last tenth:

```
summary (18 samples, 15 after the 20 s warm-up)
                                      start          end trend per hour
  reads/s                          487339.3     494741.0
  read p50 (us)                         6.8          6.8
  read p99 (us)                        20.0         20.0
  server CPU (%)                      211.0        209.6
  server sessions                      21.0         38.0        +954.0
  server memory (MB)                   12.8         12.8           +1.7
  server handles / fds                 13.0         13.0           +0.0
  server threads                       11.0         11.0           +0.0
  [ok] Read rate end / start = 1.02 (min 0.5)
  [ok] Read p99 end / start = 1.00 (max 4)
  [ok] server memory growth 0.0 MB (max 32)
  [ok] server handle growth 0 (max 64)
result: PASS
```

(A 90 s run on the development VM, `--warmup 20s`: too short for the trends to mean anything. The sessions are still climbing to their plateau, reached once the first aborted sessions time out after 60 s.)

What to look for:

- **Memory and handles** must stay flat after warm-up: a steady trend per hour is a leak, even a small one (1 MB/h is 9 GB a year).
- **Sessions** settle at the long-lived clients plus the aborted churn sessions of the last 60 s (about 38 with the defaults: 8 long-lived sessions, the 4 readers, the writer, the 2 subscribers and the sampler, plus one abort every 2 s kept 60 s); a steady rise means sessions are not cleaned up.
- **Latency and throughput** must not drift: compare start and end, and look at the CSV for periodic spikes (a sweeper, the history flush, the host).
- **Errors and lost notifications** must be 0.

`--check` turns the checks into the exit status (1 on failure): no error, no lost notification, the server still running, memory growth after warm-up within `--max-rss-growth-mb` (32), handle growth within `--max-handle-growth` (64), last p99 within `--max-p99-ratio` (4) times the first, last Read rate at least `--min-throughput-ratio` (0.5) of the first.

The CSV columns: `time_s, reads_per_s, read_p50_us, read_p99_us, read_p999_us, read_max_us, writes_per_s, notifications_per_s, churn_per_s, errors, reconnects, lost_notifications, server_sessions, server_subscriptions, session_timeouts, session_aborts, rejected_requests, rss_mb, handles, threads, cpu_pct`. Any spreadsheet or plotting tool reads it.

Without `--rate`, the readers go as fast as they can: a **stress** test that keeps every core busy. With `--rate`, a **soak** at a realistic load, where latency drift is easier to see. Run both.

## Constrained resources and contention (one machine)

`soak` has two helpers to put the server under pressure:

- `soak limit <pid> [--cpus N] [--memory-mb M]` confines a running process. **Linux**: a cgroup (v2, or v1 `cpu` + `memory`) with a CPU quota of N cores and a memory limit without swap; needs root. **Windows**: a job object with a CPU rate hard cap (N cores' share of the machine) and a limit on the process's committed memory; no elevation needed for your own processes.
- `soak hog <threads> [--duration T]` burns CPU on that many threads: noisy neighbours.

The scripts run a matrix of scenarios, each on a fresh server, with a soak of `DURATION` each, and write `report.md`:

```sh
# Linux: root or password-less sudo for the cgroups
DURATION=10m crates/fastua/tests/load/constrained.sh target/release/fastua target/release/examples/soak load-out
```

```powershell
.\crates\fastua\tests\load\constrained.ps1 -Fastua target\release\fastua.exe -Soak target\release\examples\soak.exe -Out load-out -Duration 10m
```

| Scenario | Server conditions |
|---|---|
| `reference` | No limit |
| `cpu-1` | 1 core of CPU time |
| `cpu-quarter` | 0.25 core |
| `cpu-1-busypoll` | 1 core, `--busy-poll 50`: does spinning waste the quota? |
| `memory` | `MEMORY_MB` (Linux, default 32) / `-MemoryMb` (Windows) of memory |
| `noisy` | As many CPU-burning threads as cores, beside the server |
| `noisy-busypoll` | Same, with `--busy-poll 50` |

Pass scenario names to run only some (`constrained.sh ... load-out memory cpu-quarter`), and extra soak options in `SOAK_ARGS` / `-SoakArgs` (`--readers 2 --rate 5000`). The soak client runs outside the limits, on the same machine: under `cpu-*` it competes with the server only for the cores the server is not allowed to use anyway.

Differences between the systems:

- On Linux the server **starts inside** the cgroup: memory is charged to the group that allocates it, so a limit applied to a running process would not count what it already holds. Over the limit, the kernel reclaims pages, then kills the server: the scenario fails with "the server process exited".
- On Windows the job object limits the **committed** (private) memory, applied after start; over the limit an allocation fails and the server stops. The `rss_mb` column is the working set, which can be lower.
- A CPU quota throttles the whole process for the rest of each 100 ms period once spent: expect max latencies of tens of milliseconds even when p99 stays low.

To find the smallest memory the server needs for a given load, run the `memory` scenario with decreasing `MEMORY_MB`.

### First results

A 25 s run per scenario on the development VM (Linux x86_64, 4 cores, cgroup v1, default soak options: 4 readers at full speed, writer, 2 subscribers, churn):

| Run | Reads/s | p50 µs | p99 µs | max µs | Notif./s | Errors | Lost | Server MB | Server CPU % |
|---|---|---|---|---|---|---|---|---|---|
| reference (no limit) | 475 k | 6.8 | 21 | 26 ms | 4 000 | 0 | 0 | 11.1 | 192 |
| 1 core | 280 k | 7.3 | 24 | 46 ms | 4 000 | 0 | 0 | 11.2 | 100 |
| 0.25 core | 54 k | 7.8 | 44 | 92 ms | 3 357 | 0 | 0 | 11.1 | 25 |
| 1 core, `--busy-poll 50` | 276 k | 7.3 | 27 | 43 ms | 3 990 | 0 | 0 | 11.3 | 100 |
| 32 MB of memory | 491 k | 6.8 | 20 | 10 ms | 4 000 | 0 | 0 | 11.1 | 193 |
| 4 CPU-burning threads | 260 k | 7.0 | 31 | 18 ms | 4 000 | 0 | 0 | 11.3 | 94 |
| 4 CPU-burning threads, `--busy-poll 50` | 266 k | 7.0 | 29 | 14 ms | 3 995 | 0 | 0 | 11.2 | 98 |

- No error and no lost notification in any scenario; memory, fds and threads flat.
- The throughput follows the CPU given; the median latency hardly moves, the tail grows with throttling (a quarter core: p99 44 µs, max 92 ms, and the subscriptions fall a little behind their 50 ms interval).
- Busy-poll under a CPU quota costs nothing measurable here: the adaptive limit stops spinning when the cores are full.
- Memory: the server ran the full load inside an **8 MB** cgroup; at 4 MB it is killed during start-up.

These are single short runs on a shared VM: repeat them on the target hardware, for hours, before drawing conclusions.

## In CI

Every push runs, in the Linux (x86_64, aarch64) and Windows (x86_64, ARM64) jobs:

- `netbench` against a local server (a smoke test of the client: loopback numbers only);
- the seven constrained scenarios with a 30 s soak each, with the error, lost-notification, server-exit, memory and handle checks (the latency ratios are not checked: shared runners are too noisy). The report is in the job summary.

The CI artifacts `fastua-load-tools-<os>-<arch>` carry `netbench` and `soak` for the test machines.
