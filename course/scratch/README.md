# Build an OPC UA server from scratch

The [main course](../README.md) works inside the fastua repository: each exercise blanks a function of the real server and you write it again. This track is the other way round. You start from an **empty Cargo project** and build your own server, **miniua**, one feature at a time. After every step you have a server that runs, that a real client can talk to, and that passes the tests of every step so far. Twelve steps later it browses, reads, writes, publishes subscriptions, encrypts with Basic256Sha256 and checks passwords.

miniua is small on purpose (about 3 600 lines with comments, against some 25 000 for fastua): one thread per connection, single-chunk messages, one security policy, a fixed demo address space. Each step ends with a section **Toward fastua** that shows what the real server does differently and why, with links to its code and to the module of the main course that covers it. When you finish, [Toward fastua](toward-fastua.md) maps the rest of the road.

## What you need

- a Rust toolchain (stable) and the build dependencies of the [README](../../README.md): this repository must build, because the tests of every step use the fastua test client to talk to your server;
- to know some Rust. If you do not, read [module R](../modules/R-rust.md) of the main course first; [module 0](../modules/00-foundations.md) gives the basics of bytes, TCP and cryptography that the steps take for granted.

You do not need to know OPC UA: every step explains the part of the specification it implements, with links to the [OPC Foundation reference](https://reference.opcfoundation.org/) (version 1.05).

## How it works

```sh
cargo course scratch new            # creates ../miniua, an empty library crate
# read steps/01-binary-encoding.md, write the code in ../miniua/src
cargo course scratch check 1        # runs the tests of step 1
# ... step 2, 3 ...
cargo course scratch check 5        # runs the tests of steps 1 to 5
cargo course scratch solution 5     # where the solution of step 5 is
```

- `new [DIR]` creates the crate `miniua` in `DIR` (default: `miniua` next to this repository, so that your work is a project of its own; `git init` it if you like). It has no dependency yet, and fastua as a dev-dependency: the tests use its client.
- `check N [DIR]` copies the test files of steps 1 to N from [`tests/`](tests/) into `DIR/tests/` and runs them. They are the same files CI runs against the reference solution. Do not edit the copies: the next `check` overwrites them. Add your own tests in other files.
- Every step lists the **public items** the tests use (a few per step: the encoder, `Config`, `Server`). Everything else, the module layout, the private functions and types, is yours to choose. The statements suggest the layout of the reference solution, which follows fastua's.
- The tests of step N also run the tests of the steps before it: a refactoring that breaks an earlier step shows up at once.

The reference solution is the crate [`reference/`](reference/) (package `miniua`, a member of this workspace: `cargo test -p miniua` runs every step against it). Each solution page explains it function by function.

## Reading a step

Every step page has the same parts:

1. a header table: the sections of the specification, the files you write, the tests, the prerequisites;
2. **what you build** and **learning goals**;
3. **what the specification says**, in plain words;
4. **the public items** the tests call;
5. **tasks**, in the order to write them. Each task has **Why it matters**, **Before you start**, the work itself, **Pitfalls** and, at the end of the step, **Validate** and **When you are done** (something to try by hand);
6. **toward fastua**: how the real server does the same thing, and what it adds.

Every solution page gives the reference code of the step with links to it, then:

- **Approach, step by step**: how to get from the statement to the code;
- **How it works**: the code explained where it matters;
- **Common mistakes**: what a first attempt often gets wrong.

If you are stuck, read the Approach of the solution first, then try again before reading the code.

## The steps

| # | Step | You add | Tests | Statement | Solution |
|---|---|---|---|---|---|
| 1 | UA Binary encoding: the primitive types | `Reader`, `Writer` | 10 | [statement](steps/01-binary-encoding.md) | [solution](solutions/01-binary-encoding.md) |
| 2 | Built-in types | NodeId, Variant, DataValue... and their encoding | 13 | [statement](steps/02-built-in-types.md) | [solution](solutions/02-built-in-types.md) |
| 3 | UA TCP | a listening server, Hello / Acknowledge, Error | 10 | [statement](steps/03-ua-tcp.md) | [solution](solutions/03-ua-tcp.md) |
| 4 | The secure channel | OpenSecureChannel, MSG framing, ServiceFault | 11 | [statement](steps/04-secure-channel.md) | [solution](solutions/04-secure-channel.md) |
| 5 | Discovery | GetEndpoints, FindServers | 3 | [statement](steps/05-discovery.md) | [solution](solutions/05-discovery.md) |
| 6 | Sessions | CreateSession, ActivateSession, CloseSession | 7 | [statement](steps/06-sessions.md) | [solution](solutions/06-sessions.md) |
| 7 | Address space and Browse | nodes, references, Browse, BrowseNext | 8 | [statement](steps/07-address-space-and-browse.md) | [solution](solutions/07-address-space-and-browse.md) |
| 8 | Read | every attribute, timestamps | 7 | [statement](steps/08-read.md) | [solution](solutions/08-read.md) |
| 9 | Write | values, type checks, shared state | 5 | [statement](steps/09-write.md) | [solution](solutions/09-write.md) |
| 10 | Subscriptions | monitored items, Publish, keep-alives | 10 | [statement](steps/10-subscriptions.md) | [solution](solutions/10-subscriptions.md) |
| 11 | Security | Basic256Sha256: certificates, RSA, AES, HMAC | 7 | [statement](steps/11-security.md) | [solution](solutions/11-security.md) |
| 12 | Users | user names and passwords, access rights | 7 | [statement](steps/12-users.md) | [solution](solutions/12-users.md) |
| | [Toward fastua](toward-fastua.md) | what miniua leaves out, and where fastua does it | | | |

Steps 1 and 2 are a library; from step 3 on, `cargo run` in your crate starts a server. From step 5 a generic client such as UaExpert can connect, from step 7 it can browse, from step 8 read.

## The two tracks together

The tracks share the specification and the vocabulary, not the code. Some ways to combine them:

- **This track first**, then the main course: you know every layer from the inside, and the main course shows how fastua makes each one fast (zero-copy decoding, a single `recv` per request, seqlocks, busy polling...).
- **Side by side**: after step N here, do the matching module of the main course (step 1-2 with module 1, 3-4 with module 2, 5-6 with module 5, 7-9 with modules 3, 4 and 6, 10 with module 9, 11 with module 7).
- **Only this track**, if you want to understand OPC UA by building it: the Toward fastua sections are enough to see the rest.

## For maintainers

[`steps.json`](steps.json) lists the steps: number, title, statement, solution and test file. Each test file is also a `[[test]]` of [`reference/Cargo.toml`](reference/Cargo.toml), so `cargo test` (CI) runs every step against the reference solution. `cargo course verify` checks that the pages and tests exist and that each test is declared in the reference crate. The code links of the solution pages (a link whose text is an item name in backquotes and whose target is a source file with a `#L` line) are kept up to date by `cargo course links`, like those of the main course.

When you change the reference crate, keep the public items each step lists, and run `cargo course links` then `cargo course verify`.
