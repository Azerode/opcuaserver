//! Exercise runner of the fastua course.
//!
//! Every exercise of the course is a set of functions of the repository.
//! Starting an exercise replaces the bodies of those functions with
//! `todo!()`: you write them again, and the repository's own tests tell you
//! when you are done. The reference solution is the code you removed, which
//! is also the code of the repository.
//!
//! The functions to blank are found with a small Rust lexer (comments,
//! strings and character literals are masked, then braces are matched), so
//! the tool needs nothing but the standard library and `serde_json`.

use serde_json::Value;
use std::collections::{BTreeSet, HashMap};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{exit, Command};

const USAGE: &str = "\
Exercise runner of the fastua course.

    cargo course list [MODULE]    exercises (all, or of one module)
    cargo course start ID         blank the functions of exercise ID
    cargo course check ID         run the tests of exercise ID
    cargo course solution ID      print the reference code of exercise ID
    cargo course reset [ID]       put back the code as it was before `start`
                                  (of ID, or all)
    cargo course links [--check]  update (or check) the line numbers of the
                                  code links of the course
    cargo course verify           check the manifest and links (used by CI)

Run it from anywhere inside the repository. It only touches the files named
by the exercise: `start` keeps a copy of each file in target/course-backup and
`reset` puts that copy back (or the HEAD version when there is none).
Resetting one exercise restores whole files, so it also undoes other
exercises started in the same files.

A target is written `path::fn` or `path::Qualifier::fn`, where the qualifiers
are the type of the enclosing `impl` block or the name of the enclosing `mod`
(for example `crates/fastua/src/codec.rs::Reader::u8`). An unqualified name
that also exists as a method means the free function. Functions inside
`#[cfg(test)]` modules are never targets.";

/// Marker in the `todo!()` of a blanked function.
const MARK: &str = "course exercise";

fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("..").join("..")
}

fn backup_dir() -> PathBuf {
    root().join("target").join("course-backup")
}

fn fail(msg: impl std::fmt::Display) -> ! {
    eprintln!("{msg}");
    exit(1)
}

// --------------------------------------------------------------------------
// A small Rust lexer: blanks comments, strings and char literals (same
// length) so that braces and keywords can be found by plain scanning.

fn is_ident(c: u8) -> bool {
    c.is_ascii_alphanumeric() || c == b'_'
}

fn mask(src: &[u8]) -> Vec<u8> {
    let mut out = src.to_vec();
    let n = src.len();
    let blank = |out: &mut Vec<u8>, a: usize, b: usize| {
        for c in &mut out[a..b.min(n)] {
            if *c != b'\n' {
                *c = b' ';
            }
        }
    };
    let mut i = 0;
    while i < n {
        let c = src[i];
        if src[i..].starts_with(b"//") {
            let j = find(src, b"\n", i).unwrap_or(n);
            blank(&mut out, i, j);
            i = j;
        } else if src[i..].starts_with(b"/*") {
            let (mut depth, mut j) = (1, i + 2);
            while j < n && depth > 0 {
                if src[j..].starts_with(b"/*") {
                    depth += 1;
                    j += 2;
                } else if src[j..].starts_with(b"*/") {
                    depth -= 1;
                    j += 2;
                } else {
                    j += 1;
                }
            }
            blank(&mut out, i, j);
            i = j;
        } else if let Some((hashes, body)) = raw_string_start(src, i) {
            let mut end = vec![b'"'];
            end.extend(std::iter::repeat_n(b'#', hashes));
            let j = find(src, &end, body).map_or(n, |j| j + end.len());
            blank(&mut out, i, j);
            i = j;
        } else if c == b'"' {
            let mut j = i + 1;
            while j < n && src[j] != b'"' {
                j += if src[j] == b'\\' { 2 } else { 1 };
            }
            blank(&mut out, i, j + 1);
            i = j + 1;
        } else if c == b'\'' {
            // char literal ('a', '\n', '\u{1F600}') or lifetime ('a)
            if i + 1 < n && src[i + 1] == b'\\' {
                let j = find(src, b"'", i + 3).unwrap_or(n);
                blank(&mut out, i, j + 1);
                i = j + 1;
            } else if i + 2 < n && src[i + 2] == b'\'' {
                blank(&mut out, i, i + 3);
                i += 3;
            } else if let Some(len) = multibyte_char_literal(src, i) {
                blank(&mut out, i, i + len);
                i += len;
            } else {
                i += 1;
            }
        } else {
            i += 1;
        }
    }
    out
}

