#!/usr/bin/env python3
"""Course exercise runner for fastua.

Every exercise of the course is a set of functions of the repository. Starting
an exercise replaces the bodies of those functions with `todo!()`: you write
them again, and the repository's own tests tell you when you are done. The
reference solution is the code you removed, which is also the code of the
repository.

    python3 course/tools/exercise.py list [MODULE]   exercises (all, or of one module)
    python3 course/tools/exercise.py start ID        blank the functions of exercise ID
    python3 course/tools/exercise.py check ID        run the tests of exercise ID
    python3 course/tools/exercise.py solution ID     print the reference code of exercise ID
    python3 course/tools/exercise.py reset [ID]      put back the code as it was before `start`
                                                     (of ID, or all)
    python3 course/tools/exercise.py links [--check] update (or check) the line numbers
                                                     of the code links of the course
    python3 course/tools/exercise.py verify          check the manifest and links (used by CI)

Run it from anywhere inside the repository. It only touches the files named
by the exercise: `start` keeps a copy of each file in target/course-backup and
`reset` puts that copy back (or the HEAD version when there is none). Resetting
one exercise restores whole files, so it also undoes other exercises started
in the same files.

A target is written `path::fn` or `path::Qualifier::fn`, where the qualifiers
are the type of the enclosing `impl` block or the name of the enclosing `mod`
(for example `crates/fastua/src/codec.rs::Reader::u8`). An unqualified name
that also exists as a method means the free function. Functions inside
`#[cfg(test)]` modules are never targets.
"""

import json
import os
import re
import subprocess
import sys

ROOT = os.path.abspath(os.path.join(os.path.dirname(__file__), "..", ".."))
# Original copies of the files an exercise blanked (restored by `reset`).
BACKUP = os.path.join(ROOT, "target", "course-backup")
MANIFEST = os.path.join(ROOT, "course", "exercises.json")
MARK = "course exercise"


# --------------------------------------------------------------------------
# A small Rust lexer: blanks comments, strings and char literals (same
# length) so that braces and keywords can be found with plain regexes.

def mask(src):
    out = list(src)
    i, n = 0, len(src)

    def blank(a, b):
        for k in range(a, b):
            if out[k] != "\n":
                out[k] = " "

    while i < n:
        c = src[i]
        if src.startswith("//", i):
            j = src.find("\n", i)
            j = n if j < 0 else j
            blank(i, j)
            i = j
        elif src.startswith("/*", i):
            depth, j = 1, i + 2
            while j < n and depth:
                if src.startswith("/*", j):
                    depth, j = depth + 1, j + 2
                elif src.startswith("*/", j):
                    depth, j = depth - 1, j + 2
                else:
                    j += 1
            blank(i, j)
            i = j
        elif (c == "r" or src.startswith("br", i)) and re.match(r'b?r#*"', src[i:i + 40]) \
                and (i == 0 or not (src[i - 1].isalnum() or src[i - 1] == "_")):
            m = re.match(r'b?r(#*)"', src[i:])
            end = '"' + m.group(1)
            j = src.find(end, i + m.end())
            j = n if j < 0 else j + len(end)
            blank(i, j)
            i = j
        elif c == '"':
            j = i + 1
            while j < n and src[j] != '"':
                j += 2 if src[j] == "\\" else 1
            blank(i, j + 1)
            i = j + 1
        elif c == "'":
            # char literal ('a', '\n', '\u{1F600}') or lifetime ('a)
            if i + 1 < n and src[i + 1] == "\\":
                j = src.find("'", i + 2)
                blank(i, j + 1)
                i = j + 1
            elif i + 2 < n and src[i + 2] == "'":
                blank(i, i + 3)
                i += 3
            else:
                i += 1
        else:
            i += 1
    return "".join(out)


def match_brace(m, open_at):
    depth = 0
    for k in range(open_at, len(m)):
        if m[k] == "{":
            depth += 1
        elif m[k] == "}":
            depth -= 1
            if depth == 0:
                return k
    raise ValueError("unbalanced braces")


