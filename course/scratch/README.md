# Build an OPC UA server from scratch

The [main course](../README.md) works inside the fastua repository: each exercise blanks a function of the real server and you write it again. This course is the other way round. You start from an **empty directory**, run `cargo init`, and build your own server, one feature at a time, in eight parts:

- **Part 1, miniua** (steps 1 to 12): a complete but simple server. After every step you have a server that runs, that a real client can talk to, and that passes the tests of every step so far. Twelve steps later it browses, reads, writes, publishes subscriptions, encrypts with Basic256Sha256 and checks passwords. miniua is small on purpose (about 3 600 lines with comments): one thread per connection, single-chunk messages, one security policy, a fixed demo address space.
- **Parts 2 to 8, up to fastua** (steps 13 to 41; steps 13 to 35 are written, the rest is coming one part at a time): you keep the same project, replace each simple layer of miniua with the design of fastua (zero-copy decoding, lock-free values, one `recv` per request, chunking, PKI, ECC...), then add everything fastua has and miniua has not (events, history, aggregates, alarms, HTTPS and JSON, operations). At the last step your project is fastua, and fastua's whole test suite passes on it.

Each step of part 1 ends with a section **Toward fastua** that shows what the real server does differently and why; [Toward fastua](toward-fastua.md) maps what the next parts cover.

## What you need

- a Rust toolchain (stable) and the build dependencies of the [README](../../README.md): this repository must build, because the tests of every step use the fastua test client to talk to your server;
- to know some Rust. If you do not, read [module R](../modules/R-rust.md) of the main course first; [module 0](../modules/00-foundations.md) gives the basics of bytes, TCP and cryptography that the steps take for granted.

