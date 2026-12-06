# Step 38 — Running as a service

A server in production is not started by hand: a **supervisor** starts it at boot, restarts it when it fails, collects its log and stops it cleanly. On Linux that is systemd, or a container runtime with a Docker image; on Windows, the Service Control Manager. This step makes your binary a good citizen of all three: the Windows service mode of fastua (`src/winservice.rs`), its Docker image, and a systemd unit. On every system the same rules hold, and the tests check them: paths that resolve where the supervisor says, a server identity and a history that survive a restart, an exit status that tells the supervisor something went wrong.

| | |
|---|---|
| **Specification** | none: deployment. What OPC UA asks of it: a stable ApplicationInstanceCertificate across restarts (Part 4 §6.1, clients trust it once), a stable endpoint URL (step 22), history that is not lost (Part 11, step 31) |
| **You write** | `src/winservice.rs` and the `service` sub-command of `src/main.rs`; a `Dockerfile`; a systemd unit `miniua.service` |
| **Tests** | [`tests/step38.rs`](../tests/step38.rs) · `cargo course scratch check 38` (the Windows tests run on Windows only) |
| **Benchmark** | [`bench/step38.rs`](../bench/step38.rs) · `cargo course scratch bench 38` |
| **Solution** | [solutions/38-running-as-a-service.md](../solutions/38-running-as-a-service.md) · reference code: fastua's [`winservice.rs`](../../../crates/fastua/src/winservice.rs), [`Dockerfile`](../../../Dockerfile), [`docker-compose.yml`](../../../docker-compose.yml), [`docs/windows-service.md`](../../../docs/windows-service.md) |
| **Prerequisite** | step 37 |
| **Main course** | [module 15](../../modules/15-performance-and-operations.md) |

## What you build

```text
# Windows, elevated prompt
miniua service install --config C:\opcua\config --listen 0.0.0.0:4840
miniua service start | status | stop | uninstall      [--service-name NAME]

# Docker
docker build -t miniua . && docker run -p 4840:4840 -v miniua-data:/data miniua

# systemd
sudo cp miniua.service /etc/systemd/system/ && sudo systemctl enable --now miniua
```

## Learning goals

- **Operations:** what a supervisor needs from a server (a foreground process, a log on stderr or in a file, an exit status, a prompt stop); where state lives (the certificate store and the history: on a volume, never in the image); restart policies (systemd `Restart=on-failure`, Docker `restart: unless-stopped`, the SCM failure actions) and why they must also cover a clean exit with an error status; least privilege (a dedicated user, a read-only configuration, a distroless image without a shell).
- **Rust:** a crate that compiles a module on one OS only (`#[cfg(windows)] mod winservice;` and a `[target.'cfg(windows)'.dependencies]` section); the `windows-service` crate (the Service Control Manager API: `ServiceManager`, `define_windows_service!`, a control handler that must answer at once); `OnceLock` to hand data to a callback the OS calls; `std::env::current_exe` and `set_current_dir`; a static CRT build for a binary without DLL dependencies.
- **Performance:** how long a restart keeps clients waiting (the process start, the PKI, the configuration, the history read back from disk: about 13 ms for 1 000 historized variables and 100 000 values); a release build with fat LTO and one codegen unit (step 13) in the image; the image size (a distroless runtime of ~25 MB instead of a full distribution).

## Before you start

`cargo course scratch check 37` passes. Read fastua's [`docs/windows-service.md`](../../../docs/windows-service.md) and the Docker section of [`docs/configuration.md`](../../../docs/configuration.md).

## 1. What a supervisor expects

### 1.1 The common rules

| Rule | Why | How fastua does it |
|---|---|---|
| Run in the foreground | the supervisor tracks the process it started | `serve` never returns; no daemonising, no fork |
| Log to stderr, or to a file when there is no console | `journalctl` and `docker logs` read stderr; a Windows service has none | `log!` (step 37); the service defaults to `logs\fastua.log` |
| Exit non-zero on a fatal error | the supervisor applies its restart policy and shows the failure | `fail` exits 2 (step 37) |
| Keep state on a volume | an image or a reinstall must not change the server's certificate | `--pki` and `--history-dir` point to `/data` in Docker |
| Resolve relative paths in a known place | systemd's `WorkingDirectory`, Docker's `WORKDIR`; a service starts in `C:\Windows\System32` | the service changes to the folder of the executable |
| Stop promptly | systemd waits 90 s then kills; the SCM expects an answer within seconds | nothing to flush: the history is written every second (step 31) |

### 1.2 Windows services

A service is a program registered in the Service Control Manager with a command line, a start type and an account. When the SCM starts it, the program must call `StartServiceCtrlDispatcher` (the `service_dispatcher::start` of the crate) within 30 seconds; the dispatcher calls the service's main function on a new thread, which registers a **control handler** and reports `Running`. When the SCM sends Stop, the handler must return at once; the service reports `StopPending`, then `Stopped`, and exits.

