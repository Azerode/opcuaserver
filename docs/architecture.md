# Architecture

## In short

fastua is a single binary with no async runtime. Each client connection has its own blocking thread, which does everything for it: socket reads, security, service execution, subscription sampling and sending responses. Shared data (address space, values) is laid out so that these threads never block each other on the path of a read.

The project's guiding rule is that **every CPU cycle counts**: each feature is designed to cost nothing to the requests that do not use it.

## Overview

```mermaid
flowchart TB
    subgraph Disk
        CFG[config/*.json]
        PKI[pki/]
        HIST[history-dir/]
    end
    subgraph fastua process
        RL[Reload thread<br/>inotify + 50 ms debounce]
        STORE[(Store<br/>atomic pointer to the snapshot)]
        SW[fastua-sessions thread<br/>every second:<br/>session expiry,<br/>end of timed shelving]
        LD[fastua-load thread<br/>busy-poll permits]
        PS[Persistence thread<br/>history, every second]
        ACC[opc.tcp accept thread]
        C1[Connection thread 1]
        C2[Connection thread N]
        HT[HTTPS threads<br/>one per TLS connection]
        BUS[(EventBus<br/>ring of 4096 events)]
        SESS[(Sessions)]
    end
    CFG --> RL --> STORE
    PKI --> C1
    ACC --> C1 & C2
    C1 & C2 & HT --> STORE
    C1 & C2 & HT --> SESS
    C1 & C2 & HT --> BUS
    STORE --> PS --> HIST
    SW --> SESS
```

| Component | Role | Source |
|---|---|---|
| Accept thread | `accept()` on the opc.tcp port, spawns one thread per connection (`TCP_NODELAY`). | [`server.rs`](../crates/fastua/src/server.rs) |
| Connection thread | UA TCP protocol, SecureChannel, service calls, drives the subscriptions of its sessions. | [`channel.rs`](../crates/fastua/src/channel.rs) |
| Store | Atomic pointer to the current address space snapshot. | [`reload.rs`](../crates/fastua/src/reload.rs) |
| Reload thread | Watches the configuration directory and publishes new snapshots. | [`reload.rs`](../crates/fastua/src/reload.rs) |
| `fastua-sessions` thread | Every second: expires idle sessions, ends timed alarm shelving. | [`server.rs`](../crates/fastua/src/server.rs) |
| `fastua-load` thread | Only with `--busy-poll`: samples the CPU load every 2 ms and hands out busy-poll permits. | [`server.rs`](../crates/fastua/src/server.rs) |
| Persistence thread | Only with `--history-dir`: writes the history to disk every second. | [`persist.rs`](../crates/fastua/src/persist.rs) |
| HTTPS threads | Only with `--https-listen`: one thread per TLS connection. | [`https.rs`](../crates/fastua/src/https.rs) |
| EventBus | Event ring shared by all sessions. | [`events.rs`](../crates/fastua/src/events.rs) |

## Why one thread per connection, without Tokio

An async runtime (Tokio, io_uring) multiplexes many connections over few threads, which pays off with thousands of clients. An industrial OPC UA server typically has a few to a few dozen, and each one waits for the fastest possible answer. One blocking thread per connection:

- avoids going through a task scheduler and cross-thread wake-ups;
- keeps all of a connection's data (buffers, keys, subscriptions) in one core's cache;
- allows *busy polling*: the thread can spin on its socket and answer without waiting for the kernel scheduler.

