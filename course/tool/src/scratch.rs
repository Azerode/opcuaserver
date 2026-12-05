//! The build-from-scratch track (`course/scratch`): you write your own
//! server, miniua, in a crate of your own, one step at a time. The tests of
//! each step live in `course/scratch/tests`; `check` copies them into your
//! crate and runs them.

use crate::{fail, root};
use serde_json::Value;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{exit, Command};

pub(crate) struct Step {
    pub(crate) step: u32,
    pub(crate) title: String,
    pub(crate) statement: String,
    pub(crate) solution: String,
    /// The test file, relative to `course/scratch`.
    pub(crate) test: String,
}

fn scratch_dir() -> PathBuf {
    root().join("course").join("scratch")
}

pub(crate) fn load_steps() -> Vec<Step> {
    let p = scratch_dir().join("steps.json");
    let text = fs::read_to_string(&p).unwrap_or_else(|e| fail(format!("{}: {e}", p.display())));
    let v: Value = serde_json::from_str(&text).unwrap_or_else(|e| fail(format!("steps.json: {e}")));
    let s = |e: &Value, k: &str| e[k].as_str().unwrap_or_default().to_string();
    v["steps"]
        .as_array()
        .unwrap_or_else(|| fail("steps.json: no steps"))
        .iter()
        .map(|e| Step {
            step: e["step"].as_u64().unwrap_or(0) as u32,
            title: s(e, "title"),
            statement: s(e, "statement"),
            solution: s(e, "solution"),
            test: s(e, "test"),
        })
        .collect()
}

/// Where your crate is: the given directory, or `miniua` next to the
/// repository.
fn crate_dir(dir: Option<&str>) -> PathBuf {
    match dir {
        Some(d) => PathBuf::from(d),
        None => root().join("..").join("miniua"),
    }
}

fn get(steps: &[Step], n: &str) -> u32 {
    let n: u32 = n.parse().unwrap_or_else(|_| fail(format!("{n}: a step number, 1 to {}", steps.len())));
    if !steps.iter().any(|s| s.step == n) {
        fail(format!("no step {n} (see `cargo course scratch list`)"));
    }
    n
}

pub(crate) fn cmd_scratch(args: &[&str]) {
    let steps = load_steps();
    match args {
        ["list"] => {
            for s in &steps {
                println!("{:>2}  {}", s.step, s.title);
            }
        }
        ["new"] => cmd_new(&crate_dir(None)),
        ["new", dir] => cmd_new(&crate_dir(Some(dir))),
        ["check", n] => cmd_check(&steps, get(&steps, n), &crate_dir(None)),
        ["check", n, dir] => cmd_check(&steps, get(&steps, n), &crate_dir(Some(dir))),
        ["solution", n] => {
            let n = get(&steps, n);
            let s = steps.iter().find(|s| s.step == n).unwrap();
            println!("Step {n}: {}", s.title);
            println!("Explanation and code: course/scratch/{}", s.solution);
            println!("The whole reference crate: course/scratch/reference (cargo test -p miniua)");
        }
        _ => {
            eprintln!("{}", crate::USAGE);
            exit(2)
        }
    }
}

/// Creates an empty library crate named `miniua`, with fastua as a
/// dev-dependency (the tests use its client).
fn cmd_new(dir: &Path) {
    if dir.join("Cargo.toml").exists() {
        fail(format!("{} already has a Cargo.toml", dir.display()));
    }
    let fastua = root().join("crates").join("fastua");
    let fastua = fastua.canonicalize().unwrap_or(fastua);
    let manifest = format!(
        r#"[package]
name = "miniua"
version = "0.1.0"
edition = "2021"

[dependencies]

# The tests of the course talk to your server with the test client of
# fastua (and check your encoder against fastua's).
[dev-dependencies]
fastua = {{ path = "{}" }}

# A workspace of its own, wherever this directory is.
[workspace]
"#,
        fastua.display().to_string().replace('\\', "/")
    );
    let lib = "//! miniua: an OPC UA server, written step by step.\n//! Course: course/scratch/README.md in the fastua repository.\n";
    for (path, text) in [("Cargo.toml", manifest.as_str()), ("src/lib.rs", lib), (".gitignore", "/target\n")] {
        let p = dir.join(path);
        if let Some(parent) = p.parent() {
            fs::create_dir_all(parent).unwrap_or_else(|e| fail(format!("{}: {e}", parent.display())));
        }
        fs::write(&p, text).unwrap_or_else(|e| fail(format!("{}: {e}", p.display())));
    }
    let shown = dir.canonicalize().unwrap_or(dir.to_path_buf());
    println!("Created the crate miniua in {}", shown.display());
    println!("Start with course/scratch/steps/01-binary-encoding.md, then: cargo course scratch check 1");
}

/// Copies the tests of steps 1 to `n` into the crate and runs them.
fn cmd_check(steps: &[Step], n: u32, dir: &Path) {
    if !dir.join("Cargo.toml").exists() {
        fail(format!("no crate in {} (create it with `cargo course scratch new`)", dir.display()));
    }
    let tests = dir.join("tests");
    fs::create_dir_all(&tests).unwrap_or_else(|e| fail(format!("{}: {e}", tests.display())));
    let mut args = vec!["test".to_string(), "--manifest-path".into(), dir.join("Cargo.toml").display().to_string()];
    for s in steps.iter().filter(|s| s.step <= n) {
        let src = scratch_dir().join(&s.test);
        let name = Path::new(&s.test).file_name().unwrap();
        fs::copy(&src, tests.join(name)).unwrap_or_else(|e| fail(format!("{}: {e}", src.display())));
        args.push("--test".into());
        args.push(Path::new(&s.test).file_stem().unwrap().to_string_lossy().into_owned());
    }
    println!("$ cargo {}", args.join(" "));
    let ok = Command::new("cargo").args(&args).status().is_ok_and(|s| s.success());
    println!("\nStep {n}: {}", if ok { "PASSED (with every step before it)" } else { "not yet" });
    exit(if ok { 0 } else { 1 });
}

/// Steps numbered 1, 2, 3..., their pages and tests present, and every
/// test file declared in the reference crate (which CI tests). Prints each
/// problem and returns how many there are.
pub(crate) fn check_steps() -> usize {
    let steps = load_steps();
    let manifest = fs::read_to_string(scratch_dir().join("reference").join("Cargo.toml")).unwrap_or_default();
    let mut errors = 0;
    for (i, s) in steps.iter().enumerate() {
        if s.step != i as u32 + 1 {
            println!("scratch step {}: expected number {}", s.step, i + 1);
            errors += 1;
        }
        for f in [&s.statement, &s.solution, &s.test] {
            if !scratch_dir().join(f).exists() {
                println!("scratch step {}: missing course/scratch/{f}", s.step);
                errors += 1;
            }
        }
        if !manifest.contains(&format!("path = \"../{}\"", s.test)) {
            println!("scratch step {}: {} is not a [[test]] of the reference crate", s.step, s.test);
            errors += 1;
        }
    }
    errors
}
