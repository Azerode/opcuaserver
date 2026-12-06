# Step 36 — Hot reload

Since step 18 your server reads its configuration directory at start-up, and `Store::reload()` rebuilds the address space when something calls it. Part 7 is about running the server for real, and the first thing an operator expects is that editing a machine's JSON file takes effect **without a restart**: no dropped sessions, no lost subscriptions, no lost values. This step adds the missing piece: a thread that watches the directory and reloads it by itself. On Linux it uses the kernel's **inotify**; macOS and Windows get a portable polling watcher. Every reload, and every configuration that is rejected, becomes a server event that clients see (step 30).

| | |
|---|---|
| **Specification** | [Part 5 §6.4](https://reference.opcfoundation.org/Core/Part5/v105/docs/6.4) (the event types of namespace 0: BaseModelChangeEventType, SystemEventType), [Part 3](https://reference.opcfoundation.org/Core/Part3/v105/docs/) (model change events and the NodeVersion property) |
| **You write** | the rest of `src/reload.rs`: `DEBOUNCE`, `Store::watch`, the `Watcher` (inotify on Linux, polling elsewhere) |
| **Tests** | [`tests/step36.rs`](../tests/step36.rs) · `cargo course scratch check 36` |
| **Benchmark** | [`bench/step36.rs`](../bench/step36.rs) · `cargo course scratch bench 36` |
| **Solution** | [solutions/36-hot-reload.md](../solutions/36-hot-reload.md) · reference code: fastua's [`reload.rs`](../../../crates/fastua/src/reload.rs) |
| **Prerequisite** | step 35 |
| **Main course** | [module 4](../../modules/04-values-and-reload.md) |

## What you build

```rust
let store = Store::open(&config_dir, info)?;
store.watch()?; // a thread named "fastua-reload": wait for a change, settle, reload, report
```

The thread blocks until a file of the directory (or of one of its sub-directories) changes, waits until the burst of changes is over, calls `reload()` (step 18), then raises a BaseModelChangeEvent "configuration reloaded (generation N, ... nodes, ... namespaces)" or, when the new configuration does not load, a SystemEvent "configuration rejected, keeping previous one: ..." with severity 700. A directory that disappears is waited for; when it comes back, it is loaded.

## Learning goals

- **OPC UA:** why a server tells its clients that the address space changed (BaseModelChangeEvent: a client that cached the browse tree must refresh it); what must not change across a reload (namespace indexes, NodeIds that still exist, the values and subscriptions of those NodeIds: steps 18, 27, 30); why a rejected configuration must be visible to someone (a SystemEvent of high severity, and the log of step 37).
- **Rust:** calling the C library through `libc` (`inotify_init1`, `inotify_add_watch`, `poll`, `read`, `close`) in small `unsafe` blocks with their invariants stated; `CString` from a path (`OsStrExt::as_bytes`); `Drop` to close a file descriptor; `#[cfg(target_os = "linux")]` modules with the same public API (`imp::Watcher`), re-exported with `pub use`; a named thread with `std::thread::Builder`; `self: &Arc<Self>` methods.
- **Performance:** the reload never blocks requests (built off to the side, swapped with one atomic store: step 18); requests pay one atomic load to check their cached snapshot; the watcher costs nothing while nothing changes on Linux (a blocked `poll`), four directory scans per second elsewhere; the quiet period trades 50 ms of latency for one reload per burst instead of one per write.

## Before you start

`cargo course scratch check 35` passes. Read `man 7 inotify` (the events, and why a watch is per directory, not recursive).

## 1. OPC UA: telling the clients

A client that browsed the address space keeps a copy of the tree. When nodes appear or disappear, the server raises a **BaseModelChangeEvent** (`i=2132`) from the Server object: the client knows it must browse again. fastua raises the base type, without the list of changes (GeneralModelChangeEventType would list each affected node; a configuration reload can touch thousands). A configuration that does not load changes nothing for the clients, but an operator must learn about it: a **SystemEvent** (`i=2130`) with severity 700 and the parse error in its Message, plus a log line.

What clients must **not** see: lost subscriptions or values for the nodes that stayed. That is already done by `build` (step 18: cells taken over from the previous snapshot by NodeId and type), the event bus kept across snapshots (step 30), and the namespace registry that never reuses an index (step 18).

## 2. The Rust you need

### 2.1 inotify

```rust
let fd = unsafe { libc::inotify_init1(libc::IN_CLOEXEC) };            // a file descriptor of events
let c = CString::new(dir.as_os_str().as_bytes())?;                     // a C string for the path
unsafe { libc::inotify_add_watch(fd, c.as_ptr(), MASK) };              // one watch per directory
let mut p = libc::pollfd { fd, events: libc::POLLIN, revents: 0 };
unsafe { libc::poll(&mut p, 1, timeout_ms) };                           // wait for events
unsafe { libc::read(fd, buf.as_mut_ptr().cast(), buf.len()) };         // consume them
```

A watch covers one directory, not its sub-directories: watch each directory you find, and re-arm after every change so that a directory created meanwhile is covered. The events you need: a file closed after writing (`IN_CLOSE_WRITE`), renamed in or out (`IN_MOVED_TO`, `IN_MOVED_FROM`), created, deleted, modified, and the directory itself deleted or moved. Each `unsafe` block has one obligation: a valid pointer for the duration of the call (`CString` lives until the end of the statement; the buffer is a local array).

### 2.2 One API, two implementations

```rust
#[cfg(target_os = "linux")]
mod imp { pub struct Watcher { dir: PathBuf, fd: i32 } impl Watcher { pub fn new(dir: &Path) -> Self; pub fn wait_for_change(&mut self); } }
#[cfg(not(target_os = "linux"))]
mod imp { pub struct Watcher { dir: PathBuf, last: Vec<(PathBuf, u64, Option<SystemTime>)> } /* same methods */ }
pub use imp::Watcher;
```

The rest of the crate sees one `Watcher`. macOS has FSEvents and kqueue, Windows `ReadDirectoryChangesW`; fastua chose a portable fallback instead: every 250 ms, compare the list of files with their sizes and modification times. A configuration changes rarely, and the fallback has no `unsafe` and no OS-specific code to maintain.

## 3. Performance: what to expect

| Measure (`bench/step36.rs`) | fastua, dev VM |
|---|---|
| reload of 10 000 variables (parse, build, swap) | ~20 ms |
| file renamed → new snapshot served | ~70-80 ms on Linux (50 ms of quiet period, then the reload); ~300 ms elsewhere |
| request: is my cached snapshot current? | ~0.4 ns |

The reload runs on the watcher's thread; requests keep their snapshot meanwhile and switch at their next request (step 18's generation check, the third line). The quiet period is the main part of the latency, on purpose: an editor that writes a file in three steps, or `cp` of a large file, would otherwise trigger reloads of half-written files (which fail, and raise "rejected" events for nothing).

