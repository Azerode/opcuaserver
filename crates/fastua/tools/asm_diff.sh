#!/bin/sh
# Compares the machine code of two builds of the same binary.
#
#     crates/fastua/tools/asm_diff.sh BASE_BINARY HEAD_BINARY
#
# Disassembles both with objdump and drops what moves when code is only
# reorganised: instruction addresses, jump and call targets, and the hex
# constants long enough to be addresses. Prints one Markdown line: either
# "identical" (a purely structural change: renames, moved functions,
# named constants), or the number of instructions that differ.
set -eu
norm() {
    objdump -d --no-show-raw-insn "$1" |
        sed -E '1,3d; s/^ *[0-9a-f]+:[[:space:]]*//; s/[0-9a-f]{5,}/X/g; s/0x[0-9a-f]+/X/g'
}
tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT
norm "$1" >"$tmp/base"
norm "$2" >"$tmp/head"
if cmp -s "$tmp/base" "$tmp/head"; then
    echo "**Machine code: identical** to the base ($(wc -l <"$tmp/head") lines of disassembly, addresses ignored)."
else
    changed=$(diff "$tmp/base" "$tmp/head" | grep -c '^[<>]' || true)
    echo "**Machine code: differs** from the base ($changed lines of disassembly added or removed, addresses ignored)."
fi