fastua registers its own command line: `fastua.exe service run --service-name NAME <the server options given at install>`. `install` checks those options with the console parser first (step 37's `run(options, true)`): a typo fails at install time, not at boot. It sets automatic start, the LocalSystem account, and failure actions: restart after 5 s, 30 s, then every minute, **also when the server exits with an error** (`set_failure_actions_on_non_crash_failures`), since a bad configuration after an update is the common case.

### 1.3 Docker

fastua's `Dockerfile` has two stages. The **build** stage compiles the release binary with the workspace profile. The **runtime** stage is `gcr.io/distroless/cc-debian12:nonroot`: glibc and libgcc, no shell, no package manager, user 65532. The configuration is copied to `/config` (and usually replaced by a read-only bind mount), the writable state lives in the `/data` volume (`--pki /data/pki`), the port 4840 is exposed. `docker-compose.yml` sets `restart: unless-stopped` and the **endpoint URL** clients use (`--endpoint opc.tcp://<host>:<port>`): inside a container the host name is the container's, which clients cannot reach.

### 1.4 systemd

```ini
[Unit]
Description=miniua OPC UA server
After=network-online.target
Wants=network-online.target

[Service]
User=miniua
WorkingDirectory=/var/lib/miniua
ExecStart=/usr/local/bin/miniua --config /etc/miniua/machines --pki /var/lib/miniua/pki --history-dir /var/lib/miniua/history
Restart=on-failure
RestartSec=5
NoNewPrivileges=yes
ProtectSystem=strict
ProtectHome=yes
ReadWritePaths=/var/lib/miniua
LimitNOFILE=65536

[Install]
WantedBy=multi-user.target
```

`Restart=on-failure` restarts on a non-zero exit too. `ProtectSystem=strict` makes the whole file system read-only for the server but `ReadWritePaths`; the configuration in `/etc/miniua` stays readable, and inotify still sees its changes (step 36). The log goes to the journal: `journalctl -u miniua`.

## 2. The Rust you need

### 2.1 A module for one OS

```rust
mod cli;
#[cfg(windows)]
mod winservice;
// in main: Some("service") => { #[cfg(windows)] winservice::command(args); #[cfg(not(windows))] fail("...") }
```

```toml
[target.'cfg(windows)'.dependencies]
windows-service = "0.8"
```

On Linux and macOS the module and its dependency do not exist; `service` prints that it is a Windows feature and exits 2.

### 2.2 Handing data to an OS callback

`define_windows_service!(ffi_service_main, service_main)` generates the `extern "system"` function the SCM calls; it has no way to pass your options. fastua stores them in a `static OPTIONS: OnceLock<(String, Vec<String>)>` before starting the dispatcher, and `service_main` reads them. The control handler is a closure that only sends on a channel: the thread that waits on the channel reports the state changes.

## 3. Performance: what to expect

| Measure (`bench/step38.rs`, in process) | fastua, dev VM |
|---|---|
| restart: PKI, configuration of 1 000 historized variables, 100 000 history values, bind | ~13 ms |

The process start itself adds a few milliseconds (more for the first start of a Docker container). A supervisor's restart delay (5 s in the unit above and in the SCM actions) dominates: it is there on purpose, so that a server that fails at once does not restart in a tight loop.

## 4. Tasks

### Task 38.1 — The service commands ★★☆

**How to proceed:** `command` (the sub-command, `--service-name`, the server options for `install` and `run` only), `describe` (access denied → "run from an elevated prompt", 1060 → "the service is not installed", 1073 → "already installed"), `install` (§1.2), `open`, `wait_for` (up to 30 s), `uninstall` (stop first), `start`, `stop`, `status`.

**Pitfalls:** installing with a relative executable path (use `current_exe`); storing options without checking them (the service fails at each boot with a typo nobody sees until the plant calls).

### Task 38.2 — The service itself ★★★

**How to proceed:** `run` (change to the executable's folder, open the log file before anything can fail, keep the options in `OPTIONS`, `service_dispatcher::start`), `report`, `service_main` (register the handler, a panic hook that logs, report Running, start the server on a thread, wait for the stop signal, report StopPending then Stopped).

**Pitfalls:** doing the stop work inside the control handler (the SCM waits for the handler: it must return immediately); reporting Running after the server has loaded (the SCM times out on a large configuration: report Running first; a failed start exits 2 and the failure actions apply).

### Task 38.3 — Docker and systemd ★☆☆

**How to proceed:** write a `Dockerfile` for your crate after fastua's (two stages, a cache mount for the registry and the target directory, a distroless runtime, `/config` and `/data`), a `docker-compose.yml` with the endpoint URL and the restart policy, and the systemd unit of §1.4. Try them: `docker compose up`, connect a client, `docker compose restart`, check the certificate did not change.

**Pitfalls:** the certificate store inside the image (a new certificate at every rebuild: every client must trust the server again); `--endpoint` left to its default in a container (clients get `opc.tcp://<container id>:4840` from GetEndpoints and cannot connect).

### Validate

```sh
cargo course scratch check 38
```

On Windows, run it from an elevated prompt to include the install, start, stop and remove test.

### Measure

`cargo course scratch bench 38`. Then time `docker compose restart` until a client reads a value again, and compare.

### When you are done

After an upgrade the server fails at start because a new version rejects an option the old one accepted. Describe what happens under systemd (with the unit above), under Docker (with fastua's compose file) and as a Windows service installed by fastua, and how the operator finds the reason in each case. (Answer in the solution.)

## 5. Next

Step 39: measuring and proving. The benchmarks, the load and endurance tests, interoperability with other OPC UA stacks, and the CI that runs them on Linux, macOS and Windows.
