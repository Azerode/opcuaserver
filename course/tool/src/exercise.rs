//! Exercises: loading `exercises.json`, blanking and restoring the target
//! functions, and the list, start, check, solution and reset commands.

use crate::harness::{learner_dir, need_crate, own_test, Harness};
use crate::scan::{find, find_fn, keyword, line_of, parse_target, rfind, skip_ws};
use crate::{backup_dir, fail, root, MARK};
use serde_json::Value;
use std::collections::BTreeSet;
use std::fs;
use std::process::{exit, Command};

pub(crate) struct Exercise {
    pub(crate) id: String,
    pub(crate) title: String,
    pub(crate) module: String,
    pub(crate) solution: String,
    pub(crate) targets: Vec<String>,
    pub(crate) tests: Vec<String>,
    /// Modules R and 0: the exercise is written in a crate of the
    /// learner's own (`cargo init --lib`), and `tests` are files of
    /// `course/standalone/<module>/tests` (or `--own path::to::test`, a
    /// unit test the learner writes). `None`: a function of fastua.
    pub(crate) standalone: Option<String>,
}

/// The modules done in a crate of one's own: the name the tests give that
/// crate, which is also the default directory name.
pub(crate) const STANDALONE: [(&str, &str); 2] = [("R", "intro"), ("0", "foundations")];

pub(crate) fn extern_name(module: &str) -> &'static str {
    STANDALONE
        .iter()
        .find(|s| s.0 == module)
        .map(|s| s.1)
        .unwrap_or_else(|| fail(format!("no standalone module {module}")))
}

pub(crate) fn standalone_dir(module: &str) -> std::path::PathBuf {
    root().join("course").join("standalone").join(module)
}

pub(crate) fn load() -> Vec<Exercise> {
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
            standalone: e["standalone"].as_str().map(str::to_string),
        })
        .collect()
}

pub(crate) fn get<'a>(ex: &'a [Exercise], id: &str) -> &'a Exercise {
    ex.iter().find(|e| e.id == id).unwrap_or_else(|| fail(format!("unknown exercise {id} (see `cargo course list`)")))
}

pub(crate) fn read(path: &str) -> Result<String, String> {
    fs::read_to_string(root().join(path)).map_err(|e| format!("{path}: {e}"))
}

pub(crate) fn write(path: &str, text: &str) {
    if let Err(e) = fs::write(root().join(path), text) {
        fail(format!("{path}: {e}"));
    }
}

pub(crate) fn head_text(path: &str) -> String {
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
pub(crate) fn returns_impl_iterator(sig: &[u8]) -> bool {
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

pub(crate) fn blank(e: &Exercise, quiet: bool) {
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

pub(crate) fn cargo_test(args: &str) -> bool {
    let mut cmd = vec!["test", "-p", "fastua"];
    cmd.extend(args.split_whitespace());
    println!("$ cargo {}", cmd.join(" "));
    Command::new("cargo").args(&cmd).current_dir(root()).status().is_ok_and(|s| s.success())
}

pub(crate) fn cmd_list(ex: &[Exercise], module: Option<&str>) {
    for e in ex {
        if module.is_some_and(|m| e.id.split('.').next() != Some(m)) {
            continue;
        }
        println!("{:<6} {}", e.id, e.title);
    }
}

pub(crate) fn cmd_start(ex: &[Exercise], id: &str) {
    let e = get(ex, id);
    if let Some(m) = &e.standalone {
        let name = extern_name(m);
        println!("Exercise {}: {}", e.id, e.title);
        println!("\nThis exercise is written in a crate of your own, not in the repository:");
        println!("  mkdir {name} && cd {name} && cargo init --lib");
        println!("(anywhere; `{name}` next to the repository is the default directory of `check`).");
        println!("\nStatement: course/{}#exercise-{}", e.module, e.id.replace('.', ""));
        println!("Check your work with: cargo course check {} [DIR]", e.id);
        return;
    }
    println!("Exercise {}: {}", e.id, e.title);
    blank(e, false);
    println!("\nStatement: course/{}#exercise-{}", e.module, e.id.replace('.', ""));
    println!("Check your work with: cargo course check {}", e.id);
}

pub(crate) fn cmd_check(ex: &[Exercise], id: &str, dir: Option<&str>) {
    let e = get(ex, id);
    if let Some(m) = &e.standalone {
        return check_standalone(e, m, dir);
    }
    if dir.is_some() {
        fail(format!("{id} is a function of the repository: `cargo course check {id}` takes no directory"));
    }
    // Every test command runs, even after a failure.
    let results: Vec<bool> = e.tests.iter().map(|t| cargo_test(t)).collect();
    let ok = results.iter().all(|&r| r);
    println!("\nExercise {}: {}", e.id, if ok { "PASSED" } else { "not yet" });
    exit(if ok { 0 } else { 1 });
}

/// Runs the course's tests of a module R or 0 exercise against the
/// learner's crate, from outside it.
fn check_standalone(e: &Exercise, module: &str, dir: Option<&str>) {
    let name = extern_name(module);
    let learner = learner_dir(dir, name);
    need_crate(&learner, &format!("for example `{name}` next to the repository"));
    let tests_dir = standalone_dir(module).join("tests");
    let files: Vec<&String> = e.tests.iter().filter(|t| !t.starts_with("--own")).collect();
    let h = Harness {
        kind: name,
        learner: learner.clone(),
        extern_name: name,
        deps: Vec::new(),
        tests: files.iter().map(|t| (t.to_string(), tests_dir.join(format!("{t}.rs")))).collect(),
        examples: Vec::new(),
    };
    let mut ok = true;
    if !files.is_empty() {
        let mut args = vec!["test".to_string()];
        for t in &files {
            args.push("--test".into());
            args.push(t.to_string());
        }
        ok &= h.cargo(&args);
    }
    for t in e.tests.iter().filter_map(|t| t.strip_prefix("--own ")) {
        ok &= own_test(&learner, t.trim());
    }
    println!("\nExercise {}: {}", e.id, if ok { "PASSED" } else { "not yet" });
    exit(if ok { 0 } else { 1 });
}

pub(crate) fn cmd_solution(ex: &[Exercise], id: &str) {
    let e = get(ex, id);
    if let Some(m) = &e.standalone {
        let src = standalone_dir(m).join("reference").join("src");
        println!("Exercise {}: {}", e.id, e.title);
        println!("Reference crate: {} (each function is marked // {})", src.display(), e.id);
        println!("Explanation: course/{}", e.solution);
        return;
    }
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

pub(crate) fn cmd_reset(ex: &[Exercise], id: Option<&str>) {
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
