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
    /// The steps whose tests `check` runs for this step: by default every
    /// step up to this one. From step 13 the codec and types of part 1 are
    /// replaced, so only the network tests of part 1 still apply.
    pub(crate) runs: Vec<u32>,
    /// The benchmark of the step (from step 13), relative to `course/scratch`.
    pub(crate) bench: Option<String>,
}

/// The last step of part 1 (miniua); later steps build fastua.
const PART1: u32 = 12;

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
            runs: match e["runs"].as_array() {
                Some(a) => a.iter().filter_map(|n| n.as_u64()).map(|n| n as u32).collect(),
                None => (1..=e["step"].as_u64().unwrap_or(0) as u32).collect(),
            },
            bench: e["bench"].as_str().map(str::to_string),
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
        ["final"] => cmd_final(&crate_dir(None)),
        ["final", dir] => cmd_final(&crate_dir(Some(dir))),
        ["bench", "net"] => cmd_bench_net(None, &crate_dir(None)),
        ["bench", "net", addr] => cmd_bench_net(Some(addr), &crate_dir(None)),
        ["bench", "net", addr, dir] => cmd_bench_net(Some(addr), &crate_dir(Some(dir))),
        ["bench", n] => cmd_bench(&steps, get(&steps, n), &crate_dir(None)),
        ["bench", n, dir] => cmd_bench(&steps, get(&steps, n), &crate_dir(Some(dir))),
        ["solution", n] => {
            let n = get(&steps, n);
            let s = steps.iter().find(|s| s.step == n).unwrap();
            println!("Step {n}: {}", s.title);
            println!("Explanation and code: course/scratch/{}", s.solution);
            if n <= PART1 {
                println!("The whole reference crate: course/scratch/reference (cargo test -p miniua)");
            } else {
                println!("The reference is fastua itself: crates/fastua/src (tests: cargo test -p miniua-fast)");
            }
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

fn need_crate(dir: &Path) {
    if !dir.join("Cargo.toml").exists() {
        fail(format!("no crate in {} (create it with `cargo course scratch new`)", dir.display()));
    }
}

fn copy(src: &Path, dst: &Path) {
    if let Some(parent) = dst.parent() {
        fs::create_dir_all(parent).unwrap_or_else(|e| fail(format!("{}: {e}", parent.display())));
    }
    fs::copy(src, dst).unwrap_or_else(|e| fail(format!("{}: {e}", src.display())));
}

/// Copies the tests of step `n`, and of the earlier steps it still runs,
/// into the crate and runs them.
fn cmd_check(steps: &[Step], n: u32, dir: &Path) {
    need_crate(dir);
    let tests = dir.join("tests");
    let mut args = vec!["test".to_string(), "--manifest-path".into(), dir.join("Cargo.toml").display().to_string()];
    let runs = &steps.iter().find(|s| s.step == n).unwrap().runs;
    for s in steps.iter().filter(|s| runs.contains(&s.step)) {
        let name = Path::new(&s.test).file_name().unwrap();
        copy(&scratch_dir().join(&s.test), &tests.join(name));
        args.push("--test".into());
        args.push(Path::new(&s.test).file_stem().unwrap().to_string_lossy().into_owned());
    }
    println!("$ cargo {}", args.join(" "));
    let ok = Command::new("cargo").args(&args).status().is_ok_and(|s| s.success());
    let with = if runs.len() > 1 { " (with the earlier steps that still apply)" } else { "" };
    println!("\nStep {n}: {}", if ok { format!("PASSED{with}") } else { "not yet".into() });
    exit(if ok { 0 } else { 1 });
}

/// The final check of step 39: fastua's own integration tests
/// (`crates/fastua/tests/*.rs`), rewritten for your crate, copied to
/// `tests/fastua_<name>.rs` and run. They use the test client too: your
/// crate needs a `client` module (fastua's, copied at step 39, or yours
/// after part 8).
fn cmd_final(dir: &Path) {
    need_crate(dir);
    let src = root().join("crates").join("fastua").join("tests");
    let entries = fs::read_dir(&src).unwrap_or_else(|e| fail(format!("{}: {e}", src.display())));
    let mut files: Vec<PathBuf> =
        entries.filter_map(|e| e.ok().map(|e| e.path())).filter(|p| p.extension().is_some_and(|x| x == "rs")).collect();
    files.sort();
    let mut args = vec!["test".to_string(), "--manifest-path".into(), dir.join("Cargo.toml").display().to_string()];
    for f in &files {
        let text = fs::read_to_string(f).unwrap_or_else(|e| fail(format!("{}: {e}", f.display())));
        let name = format!("fastua_{}", f.file_stem().unwrap().to_string_lossy());
        let dst = dir.join("tests").join(format!("{name}.rs"));
        if let Some(parent) = dst.parent() {
            fs::create_dir_all(parent).unwrap_or_else(|e| fail(format!("{}: {e}", parent.display())));
        }
        fs::write(&dst, for_your_crate(&text)).unwrap_or_else(|e| fail(format!("{}: {e}", dst.display())));
        args.push("--test".into());
        args.push(name);
    }
    println!("$ cargo {}", args.join(" "));
    let ok = Command::new("cargo").args(&args).status().is_ok_and(|s| s.success());
    let verdict = if ok { "PASSED" } else { "not yet" };
    println!("\nfastua's test suite ({} files) on your crate: {verdict}", files.len());
    exit(if ok { 0 } else { 1 });
}

/// fastua's test code with the crate paths renamed: every `fastua::` that
/// starts a path becomes `miniua::`. Strings such as `urn:fastua:test-client`
/// or `fastua.der` (names the server chooses, not Rust paths) stay.
pub(crate) fn for_your_crate(src: &str) -> String {
    let mut out = String::with_capacity(src.len());
    let mut rest = src;
    while let Some(i) = rest.find("fastua::") {
        let starts_path = !rest[..i].ends_with(|c: char| c.is_alphanumeric() || c == '_');
        out.push_str(&rest[..i]);
        out.push_str(if starts_path { "miniua::" } else { "fastua::" });
        rest = &rest[i + "fastua::".len()..];
    }
    out.push_str(rest);
    out
}

/// Copies the benchmark of step `n` (and the shared harness) into the
/// crate's examples and runs it in release mode.
fn cmd_bench(steps: &[Step], n: u32, dir: &Path) {
    need_crate(dir);
    let Some(bench) = &steps.iter().find(|s| s.step == n).unwrap().bench else {
        fail(format!("step {n} has no benchmark (they start at step 13)"))
    };
    let name = Path::new(bench).file_stem().unwrap().to_string_lossy().into_owned();
    copy(&scratch_dir().join(bench), &dir.join("examples").join(format!("{name}.rs")));
    copy_harness(dir);
    run_example(dir, &name, &[]);
}

/// The network benchmark: a server must already be listening at `addr`.
/// The results of each run are kept in the crate's target directory, so
/// the next run prints them next to its own: before / after.
fn cmd_bench_net(addr: Option<&str>, dir: &Path) {
    need_crate(dir);
    copy(&scratch_dir().join("bench").join("net.rs"), &dir.join("examples").join("net.rs"));
    copy_harness(dir);
    let history = dir.join("target").join("course-bench").join("net.txt");
    let history = history.display().to_string();
    run_example(dir, "net", &[addr.unwrap_or("127.0.0.1:4840"), &history]);
}

fn copy_harness(dir: &Path) {
    let src = scratch_dir().join("bench").join("common").join("mod.rs");
    copy(&src, &dir.join("examples").join("common").join("mod.rs"));
}

fn run_example(dir: &Path, name: &str, extra: &[&str]) {
    let manifest = dir.join("Cargo.toml").display().to_string();
    let mut args = vec!["run", "--release", "--quiet", "--manifest-path", &manifest, "--example", name];
    if !extra.is_empty() {
        args.push("--");
        args.extend(extra);
    }
    println!("$ cargo {}", args.join(" "));
    let ok = Command::new("cargo").args(&args).status().is_ok_and(|s| s.success());
    exit(if ok { 0 } else { 1 });
}

/// Steps numbered 1, 2, 3..., their pages and tests present, and every
/// test file declared in the reference crate (which CI tests). Prints each
/// problem and returns how many there are.
pub(crate) fn check_steps() -> usize {
    let steps = load_steps();
    let part1 = fs::read_to_string(scratch_dir().join("reference").join("Cargo.toml")).unwrap_or_default();
    let fast = fs::read_to_string(scratch_dir().join("fast").join("Cargo.toml")).unwrap_or_default();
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
        // Part 1 is tested against miniua (reference/), parts 2 to 8
        // against fastua's sources (fast/).
        let (manifest, crate_name) = if s.step <= PART1 { (&part1, "reference") } else { (&fast, "fast") };
        if !manifest.contains(&format!("path = \"../{}\"", s.test)) {
            println!("scratch step {}: {} is not a [[test]] of {crate_name}/Cargo.toml", s.step, s.test);
            errors += 1;
        }
        if let Some(b) = &s.bench {
            if !scratch_dir().join(b).exists() {
                println!("scratch step {}: missing course/scratch/{b}", s.step);
                errors += 1;
            }
            if !fast.contains(&format!("path = \"../{b}\"")) {
                println!("scratch step {}: {b} is not an [[example]] of fast/Cargo.toml", s.step);
                errors += 1;
            }
        }
        if !s.runs.contains(&s.step) || s.runs.iter().any(|&r| r == 0 || r > s.step) {
            println!("scratch step {}: `runs` must hold the step itself and only earlier steps", s.step);
            errors += 1;
        }
    }
    errors + check_coverage(&steps)
}