## 4. The public items

```rust
// src/reload.rs
pub const DEBOUNCE: Duration = Duration::from_millis(50);
impl Store { pub fn watch(self: &Arc<Self>) -> std::io::Result<std::thread::JoinHandle<()>>; }
pub struct Watcher { /* per OS */ }
impl Watcher { pub fn new(dir: &Path) -> Self; pub fn wait_for_change(&mut self); }
```

## 5. Tasks

### Task 36.1 — The inotify watcher ★★☆

**How to proceed:** `Watcher { dir, fd }`; `arm` (close the previous instance, `inotify_init1`, a watch on the directory and on each sub-directory found by a walk with an explicit stack; no directory watched = `fd = -1`); `poll(timeout)`; `drain`; `wait_for_change`: when `fd < 0`, retry `arm` every 500 ms and return once the directory is back; otherwise `poll` (an hour at a time), drain, then drain again while events keep coming within `DEBOUNCE`, re-arm, return. `Drop` closes the descriptor.

**Pitfalls:** recursion over directories without a bound (an explicit stack, as fastua, cannot overflow the thread's stack); forgetting `IN_CLOEXEC` (a child process would inherit the descriptor); returning before draining (the next `poll` returns at once, and the store reloads twice).

### Task 36.2 — The polling watcher ★☆☆

**How to proceed:** `fingerprint` (every file of `config::list_files`, with its size and modification time), `new` takes a first fingerprint, `wait_for_change` sleeps 250 ms, compares, and on a difference waits `DEBOUNCE` and takes a new fingerprint before returning.

**Pitfalls:** comparing modification times only (some file systems have a one or two second resolution: a file rewritten within the same second keeps its time, but usually not its size); scanning every 10 ms "to be reactive" (a thread that never sleeps for long, on every server, for a file that changes once a week).

### Task 36.3 — The reload thread ★☆☆

**How to proceed:** `Store::watch`: create the watcher **before** spawning (so a change made right after `watch()` returns is not missed), spawn a named thread that loops on `wait_for_change`, `reload`, a log line and a server event (`raise`, step 30): BaseModelChangeEvent with severity 100, or SystemEvent with severity 700.

**Pitfalls:** creating the watcher inside the thread (the test that writes a file right after `watch()` sometimes passes, sometimes not); raising the event on the snapshot of before the reload (it does not matter here, the bus is shared, but a new snapshot is the one the message describes).

### Validate

```sh
cargo course scratch check 36
```

### Measure

`cargo course scratch bench 36`. Then set `DEBOUNCE` to zero and write a file with three `write` calls of a third each, a millisecond apart: count the reloads and the rejected events.

### When you are done

A deployment tool updates the configuration with `rm -rf config && cp -r new-config config`. What do the server and its clients see, step by step, with fastua's watcher on Linux? And with `cp -r new-config config.tmp && mv config config.old && mv config.tmp config`? (Answer in the solution.)

## 6. Next

Step 37: the command line and logging. The `fastua` binary: its options, the password hashing helper, the log file with rotation.
