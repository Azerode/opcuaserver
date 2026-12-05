# fastua course: build an OPC UA server

This course turns the fastua repository into a guided rebuild of an OPC UA server in Rust. Each module explains one part of the specification and how fastua implements it, then asks you to rewrite the functions that do it. The repository's own tests check your work, and the reference solution of every exercise is the repository's code.

- **17 modules, 126 exercises**, from an introduction to Rust and a module of foundations for beginners, through the binary encoding, to alarms, aggregates and busy polling.
- **Statements and solutions are separate**: each module has a statement page in [`modules/`](modules/) and a solution page in [`solutions/`](solutions/), with the reference code, a detailed explanation, and links to the code.
- **Everything is checked**: every exercise names the tests that validate it, and CI checks that the exercise list, the targets and the code links stay in line with the code.

**Prefer to start from an empty project?** [Build an OPC UA server from scratch](scratch/README.md) is the other way round: part 1 goes from `cargo new` to miniua, a simple server with subscriptions, Basic256Sha256 and user logins (12 steps); parts 2 to 8 turn the same project into the whole of fastua, step by step. Each step ends with a server that runs and passes its tests (`cargo course scratch`), and links the modules of this course that cover the same code.

## Before you start

You need:

- a recent stable Rust toolchain and the build dependencies of the [README](../README.md);
- to know how to program, in any language. If you do not know Rust, start with [module R, Rust for this course](modules/R-rust.md): it teaches the Rust the course uses (ownership, enums, `Result`, traits, iterators, threads) with the repository's own code and eight exercises, so you do not need to read a book first.

