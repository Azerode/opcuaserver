#!/usr/bin/env python3
"""Instruction counts of the hot paths: base build against head build.

    python3 crates/fastua/tools/icount.py BASE_ICOUNT HEAD_ICOUNT [--threshold PCT] [--json FILE]
    python3 crates/fastua/tools/icount.py - HEAD_ICOUNT      # head only (no base build)

BASE_ICOUNT / HEAD_ICOUNT are `icount` example binaries
(`cargo build --release --example icount`). Each measure runs once per
binary under callgrind (valgrind), which counts the instructions of the
measured operations only (see examples/icount.rs). Counts are deterministic:
two runs of one binary give the same numbers, so any change is real.

Prints a Markdown table (instructions per operation, change in percent).
Exit status 1 if a measure of head executes more than its threshold more
instructions than base: THRESHOLD percent (default 0.1) for the in-process
measures, LOOPBACK_THRESHOLD (default 0.5) for the round trips over loopback,
whose counts include memcpy of whole messages and move by up to 0.25 % with
the heap layout (certificate sizes, allocations elsewhere in the binary).
Those round trips are also not fully deterministic: on aarch64 the same
binary gives one of two counts from one run to the next (RSA policies: 9,157
or 9,208 instructions, and up to 3 % apart on Basic256Sha256 Sign). Each
loopback measure therefore runs LOOPBACK_RUNS times per binary, alternately:
the table shows the lowest count of each, and the gate fails only when head's
lowest count is above base's highest one by more than the threshold (the two
sets of runs do not overlap). Where the counts are deterministic (x86_64)
lowest = highest and the gate is as tight as before.
"""

import argparse
import json
import os
import re
import shutil
import subprocess
import sys
import tempfile


def measures(binary, workdir):
    out = subprocess.run([binary, workdir, "list"], check=True, capture_output=True, text=True).stdout
    return [(name, int(n)) for name, n in (line.split() for line in out.splitlines() if line.strip())]


# Address space randomisation off: the same layout in every run.
SETARCH = ["setarch", os.uname().machine, "-R"] if shutil.which("setarch") else []


def count(binary, workdir, measure, n):
    done = subprocess.run(
        SETARCH + ["valgrind", "--tool=callgrind", "--callgrind-out-file=/dev/null", binary, workdir, measure, str(n)],
        capture_output=True,
        text=True,
    )
    m = re.search(r"Collected : (\d+)", done.stderr)
    if done.returncode != 0 or not m:
        sys.stderr.write(done.stderr[-3000:])
        sys.exit(f"{binary} {measure}: valgrind exited with status {done.returncode}")
    return int(m.group(1)) / n


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("base", help="base icount binary, or - for none")
    parser.add_argument("head")
    parser.add_argument("--threshold", type=float, default=0.1, help="percent, in-process measures (default 0.1)")
    parser.add_argument("--loopback-threshold", type=float, default=0.5, help="percent, loopback-* (default 0.5)")
    parser.add_argument("--loopback-runs", type=int, default=3, help="runs per loopback-* measure, lowest kept (default 3)")
    parser.add_argument("--json", help="write the counts to this file")
    args = parser.parse_args()

    with tempfile.TemporaryDirectory(prefix="icount-") as workdir:
        # One namespace and one set of certificates for both binaries: key
        # generation is random, reusing them keeps the runs identical.
        subprocess.run([args.head, workdir, "setup"], check=True, capture_output=True)
        head_list = measures(args.head, workdir)
        base_list = dict(measures(args.base, workdir)) if args.base != "-" else {}
        rows = []
        for name, n in head_list:
            print(f"{name}...", file=sys.stderr)
            runs = args.loopback_runs if name.startswith("loopback-") else 1
            heads, bases = [], []
            for _ in range(runs):
                heads.append(count(args.head, workdir, name, n))
                if name in base_list:
                    bases.append(count(args.base, workdir, name, n))
            rows.append((name, min(bases) if bases else None, min(heads), max(bases) if bases else None))

    print(
        "Instructions per operation, counted by callgrind. Positive change = head executes more. "
        f"Gate: +{args.threshold} % in process, +{args.loopback_threshold} % for loopback round trips (client + server)."
    )
    print()
    print("| Measure | Base | Head | Change |")
    print("|---|---:|---:|---:|")
    worse = []
    for name, base, head, base_max in rows:
        if base is None:
            print(f"| {name} | | {head:,.1f} | new |")
            continue
        change = (head - base) / base * 100 if base else 0.0
        # Against base's highest run: runs that overlap are noise, not a change.
        worst = (head - base_max) / base_max * 100 if base_max else 0.0
        limit = args.loopback_threshold if name.startswith("loopback-") else args.threshold
        flag = ""
        if worst > limit:
            flag = " ❌"
            worse.append(name)
        elif change < -limit:
            flag = " ✅"
        print(f"| {name} | {base:,.1f} | {head:,.1f} | {change:+.2f} %{flag} |")
    print()
    if worse:
        print(f"**{len(worse)} measure(s) above the gate: {', '.join(worse)}.**")
    elif base_list:
        print("No measure above the gate.")
    if args.json:
        with open(args.json, "w") as f:
            json.dump({name: {"base": base, "head": head} for name, base, head, _ in rows}, f, indent=1)
    sys.exit(1 if worse else 0)


if __name__ == "__main__":
    main()