This choice was measured, not assumed: an io_uring variant (with SQPOLL) was written and compared in CI. It was equal at one client, slower at a few clients, and only gained 10 to 20 % beyond 64 clients on x86. It was not kept. Details in [Performance](performance.md#rejected-experiments).

## Path of a request

A `Read` on a `SignAndEncrypt` channel:

```mermaid
sequenceDiagram
    participant Cl as Client
    participant T as Connection thread
    participant AS as Snapshot (read-only)
    participant V as ValueCell (seqlock)
    Cl->>T: encrypted MSG chunk
    Note over T: one recv() into the receive buffer<br/>(possibly several pipelined requests)
    T->>T: checks token and sequence number,<br/>decrypts and verifies the signature in place
    T->>T: decodes the RequestHeader (fixed-layout fast path)
    T->>AS: NodeId → index (direct table for numeric ids)
    AS->>V: wait-free read (seqlock)
    V-->>T: value, status, timestamps
    T->>T: encodes the response straight into the send buffer,<br/>signs and encrypts in place
    T->>Cl: one write()
```

Key points:

1. **Receive**: the receive buffer is allocated once per connection. One `recv` brings a whole request, and often the next ones when the client sends them in a burst ([`net.rs`](../crates/fastua/src/net.rs)).
2. **Security**: verification and decryption happen in the buffer, without copies. HMAC states are precomputed per channel key ([`crypto.rs`](../crates/fastua/src/crypto.rs), [`ecc.rs`](../crates/fastua/src/ecc.rs)).
3. **Decoding**: strings and ByteStrings are slices borrowed from the buffer (zero copy). Every length is bounded before allocation, so a hostile client cannot make the server allocate more than it sent ([`codec.rs`](../crates/fastua/src/codec.rs)).
4. **Dispatch**: `services::dispatch` reads the request type NodeId and calls its handler ([`services/`](../crates/fastua/src/services/mod.rs), [`history.rs`](../crates/fastua/src/history.rs)).
5. **Encoding**: there is no intermediate response struct; the handler writes the response bytes directly behind a reserved header.
6. **Send**: a single-chunk response (the common case) leaves in one system call. A large response is split into chunks assembled in a reused output buffer, and also sent with one `write`. If it exceeds the limits announced by the client (message size, chunk count), the client gets `BadResponseTooLarge`.

## Value storage

Every configured variable has a **ValueCell** ([`value.rs`](../crates/fastua/src/value.rs)):

- Numeric, Boolean and DateTime scalars live in a **seqlock**: the writer bumps a sequence counter, writes, then bumps it again. The reader reads the counter, the value, reads the counter again and retries if it changed. A read never blocks and **writes nothing to shared memory**: a hundred clients reading the same variable do not bounce its cache line.
- Variable-length values (String, ByteString, Guid) use a short mutex.
- Cells are created in **blocks of 64** sharing a *change stamp*. Every write stores into it a value unique to (cell, write). A sampling pass can therefore skip 64 unchanged variables with one atomic load ([Subscriptions](subscriptions.md#sampling)).
- A **hooks** byte, stored in the padding of the first cache line, says whether a write must also feed the history or evaluate an alarm. A variable with neither pays one bit test.
- History and alarm live in a side structure allocated only for the variables that have one.

## Address space and snapshots

The address space ([`address_space.rs`](../crates/fastua/src/address_space.rs)) is **immutable** once built:

- every reference is resolved to a dense `u32` index at build time: a Browse hashes nothing after its starting node;
- numeric NodeIds of dense namespaces (namespace 0 included) are found through a direct table, others through an FxHash table;
- the complete namespace 0 is compiled into the binary and merged at each build ([Address space](address-space.md)).

### Hot reload

```mermaid
sequenceDiagram
    participant FS as Config directory
    participant RL as Reload thread
    participant ST as Store (ArcSwap)
    participant RQ as Request threads
    FS-->>RL: inotify event
    Note over RL: waits for 50 ms of quiet<br/>(editors write in several steps)
    RL->>RL: re-reads the whole directory,<br/>builds a new snapshot on the side
    alt invalid file
        RL->>RQ: SystemEventType event (severity 700)<br/>the old snapshot stays live
    else valid configuration
        RL->>ST: atomic pointer swap
        RL->>RQ: BaseModelChangeEventType event
    end
    RQ->>ST: each request loads the current snapshot
```

- Request threads keep the snapshot they loaded until the end of the request. They take no lock and never wait for a reload.
- A variable that keeps its NodeId and type **keeps the same ValueCell**: its value, history and alarm state survive the reload, and no in-flight write is lost.
- A namespace's index stays stable for the life of the process, even if its file disappears and comes back.
- Linux uses inotify; other systems (Windows included) poll sizes and modification times every 250 ms.

## Sessions and subscriptions

- Sessions are stored in the server's shared state. A session is **bound to the connection** that activated it: that connection's thread drives its subscriptions, waiting in `ppoll` for the next request or the next sampling or publishing deadline.
- A session's mutex is only contended when another connection transfers a subscription to or from it (TransferSubscriptions).
- Session activity is a plain flag, turned into a timestamp by the `fastua-sessions` thread every second: no precise clock read on the request path. A session therefore expires at most one second late.

## Code layout

The whole server lives in the [`crates/fastua`](../crates/fastua) crate.

| Module | Content | Specification |
|---|---|---|
| [`main.rs`](../crates/fastua/src/main.rs) | Startup | — |
| [`cli.rs`](../crates/fastua/src/cli.rs) | Command line options, their defaults and parsing | — |
| [`server.rs`](../crates/fastua/src/server.rs) | Shared state, endpoints, sessions, limits, service threads | Part 4 §5.7 |
| [`channel.rs`](../crates/fastua/src/channel.rs) | UA TCP (HEL/ACK/ERR), chunks, SecureChannel | Part 6 §6.7, §7.1 |
| [`net.rs`](../crates/fastua/src/net.rs) | Non-blocking receive, `SO_BUSY_POLL` (Winsock version for Windows) | — |
| [`logging.rs`](../crates/fastua/src/logging.rs) | Log sink: stderr or `--log-file`, rotation | — |
| [`winservice.rs`](../crates/fastua/src/winservice.rs) | Windows service (binary only, [Windows](windows-service.md)) | — |
| [`codec.rs`](../crates/fastua/src/codec.rs), [`types.rs`](../crates/fastua/src/types.rs) | UA Binary encoding, built-in types, NodeId | Part 6 §5.2 |
| [`crypto.rs`](../crates/fastua/src/crypto.rs) | RSA policies | Part 6 §6, Part 7 |
| [`ecc.rs`](../crates/fastua/src/ecc.rs) | ECC policies | Part 6 §6.8, Part 7 |
| [`pki.rs`](../crates/fastua/src/pki.rs) | Certificate store and validation | Part 4 §6.1.3, Part 12 Annex F |
| [`users.rs`](../crates/fastua/src/users.rs) | Users, passwords, rights | Part 4 §7.41 |
| [`https.rs`](../crates/fastua/src/https.rs) | HTTPS transport | Part 6 §7.4 |
| [`json.rs`](../crates/fastua/src/json.rs) | UA JSON encoding (transcoding) | Part 6 §5.4 |
| [`config.rs`](../crates/fastua/src/config.rs) | Namespace file parsing | — |
| [`reload.rs`](../crates/fastua/src/reload.rs) | Hot reload | — |
| [`address_space.rs`](../crates/fastua/src/address_space.rs) | Address space snapshot, Server object | Part 3, Part 5 |
| [`ns0.rs`](../crates/fastua/src/ns0.rs), [`ns0_ref_types.rs`](../crates/fastua/src/ns0_ref_types.rs) | Compiled namespace 0 | Part 5 |
| [`value.rs`](../crates/fastua/src/value.rs) | ValueCell, seqlock, hooks | — |
| [`services/mod.rs`](../crates/fastua/src/services/mod.rs) | Request header, dispatch, faults | Part 4 §7.32 |
| [`services/discovery.rs`](../crates/fastua/src/services/discovery.rs), [`session.rs`](../crates/fastua/src/services/session.rs), [`attribute.rs`](../crates/fastua/src/services/attribute.rs), [`view.rs`](../crates/fastua/src/services/view.rs) | Discovery, Session, Attribute, View services | Part 4 §5.4 to §5.10 |
| [`services/subscription.rs`](../crates/fastua/src/services/subscription.rs), [`subscription/`](../crates/fastua/src/subscription/mod.rs) | Subscription services and engine, Call | Part 4 §5.12 to §5.14 |
| [`events.rs`](../crates/fastua/src/events.rs) | Event bus, EventFilter | Part 4 §7.7, §7.22.3 |
| [`history.rs`](../crates/fastua/src/history.rs), [`persist.rs`](../crates/fastua/src/persist.rs) | History and persistence | Part 11 |
| [`aggregates.rs`](../crates/fastua/src/aggregates.rs) | Aggregates | Part 13 |
| [`alarms.rs`](../crates/fastua/src/alarms.rs) | Alarms and conditions | Part 9 |
| [`diagnostics.rs`](../crates/fastua/src/diagnostics.rs) | Diagnostic counters | Part 5 §6.3 |
| [`client/`](../crates/fastua/src/client/mod.rs) | Minimal client for tests and benchmarks (not a general-purpose client): connection, secure channel, session, services | — |

Other directories:

| Path | Content |
|---|---|
| [`crates/fastua/data`](../crates/fastua/data) | `ns0.bin` (compiled namespace 0) and `types.bin` (type definitions for JSON) |
| [`crates/fastua/tools`](../crates/fastua/tools) | `gen_ns0.py` and `gen_types.py`, which generate those files from the official nodesets |
| [`crates/fastua/tests`](../crates/fastua/tests) | End-to-end tests, interoperability suites, comparison with open62541 |
| [`crates/fastua/examples`](../crates/fastua/examples) | `bench.rs` (latency measurements) and `compare.rs` (load client) |
| [`config/machines`](../config/machines) | Example configuration |
