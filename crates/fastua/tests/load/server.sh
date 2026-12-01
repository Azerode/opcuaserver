#!/usr/bin/env bash
# Starts fastua for the network benchmark and the soak test run from another
# machine (docs/load-testing.md): the 100 Int32 variables of
# tests/compare/config (namespace 2), None + Basic256Sha256 + ECC nistP256
# SignAndEncrypt, any client certificate accepted, anonymous writes allowed.
#
# usage: server.sh <fastua binary> [blocking|busy-poll] [port] [monitor.csv]
#
# With a 4th argument, `soak monitor` (beside the fastua binary, or $SOAK)
# samples the server's memory, fds, threads and CPU into that CSV file.
# Stop with Ctrl-C. Open the port in the firewall of this machine.
set -euo pipefail
fastua=${1:?usage: server.sh <fastua binary> [blocking|busy-poll] [port] [monitor.csv]}
mode=${2:-blocking} port=${3:-4840} monitor=${4:-}
here=$(cd "$(dirname "$0")" && pwd)
work=${WORK:-$(mktemp -d)}
case $mode in
    blocking) extra=(--busy-poll 0) ;;
    busy-poll) extra=(--busy-poll 50) ;;
    *) echo "mode: blocking or busy-poll" >&2; exit 2 ;;
esac
"$fastua" --config "$here/../compare/config" --pki "$work/pki" --listen "0.0.0.0:$port" \
    --endpoint "opc.tcp://$(hostname):$port" --trust-all-clients --anonymous write \
    --endpoints none,basic256sha256-encrypt,ecc-nistp256-aesgcm-encrypt "${extra[@]}" &
pid=$!
pids=("$pid")
trap 'kill "${pids[@]}" 2>/dev/null || true; wait 2>/dev/null || true' EXIT INT TERM
echo "fastua pid $pid, $mode, port $port, work dir $work"
if [ -n "$monitor" ]; then
    soak=${SOAK:-$(dirname "$fastua")/examples/soak}
    [ -x "$soak" ] || soak=$(dirname "$fastua")/soak
    "$soak" monitor "$pid" --interval 10s --out "$monitor" &
    pids+=($!)
fi
wait "$pid"
