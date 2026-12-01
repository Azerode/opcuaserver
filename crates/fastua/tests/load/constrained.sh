#!/usr/bin/env bash
# Soak scenarios on one machine, with the server's resources limited or
# contended (docs/load-testing.md). Each scenario starts a fresh fastua, runs
# `soak run` against it for $DURATION and appends a row to <out>/report.md.
#
# usage: constrained.sh <fastua binary> <soak binary> <out dir> [scenario...]
#
# Scenarios (default: all):
#   reference       no limit
#   cpu-1           1 core of CPU time (cgroup cpu quota)
#   cpu-quarter     0.25 core
#   cpu-1-busypoll  1 core, server --busy-poll 50
#   memory          $MEMORY_MB of memory (default 32), no swap
#   noisy           as many CPU-burning threads as cores, beside the server
#   noisy-busypoll  same, server --busy-poll 50
#
# Limits use cgroups (v2, or v1): run as root, or with password-less sudo.
# Environment: DURATION (default 2m), WARMUP (default 20s), MEMORY_MB,
# SOAK_ARGS (extra `soak run` options, e.g. "--readers 2 --rate 5000").
# Exit status 1 if a scenario fails its checks.
set -euo pipefail
fastua=$1 soak=$2 out=$3
shift 3
scenarios=("$@")
[ ${#scenarios[@]} -eq 0 ] && scenarios=(reference cpu-1 cpu-quarter cpu-1-busypoll memory noisy noisy-busypoll)
here=$(cd "$(dirname "$0")" && pwd)
duration=${DURATION:-2m} warmup=${WARMUP:-20s} memory_mb=${MEMORY_MB:-32}
read -r -a soak_args <<<"${SOAK_ARGS:-}"
mkdir -p "$out"
work=$(mktemp -d)
sudo=()
[ "$(id -u)" -ne 0 ] && sudo=(sudo -n)
# Below the ephemeral port ranges (Linux 32768+, Windows 49152+): the soak
# clients' own connections cannot hold the next server's port.
port=24700
cores=$(nproc)
server=0 hog=0
cleanup() {
    [ "$hog" -ne 0 ] && { kill "$hog" 2>/dev/null || true; wait "$hog" 2>/dev/null || true; }
    if [ "$server" -ne 0 ]; then
        kill "$server" 2>/dev/null || true
        wait "$server" 2>/dev/null || true
        for g in /sys/fs/cgroup/fastua-limit-$server /sys/fs/cgroup/{cpu,memory}/fastua-limit-$server; do
            [ -d "$g" ] && { "${sudo[@]}" rmdir "$g" 2>/dev/null || true; }
        done
    fi
    server=0 hog=0
}
trap 'cleanup; rm -rf "$work"' EXIT

wait_port() {
    for _ in $(seq 200); do
        (exec 3<>"/dev/tcp/127.0.0.1/$1") 2>/dev/null && return 0
        sleep 0.05
    done
    echo "server on port $1 did not start" >&2
    return 1
}

failed=0
for s in "${scenarios[@]}"; do
    busy=0 limit=() hogs=0
    case $s in
        reference) label="reference (no limit)" ;;
        cpu-1) label="1 core"; limit=(--cpus 1) ;;
        cpu-quarter) label="0.25 core"; limit=(--cpus 0.25) ;;
        cpu-1-busypoll) label="1 core, --busy-poll 50"; limit=(--cpus 1); busy=50 ;;
        memory) label="$memory_mb MB of memory"; limit=(--memory-mb "$memory_mb") ;;
        noisy) label="$cores CPU-burning threads"; hogs=$cores ;;
        noisy-busypoll) label="$cores CPU-burning threads, --busy-poll 50"; hogs=$cores; busy=50 ;;
        *) echo "unknown scenario $s" >&2; exit 2 ;;
    esac
    port=$((port + 1))
    echo "=== $s: $label"
    # The subshell enters the cgroup, then becomes fastua: memory is charged
    # to the cgroup that allocates it, so the server must start inside.
    (
        if [ ${#limit[@]} -gt 0 ]; then
            "${sudo[@]}" "$soak" limit "$BASHPID" "${limit[@]}" || exit 3
        fi
        exec "$fastua" --config "$here/../compare/config" --pki "$work/pki" --listen "127.0.0.1:$port" \
            --endpoint "opc.tcp://127.0.0.1:$port" --trust-all-clients --anonymous write \
            --endpoints none,basic256sha256-encrypt,ecc-nistp256-aesgcm-encrypt --busy-poll "$busy"
    ) >"$out/$s-server.log" 2>&1 &
    server=$!
    if ! wait_port "$port"; then
        cat "$out/$s-server.log"
        if wait "$server"; [ $? -eq 3 ]; then
            echo "| $label | | | | | | | | | | | skipped: cannot create a cgroup (root needed) |" >>"$out/report.md"
        else
            echo "| $label | | | | | | | | | | | FAIL: the server did not start |" >>"$out/report.md"
            failed=1
        fi
        server=0
        continue
    fi
    if [ "$hogs" -gt 0 ]; then
        "$soak" hog "$hogs" >/dev/null &
        hog=$!
    fi
    "$soak" run "127.0.0.1:$port" --duration "$duration" --warmup "$warmup" --interval 5s \
        --server-pid "$server" --out "$out/$s.csv" --label "$label" --report "$out/report.md" \
        --check "${soak_args[@]}" | tee "$out/$s.txt" || failed=1
    cleanup
done
echo
cat "$out/report.md"
exit $failed
