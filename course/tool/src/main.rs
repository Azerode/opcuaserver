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

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::process::{exit, Command};

mod exercise;
mod harness;
mod links;
mod scan;
mod scratch;

use exercise::{
    blank, cmd_check, cmd_list, cmd_reset, cmd_solution, cmd_start, load, read, standalone_dir, Exercise, STANDALONE,
};
use links::cmd_links;
use scan::{find_fn, parse_target};
use scratch::{check_steps, cmd_scratch};
use std::fs;

pub(crate) const USAGE: &str = "\
Exercise runner of the fastua course.

    cargo course list [MODULE]    exercises (all, or of one module)
    cargo course start ID         blank the functions of exercise ID
                                  (modules R and 0: you write them in a
                                  crate of your own, nothing is blanked)
    cargo course check ID [DIR]   run the tests of exercise ID (modules R
                                  and 0: against your crate in DIR,
                                  default ../intro or ../foundations, or
                                  the current directory when the tool is
                                  installed and run outside the repository)
    cargo course solution ID      print the reference code of exercise ID
    cargo course reset [ID]       put back the code as it was before `start`
                                  (of ID, or all)
    cargo course links [--check]  update (or check) the line numbers of the
                                  code links of the course
    cargo course verify           check the manifest and links (used by CI)

Build-from-scratch track (course/scratch): your own server in your own crate.

    cargo course scratch list               the steps
    cargo course scratch new [DIR]          create the empty crate miniua
                                            (default: ../miniua, next to
                                            the repository)
    cargo course scratch check N [DIR]      copy the tests of step N (and of
                                            the steps before it that still
                                            apply) into the crate, run them
    cargo course scratch bench N [DIR]      from step 13: time your code
                                            against fastua's (release build)
    cargo course scratch bench net [ADDR] [DIR]
                                            time a running server through
                                            the network (default
                                            127.0.0.1:4840) and compare with
                                            the previous run: before / after
    cargo course scratch final [DIR]        step 39: run fastua's own test
                                            suite on your crate
    cargo course scratch solution N         where the solution of step N is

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

fn cmd_verify(ex: &[Exercise]) {
    let errors = check_exercises(ex) + check_tests_exist(ex) + check_steps();
    if errors > 0 {
        fail(format!("{errors} error(s)"));
    }
    cmd_links(true);
    if !blanked_crate_compiles(ex) {
        fail("the crate does not compile with the exercises blanked");
    }
    println!("{} exercises, all targets found, all tests exist, blanked crate compiles", ex.len());
}

/// Unique ids, module and solution files present, every target found.
/// Prints each problem and returns how many there are.
fn check_exercises(ex: &[Exercise]) -> usize {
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
        if let Some(m) = &e.standalone {
            errors += check_standalone(e, m);
        } else if e.targets.is_empty() {
            println!("{}: no target", e.id);
            errors += 1;
        }
    }
    errors
}

/// A module R or 0 exercise: no target in fastua, and each test file is in
/// `course/standalone/<module>/tests` and a `[[test]]` of the reference
/// crate (which CI tests); each `--own` test exists in the reference.
fn check_standalone(e: &Exercise, module: &str) -> usize {
    let dir = standalone_dir(module);
    let manifest = fs::read_to_string(dir.join("reference").join("Cargo.toml")).unwrap_or_default();
    let mut errors = 0;
    if !e.targets.is_empty() {
        println!("{}: a standalone exercise has no target in the repository", e.id);
        errors += 1;
    }
    if !STANDALONE.iter().any(|s| s.0 == module) || e.id.split('.').next() != Some(module) {
        println!("{}: unknown standalone module {module}", e.id);
        errors += 1;
    }
    if e.tests.is_empty() {
        println!("{}: no test", e.id);
        errors += 1;
    }
    for t in &e.tests {
        if let Some(own) = t.strip_prefix("--own ") {
            let (file, name) = own.trim().rsplit_once("::tests::").unwrap_or(("", ""));
            let src = dir.join("reference").join("src").join(format!("{}.rs", file.replace("::", "/")));
            if !fs::read_to_string(&src).is_ok_and(|s| s.contains(&format!("fn {name}()"))) {
                println!("{}: `{t}`: no test {name} in {}", e.id, src.display());
                errors += 1;
            }
            continue;
        }
        if !dir.join("tests").join(format!("{t}.rs")).exists() {
            println!("{}: missing course/standalone/{module}/tests/{t}.rs", e.id);
            errors += 1;
        }
        if !manifest.contains(&format!("path = \"../tests/{t}.rs\"")) {
            println!("{}: {t}.rs is not a [[test]] of course/standalone/{module}/reference/Cargo.toml", e.id);
            errors += 1;
        }
    }
    errors
}

/// Every test filter of an exercise matches at least one test of the crate.
/// Prints each problem and returns how many there are.
fn check_tests_exist(ex: &[Exercise]) -> usize {
    let listed = Command::new("cargo")
        .args(["test", "-p", "fastua", "--", "--list", "--format", "terse"])
        .current_dir(root())
        .output()
        .unwrap_or_else(|e| fail(format!("cargo: {e}")));
    let listed = String::from_utf8_lossy(&listed.stdout);
    let names: Vec<&str> =
        listed.lines().filter(|l| l.ends_with(": test")).map(|l| l.rsplit_once(": ").map_or(l, |x| x.0)).collect();
    let mut errors = 0;
    for e in ex.iter().filter(|e| e.standalone.is_none()) {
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
    errors
}

/// Blanks every exercise, checks that the crate still compiles, then
/// restores the reference code.
fn blanked_crate_compiles(ex: &[Exercise]) -> bool {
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
    ok
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let a: Vec<&str> = args.iter().map(String::as_str).collect();
    let ex = load();
    match a.as_slice() {
        ["list"] => cmd_list(&ex, None),
        ["list", m] => cmd_list(&ex, Some(m)),
        ["start", id] => cmd_start(&ex, id),
        ["check", id] => cmd_check(&ex, id, None),
        ["check", id, dir] => cmd_check(&ex, id, Some(dir)),
        ["solution", id] => cmd_solution(&ex, id),
        ["reset"] => cmd_reset(&ex, None),
        ["reset", id] => cmd_reset(&ex, Some(id)),
        ["links"] => cmd_links(false),
        ["links", "--check"] => cmd_links(true),
        ["verify"] => cmd_verify(&ex),
        ["scratch", rest @ ..] => cmd_scratch(rest),
        [] | ["help" | "-h" | "--help"] => println!("{USAGE}"),
        _ => {
            eprintln!("{USAGE}");
            exit(2)
        }
    }
}

#[cfg(test)]
mod tests {
    use crate::exercise::returns_impl_iterator;
    use crate::links::{locate, parse_link};
    use crate::scan::{find_fn, rfind};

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