/// `'é'`: a char literal whose character takes several UTF-8 bytes.
fn multibyte_char_literal(src: &[u8], i: usize) -> Option<usize> {
    let first = *src.get(i + 1)?;
    let len = match first {
        0xC0..=0xDF => 2,
        0xE0..=0xEF => 3,
        0xF0..=0xF7 => 4,
        _ => return None,
    };
    (src.get(i + 1 + len) == Some(&b'\'')).then_some(len + 2)
}

/// At `r"`, `r#"`, `br"`…: the number of `#` and the start of the body.
fn raw_string_start(src: &[u8], i: usize) -> Option<(usize, usize)> {
    if i > 0 && is_ident(src[i - 1]) {
        return None;
    }
    let mut j = i;
    if src.get(j) == Some(&b'b') {
        j += 1;
    }
    if src.get(j) != Some(&b'r') {
        return None;
    }
    j += 1;
    let hashes = src[j..].iter().take_while(|&&c| c == b'#').count();
    j += hashes;
    (src.get(j) == Some(&b'"')).then_some((hashes, j + 1))
}

fn find(hay: &[u8], needle: &[u8], from: usize) -> Option<usize> {
    if from > hay.len() {
        return None;
    }
    hay[from..].windows(needle.len()).position(|w| w == needle).map(|p| p + from)
}

fn rfind(hay: &[u8], needle: &[u8], end: usize) -> Option<usize> {
    hay[..end.min(hay.len())].windows(needle.len()).rposition(|w| w == needle)
}

fn match_brace(m: &[u8], open: usize) -> Option<usize> {
    let mut depth = 0i32;
    for (k, &c) in m.iter().enumerate().skip(open) {
        if c == b'{' {
            depth += 1;
        } else if c == b'}' {
            depth -= 1;
            if depth == 0 {
                return Some(k);
            }
        }
    }
    None
}

fn skip_ws(m: &[u8], mut i: usize) -> usize {
    while i < m.len() && m[i].is_ascii_whitespace() {
        i += 1;
    }
    i
}

/// `kw` at `i`, followed by a non-identifier character: the end of it.
fn keyword(m: &[u8], i: usize, kw: &str) -> Option<usize> {
    let end = i + kw.len();
    (m.get(i..end) == Some(kw.as_bytes()) && m.get(end).is_none_or(|&c| !is_ident(c))).then_some(end)
}

fn ident(m: &[u8], i: usize) -> Option<(usize, &str)> {
    let first = *m.get(i)?;
    if !(first.is_ascii_alphabetic() || first == b'_') {
        return None;
    }
    let end = i + m[i..].iter().take_while(|&&c| is_ident(c)).count();
    Some((end, std::str::from_utf8(&m[i..end]).ok()?))
}

/// Start of every line, then past its indentation and an optional
/// visibility (`pub`, `pub(crate)`…): the position of the item keyword.
fn item_starts(m: &[u8]) -> impl Iterator<Item = (usize, usize)> + '_ {
    std::iter::once(0).chain(m.iter().enumerate().filter(|(_, &c)| c == b'\n').map(|(k, _)| k + 1)).map(|line| {
        let mut i = line;
        while i < m.len() && (m[i] == b' ' || m[i] == b'\t') {
            i += 1;
        }
        let indented = i;
        if let Some(mut j) = keyword(m, i, "pub") {
            if m.get(j) == Some(&b'(') {
                j = find(m, b")", j).map_or(m.len(), |k| k + 1);
            }
            let k = skip_ws(m, j);
            if k > j {
                i = k;
            }
        }
        (indented, i)
    })
}

