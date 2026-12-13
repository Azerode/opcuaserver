# Solution — Step 39, measuring and proving

[Statement](../steps/39-measuring-and-proving.md) · Reference code: fastua's [`lib.rs`](../../../crates/fastua/src/lib.rs), [`tests/no_alloc.rs`](../../../crates/fastua/tests/no_alloc.rs), [`tools/bench_ab.py`](../../../crates/fastua/tools/bench_ab.py), [`tools/asm_diff.sh`](../../../crates/fastua/tools/asm_diff.sh), [`.github/workflows/rust.yml`](../../../.github/workflows/rust.yml).

## Solution 39.1 — The final `lib.rs`

fastua's [`lib.rs`](../../../crates/fastua/src/lib.rs), with your crate's name in the doc comment:

```rust
//! miniua: an OPC UA server, written step by step.

pub mod address_space;
pub mod aggregates;
pub mod alarms;
pub mod channel;
pub mod client;
pub mod codec;
pub mod config;
pub mod crypto;
pub mod diagnostics;
pub mod ecc;
pub mod events;
pub mod history;
pub mod https;
pub mod json;
pub mod logging;
pub mod net;
pub mod ns0;
pub mod persist;
pub mod pki;
pub mod reload;
pub mod server;
pub mod services;
pub mod subscription;
pub mod types;
pub mod users;
pub mod value;

/// Minimal logger: timestamped line on stderr, or in the log file set with
/// [`logging::to_file`]. Never used on the hot path.
#[macro_export]
macro_rules! log {
    ($($arg:tt)*) => {
        $crate::logging::line(format_args!($($arg)*))
    };
}
```

**How it works:** the binary (`main.rs`, `cli.rs`, `winservice.rs`) is not in the list: it is a separate crate root that uses the library like any other user. Every module is public because the tests, the benchmarks and the binary reach into them; a library meant for other people would make fewer things public, but a server's library has one user, its own binary. `format_args!` builds the arguments without allocating a `String`: `logging::line` formats them once, into the sink.

**Common mistakes:** `#[macro_use] mod logging;` with the macro inside it (the macro is then visible inside your crate only, after the module, and the binary cannot use it); `pub use` of every item at the root (two `Server` types or two `Reader`s collide; fastua keeps the module paths).

## Solution 39.2 — No allocations

There is nothing to add if your hot paths followed the steps that built them; the test is the proof. Its counting allocator:

```rust
struct Counting;

thread_local! {
    static ALLOCS: Cell<usize> = const { Cell::new(0) };
}

fn count() {
    let _ = ALLOCS.try_with(|n| n.set(n.get() + 1));
}

unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, l: Layout) -> *mut u8 {
        count();
        unsafe { System.alloc(l) }
    }
    // alloc_zeroed and realloc count too; dealloc does not.
    ...
}

#[global_allocator]
static A: Counting = Counting;
```

fastua's own test ([`tests/no_alloc.rs`](../../../crates/fastua/tests/no_alloc.rs)) has one test in its file, so it counts in a global `AtomicUsize`: no other thread allocates while it runs. The course's test file has three tests, run in parallel, so it counts per thread.

**How it works:** the allocator is called for every `Box`, `Vec`, `String`, `Arc` and `HashMap` growth of the whole binary. A `thread_local!` with a `const` initialiser is a plain thread-local variable: reading it never allocates (a lazy initialiser could, and would call the allocator from inside the allocator). `try_with` returns an error instead of panicking when a thread is being torn down and its thread-locals are already destroyed. Why each hot path stays at zero: the request is decoded from the receive buffer by borrowing (`Reader` over a slice, step 14); the response is written into a buffer the connection keeps (step 20); a value is copied out of its cell into that buffer under the seqlock (step 15); the subscription keeps its queues and pools once they have grown, encodes the NotificationMessage in place and keeps the sent buffer for Republish (steps 27 and 28); acknowledgements reuse `ack_buffer`. The warm-up is what lets them grow once.

**Common mistakes:** clearing a `Vec` by assigning `Vec::new()` (the capacity is lost and the next push allocates; `clear()` keeps it); `String` keys for a lookup per request (an `&str` lookup on a `HashMap<String, _>` does not allocate, but building the key with `format!` does); returning `Vec<u8>` from an encoder instead of writing into a `&mut Vec<u8>` given by the caller.

## Solution 39.3 — fastua's suite and other stacks

```sh
cp -r ../fastua/crates/fastua/src/client src/client     # then `pub mod client;` in lib.rs
cargo course scratch final
cargo build --release
pip install asyncua cryptography
python3 crates/fastua/tests/interop/asyncua_interop.py ../miniua/target/release/miniua crates/fastua/tests/interop/config
```

