# Windows and the Windows service

## In short

fastua builds and runs on **Windows x86_64** with the same features as on Linux. The same `fastua.exe` runs in a console, or registers itself as a **Windows service**: started at boot, restarted on failure, logging to a file, controlled with `fastua service start|stop|status` or the usual Windows tools (`services.msc`, `sc.exe`, PowerShell `Get-Service`).

Linux stays the reference platform for performance: the Windows port has its own code for sockets and clocks, and the Linux code path is unchanged (see [How it works](#how-it-works)).

## Usage

### Build

On Windows, with the Rust toolchain (MSVC target) installed:

```powershell
cargo build --release
.\target\release\fastua.exe --config config\machines --listen 0.0.0.0:4840
```

CI builds `fastua.exe` on every push (jobs `windows-x86_64` and `windows-aarch64`, artifacts **fastua-windows-x86_64** and **fastua-windows-aarch64**), so you can also download it from the Actions run instead of building it. The binary is self-contained: the C runtime is linked statically (`.cargo/config.toml`), so it needs no Visual C++ redistributable.

### Install the service

Lay out a folder, for example `C:\Program Files\fastua`:

```
C:\Program Files\fastua\
  fastua.exe
  config\machines\       namespace files (default --config)
  pki\                   created at first start (certificate store)
  logs\fastua.log        created at first start
```

Then, from an **elevated** PowerShell or command prompt:

```powershell
cd "C:\Program Files\fastua"
.\fastua.exe service install --listen 0.0.0.0:4840 --endpoint opc.tcp://plc-gateway:4840
.\fastua.exe service start
.\fastua.exe service status        # fastua: running (pid 4242)
```

- Everything after `install` is a normal [server option](configuration.md#command-line-options). The options are checked at install time (a typo is refused immediately) and stored in the service command line.
- **Relative paths resolve against the folder of `fastua.exe`**, not against the folder you typed the command in: the service's working directory is set to the executable's folder at start. `config\machines`, `pki` and `logs\fastua.log` therefore live next to `fastua.exe` unless you give absolute paths.
- The service starts automatically at boot. To change the options, uninstall and install again (or edit the command line with `sc.exe config fastua binPath= ...`).
- Open the port in the firewall if clients connect from other machines:

```powershell
New-NetFirewallRule -DisplayName "fastua OPC UA" -Direction Inbound -Protocol TCP -LocalPort 4840 -Action Allow
```

### Commands

| Command | Effect |
|---|---|
| `fastua service install [options]` | Registers the service (automatic start, restart on failure). |
| `fastua service start` | Starts it and waits until it reports *running* (30 s at most). |
| `fastua service stop` | Stops it and waits until it is stopped. |
| `fastua service status` | Prints the state and the process id. |
| `fastua service uninstall` | Stops the service if needed, then removes it. |
| `--service-name NAME` | Works on service `NAME` instead of `fastua`, to run several instances (each with its own `--listen` port, and preferably its own folder or `--pki` / `--log-file`). |

`fastua service run` is the command line the Service Control Manager starts; it is not meant to be typed (outside of the SCM it fails with *the service process could not connect to the service controller*).

The standard tools work too: `Start-Service fastua`, `Stop-Service fastua`, `Get-Service fastua`, `sc.exe query fastua`, or the *Services* console where the service shows as **fastua OPC UA server**.

### Logs

A service has no console, so it writes the server log to **`logs\fastua.log`** beside `fastua.exe`, or to the file given with `--log-file`. The lines are the ones printed on stderr in console mode (endpoints, loaded namespaces, configuration reloads, connection errors), each prefixed with the Unix time in seconds and milliseconds. When the file reaches 10 MB it is renamed to `fastua.log.1` (replacing the previous one) and a new file is started, so the logs never take more than about 20 MB.

`--log-file` also works in console mode, on Windows and on Linux.

Fatal start errors (configuration directory missing, port already taken, invalid PKI) are written to the log before the process exits.

### Configuration and hot reload

The namespace files work as on Linux ([Configuration](configuration.md#namespace-files)): edit, add or remove a file in `config\machines` and the service picks it up without a restart. Trusting a client certificate is the same as well: move it from `pki\rejected\certs` to `pki\trusted\certs`.

### Restart on failure

The service is installed with failure actions: restart after 5 s, then after 30 s, then every minute, the counter being reset after a day without failure. This also applies when the server exits on an error (for example a port taken at boot), not only on a crash. Change it in the *Recovery* tab of the service's properties if needed.

### Account and permissions

The service runs as **LocalSystem**, which can write the certificate store, the log and the history directory wherever the folder is. The private key file `pki\own\private\fastua.pk8` inherits the folder's permissions: under `C:\Program Files` users can read files by default, so restrict the folder to administrators and SYSTEM if other users log on to the machine:

```powershell
icacls "C:\Program Files\fastua\pki" /inheritance:r /grant:r "SYSTEM:(OI)(CI)F" "Administrators:(OI)(CI)F"
```

To use a less privileged account (for example `NT AUTHORITY\LocalService`), give it write access to `pki`, `logs` (and `--history-dir`) and change it in the *Log On* tab or with `sc.exe config fastua obj= "NT AUTHORITY\LocalService"`.

## How it works

The Windows support lives behind `#[cfg(windows)]`; the Linux build compiles exactly the same code as before for every function on the request path.

| Concern | Linux | Windows |
|---|---|---|
| Non-blocking receive ([`net.rs`](../crates/fastua/src/net.rs)) | `recv(MSG_DONTWAIT)` | `ioctlsocket(FIONREAD)`, then `recv` (a zero-timeout `WSAPoll` is 3 times dearer and sees the data later, see [Performance, Windows wake-up](performance.md#windows-wake-up)) |
| Waiting for data or a timer | `ppoll`, nanoseconds | `WSAPoll`, milliseconds rounded up |
| Timer precision for subscriptions | `PR_SET_TIMERSLACK` 1 ns | `timeBeginPeriod(1)` once, when the first connection drives subscription timers |
| `--busy-poll` | off by default; user-space spin + `SO_BUSY_POLL` | **50 µs by default** (`--busy-poll 0` turns it off); user-space spin only (no `SO_BUSY_POLL`); the adaptive limit follows the idle share of the cores (`GetSystemTimes`) instead of `/proc/loadavg` |
| Wall clock ([`types.rs`](../crates/fastua/src/types.rs)) | `CLOCK_REALTIME(_COARSE)` + epoch shift | `GetSystemTimePreciseAsFileTime` / `GetSystemTimeAsFileTime`: already 100 ns ticks since 1601, the OPC UA DateTime |
| Monotonic clock ([`subscription/mod.rs`](../crates/fastua/src/subscription/mod.rs)) | `CLOCK_MONOTONIC` | `QueryPerformanceCounter` (×100 at the usual 10 MHz, no division) |
| Coarse millisecond clock ([`server.rs`](../crates/fastua/src/server.rs)) | `CLOCK_MONOTONIC_COARSE` | `GetTickCount64` |
| Random bytes | `getrandom` | the system generator through aws-lc-rs |
| Hot reload ([`reload.rs`](../crates/fastua/src/reload.rs)) | inotify | polling of size and modification time every 250 ms |
| Private key file | created with mode `0600` | inherits the folder's ACL (see above) |

The service itself is [`winservice.rs`](../crates/fastua/src/winservice.rs), built on the [`windows-service`](https://crates.io/crates/windows-service) crate. `service install` stores `fastua.exe service run --service-name NAME <options>` as the service command line. At start, `service run` moves to the executable's folder, opens the log file, connects to the Service Control Manager, reports *running* and runs the server with the stored options through the same code as the console mode. A *stop* or *shutdown* request is passed from the control handler to the service thread, which logs a line, reports *stopped* and returns, ending the process; with `--history-dir`, at most the last second of history is lost, as when a Linux process is killed.

[`logging.rs`](../crates/fastua/src/logging.rs) is the sink behind `log!`: stderr by default, a file behind a mutex once `--log-file` is set. Logging is never on the request path.

## Limits

- Built and tested in CI on Windows **x86_64** and **ARM64**; the artifacts are `fastua-windows-x86_64` and `fastua-windows-aarch64`.
- Waking a thread blocked on a socket costs Windows 10 to 25 µs per side on the CI runners (most of it is the processor leaving its idle state), and there is no `SO_BUSY_POLL`. fastua therefore busy-polls each connection for 50 µs by default on Windows (at most cores − 1 connections at once), which catches back-to-back requests; a client that sleeps between requests still pays its own wake-up. Timer waits have a 1 ms granularity, so sampling and publishing intervals below 1 ms are not met accurately unless the spin covers them (`--busy-poll` above the interval). Measured figures side by side with Linux: [Performance, Windows](performance.md#windows).
- On Windows ARM64 the IP stack itself is slow: one TCP `send` takes about 14 µs, so a loopback round trip stays near 20 µs even with busy polling ([Performance, Windows on ARM](performance.md#windows-on-arm-the-tcpip-stack)).
- Hot reload reacts within about 300 ms (polling) instead of 50 ms.
- No Windows Event Log entries: the log is a text file.
- Stopping the service ends the process right away (open connections are closed by the system, clients reconnect).

## Tests

- The CI jobs `windows-x86_64` (`windows-2022`) and `windows-aarch64` (`windows-11-arm`) run `cargo clippy`, the whole `cargo test` suite (unit tests and end-to-end client/server tests over loopback), builds the release binary, then installs the service in a temporary folder, starts it, checks that it answers an OPC UA `Hello` with an `Acknowledge`, that `logs\fastua.log` and `pki` were created beside the executable and that a wrong option is refused at install time, then stops and removes it. They also run `examples/bench` and `examples/win_wakeup` (socket wake-up variants, see [Performance, Windows wake-up](performance.md#windows-wake-up)) and write the results in the run summary.
- The third-party interoperability suites (node-opcua, .NET, open62541, asyncua) run on Linux only; the protocol code is the same on both systems.