struct Scope {
    start: usize,
    end: usize,
    name: String,
    test: bool,
}

/// Every `impl` and `mod` block, with the type or module name.
fn scopes(m: &[u8]) -> Vec<Scope> {
    let mut out = Vec::new();
    for (line, i) in item_starts(m) {
        let mut i = i;
        if let Some(j) = keyword(m, i, "unsafe") {
            i = skip_ws(m, j);
        }
        if let Some(j) = keyword(m, i, "impl") {
            let Some(open) = m[j..].iter().position(|&c| c == b'{' || c == b';').map(|p| p + j) else { continue };
            if m[open] != b'{' {
                continue;
            }
            // `impl<T> Trait for Type<T>` -> Type ; `impl<'a> Reader<'a>` -> Reader
            let mut header = String::from_utf8_lossy(&m[j..open]).into_owned();
            if let Some(p) = header.find(" for ") {
                header = header[p + 5..].to_string();
            }
            let trimmed = header.trim_start();
            if trimmed.starts_with('<') {
                header = trimmed.find('>').map_or(String::new(), |p| trimmed[p + 1..].to_string());
            }
            let name = header
                .split(|c: char| !(c.is_ascii_alphanumeric() || c == '_'))
                .find(|w| w.starts_with(|c: char| c.is_ascii_alphabetic() || c == '_'))
                .unwrap_or("")
                .to_string();
            if let Some(end) = match_brace(m, open) {
                out.push(Scope { start: open, end, name, test: false });
            }
        } else if let Some(j) = keyword(m, i, "mod") {
            let k = skip_ws(m, j);
            if k == j {
                continue;
            }
            let Some((e, name)) = ident(m, k) else { continue };
            let open = skip_ws(m, e);
            if m.get(open) != Some(&b'{') {
                continue;
            }
            let test = cfg_test_before(&m[line.saturating_sub(200)..line]);
            if let Some(end) = match_brace(m, open) {
                out.push(Scope { start: open, end, name: name.to_string(), test });
            }
        }
    }
    out
}

/// The attributes just before an item include `#[cfg(test)]`.
fn cfg_test_before(before: &[u8]) -> bool {
    let mut b = before;
    loop {
        while b.last().is_some_and(|c| c.is_ascii_whitespace()) {
            b = &b[..b.len() - 1];
        }
        if b.ends_with(b"#[cfg(test)]") {
            return true;
        }
        if !b.ends_with(b"]") {
            return false;
        }
        let Some(k) = rfind(b, b"#[", b.len()) else { return false };
        if b[k + 2..b.len() - 1].contains(&b']') {
            return false;
        }
        b = &b[..k];
    }
}

/// `(body_open, body_close)` of the function `qual::name`.
fn find_fn(src: &str, qual: &[String], name: &str) -> Result<(usize, usize), String> {
    let m = mask(src.as_bytes());
    let sc = scopes(&m);
    let mut found: Vec<(usize, usize, Vec<String>)> = Vec::new();
    let mut from = 0;
    while let Some(pos) = find(&m, b"fn", from) {
        from = pos + 2;
        if pos > 0 && is_ident(m[pos - 1]) {
            continue;
        }
        let k = skip_ws(&m, pos + 2);
        if k == pos + 2 || keyword(&m, k, name).is_none() {
            continue;
        }
        let mut enclosing: Vec<&Scope> = sc.iter().filter(|s| s.start < pos && pos < s.end).collect();
        enclosing.sort_by_key(|s| s.start);
        // Test code is skipped, unless the target names its test module
        // (an exercise that asks to write a test).
        if enclosing.iter().any(|s| s.test) && !qual.iter().any(|q| q == "tests") {
            continue;
        }
        let path: Vec<String> = enclosing.iter().map(|s| s.name.clone()).collect();
        if !qual.is_empty() && (path.len() < qual.len() || path[path.len() - qual.len()..] != *qual) {
            continue;
        }
        // end of the signature: first `{` or `;` outside parentheses
        let (mut depth, mut k) = (0i32, k + name.len());
        while k < m.len() {
            match m[k] {
                b'(' | b'[' => depth += 1,
                b')' | b']' => depth -= 1,
                b'{' | b';' if depth == 0 => break,
                _ => {}
            }
            k += 1;
        }
        if k >= m.len() || m[k] == b';' {
            continue;
        }
        let close = match_brace(&m, k).ok_or("unbalanced braces")?;
        found.push((k, close, path));
    }
    if found.is_empty() {
        return Err("function not found".into());
    }
    if found.len() > 1 && qual.is_empty() {
        // an unqualified name prefers the free function of the file
        let top: Vec<_> = found.iter().filter(|f| f.2.is_empty()).cloned().collect();
        if top.len() == 1 {
            found = top;
        }
    }
    if found.len() > 1 {
        let paths: Vec<String> = found
            .iter()
            .map(|f| f.2.iter().cloned().chain([name.to_string()]).collect::<Vec<_>>().join("::"))
            .collect();
        return Err(format!("ambiguous, add a qualifier (candidates: {})", paths.join(", ")));
    }
    Ok((found[0].0, found[0].1))
}

