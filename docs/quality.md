# Quality checks

The CI checks more than "it builds and the tests pass". This page lists what else it measures, how to run each check locally and what makes a job fail. None of these checks changes the server binary: they run in separate builds or separate crates.

## Code coverage

The `coverage` job runs the fastua test suite (unit tests and the tests in `crates/fastua/tests`) in a build instrumented by LLVM source-based coverage, through [cargo-llvm-cov](https://github.com/taiki-e/cargo-llvm-cov). It reports, for every source file, the share of lines, functions and regions that the tests execute:

- the summary table is in the job summary;
- the HTML report (`html/index.html`, one page per file, uncovered lines in red) and an `lcov.info` file are in the `fastua-coverage` artifact.

The job fails if line coverage of `crates/fastua` drops under **85 %** (86.9 % in December 2026). `main.rs` and `cli.rs` show 0 %: the tests drive the library, not the command line.

Locally:

```sh
rustup component add llvm-tools-preview
cargo install cargo-llvm-cov --locked --version 0.9.4
cargo llvm-cov -p fastua --html --open      # or --summary-only
```

The tool version is pinned in CI; update it on purpose, in its own commit.