You do not need to know OPC UA, networking or cryptography. [Module 0, Foundations](modules/00-foundations.md) gives what the other modules take for granted: reading bytes (hexadecimal, little-endian, UTF-8, base64), TCP and threads, the building blocks of cryptography, OPC UA in ten minutes and a map of the code, with five warm-up exercises. Together with the [Glossary and OPC UA primer](../docs/glossary.md), it is enough to start module 1. Each module then links the sections of the specification it covers (the [OPC Foundation reference](https://reference.opcfoundation.org/), version 1.05).

## How an exercise works

```sh
cargo course list 9         # exercises of module 9
cargo course start 9.3      # replaces the functions of 9.3 with todo!()
# ... read the statement in course/modules/09-subscriptions.md, write the code ...
cargo course check 9.3      # runs the tests that validate 9.3
cargo course solution 9.3   # prints the reference code
cargo course reset 9.3      # puts the original code back
```

`cargo course` is an alias (in [`.cargo/config.toml`](../.cargo/config.toml)) for the runner in [`course/tool`](tool/src/main.rs), a small Rust program of the workspace: the course needs nothing but cargo.

`start` replaces the **body** of each listed function with `todo!()`: signatures, types, constants and the rest of the file stay, so the crate still compiles and you work inside the real code base, with its helpers. It keeps a copy of each file in `target/course-backup`, and `reset` puts it back (or the committed version). `reset` restores whole files, so it also undoes other exercises started in the same files; finish or reset one exercise before starting another in the same file.

`check` runs the tests listed under "Validate" in the statement (on that line, a bare test name such as `codec::tests::data_value_roundtrip` is one more filter for the same `cargo test` command; `check` runs them all for you). While a function is still `todo!()`, the tests that reach it fail; when they all pass, the exercise is done. Then compare with the solution page: the explanation often discusses choices (an ordering, an allocation avoided, an edge case of the specification) that the tests do not force.

Some exercises are easier with the documentation open: each module links the page of [`docs/`](../docs/README.md) it builds on.

## Reading a module

Every module page has the same structure:

1. a header table: the sections of the specification, the source files, the documentation page, the exercises and the prerequisite modules;
2. **learning goals**;
3. **what the specification says**: the rules, in plain words, with links to the specification;
4. **how fastua does it**: the design, with links to the code;
5. **exercises**, starting with a table that maps each concept of the module to the exercises that practise it. Each exercise gives the functions to write, a difficulty (★☆☆ to ★★★), the file and the statement, then always in the same order:
   - **Why it matters**: what this code does in the server and what breaks if it is wrong;
   - **Before you start**: the sections, types and helpers to read first;
   - **How to proceed** (the larger exercises): the order in which to write and test the parts;
   - **Pitfalls**: the mistakes that are easy to make and hard to see;
   - **When you are done** (some exercises): a check to do by hand;
   - **Validate**: the tests that `cargo course check` runs;
6. **going further**: open questions with no single answer, for discussion or further work.

Every solution page gives, for each exercise, links to the functions in the repository, the reference code, then:

- **Approach, step by step**: how to get from the statement to the code, in the order you would write it;
- **How it works**: the code explained where it matters: why it is written this way, which rule of the specification each branch implements, which test checks what;
- **Common mistakes**: what a first attempt often gets wrong, and why it is wrong.

If you are stuck, read only the Approach first and try again before looking at the code.

## The modules

| # | Module | Exercises | Prerequisite | Statements | Solutions |
|---|---|---|---|---|---|
| R | Rust for this course | 11 | programming in another language | [statements](modules/R-rust.md) | [solutions](solutions/R-rust.md) |
| 0 | Foundations: Rust, bytes, networking, cryptography, OPC UA | 5 | R (or some Rust) | [statements](modules/00-foundations.md) | [solutions](solutions/00-foundations.md) |
| 1 | UA Binary encoding | 6 | 0 (or equivalent knowledge) | [statements](modules/01-binary-encoding.md) | [solutions](solutions/01-binary-encoding.md) |
| 2 | UA TCP, secure channel framing and chunks | 7 | 1 | [statements](modules/02-ua-tcp.md) | [solutions](solutions/02-ua-tcp.md) |
| 3 | Configuration and address space | 8 | 1 | [statements](modules/03-address-space.md) | [solutions](solutions/03-address-space.md) |
| 4 | Values and hot reload | 6 | 1, 3 | [statements](modules/04-values-and-reload.md) | [solutions](solutions/04-values-and-reload.md) |
| 5 | Service dispatch, discovery and sessions | 7 | 1, 2 | [statements](modules/05-sessions.md) | [solutions](solutions/05-sessions.md) |
| 6 | Attribute and View services | 6 | 3, 4, 5 | [statements](modules/06-attribute-and-view.md) | [solutions](solutions/06-attribute-and-view.md) |
| 7 | Security: RSA policies and certificates | 8 | 2 | [statements](modules/07-security-rsa-pki.md) | [solutions](solutions/07-security-rsa-pki.md) |
| 8 | Security: elliptic curve policies | 11 | 2, 5, 7 | [statements](modules/08-security-ecc.md) | [solutions](solutions/08-security-ecc.md) |
| 9 | Subscriptions and monitored items | 10 | 4, 5 | [statements](modules/09-subscriptions.md) | [solutions](solutions/09-subscriptions.md) |
| 10 | Events and methods | 7 | 9 | [statements](modules/10-events-and-methods.md) | [solutions](solutions/10-events-and-methods.md) |
| 11 | Historical data and persistence | 7 | 4, 6 | [statements](modules/11-history.md) | [solutions](solutions/11-history.md) |
| 12 | Aggregates | 7 | 9, 11 | [statements](modules/12-aggregates.md) | [solutions](solutions/12-aggregates.md) |
| 13 | Alarms and conditions | 7 | 10 | [statements](modules/13-alarms.md) | [solutions](solutions/13-alarms.md) |
| 14 | HTTPS and the JSON encoding | 8 | 2, 3, 9 | [statements](modules/14-https-and-json.md) | [solutions](solutions/14-https-and-json.md) |
| 15 | Performance and operations | 5 | 3, 9 | [statements](modules/15-performance-and-operations.md) | [solutions](solutions/15-performance-and-operations.md) |

### Suggested paths

- **New to Rust**: module R first, then module 0.
- **New to OPC UA, networking or cryptography**: module 0 first, then any path below.
- **The core server** (a client can connect, browse, read and write): modules 1 to 6.
- **Secure communication**: add modules 7 and 8.
- **Live data**: add module 9, then 10 and 13 for events and alarms.
- **Process history**: add modules 11 and 12.
- **Web clients**: module 14 after the core.
- **Performance work**: module 15 at any point after 9, then the [Performance](../docs/performance.md) page.

## For maintainers

The exercises are listed in [`exercises.json`](exercises.json): an id, a title, the statement and solution pages, the functions to blank (`path::Type::function`) and the test filters (`--lib module::tests::name` or `--test file name`). Statements and solutions link to functions and types with the item's name as link text and a `#L<line>` anchor on the source file; `cargo course links` rewrites the line numbers after the code moves.

`cargo course verify` (run by CI) checks that every target function exists, that every test filter names an existing test, that the code links point to the right lines, and that the crate still compiles with every exercise blanked at once. When you rename, move or delete a function or a test, run `links` and `verify`, and update the course where they fail.
