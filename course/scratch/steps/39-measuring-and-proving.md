# Step 39 — Measuring and proving

Your server is complete: the same features as fastua, the same binary, the same operations. This last step of part 7 answers two questions an operator, a customer or your future self will ask: **does it really work?** and **is it really fast?** "It passed my tests" and "it felt quick" are not answers. This step gives you the answers fastua gives: its whole test suite, run on your crate; third-party OPC UA clients that talk to your binary; heap allocations counted on the hot paths; benchmarks that compare two builds fairly; load and endurance tests; a CI that runs it all on Linux, macOS and Windows.

| | |
|---|---|
| **Specification** | [Part 7 (Profiles)](https://reference.opcfoundation.org/Core/Part7/v105/docs/): conformance units and profiles, what "compliant" means. The OPC Foundation's Compliance Test Tool is for members only: fastua's conformance is self-assessed against Part 7 ([`docs/conformance.md`](../../../docs/conformance.md)) and proven against independent stacks |
| **You write** | `src/lib.rs` in its final form; a counting allocator test; the `client` module (fastua's, copied: part 8 makes you write it); a CI workflow |
| **Tests** | [`tests/step39.rs`](../tests/step39.rs) · `cargo course scratch check 39`, then **`cargo course scratch final`**: fastua's own test suite on your crate |
| **Benchmark** | [`bench/step39.rs`](../bench/step39.rs) · `cargo course scratch bench 39`: the scoreboard |
| **Solution** | [solutions/39-measuring-and-proving.md](../solutions/39-measuring-and-proving.md) · reference code: fastua's [`lib.rs`](../../../crates/fastua/src/lib.rs), [`tests/no_alloc.rs`](../../../crates/fastua/tests/no_alloc.rs), [`examples/bench.rs`](../../../crates/fastua/examples/bench.rs), [`tools/bench_ab.py`](../../../crates/fastua/tools/bench_ab.py), [`tools/asm_diff.sh`](../../../crates/fastua/tools/asm_diff.sh), [`.github/workflows/rust.yml`](../../../.github/workflows/rust.yml) |
| **Prerequisite** | step 38 |
| **Main course** | [module 15](../../modules/15-performance-and-operations.md) |

## What you build

```sh
cargo course scratch check 39       # the hot paths do not allocate
cargo course scratch final          # fastua's 8 test files, on your crate
cargo course scratch bench 39       # time and allocations, yours against fastua's
python3 crates/fastua/tests/interop/asyncua_interop.py ../miniua/target/release/miniua crates/fastua/tests/interop/config
```

## Learning goals

- **OPC UA:** what conformance means (Part 7 profiles and conformance units, fastua's self-assessment against Standard 2017 UA Server); why interoperability with independent stacks (asyncua in Python, open62541 in C, node-opcua in JavaScript, the OPC Foundation's .NET stack) finds what your own client cannot: both sides of your tests share your reading of the specification.
- **Rust:** a `#[global_allocator]` that counts; `thread_local!` with a `const` initialiser, usable inside an allocator; integration tests (`tests/*.rs`) as separate crates that see only your public API; `lib.rs` as the API (every `pub mod` is a promise); `#[macro_export]` and `$crate`; a CI matrix on three operating systems.
- **Performance:** proving the absence of heap allocations instead of hoping; benchmarking without lying to yourself (warm-up, best of N, `black_box`, interleaved A/B runs on one machine, never comparing numbers from two CI runs); identical machine code as the proof that a refactoring cannot change performance; load (many clients), endurance (hours) and constrained resources (one core, 32 MB) as separate questions.

## Before you start

`cargo course scratch check 38` passes. Skim fastua's [`docs/performance.md`](../../../docs/performance.md) ("How to measure"), [`docs/load-testing.md`](../../../docs/load-testing.md) and [`docs/conformance.md`](../../../docs/conformance.md).

## 1. Proving it works

### 1.1 The public API: `lib.rs`

Integration tests, benchmarks, your binary and anyone using your crate see only what `lib.rs` makes public. fastua's `lib.rs` is a list of `pub mod` lines, one per file of the earlier steps, and the `log!` macro (step 37). `#[macro_export]` puts the macro at the crate root (`miniua::log!`); `$crate` inside it names your crate wherever the macro is used, so `log!` works in your binary as in your library.

### 1.2 The whole suite

fastua has 8 integration test files (`crates/fastua/tests/*.rs`, about 2 800 lines): end-to-end round trips on every security policy, multi-chunk requests, subscriptions, events, alarms, history, HTTPS, and the allocation test of §2.1. They use `fastua::` paths. `cargo course scratch final [DIR]` rewrites them with every `fastua::` path renamed `miniua::` into the course's harness (`target/course-harness/miniua/final/fastua_<name>.rs` in the repository, outside your crate), and runs them against your crate. They also use fastua's test client (`fastua::client`, which became `miniua::client`): copy fastua's `src/client/` directory into your crate's `src/client/` and add `pub mod client;` to `lib.rs` (its code says `crate::`, so it compiles unchanged in your crate). Part 8 replaces that copy with your own client, and you run `final` again.

The CI of the fastua repository runs `cargo course scratch final course/scratch/fast` on every push: the reference crate of the course passes it, so the tool itself is tested.

### 1.3 Other stacks

Your tests and the test client were written by the same person with the same understanding of the specification: a misreading shared by both is invisible. fastua's CI runs four independent client stacks against the real binary ([`tests/interop`](../../../crates/fastua/tests/interop)): asyncua (Python: every policy and mode, the certificate trust flow, user tokens, hot reload), open62541 (C: the ECC policies, the RSA policies and the services), node-opcua (JavaScript) and the OPC Foundation's .NET Standard stack (opc.tcp and HTTPS). Each script takes the server binary as its first argument: give it yours. `serve.sh` starts a server with the interop namespace for the clients that need one.

## 2. Proving it is fast

### 2.1 Zero allocations on the hot path

A heap allocation costs 10 to 50 ns (a `malloc` and a `free`, more under contention between threads), as much as the whole Read service of step 22. It also makes the time of a request depend on the allocator's state. fastua's hot paths allocate nothing once warmed up: the buffers of a connection are reused (step 20), a Read writes its response straight into the send buffer (step 22), a sampling pass and a NotificationMessage reuse the queues and the response buffer (steps 27 and 28).

Proving it takes an allocator that counts. A `#[global_allocator]` is the allocator of the whole test binary; it wraps the system allocator and increments a counter. The tests of a file run in parallel on several threads: a global counter would see the allocations of every test. `tests/step39.rs` counts per thread, in a `thread_local!` declared with `const { Cell::new(0) }`: a `const` initialiser needs no lazy initialisation, which itself could allocate, inside the allocator. The test warms up (the first requests fill caches and grow buffers), then asserts that 1 000 Read requests of 10 values, 1 000 Write requests and 1 000 publish cycles allocate nothing.

### 2.2 Benchmarks that do not lie

The harness of the course (`bench/common/mod.rs`, step 13) and fastua's [`examples/bench.rs`](../../../crates/fastua/examples/bench.rs) follow the same rules:

| Rule | Why |
|---|---|
| Release build, fat LTO, one codegen unit (step 13) | a debug build measures the compiler's checks, not your code |
| Warm-up before timing | caches, branch predictors, lazily grown buffers |
| Best of N rounds | the OS disturbs some rounds; the code does the same work in each |
| `black_box` on inputs and results | otherwise the optimiser can compute the result once, or not at all |
| Interleave A and B on one machine (`bench_ab.py`) | CPU frequency, other tenants and thermal state change over minutes |
| Never compare two CI runs | GitHub runners vary by 2-4x on loopback latency between jobs |

Inlining changes with the size of the binary: a function inlined in a small example may not be in the full server (seen in step 17). A suspicious number is reproduced with the real binary before you believe it.

### 2.3 Identical machine code

For a change that should not change performance (a rename, a moved function, a comment, a split into modules), measuring is not enough: noise of a few percent hides a small regression. [`tools/asm_diff.sh`](../../../crates/fastua/tools/asm_diff.sh) disassembles two builds, drops the addresses, and compares: "identical" is a proof, not a measure. fastua's CI job `bench-ab` runs `asm_diff.sh` and `bench_ab.py` on every pull request, base against head, on x86_64 and aarch64.

### 2.4 Load, endurance, constrained resources

A micro-benchmark answers "how much does one request cost?". Three other questions need other tools ([`docs/load-testing.md`](../../../docs/load-testing.md)):

- **Network:** `netbench` from a second machine against `tests/load/server.sh`: latency and throughput over a real NIC, with and without busy-polling (step 20).
- **Endurance:** `soak run` for hours: readers, a writer, subscribers and clients that connect and drop; memory and handles must stay flat, no notification may be lost.
- **Constrained:** `tests/load/constrained.sh`: one core, a quarter core, 32 MB, a CPU hog next to the server.

All of them talk OPC UA over the network: pass your binary instead of fastua's.

### 2.5 CI on three systems

fastua's [`.github/workflows/rust.yml`](../../../.github/workflows/rust.yml) has a job per target: Linux x86_64 and aarch64, macOS aarch64, Windows x86_64 and ARM64. Each runs clippy and the tests; Linux also runs the interop clients, the benchmarks, the load tests and the comparison with open62541. The numbers go in the job summary, where a reader sees them without downloading logs.

## 3. Performance: what to expect

| Measure (`bench/step39.rs`, in process) | fastua, dev VM |
|---|---|
| Read x10 Values (dispatch) | ~130 ns, 0 allocations |
| Write x1 Double (dispatch) | ~80 ns, 0 allocations |
| publish cycle, 100 items, 50 changed | ~1.4 µs, 0 allocations |
| one allocation and free, 64 bytes | ~10 ns |

An allocation line with fastua at 0 has no ratio: any count above 0 is marked.

## 4. Tasks

### Task 39.1 — The final `lib.rs` ★☆☆

**How to proceed:** one `pub mod` per module of the earlier steps, in alphabetical order, `pub mod client;` with the copied client, the `log!` macro, a crate doc comment.

**Pitfalls:** a module left private that a test reaches (the error is "module is private" in the test crate, not in yours); a `log!` that calls `logging::line` without `$crate::` (fails when the macro is used outside your crate).

### Task 39.2 — No allocations ★★☆

**How to proceed:** run `cargo course scratch check 39`. For a failing count, find where the allocation comes from: run the test binary under `valgrind --tool=dhat` (it lists every allocation site with its call stack and count), or under `rust-gdb` with a breakpoint on the counting allocator's `alloc`, enabled after the warm-up. Typical culprits: `format!` or `to_string` for a NodeId or an error, `to_vec` on a request slice, a `Vec::new()` per request instead of a reused buffer, a `HashMap` rebuilt, a `Box<dyn Fn>`.

**Pitfalls:** counting before the warm-up (the first requests may grow buffers: that is fine once); counting in a global atomic while other tests run (their allocations become yours).

### Task 39.3 — fastua's suite and other stacks ★★☆

**How to proceed:** copy `crates/fastua/src/client/` to your `src/client/`, then `cargo course scratch final`. Then build your binary in release and run the asyncua interop script against it (`pip install asyncua cryptography`); if you have Node.js, .NET or a C compiler, the others too (see the steps of the `build` job of fastua's CI).

**Pitfalls:** a test of `final` that fails on timing only on your machine (read it: fastua's tests allow generous margins; a failure there is usually a real one); the interop scripts expect the command-line options of step 37 unchanged.

### Task 39.4 — A CI for your crate ★☆☆

**How to proceed:** a GitHub Actions workflow with a matrix `ubuntu-24.04`, `macos-15`, `windows-2022`: checkout, `dtolnay/rust-toolchain@stable`, `cargo clippy --all-targets -- -D warnings`, `cargo test`, then on Linux `cargo run --release --example step39`, its output appended to `$GITHUB_STEP_SUMMARY`.

**Pitfalls:** comparing the benchmark of today's run with yesterday's (another runner: compare within one run, or A/B both builds in the same job like `bench-ab`).

### Validate

```sh
cargo course scratch check 39
cargo course scratch final
```

### Measure

`cargo course scratch bench 39`. Then try the A/B tools on two builds of your own crate: copy fastua's [`examples/bench.rs`](../../../crates/fastua/examples/bench.rs) into your `examples/` with `fastua::` renamed `miniua::` (as `final` does), build it at two commits, and compare the binaries with `python3 crates/fastua/tools/bench_ab.py A B` and `crates/fastua/tools/asm_diff.sh A B`.

### When you are done

A colleague refactors `services/attribute.rs`: the Read path is split into three smaller functions, no logic changes. `bench_ab.py` shows Read x1 +3 % on x86_64 and −1 % on aarch64, with a 5 % threshold: no flag. Should the change be merged as is? What would you run, and what result would settle it? (Answer in the solution.)

## 5. Next

Part 8 (optional): the test client. Until now every network test used fastua's client; steps 40 and 41 make you write it, and `cargo course scratch final` runs once more, on a crate that is entirely yours.