fn parse_target(t: &str) -> (String, Vec<String>, String) {
    let (path, rest) = t.split_once("::").unwrap_or((t, ""));
    let mut parts: Vec<String> = rest.split("::").map(str::to_string).collect();
    let name = parts.pop().unwrap_or_default();
    (path.to_string(), parts, name)
}

fn line_of(src: &str, pos: usize) -> usize {
    src.as_bytes()[..pos].iter().filter(|&&c| c == b'\n').count() + 1
}

// --------------------------------------------------------------------------

struct Exercise {
    id: String,
    title: String,
    module: String,
    solution: String,
    targets: Vec<String>,
    tests: Vec<String>,
}

fn load() -> Vec<Exercise> {
    let p = root().join("course").join("exercises.json");
    let text = fs::read_to_string(&p).unwrap_or_else(|e| fail(format!("{}: {e}", p.display())));
    let v: Value = serde_json::from_str(&text).unwrap_or_else(|e| fail(format!("exercises.json: {e}")));
    let s = |e: &Value, k: &str| e[k].as_str().unwrap_or_default().to_string();
    let list = |e: &Value, k: &str| -> Vec<String> {
        e[k].as_array().map(|a| a.iter().filter_map(|x| x.as_str().map(str::to_string)).collect()).unwrap_or_default()
    };
    v["exercises"]
        .as_array()
        .unwrap_or_else(|| fail("exercises.json: no exercises"))
        .iter()
        .map(|e| Exercise {
            id: s(e, "id"),
            title: s(e, "title"),
            module: s(e, "module"),
            solution: s(e, "solution"),
            targets: list(e, "targets"),
            tests: list(e, "tests"),
        })
        .collect()
}

fn get<'a>(ex: &'a [Exercise], id: &str) -> &'a Exercise {
    ex.iter().find(|e| e.id == id).unwrap_or_else(|| fail(format!("unknown exercise {id} (see `cargo course list`)")))
}

fn read(path: &str) -> Result<String, String> {
    fs::read_to_string(root().join(path)).map_err(|e| format!("{path}: {e}"))
}

fn write(path: &str, text: &str) {
    if let Err(e) = fs::write(root().join(path), text) {
        fail(format!("{path}: {e}"));
    }
}

fn head_text(path: &str) -> String {
    let out = Command::new("git")
        .arg("-C")
        .arg(root())
        .args(["show", &format!("HEAD:{path}")])
        .output()
        .unwrap_or_else(|e| fail(format!("git: {e}")));
    if !out.status.success() {
        fail(format!("git show HEAD:{path} failed"));
    }
    String::from_utf8_lossy(&out.stdout).into_owned()
}

/// The signature before `open` returns `impl Iterator`.
fn returns_impl_iterator(sig: &[u8]) -> bool {
    let mut from = 0;
    while let Some(p) = find(sig, b"->", from) {
        from = p + 2;
        let i = skip_ws(sig, p + 2);
        if let Some(j) = keyword(sig, i, "impl") {
            let k = skip_ws(sig, j);
            if k > j && keyword(sig, k, "Iterator").is_some() {
                return true;
            }
        }
    }
    false
}