You do not need to know OPC UA: every step explains the part of the specification it implements, with links to the [OPC Foundation reference](https://reference.opcfoundation.org/) (version 1.05).

## How it works

Your crate is a project of its own, anywhere on your disk, with nothing of the course in it: no test file, no dependency you did not add yourself. The tests of every step stay in this repository ([`tests/`](tests/)), and the course tool runs them against your crate **from outside**, the way any other crate would use it: through its public API.

```sh
mkdir miniua && cd miniua && cargo init --lib --edition 2021   # an empty library crate
# read steps/01-binary-encoding.md, write the code in src/
cd ../opcuaserver                   # the repository of the course
cargo course scratch check 1 ../miniua      # runs the tests of step 1 on your crate
# ... step 2, 3 ...
cargo course scratch check 5 ../miniua      # runs the tests of steps 1 to 5
cargo course scratch solution 5             # where the solution of step 5 is
```

To run the tool from your own directory instead, install it once: `cargo install --path course/tool` (from the repository) puts `fastua-course` in your PATH, and it still finds the course's tests in your checkout. Then, in your crate: `fastua-course scratch check 5`.

- **Your crate.** Any library crate works; the tests call it `miniua` whatever its package name. `cargo course scratch new [DIR]` is a shortcut for the `cargo init` line above (default: `miniua` next to this repository). Use edition 2021: from step 13 you copy code from fastua, which is written for it. `git init` your crate if you like: it is yours.
- **`check N [DIR]`** runs the test files of steps 1 to N against the crate in `DIR`: the given directory; else the current directory when the installed tool runs outside the repository; else `miniua` next to the repository. It writes a small harness package in this repository's `target/course-harness/miniua/` (a `Cargo.toml` that depends on your crate by path and on fastua, whose test client the tests use, and lists the test files where they are), then runs `cargo test` on it. The build goes to your crate's `target/`. Nothing is copied into your crate; add your own tests there as you like.
- Every step lists the **public items** the tests use (a few per step: the encoder, `Config`, `Server`). Everything else, the module layout, the private functions and types, is yours to choose. The statements suggest the layout of the reference solution, which follows fastua's.
- The tests of step N also run the tests of the steps before it: a refactoring that breaks an earlier step shows up at once. From step 13, `check` runs the tests of part 2 so far plus the network tests of steps 4 to 12 (part 2 replaces the codec and types those of steps 1 to 3 test); from step 18 only the tests of part 2 on.
- From step 13, `bench N [DIR]` times your code against fastua's on the operations of step N (release build, with the `[profile.release]` of your `Cargo.toml`), and `bench net [ADDR] [DIR]` times your running server through the network, keeping each run in your `target/` so that the next one prints before and after.
- Tests that read files of your crate (the `config/` directory from step 18) find it through the `COURSE_CRATE_DIR` variable the tool sets; tests of your binary (from step 37) run the one the tool builds first, through `COURSE_CRATE_BIN`.

The reference solution of part 1 is the crate [`reference/`](reference/) (package `miniua`, a member of this workspace: `cargo test -p miniua` runs every step against it). From step 13 the reference solution is fastua itself: the package [`fast/`](fast/Cargo.toml) (`miniua-fast`) compiles fastua's sources under your crate's name, so that `cargo test -p miniua-fast` runs the step tests against fastua. Each solution page explains the reference function by function.

## Reading a step

Every step page has the same parts:

1. a header table: the sections of the specification, the files you write, the tests, the prerequisites;
2. **what you build** and **learning goals**;
3. **what the specification says**, in plain words;
4. **the public items** the tests call;
5. **tasks**, in the order to write them. Each task has **Why it matters**, **Before you start**, the work itself, **Pitfalls** and, at the end of the step, **Validate** and **When you are done** (something to try by hand);
6. **toward fastua**: how the real server does the same thing, and what it adds.

From step 13 the pages follow the three goals of the course: after the learning goals, a section on **the OPC UA protocol** the step implements, one on **the Rust you need**, one on **performance** (what costs, with numbers measured on fastua), then the public items and the tasks, and after **Validate** a **Measure** section: the benchmark of the step, and the network benchmark before and after.

Every solution page gives the reference code of the step with links to it, then:

- **Approach, step by step**: how to get from the statement to the code;
- **How it works**: the code explained where it matters;
- **Common mistakes**: what a first attempt often gets wrong.

If you are stuck, read the Approach of the solution first, then try again before reading the code.

## Part 1: miniua

| # | Step | You add | Tests | Statement | Solution |
|---|---|---|---|---|---|
| 1 | UA Binary encoding: the primitive types | `Reader`, `Writer` | 10 | [statement](steps/01-binary-encoding.md) | [solution](solutions/01-binary-encoding.md) |
| 2 | Built-in types | NodeId, Variant, DataValue... and their encoding | 13 | [statement](steps/02-built-in-types.md) | [solution](solutions/02-built-in-types.md) |
| 3 | UA TCP | a listening server, Hello / Acknowledge, Error | 10 | [statement](steps/03-ua-tcp.md) | [solution](solutions/03-ua-tcp.md) |
| 4 | The secure channel | OpenSecureChannel, MSG framing, ServiceFault | 11 | [statement](steps/04-secure-channel.md) | [solution](solutions/04-secure-channel.md) |
| 5 | Discovery | GetEndpoints, FindServers | 3 | [statement](steps/05-discovery.md) | [solution](solutions/05-discovery.md) |
| 6 | Sessions | CreateSession, ActivateSession, CloseSession | 7 | [statement](steps/06-sessions.md) | [solution](solutions/06-sessions.md) |
| 7 | Address space and Browse | nodes, references, Browse, BrowseNext | 8 | [statement](steps/07-address-space-and-browse.md) | [solution](solutions/07-address-space-and-browse.md) |
| 8 | Read | every attribute, timestamps | 7 | [statement](steps/08-read.md) | [solution](solutions/08-read.md) |
| 9 | Write | values, type checks, shared state | 5 | [statement](steps/09-write.md) | [solution](solutions/09-write.md) |
| 10 | Subscriptions | monitored items, Publish, keep-alives | 10 | [statement](steps/10-subscriptions.md) | [solution](solutions/10-subscriptions.md) |
| 11 | Security | Basic256Sha256: certificates, RSA, AES, HMAC | 7 | [statement](steps/11-security.md) | [solution](solutions/11-security.md) |
| 12 | Users | user names and passwords, access rights | 7 | [statement](steps/12-users.md) | [solution](solutions/12-users.md) |
| | [Toward fastua](toward-fastua.md) | what miniua leaves out, and where fastua does it: the map of parts 2 to 8 | | | |

Steps 1 and 2 are a library; from step 3 on, `cargo run` in your crate starts a server. From step 5 a generic client such as UaExpert can connect, from step 7 it can browse, from step 8 read.

## Part 2: the fast core

Before step 13, read its section "Before you start: setting up part 2": commit your part 1 and measure it with `cargo course scratch bench net`, your baseline for the whole part.

| # | Step | You add | Tests | Statement | Solution |
|---|---|---|---|---|---|
| 13 | Compact types, status codes and fast clocks | `types` rewritten: null strings, every built-in type, FxHash, `ids`, `status`, clocks per OS; the release profile | 12 | [statement](steps/13-compact-types.md) | [solution](solutions/13-compact-types.md) |
| 14 | The codec on the hot path | `codec` rewritten: fast paths, bounded lengths, borrowed results, matrices | 16 | [statement](steps/14-hot-path-codec.md) | [solution](solutions/14-hot-path-codec.md) |
| 15 | Values without locks | `value`: seqlock cells that encode themselves | 12 | [statement](steps/15-seqlock-values.md) | [solution](solutions/15-seqlock-values.md) |
| 16 | Namespace 0 from the compiled NodeSet | the node model, `ns0`: 5 477 standard nodes | 8 | [statement](steps/16-namespace-zero.md) | [solution](solutions/16-namespace-zero.md) |
| 17 | The indexed address space | `build`: namespace 0 merged, references by index, dense lookup tables | 10 | [statement](steps/17-indexed-address-space.md) | [solution](solutions/17-indexed-address-space.md) |
| 18 | The configuration directory and the snapshot store | `config`: namespace files, validation, `load_dir`; `reload::Store` with lock-free snapshots; the course's `config/demo.json` replaces the demo nodes | 12 | [statement](steps/18-configuration.md) | [solution](solutions/18-configuration.md) |
| 19 | The server: sessions, users, certificate and diagnostics | `Server::new(store, config, pki, users)`: the session table, limits and timeouts, endpoints encoded once, the users file, the own certificate, the server diagnostics | 11 | [statement](steps/19-server.md) | [solution](solutions/19-server.md) |
| 20 | The receive path | `net`: one `recv` per request, non-blocking reads, precise waits per OS; busy polling with permits and a load sampler | 9 | [statement](steps/20-receive-path.md) | [solution](solutions/20-receive-path.md) |
| 21 | The complete secure channel | `channel`: negotiated limits, multi-chunk messages and abort, sequence numbers, token renewal, responses secured in place | 14 | [statement](steps/21-secure-channel.md) | [solution](solutions/21-secure-channel.md) |
| 22 | The services | `services`: the dispatcher and its fast paths, every attribute, index ranges, continuation points, TranslateBrowsePaths, RegisterNodes, discovery filters, session counters | 13 | [statement](steps/22-services.md) | [solution](solutions/22-services.md) |

## Part 3: complete security

| # | Step | You add | Tests | Statement | Solution |
|---|---|---|---|---|---|
| 23 | Every RSA security policy | `crypto`: Basic256Sha256, Aes128_Sha256_RsaOaep, Aes256_Sha256_RsaPss as one table; HMAC with precomputed states; RSA keys up to 4 096 bits and ExtraPaddingSize | 10 | [statement](steps/23-rsa-policies.md) | [solution](solutions/23-rsa-policies.md) |
| 24 | The PKI: whom the server trusts | `pki`: trusted, issuers and rejected stores, chain building, validity, key usage, revocation lists, the user store | 9 | [statement](steps/24-pki.md) | [solution](solutions/24-pki.md) |
| 25 | The ECC security policies | `ecc`: ECDH and X25519 nonces, HKDF with IKM chaining, AES-GCM and ChaCha20-Poly1305 with a masked IV, the deprecated AES-CBC policies, one certificate per curve | 9 | [statement](steps/25-ecc-policies.md) | [solution](solutions/25-ecc-policies.md) |
| 26 | The session services over every policy | `services/session.rs`: CreateSession and ActivateSession signatures (RSA, channel-bound ECC), user names (clear, RSA-encrypted, EccEncryptedSecret), X.509 users, sessions moving between channels | 6 | [statement](steps/26-session-services.md) | [solution](solutions/26-session-services.md) |

## Part 4: complete subscriptions

| # | Step | You add | Tests | Statement | Solution |
|---|---|---|---|---|---|
| 27 | The subscription engine | `subscription/`: sampling groups and change stamps, inline queues and overflow, triggers and deadbands on raw bits, the publishing timer, NotificationMessages encoded in place, priorities and the retransmission queue, tested with a fake clock | 9 | [statement](steps/27-subscription-engine.md) | [solution](solutions/27-subscription-engine.md) |
| 28 | The subscription services | `services/subscription.rs`: the Subscription and MonitoredItem service sets with filters, index ranges and timestamps from the wire; Publish answered later, by the connection thread; Republish without a copy | 6 | [statement](steps/28-subscription-services.md) | [solution](solutions/28-subscription-services.md) |
| 29 | Subscriptions across sessions and channels | TransferSubscriptions, orphans of closed sessions, subscriptions following their session to a new channel, Cancel, GetMonitoredItems and ResendData, subscription diagnostics | 6 | [statement](steps/29-subscriptions-across-sessions.md) | [solution](solutions/29-subscriptions-across-sessions.md) |

## Part 5: advanced information model

| # | Step | You add | Tests | Statement | Solution |
|---|---|---|---|---|---|
| 30 | Events | `events.rs`: the event bus, event types and their fields, select and where clauses evaluated on the event, event items and their queues, audit events of sessions and writes, server events across reloads | 7 | [statement](steps/30-events.md) | [solution](solutions/30-events.md) |
| 31 | History and persistence | `history.rs`, `persist.rs`: per-variable rings fed by a staging buffer, raw reads, reads at given times, updates and deletes, continuation points, event history, audit events of updates, history files that survive a restart (and a torn record) | 8 | [statement](steps/31-history.md) | [solution](solutions/31-history.md) |
| 32 | Aggregates | `aggregates.rs`: processing intervals, bounds and interpolation, the 37 aggregate functions and their quality rules, ReadProcessedDetails computed in place, aggregate monitored items | 5 | [statement](steps/32-aggregates.md) | [solution](solutions/32-aggregates.md) |
| 33 | Alarms and conditions | `alarms.rs`: limit and off-normal alarms evaluated on every write, acknowledge and confirm, branches, shelving, suppression, service, silence and latch, the condition methods through Call, ConditionRefresh, dialogs | 6 | [statement](steps/33-alarms-and-conditions.md) | [solution](solutions/33-alarms-and-conditions.md) |

## Part 6: other transports

| # | Step | You add | Tests | Statement | Solution |
|---|---|---|---|---|---|
| 34 | The JSON encoding | `json.rs`: the data type table of namespace 0, a transcoder between the JSON compact encoding and UA Binary for every type and service, namespace URIs, nesting limits | 6 | [statement](steps/34-json-encoding.md) | [solution](solutions/34-json-encoding.md) |
| 35 | The HTTPS transport | `https.rs`: TLS with rustls, an HTTP/1.1 loop in front of the same services, binary and JSON bodies, virtual secure channels across connections, Publish held as a long poll, TLS client certificates | 5 | [statement](steps/35-https.md) | [solution](solutions/35-https.md) |

## Part 7: operations and performance

| # | Step | You add | Tests | Statement | Solution |
|---|---|---|---|---|---|
| 36 | Hot reload | `reload.rs`: an inotify watcher on Linux and polling elsewhere, debounce, an atomic swap of the address space that keeps values and subscriptions, reload events | 5 | [statement](steps/36-hot-reload.md) | [solution](solutions/36-hot-reload.md) |
| 37 | The command line and logging | `main.rs`, `cli.rs`, `logging.rs`: the binary, its options, `hash-password`, start-up that fails clearly, a log file with rotation | 5 | [statement](steps/37-command-line-and-logging.md) | [solution](solutions/37-command-line-and-logging.md) |
| 38 | Running as a service | `winservice.rs`, a Dockerfile, a systemd unit: paths, a stable identity and history across restarts, restart policies | 2 (+2 on Windows) | [statement](steps/38-running-as-a-service.md) | [solution](solutions/38-running-as-a-service.md) |
| 39 | Measuring and proving | `lib.rs`; zero heap allocations on the hot paths, fastua's whole test suite on your crate (`cargo course scratch final`), interop with other stacks, A/B benchmarks, identical machine code, load tests, CI on three systems | 3 + fastua's suite | [statement](steps/39-measuring-and-proving.md) | [solution](solutions/39-measuring-and-proving.md) |

## Part 8 (optional): the test client

| # | Step | You add | Tests | Statement | Solution |
|---|---|---|---|---|---|
| 40 | The client: connection, secure channel, session | `client/mod.rs`, `client/secure.rs`, `client/session.rs`: Hello, OpenSecureChannel on every RSA and ECC policy, chunk protection, renewal, pipelining, CreateSession and ActivateSession with user names (EccEncryptedSecret); tested against fastua's server | 5 | [statement](steps/40-client-connection-and-session.md) | [solution](solutions/40-client-connection-and-session.md) |
| 41 | The client: services and HTTPS | `client/services.rs`, `client/https.rs`: Read, Write, Browse, subscriptions, history, HTTPS with a pinned certificate, JSON; then fastua's whole test suite on a crate that is entirely yours | 4 + fastua's suite | [statement](steps/41-client-services-and-https.md) | [solution](solutions/41-client-services-and-https.md) |

## Parts 2 to 8: up to fastua

You keep the same project; each step replaces a simple layer with fastua's design or adds a feature, and ends with a server that runs and passes its tests. At the last step your project *is* fastua: the same modules, the same public API, and the whole fastua test suite passes on it. Every file of `crates/fastua/src` is built by at least one step. The reference solution of these parts is fastua's own code.

Each step of these parts works on the three goals of the course: **the OPC UA protocol** (the part of the specification it implements), **Rust** (the features it needs: lifetimes and borrowed data, justified `unsafe`, atomics and memory ordering, generics and inlining, `cfg` per operating system...) and **network and memory performance**: what costs (copies, allocations, system calls, locks, cache misses), and a measurement **before and after** on your own server with the benchmark harness of step 13, against a target taken from fastua.

| Part | Steps | What you build | fastua code |
|---|---|---|---|
| 2. The fast core | 13-22 | every built-in type, status code and fast clocks; the hot-path codec; seqlock values; namespace 0 from the NodeSet; the indexed address space; the configuration file; one `recv` per request and precise waits; multi-chunk messages and token renewal; server-owned sessions and diagnostics; the complete View, Attribute and Discovery services | `types.rs`, `codec.rs`, `value.rs`, `ns0.rs`, `address_space.rs`, `config.rs`, `net.rs`, `channel.rs`, `server.rs`, `diagnostics.rs`, `users.rs`, `services/` (but `session.rs` and `subscription.rs`) |
| 3. Complete security | 23-26 | every RSA policy; the PKI; the ECC policies; the session services with X.509 and ECC-encrypted user tokens | `crypto.rs`, `pki.rs`, `ecc.rs`, `services/session.rs` |
| 4. Complete subscriptions | 27-29 | sampling intervals, queues, deadband; Republish, Transfer, triggering; Call and Cancel | `subscription/`, `services/subscription.rs` |
| 5. Advanced information model | 30-33 | events; history and persistence; aggregates; alarms and conditions | `events.rs`, `history.rs`, `persist.rs`, `aggregates.rs`, `alarms.rs` |
| 6. Other transports | 34-35 | the JSON encoding; HTTPS | `json.rs`, `https.rs` |
| 7. Operations and performance | 36-39 | hot reload; CLI and logging; Windows service, Docker, systemd; benchmarks, load tests, interop, CI on Linux, macOS and Windows | `reload.rs`, `cli.rs`, `logging.rs`, `main.rs`, `winservice.rs`, `lib.rs` |
| 8. The test client (optional) | 40-41 | the client the tests have used since step 3 | `client/` |

Every step builds and passes its tests on Linux, macOS and Windows; where the operating systems differ (`libc` clocks, `ppoll`, busy polling, inotify), the step explains it.

## With the main course

The 126 exercises of the main course rewrite fastua's functions inside the repository. They go deeper on each function than a step can, so they serve as optional exercises alongside this course:

- **Part by part**, with the main course as extra practice: each step names the modules that cover the same code.
- **Side by side**: after step N of part 1, do the matching module of the main course (step 1-2 with module 1, 3-4 with module 2, 5-6 with module 5, 7-9 with modules 3, 4 and 6, 10 with module 9, 11 with module 7).
- **Only part 1**, if you want to understand OPC UA by building it: the Toward fastua sections are enough to see the rest.

## For maintainers

[`steps.json`](steps.json) lists the steps: number, title, statement, solution, test file, and from step 13 `runs` (the steps whose tests `check` runs) and `bench` (the benchmark). Each test file is also a `[[test]]` of [`reference/Cargo.toml`](reference/Cargo.toml) (steps 1 to 12) or of [`fast/Cargo.toml`](fast/Cargo.toml) (from step 13), and each benchmark an `[[example]]` of `fast/Cargo.toml`, so `cargo test` and `cargo clippy --all-targets` (CI) run every step against its reference solution and compile every benchmark. The benchmarks live in [`bench/`](bench/), with their shared harness in `bench/common/` and the network benchmark `bench/net.rs` (an example of the part 1 reference, so CI builds it). `cargo course verify` checks that the pages, tests and benchmarks exist and are declared. `fast/Cargo.toml` repeats fastua's dependencies: keep them in sync with `crates/fastua/Cargo.toml`. The code links of the solution pages (a link whose text is an item name in backquotes and whose target is a source file with a `#L` line) are kept up to date by `cargo course links`, like those of the main course.

When you change the reference crate, keep the public items each step lists, and run `cargo course links` then `cargo course verify`.