def scopes(m):
    """(start, end, kind, name, is_test) for every impl and mod block."""
    out = []
    for x in re.finditer(r"(?m)^[ \t]*(?:pub(?:\([^)]*\))?\s+)?(?:unsafe\s+)?impl\b([^{;]*)\{", m):
        header = x.group(1)
        # `impl<T> Trait for Type<T>` -> Type ; `impl<'a> Reader<'a>` -> Reader
        if " for " in header:
            header = header.split(" for ", 1)[1]
        header = re.sub(r"^\s*<[^>]*>", "", header)
        names = re.findall(r"[A-Za-z_][A-Za-z0-9_]*", header)
        name = names[0] if names else ""
        start = x.end() - 1
        out.append((start, match_brace(m, start), "impl", name, False))
    for x in re.finditer(r"(?m)^[ \t]*(?:pub(?:\([^)]*\))?\s+)?mod\s+([A-Za-z_][A-Za-z0-9_]*)\s*\{", m):
        start = x.end() - 1
        before = m[max(0, x.start() - 200):x.start()]
        is_test = bool(re.search(r"#\[cfg\(test\)\]\s*(#\[[^\]]*\]\s*)*$", before))
        out.append((start, match_brace(m, start), "mod", x.group(1), is_test))
    return out


def find_fn(src, qual, name):
    """Return (body_open, body_close) of the function, or raise."""
    m = mask(src)
    sc = scopes(m)
    found = []
    for x in re.finditer(r"\bfn\s+" + re.escape(name) + r"\b", m):
        pos = x.start()
        enclosing = sorted([s for s in sc if s[0] < pos < s[1]], key=lambda s: s[0])
        if any(s[4] for s in enclosing):
            continue
        path = [s[3] for s in enclosing]
        if qual and path[-len(qual):] != qual:
            continue
        # end of the signature: first `{` or `;` outside parentheses
        depth, k = 0, x.end()
        while k < len(m):
            ch = m[k]
            if ch in "([":
                depth += 1
            elif ch in ")]":
                depth -= 1
            elif depth == 0 and ch in "{;":
                break
            k += 1
        if k >= len(m) or m[k] == ";":
            continue
        found.append((k, match_brace(m, k), path))
    if not found:
        raise LookupError("function not found")
    if len(found) > 1 and not qual:
        # an unqualified name prefers the free function of the file
        top = [f for f in found if not f[2]]
        if len(top) == 1:
            found = top
    if len(found) > 1:
        paths = ", ".join("::".join(p + [name]) for _, _, p in found)
        raise LookupError("ambiguous, add a qualifier (candidates: %s)" % paths)
    return found[0][0], found[0][1]


def parse_target(t):
    path, _, rest = t.partition("::")
    parts = rest.split("::")
    return path, parts[:-1], parts[-1]


def line_of(src, pos):
    return src.count("\n", 0, pos) + 1


# --------------------------------------------------------------------------

def load():
    with open(MANIFEST, encoding="utf-8") as f:
        return json.load(f)


def get(ex, ident):
    for e in ex["exercises"]:
        if e["id"] == ident:
            return e
    sys.exit("unknown exercise %s (see `list`)" % ident)


def read(path):
    with open(os.path.join(ROOT, path), encoding="utf-8") as f:
        return f.read()


def write(path, text):
    with open(os.path.join(ROOT, path), "w", encoding="utf-8") as f:
        f.write(text)


def head_text(path):
    return subprocess.run(["git", "-C", ROOT, "show", "HEAD:" + path],
                          check=True, capture_output=True, text=True).stdout