fn blank(e: &Exercise, quiet: bool) {
    // (file, [(qualifiers, name, target)])
    type FileTargets<'a> = (String, Vec<(Vec<String>, String, &'a str)>);
    let mut by_file: Vec<FileTargets> = Vec::new();
    for t in &e.targets {
        let (path, qual, name) = parse_target(t);
        match by_file.iter_mut().find(|f| f.0 == path) {
            Some(f) => f.1.push((qual, name, t)),
            None => by_file.push((path, vec![(qual, name, t)])),
        }
    }
    for (path, fns) in by_file {
        let mut src = read(&path).unwrap_or_else(|e| fail(e));
        let backup = backup_dir().join(&path);
        if !src.contains(MARK) && !backup.exists() {
            if let Some(dir) = backup.parent() {
                let _ = fs::create_dir_all(dir);
            }
            if let Err(err) = fs::write(&backup, &src) {
                fail(format!("{}: {err}", backup.display()));
            }
        }
        let mut spans = Vec::new();
        for (qual, name, t) in &fns {
            match find_fn(&src, qual, name) {
                Ok((a, b)) => spans.push((a, b, *t)),
                Err(err) => fail(format!("{t}: {err}")),
            }
        }
        spans.sort_by_key(|s| std::cmp::Reverse(s.0));
        for (a, b, t) in spans {
            if src[a..b].contains(MARK) {
                continue;
            }
            let bytes = src.as_bytes();
            let line_start = rfind(bytes, b"\n", a).map_or(0, |k| k + 1);
            let indent: String = src[line_start..].chars().take_while(|&c| c == ' ' || c == '\t').collect();
            let sig_start = rfind(bytes, b"fn ", a).unwrap_or(0);
            let body = if returns_impl_iterator(&bytes[sig_start..a]) {
                // `todo!()` has no concrete type to stand for `impl Iterator`:
                // give the compiler one after it.
                format!(
                    "{{\n{indent}    if true {{\n{indent}        todo!(\"{MARK} {id}\")\n{indent}    }}\n{indent}    std::iter::empty()\n{indent}}}",
                    id = e.id
                )
            } else {
                format!("{{\n{indent}    todo!(\"{MARK} {id}\")\n{indent}}}", id = e.id)
            };
            src = format!("{}{}{}", &src[..a], body, &src[b + 1..]);
            if !quiet {
                println!("  blanked {t}");
            }
        }
        write(&path, &src);
    }
}

fn cargo_test(args: &str) -> bool {
    let mut cmd = vec!["test", "-p", "fastua"];
    cmd.extend(args.split_whitespace());
    println!("$ cargo {}", cmd.join(" "));
    Command::new("cargo").args(&cmd).current_dir(root()).status().is_ok_and(|s| s.success())
}

fn cmd_list(ex: &[Exercise], module: Option<&str>) {
    for e in ex {
        if module.is_some_and(|m| e.id.split('.').next() != Some(m)) {
            continue;
        }
        println!("{:<6} {}", e.id, e.title);
    }
}

fn cmd_start(ex: &[Exercise], id: &str) {
    let e = get(ex, id);
    println!("Exercise {}: {}", e.id, e.title);
    blank(e, false);
    println!("\nStatement: course/{}#exercise-{}", e.module, e.id.replace('.', ""));
    println!("Check your work with: cargo course check {}", e.id);
}

fn cmd_check(ex: &[Exercise], id: &str) {
    let e = get(ex, id);
    // Every test command runs, even after a failure.
    let results: Vec<bool> = e.tests.iter().map(|t| cargo_test(t)).collect();
    let ok = results.iter().all(|&r| r);
    println!("\nExercise {}: {}", e.id, if ok { "PASSED" } else { "not yet" });
    exit(if ok { 0 } else { 1 });
}

