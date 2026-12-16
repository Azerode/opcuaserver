#!/bin/sh
# Profile-guided optimisation (PGO): writes an LLVM profile of fastua's hot
# paths, for a second build that uses it.
#
#     crates/fastua/tools/pgo.sh WORK_DIR
#     RUSTFLAGS="-Cprofile-use=WORK_DIR/fastua.profdata" cargo build --release ...
#
# 1. Builds the `bench` and `icount` examples instrumented
#    (-Cprofile-generate) in WORK_DIR/target, so the normal target directory
#    is left alone. Same cargo profile (release) as the build that uses the
#    profile: the profile names functions by their mangled names, which
#    change with the profile settings.
# 2. Runs `bench` once as the training load: it drives every hot path through
#    the library (service layer, loopback round trips blocking and busy-poll,
#    the secure channel policies, subscriptions, events, history,
#    aggregates, many clients).
# 3. Runs each in-process measure of `icount` (Read, Write, subscriptions,
#    events, history) ten times its usual count, so these paths weigh as
#    much in the profile as the round trips.
# 4. x86: runs the RSA secure channel round trips of `icount` under valgrind
#    (no instrumentation tool), which hides SHA-NI from the program: the
#    software SHA-256 of the `sha2` crate runs too. CPUs without SHA-NI
#    (Intel before Ice Lake) use it; without this pass the profile marks it
#    cold and the PGO build makes it ~20 % slower. Skipped, with a warning,
#    when valgrind is not installed.
# 5. Merges the raw counts into WORK_DIR/fastua.profdata with the
#    llvm-profdata of the active toolchain (`rustup component add
#    llvm-tools`), the one whose LLVM version matches rustc's.
#
# The profile only reorders and inlines code: the program does the same
# thing. It matches the sources it was made from; make it again after any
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
rm -rf "$work/raw" "$work/icount"
CARGO_TARGET_DIR="$work/target" RUSTFLAGS="${RUSTFLAGS:-} -Cprofile-generate=$work/raw" \
    cargo build --release --locked --example bench --example icount
bin="$work/target/release/examples"
"$bin/bench" >"$work/training.txt" 2>&1
# The in-process hot operations once more, each ten times its `icount` count:
# the bench spends most of its time in round trips, which would leave the
# subscription engine lukewarm in the profile.
"$bin/icount" "$work/icount" setup >/dev/null 2>&1
"$bin/icount" "$work/icount" list | while read -r m n; do
    case $m in loopback-*) continue ;; esac
    "$bin/icount" "$work/icount" "$m" $((n * 10)) >>"$work/training.txt" 2>&1
done
case $host in
x86_64-*)
    if command -v valgrind >/dev/null; then
        for m in loopback-basic256sha256-sign loopback-basic256sha256-encrypt loopback-aes256rsapss-encrypt; do
            valgrind --tool=none -q "$bin/icount" "$work/icount" "$m" 20000 >>"$work/training.txt" 2>&1
        done
    else
        echo "pgo.sh: valgrind not found: the software SHA-256 is not trained" >&2
    fi
    ;;
esac
"$profdata" merge -o "$work/fastua.profdata" "$work/raw"
echo "$work/fastua.profdata"