def blank(e, quiet=False):
    by_file = {}
    for t in e["targets"]:
        path, qual, name = parse_target(t)
        by_file.setdefault(path, []).append((qual, name, t))
    for path, fns in by_file.items():
        src = read(path)
        backup = os.path.join(BACKUP, path)
        if MARK not in src and not os.path.exists(backup):
            os.makedirs(os.path.dirname(backup), exist_ok=True)
            with open(backup, "w", encoding="utf-8") as f:
                f.write(src)
        spans = []
        for qual, name, t in fns:
            try:
                a, b = find_fn(src, qual, name)
            except LookupError as err:
                sys.exit("%s: %s" % (t, err))
            spans.append((a, b, t))
        for a, b, t in sorted(spans, reverse=True):
            if MARK in src[a:b]:
                continue
            line_start = src.rfind("\n", 0, a) + 1
            indent = re.match(r"[ \t]*", src[line_start:]).group(0)
            body = '{\n%s    todo!("%s %s")\n%s}' % (indent, MARK, e["id"], indent)
            if re.search(r"->\s*impl\s+Iterator\b", src[src.rfind("fn ", 0, a):a]):
                # `todo!()` has no concrete type to stand for `impl Iterator`:
                # give the compiler one after it.
                body = '{\n%s    if true {\n%s        todo!("%s %s")\n%s    }\n%s    std::iter::empty()\n%s}' % (
                    indent, indent, MARK, e["id"], indent, indent, indent)
            src = src[:a] + body + src[b + 1:]
            if not quiet:
                print("  blanked %s" % t)
        write(path, src)


def cargo_test(args):
    cmd = ["cargo", "test", "-p", "fastua"] + args.split()
    print("$ " + " ".join(cmd), flush=True)
    return subprocess.run(cmd, cwd=ROOT).returncode == 0


def cmd_list(ex, module=None):
    for e in ex["exercises"]:
        if module and e["id"].split(".")[0] != module:
            continue
        print("%-6s %s" % (e["id"], e["title"]))


def cmd_start(ex, ident):
    e = get(ex, ident)
    print("Exercise %s: %s" % (e["id"], e["title"]))
    blank(e)
    print("\nStatement: course/%s#exercise-%s" % (e["module"], e["id"].replace(".", "")))
    print("Check your work with: python3 course/tools/exercise.py check %s" % e["id"])


def cmd_check(ex, ident):
    e = get(ex, ident)
    ok = all([cargo_test(t) for t in e["tests"]])
    print("\nExercise %s: %s" % (e["id"], "PASSED" if ok else "not yet"))
    sys.exit(0 if ok else 1)


def cmd_solution(ex, ident):
    e = get(ex, ident)
    for t in e["targets"]:
        path, qual, name = parse_target(t)
        src = head_text(path)
        a, b = find_fn(src, qual, name)
        start = src.rfind("\n", 0, src.rfind("fn " + name, 0, a)) + 1
        print("// %s:%d" % (path, line_of(src, start)))
        print(src[start:b + 1])
        print()
    print("Explanation: course/%s" % e["solution"])


def cmd_reset(ex, ident=None):
    items = [get(ex, ident)] if ident else ex["exercises"]
    files = sorted({parse_target(t)[0] for e in items for t in e["targets"]})
    for f in files:
        backup = os.path.join(BACKUP, f)
        if os.path.exists(backup):
            with open(backup, encoding="utf-8") as fh:
                write(f, fh.read())
            os.remove(backup)
            print("  restored %s" % f)
        elif MARK in read(f):
            subprocess.run(["git", "-C", ROOT, "checkout", "HEAD", "--", f], check=True)
            print("  restored %s (from git)" % f)


LINK = re.compile(r"\[`([A-Za-z_][A-Za-z0-9_:]*)`\]\(((?:\.\./)+)(crates/fastua/[^)#]+\.rs)#L(\d+)\)")


def locate(src, name):
    """Line of `fn name` (qualified like Reader::length) or of the item
    `name` (struct, enum, const, static, trait, mod, macro)."""
    parts = name.split("::")
    try:
        a, _ = find_fn(src, parts[:-1], parts[-1])
        return line_of(src, src.rfind("fn " + parts[-1], 0, a))
    except LookupError:
        pass
    m = mask(src)
    x = re.search(r"(?m)^[ \t]*(?:pub(?:\([^)]*\))?\s+)?(?:struct|enum|const|static|trait|mod|type|union)\s+"
                  + re.escape(parts[-1]) + r"\b|macro_rules!\s*" + re.escape(parts[-1]) + r"\b", m)
    if not x:
        raise LookupError("%s not found" % name)
    return line_of(src, x.start() + len(x.group(0)) - len(x.group(0).lstrip()))


