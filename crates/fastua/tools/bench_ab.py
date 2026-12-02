#!/usr/bin/env python3
"""Interleaved A/B comparison of two `bench` binaries.

    python3 crates/fastua/tools/bench_ab.py BASE_BENCH HEAD_BENCH [--rounds N]

Runs BASE and HEAD alternately (A B A B ...) on the same machine, keeps the
best value of each measure over the rounds (lowest latency, highest
throughput) and prints a Markdown table with the change from BASE to HEAD.

Measures in ns (service layer, crypto, subscription engine, events, history,
aggregates) are CPU-bound: a change above --threshold percent is flagged.
Network measures (us, req/s) depend on the kernel and the runner: they are
shown for information only, never flagged.

Exit status is 0 unless a binary fails; regressions are reported, not fatal,
because GitHub runners are noisy. Read the flagged lines and rerun if needed.
"""

import argparse
import re
import subprocess
import sys

# A value followed by its unit, with an optional percentile in front.
METRIC = re.compile(
    r"(?:(p50|p99\.9|p99)\s+)?(\d+(?:\.\d+)?)\s*(ns/request|ns/value|ns/item|ns/event|ns/Read|ns|us|req/s)(?=\s|$)"
)
HIGHER_IS_BETTER = {"req/s"}
CPU_UNITS = {"ns", "ns/request", "ns/value", "ns/item", "ns/event", "ns/Read"}


def parse(output):
    """Returns {(label, qualifier): (value, unit)} for one bench run."""
    measures = {}
    for line in output.splitlines():
        if not line.strip() or line.startswith("["):
            continue
        matches = list(METRIC.finditer(line))
        if not matches:
            continue
        label = " ".join(line[: matches[0].start()].split())
        for m in matches:
            percentile, value, unit = m.group(1), float(m.group(2)), m.group(3)
            measures[(label, percentile or unit)] = (value, unit)
    return measures


def run(binary):
    done = subprocess.run([binary], stdout=subprocess.PIPE, stderr=subprocess.DEVNULL, text=True)
    if done.returncode != 0:
        sys.exit(f"{binary} exited with status {done.returncode}")
    return parse(done.stdout)


def best(a, b, unit):
    return max(a, b) if unit in HIGHER_IS_BETTER else min(a, b)


def merge(into, measures):
    for key, (value, unit) in measures.items():
        if key in into:
            value = best(into[key][0], value, unit)
        into[key] = (value, unit)


def change(base, head, unit):
    """Signed change in percent, positive = HEAD is slower."""
    if base == 0:
        return 0.0
    delta = (head - base) / base * 100
    return -delta if unit in HIGHER_IS_BETTER else delta


def table(base, head, threshold):
    """Returns (CPU rows, network rows, flagged keys), Markdown table rows."""
    header = ["| Measure | | Base | Head | Change |", "|---|---|---:|---:|---:|"]
    cpu_rows, net_rows, flagged = list(header), list(header), []
    for key, (b, unit) in base.items():
        if key not in head:
            continue
        h = head[key][0]
        pct = change(b, h, unit)
        label, qualifier = key
        mark = ""
        if unit in CPU_UNITS:
            # A sub-nanosecond measure moves by whole percents on rounding alone.
            if max(b, h) >= 1.0 and pct > threshold:
                mark = " ⚠"
                flagged.append(key)
            elif max(b, h) >= 1.0 and pct < -threshold:
                mark = " ✓"
        row = f"| {label} | {qualifier} | {b:g} {unit} | {h:g} {unit} | {pct:+.1f} %{mark} |"
        (cpu_rows if unit in CPU_UNITS else net_rows).append(row)
    return cpu_rows, net_rows, flagged


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("base")
    parser.add_argument("head")
    parser.add_argument("--rounds", type=int, default=3)
    parser.add_argument("--threshold", type=float, default=5.0, help="percent, CPU measures only")
    args = parser.parse_args()

    base, head = {}, {}
    for i in range(args.rounds):
        print(f"round {i + 1}/{args.rounds}", file=sys.stderr)
        merge(base, run(args.base))
        merge(head, run(args.head))

    cpu_rows, net_rows, flagged = table(base, head, args.threshold)
    print(f"Best of {args.rounds} interleaved rounds. Positive change = head slower.")
    print(f"⚠ = slower by more than {args.threshold:g} %, ✓ = faster by more than {args.threshold:g} %.")
    print()
    if flagged:
        print(f"**{len(flagged)} CPU measure(s) above the threshold:** " + ", ".join(f"{l} ({q})" for l, q in flagged))
    else:
        print("**No CPU measure above the threshold.**")
    print()
    print("\n".join(cpu_rows))
    print()
    print("<details><summary>Network measures (kernel-bound, for information)</summary>")
    print()
    print("\n".join(net_rows))
    print()
    print("</details>")

if __name__ == "__main__":
    main()
