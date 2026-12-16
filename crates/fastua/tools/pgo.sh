#!/bin/sh
# Profile-guided optimisation (PGO): writes an LLVM profile of fastua's hot
# paths, for a second build that uses it.
#
#     crates/fastua/tools/pgo.sh WORK_DIR
#     RUSTFLAGS="-Cprofile-use=WORK_DIR/fastua.profdata" cargo build --release ...
#
# 1. Builds the `bench` example instrumented (-Cprofile-generate) in
#    WORK_DIR/target, so the normal target directory is left alone.
# 2. Runs it once as the training load: it drives every hot path through the
#    library (service layer, loopback round trips blocking and busy-poll, the
#    secure channel policies, subscriptions, events, history, aggregates,
#    many clients).
# 3. Merges the raw counts into WORK_DIR/fastua.profdata with the
#    llvm-profdata of the active toolchain (`rustup component add
#    llvm-tools`), the one whose LLVM version matches rustc's.
#
# The profile only reorders and inlines code: the program does the same
# thing. It matches the sources it was made from; build it again after any
# change to the code.
set -eu
work=${1:?usage: pgo.sh WORK_DIR}
mkdir -p "$work"
work=$(cd "$work" && pwd)
host=$(rustc -vV | sed -n 's/^host: //p')
profdata="$(rustc --print sysroot)/lib/rustlib/$host/bin/llvm-profdata"
if [ ! -x "$profdata" ]; then
    echo "pgo.sh: $profdata not found: rustup component add llvm-tools" >&2
    exit 1
fi
rm -rf "$work/raw"
CARGO_TARGET_DIR="$work/target" RUSTFLAGS="${RUSTFLAGS:-} -Cprofile-generate=$work/raw" \
    cargo build --release --locked --example bench
"$work/target/release/examples/bench" >"$work/training.txt" 2>&1
"$profdata" merge -o "$work/fastua.profdata" "$work/raw"
echo "$work/fastua.profdata"