/// Every source file of fastua is built by some step: its statement names
/// it (`src/<path>`, in a link or in the "You write" line).
fn check_coverage(steps: &[Step]) -> usize {
    let statements: String =
        steps.iter().map(|s| fs::read_to_string(scratch_dir().join(&s.statement)).unwrap_or_default()).collect();
    let src = root().join("crates").join("fastua").join("src");
    let mut files = Vec::new();
    collect_rs(&src, &mut files);
    let mut errors = 0;
    for f in files {
        let rel = f.strip_prefix(&src).unwrap().to_string_lossy().replace('\\', "/");
        if !statements.contains(&format!("src/{rel}")) {
            println!("scratch: no step statement names crates/fastua/src/{rel}");
            errors += 1;
        }
    }
    errors
}

fn collect_rs(dir: &Path, out: &mut Vec<PathBuf>) {
    let Ok(entries) = fs::read_dir(dir) else { return };
    for e in entries.flatten() {
        let p = e.path();
        if p.is_dir() {
            collect_rs(&p, out);
        } else if p.extension().is_some_and(|x| x == "rs") {
            out.push(p);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::for_your_crate;

    #[test]
    fn renames_paths_only() {
        let src = "use fastua::client::Client;\nlet r = fastua::codec::Reader::new(b);\n\
                   let uri = \"urn:fastua:test-client\"; my_fastua::x; f(\"pki/fastua.der\");";
        let out = for_your_crate(src);
        assert_eq!(
            out,
            "use miniua::client::Client;\nlet r = miniua::codec::Reader::new(b);\n\
             let uri = \"urn:fastua:test-client\"; my_fastua::x; f(\"pki/fastua.der\");"
        );
    }
}