**How it works:** `final` reads `crates/fastua/tests/*.rs`, replaces each `fastua::` that starts a path (not `my_fastua::`, not the `urn:fastua:test-client` string or the `fastua.der` file name, which are names the server and the client choose at run time) and writes `final/fastua_<name>.rs` into the harness package, outside your crate. Integration tests are separate crates linked against yours: they compile only if every item they name is public with the same signature, which is why the earlier steps asked you to keep fastua's API. The interop scripts start the binary they are given with step 37's options, in a temporary directory: they test your program, as an operator runs it.

**Common mistakes:** editing the rewritten `fastua_*.rs` files to make them pass (the next `final` writes them again: fix the server); running the interop script with a debug binary (the RSA key generation of the first start takes seconds in debug and a client may time out).

## Solution 39.4 — A CI for your crate

```yaml
name: miniua
on: [push, pull_request]
jobs:
  test:
    strategy:
      fail-fast: false
      matrix:
        os: [ubuntu-24.04, macos-15, windows-2022]
    runs-on: ${{ matrix.os }}
    steps:
      - uses: actions/checkout@v4
      # The course, for its tests and its tool: they stay outside your crate.
      - uses: actions/checkout@v4
        with:
          repository: Azerode/opcuaserver
          path: course-repo
      - uses: dtolnay/rust-toolchain@stable
      - uses: Swatinem/rust-cache@v2
      - run: cargo clippy --all-targets -- -D warnings
      - run: cargo test
      - name: The course's tests, then fastua's suite, on this crate
        shell: bash
        run: |
          cargo run --quiet --manifest-path course-repo/Cargo.toml -p fastua-course -- scratch check 39 "$PWD"
          cargo run --quiet --manifest-path course-repo/Cargo.toml -p fastua-course -- scratch final "$PWD"
      - name: Scoreboard
        if: runner.os == 'Linux'
        shell: bash
        run: |
          cargo run --quiet --manifest-path course-repo/Cargo.toml -p fastua-course -- scratch bench 39 "$PWD" 2>/dev/null | tee bench.txt
          { echo '```text'; cat bench.txt; echo '```'; } >> "$GITHUB_STEP_SUMMARY"
```

(`cargo test` runs the tests you wrote in your crate; the course tool runs the course's, from the second checkout: your crate needs no dependency on fastua.) fastua's [workflow](../../../.github/workflows/rust.yml) has the same shape with more steps: interop clients, open62541 built from a pinned commit, load tests, artifacts, and the `bench-ab` job.

**How it works:** `fail-fast: false` keeps the other systems running when one fails: a Windows-only failure is visible next to green Linux and macOS jobs, instead of cancelling them. `rust-cache` keeps the `target` directory between runs, which turns a 5-minute build into one of a few dozen seconds. The job summary is the place for numbers: it is on the run's page, and the next reader does not need to open logs.

**Common mistakes:** `cargo test --release` only (debug assertions and overflow checks are off: a test that would catch an overflow passes); a benchmark step that fails the build when a number is above a threshold (shared runners are noisy: report, do not gate; fastua's `bench-ab` never fails).

## When you are done — the answer

Not as is. A split of a function on the Read path changes what the compiler inlines; +3 % on one architecture and −1 % on the other, below a 5 % threshold, is either noise or a small real regression, and one run of `bench_ab.py` cannot tell which. Two runs settle it:

1. `asm_diff.sh` on the two release binaries. **Identical**: the change cannot change performance on that architecture; the +3 % was noise, merge. fastua merged its renames, rustdoc and moved modules on that proof.
2. **Different**: rerun `bench_ab.py` with more rounds (and on both architectures). A real regression shows on every run, in the same direction; noise moves around zero.

fastua's own history has both outcomes. Splitting `channel::unprotect` into helpers gave +3.8 to 3.9 % on ARM AES-GCM Sign, on all three curves, run after run: under the 5 % threshold, but consistent, so it was reverted: on hot paths only an identical-code change is accepted. Splitting a history-read helper that took its predicate as `&dyn Fn` gave +16 % on x86 and +94 % on ARM: dynamic dispatch blocked inlining; a generic `impl Fn` and `#[inline(always)]` on the small helpers brought it back. On a hot path, the cleaner code is kept only when the machine code says it costs nothing.

## Going further

- Main course: [module 15](../../modules/15-performance-and-operations.md); fastua's [`docs/performance.md`](../../../docs/performance.md) (rejected experiments: io_uring, kernel bypass) and [`docs/load-testing.md`](../../../docs/load-testing.md).
- Run `soak` against your binary for an hour under `tests/load/constrained.sh`'s `memory` scenario (32 MB) and read its memory curve.
- Read [`docs/conformance.md`](../../../docs/conformance.md): which conformance units of Standard 2017 UA Server are covered by which test, and which are not.