fn cmd_solution(ex: &[Exercise], id: &str) {
    let e = get(ex, id);
    for t in &e.targets {
        let (path, qual, name) = parse_target(t);
        let src = head_text(&path);
        let (a, b) = find_fn(&src, &qual, &name).unwrap_or_else(|err| fail(format!("{t}: {err}")));
        let fn_at = rfind(src.as_bytes(), format!("fn {name}").as_bytes(), a).unwrap_or(a);
        let start = rfind(src.as_bytes(), b"\n", fn_at).map_or(0, |k| k + 1);
        println!("// {}:{}", path, line_of(&src, start));
        println!("{}\n", &src[start..=b]);
    }
    println!("Explanation: course/{}", e.solution);
}

fn cmd_reset(ex: &[Exercise], id: Option<&str>) {
    let items: Vec<&Exercise> = match id {
        Some(id) => vec![get(ex, id)],
        None => ex.iter().collect(),
    };
    let files: BTreeSet<String> = items.iter().flat_map(|e| e.targets.iter().map(|t| parse_target(t).0)).collect();
    for f in files {
        let backup = backup_dir().join(&f);
        if backup.exists() {
            let text = fs::read_to_string(&backup).unwrap_or_else(|e| fail(format!("{}: {e}", backup.display())));
            write(&f, &text);
            let _ = fs::remove_file(&backup);
            println!("  restored {f}");
        } else if read(&f).is_ok_and(|s| s.contains(MARK)) {
            let ok = Command::new("git")
                .arg("-C")
                .arg(root())
                .args(["checkout", "HEAD", "--", &f])
                .status()
                .is_ok_and(|s| s.success());
            if !ok {
                fail(format!("git checkout HEAD -- {f} failed"));
            }
            println!("  restored {f} (from git)");
        }
    }
}

// --------------------------------------------------------------------------
// Code links: [`Name`](../../crates/fastua/src/file.rs#L123)

struct Link {
    start: usize,
    end: usize,
    name: String,
    up: String,
    path: String,
    line: usize,
}

fn parse_link(text: &str, at: usize) -> Option<Link> {
    let b = text.as_bytes();
    let mut i = at + 2; // past "[`"
    let first = *b.get(i)?;
    if !(first.is_ascii_alphabetic() || first == b'_') {
        return None;
    }
    let name_start = i;
    while i < b.len() && (is_ident(b[i]) || b[i] == b':') {
        i += 1;
    }
    let name = &text[name_start..i];
    if !text[i..].starts_with("`](") {
        return None;
    }
    i += 3;
    let up_start = i;
    while text[i..].starts_with("../") {
        i += 3;
    }
    if i == up_start || !text[i..].starts_with("crates/fastua/") {
        return None;
    }
    let up = &text[up_start..i];
    let path_start = i;
    while i < b.len() && b[i] != b')' && b[i] != b'#' {
        i += 1;
    }
    let path = &text[path_start..i];
    if !path.ends_with(".rs") || !text[i..].starts_with("#L") {
        return None;
    }
    i += 2;
    let digits = b[i..].iter().take_while(|c| c.is_ascii_digit()).count();
    if digits == 0 {
        return None;
    }
    let line = text[i..i + digits].parse().ok()?;
    i += digits;
    if b.get(i) != Some(&b')') {
        return None;
    }
    Some(Link { start: at, end: i + 1, name: name.into(), up: up.into(), path: path.into(), line })
}

/// Line of `fn name` (qualified like `Reader::length`) or of the item `name`
/// (struct, enum, const, static, trait, mod, type, union, macro).
fn locate(src: &str, name: &str) -> Result<usize, String> {
    let mut parts: Vec<String> = name.split("::").map(str::to_string).collect();
    let last = parts.pop().unwrap_or_default();
    if let Ok((a, _)) = find_fn(src, &parts, &last) {
        let at = rfind(src.as_bytes(), format!("fn {last}").as_bytes(), a).unwrap_or(a);
        return Ok(line_of(src, at));
    }
    let m = mask(src.as_bytes());
    let mut best: Option<usize> = None;
    for (indented, i) in item_starts(&m) {
        for kw in ["struct", "enum", "const", "static", "trait", "mod", "type", "union"] {
            if let Some(j) = keyword(&m, i, kw) {
                let k = skip_ws(&m, j);
                if k > j && keyword(&m, k, &last).is_some() {
                    best = Some(best.map_or(indented, |b| b.min(indented)));
                }
            }
        }
    }
    let mut from = 0;
    while let Some(p) = find(&m, b"macro_rules!", from) {
        from = p + 1;
        let k = skip_ws(&m, p + 12);
        if keyword(&m, k, &last).is_some() {
            best = Some(best.map_or(p, |b| b.min(p)));
            break;
        }
    }
    best.map(|p| line_of(src, p)).ok_or_else(|| format!("{name} not found"))
}

