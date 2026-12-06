# Solution — Step 38, running as a service

[Statement](../steps/38-running-as-a-service.md) · Reference code: fastua's [`winservice.rs`](../../../crates/fastua/src/winservice.rs), [`main.rs`](../../../crates/fastua/src/main.rs), [`Dockerfile`](../../../Dockerfile), [`docker-compose.yml`](../../../docker-compose.yml).

## Solution 38.1 — The service commands

[`command`](../../../crates/fastua/src/winservice.rs#L46) · [`describe`](../../../crates/fastua/src/winservice.rs#L79) · [`install`](../../../crates/fastua/src/winservice.rs#L91)

**Approach, step by step:**

1. In `main.rs`, declare the module under `#[cfg(windows)]` and route `service` to it; on other systems `service` fails with a message that points to systemd or Docker.
2. `command` takes the sub-command, then reads `--service-name` wherever it appears and keeps every other argument as a server option; only `install` and `run` accept options.
3. `describe` turns the three Win32 errors an operator meets into sentences.
4. `install` checks the options with the console parser, builds the command line the SCM will run, creates the service, then sets its description and failure actions.

```rust
pub fn command(args: Vec<String>) {
    let mut it = args.into_iter();
    let Some(cmd) = it.next() else { fail(USAGE.into()) };
    let mut name = DEFAULT_NAME.to_string();
    let mut options = Vec::new();
    while let Some(a) = it.next() {
        if a == "--service-name" {
            name = it.next().unwrap_or_else(|| fail(format!("missing value for --service-name\n\n{USAGE}")));
        } else {
            options.push(a);
        }
    }
    if cmd != "install" && cmd != "run" && !options.is_empty() {
        fail(format!("'service {cmd}' takes no server options\n\n{USAGE}"));
    }
    let r = match cmd.as_str() {
        "install" => install(&name, options),
        "uninstall" => uninstall(&name),
        "start" => start(&name),
        "stop" => stop(&name),
        "status" => status(&name),
        "run" => run(name.clone(), options),
        "-h" | "--help" | "help" => {
            println!("{USAGE}");
            Ok(())
        }
        other => fail(format!("unknown service command '{other}'\n\n{USAGE}")),
    };
    if let Err(e) = r {
        fail(format!("service {cmd} {name}: {}", describe(&e)));
    }
}
```

```rust
fn describe(e: &windows_service::Error) -> String {
    match e {
        windows_service::Error::Winapi(io) => match io.raw_os_error() {
            Some(5) => format!("{io} (run from an elevated prompt)"),
            Some(1060) => "the service is not installed".into(),
            Some(1073) => "the service is already installed".into(),
            _ => io.to_string(),
        },
        other => other.to_string(),
    }
}
```

```rust
fn install(name: &str, options: Vec<String>) -> windows_service::Result<()> {
    // Same parser as the console mode: a typo fails now, not at boot.
    super::run(options.clone(), true);
    let exe = std::env::current_exe().map_err(windows_service::Error::Winapi)?;
    let mut launch: Vec<OsString> = vec!["service".into(), "run".into(), "--service-name".into(), name.into()];
    launch.extend(options.into_iter().map(OsString::from));
    let display_name = if name == DEFAULT_NAME { DISPLAY_NAME.to_string() } else { format!("{DISPLAY_NAME} ({name})") };
    let info = ServiceInfo {
        name: name.into(),
        display_name: display_name.into(),
        service_type: ServiceType::OWN_PROCESS,
        start_type: ServiceStartType::AutoStart,
        error_control: ServiceErrorControl::Normal,
        executable_path: exe,
        launch_arguments: launch,
        dependencies: vec![],
        account_name: None, // LocalSystem
        account_password: None,
    };
    let manager = ServiceManager::local_computer(
        None::<&str>,
        ServiceManagerAccess::CONNECT | ServiceManagerAccess::CREATE_SERVICE,
    )?;
    let service = manager.create_service(&info, ServiceAccess::CHANGE_CONFIG | ServiceAccess::START)?;
    service.set_description(DESCRIPTION)?;
    // Restart after 5 s, then 30 s, then every minute; the count resets
    // after a day without failure.
    let restart = |s| ServiceAction { action_type: ServiceActionType::Restart, delay: Duration::from_secs(s) };
    service.update_failure_actions(ServiceFailureActions {
        reset_period: ServiceFailureResetPeriod::After(Duration::from_secs(24 * 3600)),
        reboot_msg: None,
        command: None,
        actions: Some(vec![restart(5), restart(30), restart(60)]),
    })?;
    // Also restart when the server exits with an error (bad configuration
    // after an update, port taken...), not only on a crash.
    service.set_failure_actions_on_non_crash_failures(true)?;
    println!("service '{name}' installed (automatic start); start it with: fastua service start");
    Ok(())
}
```

**How it works:** the SCM stores a full command line: `fastua.exe service run --service-name NAME <options>`. `current_exe` makes the path absolute, whatever folder `install` was run from. `super::run(options.clone(), true)` is step 37's start-up in "check only" mode: it parses the options and returns, or calls `fail` with the same message the console would print; nothing is installed with a typo. The failure actions are stored by the SCM with the service: restart after 5 s, 30 s, then 60 s, counter reset after a day without failure. `set_failure_actions_on_non_crash_failures(true)` extends them to a process that stops with an error status, which is how fastua reports a configuration it cannot load. `--service-name` lets one machine run several instances, each with its own options.

**Common mistakes:** a relative executable path (the SCM starts services in `C:\Windows\System32`); forgetting the non-crash flag (a server that exits 2 is then left stopped until someone notices); asking for `ServiceAccess::all()` when opening a service (an operator who may query status but not delete gets "access denied" for nothing: fastua asks for the rights each command needs).

## Solution 38.2 — The service itself

[`run`](../../../crates/fastua/src/winservice.rs#L205) · [`report`](../../../crates/fastua/src/winservice.rs#L222) · [`service_main`](../../../crates/fastua/src/winservice.rs#L239)

**Approach, step by step:**

1. `run` changes to the folder of the executable, opens the log file, keeps the name and options in `OPTIONS`, then calls `service_dispatcher::start`, which blocks until the service stops.
2. `service_main` registers a control handler that only sends on a channel, installs a panic hook that logs, and reports `Running`.
3. It starts the server on a thread, with the console's `run(options, false)`, waits for the stop signal, and reports `StopPending` then `Stopped`.

```rust
fn run(name: String, options: Vec<String>) -> windows_service::Result<()> {
    // A service starts in C:\Windows\System32: work beside the executable.
    if let Some(dir) = std::env::current_exe().ok().and_then(|p| p.parent().map(PathBuf::from)) {
        let _ = std::env::set_current_dir(dir);
    }
    // Open the log before anything can fail (`run` opening it again is a
    // no-op).
    let log = options.iter().position(|o| o == "--log-file").and_then(|i| options.get(i + 1));
    let log = PathBuf::from(log.map_or(DEFAULT_LOG, String::as_str));
    if let Err(e) = fastua::logging::to_file(&log) {
        fail(format!("cannot open log file {}: {e}", log.display()));
    }
    let _ = OPTIONS.set((name.clone(), options));
    // Blocks until the service stops; fails when not started by the SCM.
    service_dispatcher::start(&name, ffi_service_main)
}
```

```rust
fn report(state: ServiceState, exit: u32) {
    let Some(h) = STATUS.get() else { return };
    let _ = h.set_service_status(ServiceStatus {
        service_type: ServiceType::OWN_PROCESS,
        current_state: state,
        controls_accepted: if state == ServiceState::Running {
            ServiceControlAccept::STOP | ServiceControlAccept::SHUTDOWN
        } else {
            ServiceControlAccept::empty()
        },
        exit_code: ServiceExitCode::Win32(exit),
        checkpoint: 0,
        wait_hint: Duration::from_secs(5),
        process_id: None,
    });
}

fn service_main(_start_args: Vec<OsString>) {
    let Some((name, options)) = OPTIONS.get() else { return };
    // The handler must return promptly (the SCM waits for its answer): it
    // only signals this thread, which reports the stop.
    let (stop_tx, stop_rx) = std::sync::mpsc::channel();
    let handler = move |control| match control {
        ServiceControl::Stop | ServiceControl::Shutdown => {
            let _ = stop_tx.send(());
            ServiceControlHandlerResult::NoError
        }
        ServiceControl::Interrogate => ServiceControlHandlerResult::NoError,
        _ => ServiceControlHandlerResult::NotImplemented,
    };
    let Ok(h) = service_control_handler::register(name, handler) else { return };
    let _ = STATUS.set(h);
    // panic = "abort" in release: log the message before the process dies,
    // the service has no stderr.
    std::panic::set_hook(Box::new(|p| fastua::log!("panic: {p}")));
    report(ServiceState::Running, 0);
    fastua::log!("service '{name}' starting");
    // The server never returns; on a fatal error it exits with code 2 and
    // the SCM applies the restart policy set at install time.
    let options = options.clone();
    std::thread::spawn(move || super::run(options, false));
    let _ = stop_rx.recv();
    fastua::log!("stopping (service control request)");
    report(ServiceState::StopPending, 0);
    report(ServiceState::Stopped, 0);
    // Returning ends the dispatcher, then main: the process exits with the
    // server threads.
}
```

**How it works:** `define_windows_service!` generates an `extern "system"` function with the signature the SCM expects; it calls `service_main` with the start arguments of the SCM, not the command line, which is why the options go through a `OnceLock` set before the dispatcher starts. The control handler runs on a thread of the dispatcher, and the SCM waits for its return: it only sends `()` on the channel. `Running` is reported before the configuration loads: a large address space must not hit the SCM's start timeout. If the server fails at start, `fail` logs the reason and exits the process with status 2 without reporting `Stopped`; the SCM records an unexpected stop and applies the failure actions. On Stop, nothing needs flushing: the history is written every second (step 31) and the certificate store is only read.

**Common mistakes:** doing the stop work in the handler (the SCM waits, then marks the service as not responding); reporting `Stopped` before the dispatcher returns and still doing work (the SCM may start a new instance that cannot bind the port); a panic hook missing in release (`panic = "abort"`, no console: the service vanishes without a word).

## Solution 38.3 — Docker and systemd

fastua's [`Dockerfile`](../../../Dockerfile), in two stages:

```dockerfile
FROM rust:${RUST_VERSION}-slim-bookworm AS build
WORKDIR /src
COPY Cargo.toml Cargo.lock rustfmt.toml ./
COPY crates ./crates
RUN --mount=type=cache,target=/usr/local/cargo/registry \
    --mount=type=cache,target=/src/target \
    cargo build --release --locked --bin fastua \
    && cp target/release/fastua /usr/local/bin/fastua \
    && mkdir -p /out/data/pki /out/data/history

FROM gcr.io/distroless/cc-debian12:nonroot
COPY --from=build /usr/local/bin/fastua /usr/local/bin/fastua
COPY config/machines /config
COPY --from=build --chown=65532:65532 /out/data /data
WORKDIR /data
VOLUME ["/data"]
EXPOSE 4840
ENTRYPOINT ["/usr/local/bin/fastua"]
CMD ["--config", "/config", "--pki", "/data/pki", "--listen", "0.0.0.0:4840"]
```

(The real file also copies the course's workspace members, whose manifests the workspace needs, and accepts a `TARGET_CPU` build argument.) Its [`docker-compose.yml`](../../../docker-compose.yml) mounts the configuration read-only, keeps `/data` in a named volume, sets `restart: unless-stopped` and `init: true`, and passes `--endpoint opc.tcp://${FASTUA_HOST:-localhost}:${FASTUA_PORT:-4840}`.

**How it works:** the cache mounts keep the registry and the `target` directory between builds, so a rebuild after a code change recompiles only the crate (the binary is copied out of the cached directory, which is not part of the image). The `/out/data` folders are created in the build stage because the runtime has no shell to run `mkdir`, and are given to user 65532 so that a new named volume inherits the right owner. `init: true` puts a small init process in front of the server: it forwards `SIGTERM` from `docker stop`, which ends the server at once. The systemd unit of the statement follows the same split: the binary and the read-only configuration are system files, the state is in `/var/lib/miniua`, the only writable path.

**Common mistakes:** `COPY . .` before the build (any change to a document invalidates the build cache); the PKI in the image (a new server certificate at every rebuild, and every client must trust the server again); no `--endpoint` (GetEndpoints returns the container's host name, which clients cannot resolve).

## When you are done — the answer

The new version exits at start with status 2, and its last line names the option: `unknown argument '--old-option'` or `invalid value for ...` (step 37's `fail`).

- **systemd:** `Restart=on-failure` covers a non-zero exit, so the unit restarts every 5 seconds. After 5 starts in 10 seconds (the default start limit) systemd would stop trying; with `RestartSec=5` that limit is never reached, so the unit stays in `activating (auto-restart)`. `systemctl status miniua` shows `status=2` and the last log lines; `journalctl -u miniua` shows the full reason, repeated at each attempt.
- **Docker:** with `restart: unless-stopped` the container restarts with a growing delay (Docker doubles it, from 100 ms up to a minute). `docker compose ps` shows `Restarting (2)`; `docker compose logs fastua` shows the reason.
- **Windows service:** `service run` opens the log file first, then the server thread parses the options and `fail` writes the reason to `logs\fastua.log` before exiting with status 2. The SCM applies the failure actions, which fastua enabled for non-crash failures too: restart after 5 s, then 30 s, then every minute. `fastua service status` shows `starting` or `stopped` between attempts; the Windows event log records each unexpected stop; the reason is in `logs\fastua.log`.

In all three, clients cannot connect, which is visible at once. Rolling back the binary, or fixing the option in the unit, the compose file or (on Windows) with `uninstall` then `install` with the new options, ends the loop. A deployment pipeline that runs the new binary with the production options in a check-only mode before switching would have caught it (Going further of step 37).

## Going further

- Main course: [module 15](../../modules/15-performance-and-operations.md); fastua's [`docs/windows-service.md`](../../../docs/windows-service.md).
- systemd can start a server on a socket it already opened (`ListenStream=` and `sd_listen_fds`): the port is taken before the server starts, and a restart loses no connection attempt. Read how and decide whether it is worth it for an OPC UA server whose clients reconnect anyway.
- Run the service under a dedicated virtual account (`NT SERVICE\fastua`) instead of LocalSystem, and give it rights only on its own folder.
