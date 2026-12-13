//! Code links of the course text: `[`name`](path#Lnn)`, kept pointing at
//! the line where `name` is defined.

use crate::exercise::{read, write};
use crate::scan::{find, find_fn, is_ident, item_starts, keyword, line_of, mask, rfind, skip_ws};
use crate::{fail, root};
use std::collections::HashMap;
use std::fmt::Write as _;
use std::fs;
use std::path::{Path, PathBuf};

pub(crate) struct Link {
    pub(crate) start: usize,
    pub(crate) end: usize,
    pub(crate) name: String,
    pub(crate) up: String,
    pub(crate) path: String,
    pub(crate) line: usize,
}

pub(crate) fn parse_link(text: &str, at: usize) -> Option<Link> {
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
    let known = ["crates/fastua/", "course/scratch/reference/", "course/standalone/"];
    if i == up_start || !known.iter().any(|k| text[i..].starts_with(k)) {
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
pub(crate) fn locate(src: &str, name: &str) -> Result<usize, String> {
    let mut parts: Vec<String> = name.split("::").map(str::to_string).collect();
    let last = parts.pop().unwrap_or_default();
    if let Ok((a, _)) = find_fn(src, &parts, &last) {
        let at = rfind(src.as_bytes(), format!("fn {last}").as_bytes(), a).unwrap_or(a);
        return Ok(line_of(src, at));
    }
    let m = mask(src.as_bytes());
    // A function defined once per operating system (`#[cfg(unix)]` and
    // `#[cfg(windows)]`) is ambiguous for an exercise, not for a link: the
    // link goes to the first definition.
    if parts.is_empty() {
        for open in ["(", "<"] {
            if let Some(p) = find(&m, format!("fn {last}{open}").as_bytes(), 0) {
                return Ok(line_of(src, p));
            }
        }
    }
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

pub(crate) fn markdown_files(dir: &Path, out: &mut Vec<PathBuf>) {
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

pub(crate) fn cmd_links(check: bool) {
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
                    let _ = write!(new, "[`{}`]({}{}#L{good})", l.name, l.up, l.path);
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