fn markdown_files(dir: &Path, out: &mut Vec<PathBuf>) {
    let Ok(entries) = fs::read_dir(dir) else { return };
    let mut entries: Vec<PathBuf> = entries.filter_map(|e| e.ok().map(|e| e.path())).collect();
    entries.sort();
    for p in entries {
        if p.is_dir() {
            markdown_files(&p, out);
        } else if p.extension().is_some_and(|x| x == "md") {
            out.push(p);
        }
    }
}

fn cmd_links(check: bool) {
    let mut stale = 0;
    let mut files = Vec::new();
    markdown_files(&root().join("course"), &mut files);
    let mut cache: HashMap<String, Result<String, String>> = HashMap::new();
    for p in files {
        let rel = p.strip_prefix(root()).unwrap_or(&p).display().to_string();
        let text = fs::read_to_string(&p).unwrap_or_else(|e| fail(format!("{rel}: {e}")));
        let mut new = String::with_capacity(text.len());
        let mut last = 0;
        let mut from = 0;
        while let Some(at) = text[from..].find("[`").map(|k| k + from) {
            from = at + 2;
            let Some(l) = parse_link(&text, at) else { continue };
            from = l.end;
            let src = cache.entry(l.path.clone()).or_insert_with(|| read(&l.path));
            let good = match src {
                Ok(src) => locate(src, &l.name),
                Err(e) => Err(e.clone()),
            };
            match good {
                Err(err) => {
                    println!("{rel}: {err} in {}", l.path);
                    stale += 1;
                }
                Ok(good) => {
                    if good != l.line {
                        stale += 1;
                        if check {
                            println!("{rel}: {} is at {}#L{good}, not L{}", l.name, l.path, l.line);
                        }
                    }
                    new.push_str(&text[last..l.start]);
                    new.push_str(&format!("[`{}`]({}{}#L{good})", l.name, l.up, l.path));
                    last = l.end;
                }
            }
        }
        new.push_str(&text[last..]);
        if new != text && !check {
            write(&rel, &new);
        }
    }
    if check && stale > 0 {
        fail(format!("{stale} stale code link(s): run `cargo course links`"));
    }
    if stale == 0 {
        println!("code links up to date");
    } else {
        println!("code links updated: {stale}");
    }
}