def cmd_links(check=False):
    stale = 0
    course = os.path.join(ROOT, "course")
    for d, _, files in os.walk(course):
        for f in sorted(files):
            if not f.endswith(".md"):
                continue
            p = os.path.join(d, f)
            with open(p, encoding="utf-8") as fh:
                text = fh.read()
            cache = {}

            def fix(mo):
                nonlocal stale
                name, up, path, line = mo.groups()
                if path not in cache:
                    cache[path] = read(path)
                try:
                    good = locate(cache[path], name)
                except LookupError as err:
                    print("%s: %s in %s" % (os.path.relpath(p, ROOT), err, path))
                    stale += 1
                    return mo.group(0)
                if good != int(line):
                    stale += 1
                    if check:
                        print("%s: %s is at %s#L%d, not L%s" % (os.path.relpath(p, ROOT), name, path, good, line))
                return "[`%s`](%s%s#L%d)" % (name, up, path, good)

            new = LINK.sub(fix, text)
            if new != text and not check:
                with open(p, "w", encoding="utf-8") as fh:
                    fh.write(new)
    if check and stale:
        sys.exit("%d stale code link(s): run `python3 course/tools/exercise.py links`" % stale)
    print("code links %s" % ("up to date" if not stale else "updated: %d" % stale))


def cmd_verify(ex):
    """Every target exists and is unique, every test exists, and the crate
    still compiles with every exercise blanked at once."""
    errors = 0
    ids = set()
    for e in ex["exercises"]:
        if e["id"] in ids:
            print("duplicate id %s" % e["id"])
            errors += 1
        ids.add(e["id"])
        for key in ("module", "solution"):
            if not os.path.exists(os.path.join(ROOT, "course", e[key])):
                print("%s: missing %s" % (e["id"], e[key]))
                errors += 1
        for t in e["targets"]:
            path, qual, name = parse_target(t)
            try:
                find_fn(read(path), qual, name)
            except (LookupError, FileNotFoundError) as err:
                print("%s: %s: %s" % (e["id"], t, err))
                errors += 1
    listed = subprocess.run(["cargo", "test", "-p", "fastua", "--", "--list", "--format", "terse"],
                            cwd=ROOT, capture_output=True, text=True).stdout
    names = {l.rsplit(": ", 1)[0] for l in listed.splitlines() if l.endswith(": test")}
    for e in ex["exercises"]:
        for t in e["tests"]:
            tok = t.split()
            filt = tok[2:3] if tok[0] == "--test" else tok[1:2]
            if filt and not any(filt[0] in n for n in names):
                print("%s: no test matches `%s`" % (e["id"], t))
                errors += 1
    if errors:
        sys.exit("%d error(s)" % errors)
    cmd_links(check=True)
    for e in ex["exercises"]:
        blank(e, quiet=True)
    try:
        env = dict(os.environ, RUSTFLAGS="")
        ok = subprocess.run(["cargo", "check", "-p", "fastua", "--all-targets"], cwd=ROOT, env=env).returncode == 0
    finally:
        cmd_reset(ex)
    if not ok:
        sys.exit("the crate does not compile with the exercises blanked")
    print("%d exercises, all targets found, all tests exist, blanked crate compiles" % len(ex["exercises"]))


def main():
    ex = load()
    a = sys.argv[1:]
    if not a or a[0] in ("-h", "--help", "help"):
        print(__doc__)
        return
    cmd, rest = a[0], a[1:]
    if cmd == "list":
        cmd_list(ex, *rest[:1])
    elif cmd in ("start", "check", "solution") and len(rest) == 1:
        {"start": cmd_start, "check": cmd_check, "solution": cmd_solution}[cmd](ex, rest[0])
    elif cmd == "reset":
        cmd_reset(ex, *rest[:1])
    elif cmd == "links":
        cmd_links(check="--check" in rest)
    elif cmd == "verify":
        cmd_verify(ex)
    else:
        print(__doc__)
        sys.exit(2)


if __name__ == "__main__":
    main()