fn cmd_verify(ex: &[Exercise]) {
    let mut errors = 0;
    let mut ids = BTreeSet::new();
    for e in ex {
        if !ids.insert(e.id.as_str()) {
            println!("duplicate id {}", e.id);
            errors += 1;
        }
        for f in [&e.module, &e.solution] {
            if !root().join("course").join(f).exists() {
                println!("{}: missing {f}", e.id);
                errors += 1;
            }
        }
        for t in &e.targets {
            let (path, qual, name) = parse_target(t);
            if let Err(err) = read(&path).and_then(|src| find_fn(&src, &qual, &name)) {
                println!("{}: {t}: {err}", e.id);
                errors += 1;
            }
        }
    }
    let listed = Command::new("cargo")
        .args(["test", "-p", "fastua", "--", "--list", "--format", "terse"])
        .current_dir(root())
        .output()
        .unwrap_or_else(|e| fail(format!("cargo: {e}")));
    let listed = String::from_utf8_lossy(&listed.stdout);
    let names: Vec<&str> =
        listed.lines().filter(|l| l.ends_with(": test")).map(|l| l.rsplit_once(": ").map_or(l, |x| x.0)).collect();
    for e in ex {
        for t in &e.tests {
            let tok: Vec<&str> = t.split_whitespace().collect();
            let filter = if tok.first() == Some(&"--test") { tok.get(2) } else { tok.get(1) };
            if let Some(f) = filter {
                if !names.iter().any(|n| n.contains(f)) {
                    println!("{}: no test matches `{t}`", e.id);
                    errors += 1;
                }
            }
        }
    }
    if errors > 0 {
        fail(format!("{errors} error(s)"));
    }
    cmd_links(true);
    for e in ex {
        blank(e, true);
    }
    let ok = Command::new("cargo")
        .args(["check", "-p", "fastua", "--all-targets"])
        .env("RUSTFLAGS", "")
        .current_dir(root())
        .status()
        .is_ok_and(|s| s.success());
    cmd_reset(ex, None);
    if !ok {
        fail("the crate does not compile with the exercises blanked");
    }
    println!("{} exercises, all targets found, all tests exist, blanked crate compiles", ex.len());
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let a: Vec<&str> = args.iter().map(String::as_str).collect();
    let ex = load();
    match a.as_slice() {
        ["list"] => cmd_list(&ex, None),
        ["list", m] => cmd_list(&ex, Some(m)),
        ["start", id] => cmd_start(&ex, id),
        ["check", id] => cmd_check(&ex, id),
        ["solution", id] => cmd_solution(&ex, id),
        ["reset"] => cmd_reset(&ex, None),
        ["reset", id] => cmd_reset(&ex, Some(id)),
        ["links"] => cmd_links(false),
        ["links", "--check"] => cmd_links(true),
        ["verify"] => cmd_verify(&ex),
        [] | ["help" | "-h" | "--help"] => println!("{USAGE}"),
        _ => {
            eprintln!("{USAGE}");
            exit(2)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SRC: &str = r##"
struct Reader<'a> { b: &'a [u8] }
impl<'a> Reader<'a> {
    /// a { brace in a comment
    pub fn u8(&mut self) -> u8 { let s = "}"; let c = '}'; 0 }
}
pub fn u8() -> u8 { let r = r#"}"#; 1 }
mod inner {
    pub(crate) fn walk() -> impl Iterator<Item = u8> { [1u8].into_iter() }
}
#[cfg(test)]
mod tests {
    fn u8() {}
}
"##;

    #[test]
    fn finds_functions_through_strings_and_comments() {
        let (a, b) = find_fn(SRC, &["Reader".to_string()], "u8").unwrap();
        assert_eq!(&SRC[a..=b], "{ let s = \"}\"; let c = '}'; 0 }");
        // Unqualified: the free function, not the method nor the test.
        let (a, b) = find_fn(SRC, &[], "u8").unwrap();
        assert_eq!(&SRC[a..=b], "{ let r = r#\"}\"#; 1 }");
        assert!(find_fn(SRC, &["inner".to_string()], "walk").is_ok());
        assert!(find_fn(SRC, &[], "missing").is_err());
    }

    #[test]
    fn locates_items_and_detects_iterators() {
        assert_eq!(locate(SRC, "Reader"), Ok(2));
        assert_eq!(locate(SRC, "Reader::u8"), Ok(5));
        assert_eq!(locate(SRC, "inner"), Ok(8));
        let (a, _) = find_fn(SRC, &[], "walk").unwrap();
        let s = rfind(SRC.as_bytes(), b"fn ", a).unwrap();
        assert!(returns_impl_iterator(&SRC.as_bytes()[s..a]));
    }

    #[test]
    fn parses_links() {
        let t = "see [`Reader::u8`](../../crates/fastua/src/codec.rs#L12) here";
        let l = parse_link(t, t.find("[`").unwrap()).unwrap();
        assert_eq!(
            (l.name.as_str(), l.up.as_str(), l.path.as_str(), l.line),
            ("Reader::u8", "../../", "crates/fastua/src/codec.rs", 12)
        );
        assert_eq!(&t[l.end..], " here");
        assert!(parse_link("[`x`](https://example.com)", 0).is_none());
    }
}
