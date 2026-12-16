# Configuration and operation

## In short

fastua has no database and no admin interface. Its address space is described by a **directory of JSON files**, one file per namespace. The server watches that directory: adding, editing or removing a file takes effect about 50 ms later, without a restart and without dropping clients. The rest of the behaviour (endpoints, security, users, history) is set by command-line options.

## Startup

```bash
cargo build --release
./target/release/fastua --config config/machines --listen 0.0.0.0:4840
```

At startup the server:

1. opens the certificate store (`--pki`) and creates a self-signed RSA 2048 certificate if there is none, plus one certificate per ECC curve;
2. loads the users file if given (`--users`);
3. reads the configuration directory, builds the address space and logs the namespaces with their index;
4. reads back the persisted history (`--history-dir`) before listening;
5. starts watching the directory, then listens on `--listen` (and `--https-listen`).

The log (on standard error) lists every offered endpoint, every closed connection and every reload.

For a binary tuned to the CPU that runs it:

```bash
RUSTFLAGS="-C target-cpu=native" cargo build --release
```

The CI binaries and the Docker image are built with profile-guided optimisation (PGO), which needs the `llvm-tools` component (and valgrind on x86, see [performance](performance.md#build)):

```bash
rustup component add llvm-tools
profile=$(crates/fastua/tools/pgo.sh /tmp/fastua-pgo | tail -n 1)   # instrumented build + training, ~3 min
RUSTFLAGS="-Cprofile-use=$profile" cargo build --release
```

## Namespace files

Every `*.json` file in the directory, searched recursively, describes **one namespace**:

```json
{
  "Name": "Machine1",
  "Namespace": "urn:example:machine1",
  "Subscriptions": [
    { "Name": "Process",
      "Items": [
        { "Name": "Counter", "NodeId": "i=1000", "Type": "Int32" },
        { "Name": "Level", "NodeId": "s=Level", "Type": "Double",
          "EURange": { "Low": 0, "High": 200 },
          "Historizing": true, "HistoryCapacity": 50000,
          "Alarm": { "HighHigh": 190, "High": 170, "Low": 20, "Deadband": 2, "Severity": 700 } },
        { "Name": "Door", "NodeId": "s=Door", "Type": "Boolean", "Writable": true,
          "Alarm": { "Normal": false, "Message": "Door open" } },
        { "Name": "Restart", "NodeId": "s=Restart", "Type": "Int32",
          "Dialog": { "Prompt": "Restart?", "Options": ["Yes", "No"], "Default": 1, "Ok": 0, "Cancel": 1 } }
      ] }
  ]
}
```

Variables appear in the address space under `Objects/<Name>/<group>/<item>`: one folder per file, one folder per group, one variable per item.

### File level

| Field | Required | Description |
|---|---|---|
| `Namespace` | yes | Namespace URI. The server assigns it an index (published in `Server/NamespaceArray`) and keeps it stable for the life of the process, even if the file disappears and comes back. |
| `Name` | no | Name of the root folder under `Objects`. Defaults to the URI. |
| `Subscriptions` (or `Groups`) | no | List of variable groups. The name `Subscriptions` comes from the repository's original format; these are **not** OPC UA subscriptions. |

### Group level

| Field | Description |
|---|---|
| `Name` | Name of the folder (FolderType) holding the variables. |
| `Items` | List of variables. |

### Variable level (item)

| Field | Default | Description | Specification |
|---|---|---|---|
| `Name` | — | BrowseName and DisplayName of the variable. | [Part 3 §5.6](https://reference.opcfoundation.org/Core/Part3/v105/docs/5.6) |
| `NodeId` | — | Identifier: `i=` (numeric), `s=` (string), `g=` (GUID) or `b=` (base64 ByteString). An `ns=` prefix is **ignored**: the server assigns the namespace index. | [Part 3 §8.2](https://reference.opcfoundation.org/Core/Part3/v105/docs/8.2) |
| `Type` | — | Boolean, SByte, Byte, Int16, UInt16, Int32, UInt32, Int64, UInt64, Float, Double, String, DateTime, Guid, ByteString. The `System.` prefix (original format) and a few aliases (`int`, `long`, `Single`, `byte[]`…) are accepted. | [Part 3 §8](https://reference.opcfoundation.org/Core/Part3/v105/docs/8) |
| `Writable` | `true` | Sets the write bit of the `AccessLevel` attribute. A user without write rights sees `UserAccessLevel` without that bit. | [Part 3 §5.6](https://reference.opcfoundation.org/Core/Part3/v105/docs/5.6) |
| `EURange` | none | Numeric types only: `{"Low": 0, "High": 100}` or `[0, 100]`. The variable becomes an **AnalogItemType** with an `EURange` property (a `Range` structure), which enables percent deadbands. | [Part 8 §5.3.2](https://reference.opcfoundation.org/Core/Part8/v105/docs/5.3.2) |
| `Historizing` | `false` | Records every write for HistoryRead. See [History](history.md). | [Part 11 §5](https://reference.opcfoundation.org/Core/Part11/v105/docs/5) |
| `HistoryCapacity` | 10 000 | Number of values kept (strictly positive). | — |
| `Alarm` | none | Limit or off-normal alarm. See below and [Alarms](alarms.md). | [Part 9 §5.8](https://reference.opcfoundation.org/Core/Part9/v105/docs/5.8) |
| `Dialog` | none | Operator dialog (exclusive with `Alarm`). See [Alarms](alarms.md#dialogs). | [Part 9 §5.6](https://reference.opcfoundation.org/Core/Part9/v105/docs/5.6) |

### `Alarm` field

An alarm has **either limits** (exclusive limit alarm, on a numeric type) **or a normal value** (off-normal alarm, on a Boolean or a number), never both.

| Field | Default | Description |
|---|---|---|
| `LowLow`, `Low`, `High`, `HighHigh` | — | Limits, any subset, ordered `LowLow ≤ Low ≤ High ≤ HighHigh`. |
| `Deadband` | 0 | Hysteresis: a limit state is left only once the value is `Deadband` back on the normal side. |
| `Normal` | — | Normal value (Boolean or number of the variable's type). Any other value activates the alarm. |
| `Severity` | 500 | Event severity, 1 to 1000. |
| `Message` | generated | Prefix of the events' `Message` field, followed by the state (`Tank level: High`, `Tank level: back to normal`). Without `Message`, the text is built from the variable name (`Level High limit`, `Door off normal`). |
| `MaxTimeShelved` | no limit | Longest timed shelving, in milliseconds. |
| `Latching` | `false` | Latching alarm: it stays active until an explicit `Reset`. |

### `Dialog` field

On a **signed** numeric variable (SByte, Int16, Int32, Int64, Float, Double). A negative value means "question pending".

| Field | Default | Description |
|---|---|---|
| `Prompt` | — | Question asked to the operator. |
| `Options` | — | Possible answers (non-empty list). |
| `Default` | 0 | Index of the default answer. |
| `Ok`, `Cancel` | -1 (none) | Indexes of the "OK" and "Cancel" answers. |
| `Severity` | 500 | Event severity. |

### Configuration errors

An invalid file (bad JSON, unknown type, unordered limits, `Alarm` and `Dialog` together…) **rejects the whole reload**: the previous configuration stays in service, the error is logged and a `SystemEventType` event of severity 700 carrying the message is raised on the Server object. At startup, an invalid configuration stops the server from starting.

## Hot reload

- Linux: inotify on the directory and its subdirectories; other systems: modification time polling.
- After the last event, the server waits for **50 ms of quiet** (editors and `cp` often write a file in several steps), re-reads the whole directory and builds a new address space on the side.
- The new address space is published by an **atomic pointer swap**. Running requests finish on the old one; none waits.
- A variable that keeps its NodeId and type keeps its value, history and alarm state. MonitoredItems follow it; a removed node reports `BadNodeIdUnknown` to them.
- A `BaseModelChangeEventType` event (severity 100) announces every successful reload, so that clients know they must browse the address space again (model change events of [Part 3](https://reference.opcfoundation.org/Core/Part3/v105/docs/)).

How it works inside: [Architecture](architecture.md#hot-reload).

## Command-line options

`fastua --help` lists them all.

### Network and identity

| Option | Default | Effect |
|---|---|---|
| `--config DIR` | `config/machines` | Directory of namespace files, watched. |
| `--listen ADDR:PORT` | `0.0.0.0:4840` | opc.tcp listen address. |
| `--endpoint URL` | `opc.tcp://<hostname>:<port>` | URL advertised to clients. It must be the address clients actually use (important behind NAT or in a container). |
| `--application-uri URI` | `urn:<hostname>:fastua` | ApplicationUri of the server, also in its certificate. |
| `--https-listen ADDR:PORT` | off | Adds the HTTPS transport (`opc.https`). See [Transports](transport.md#https). |
| `--https-endpoint URL` | `opc.https://<hostname>:<port>` | Advertised HTTPS URL. |
| `--https-client-certs off\|optional\|required` | `optional` | TLS client certificates. |

### Security and users

| Option | Default | Effect |
|---|---|---|
| `--endpoints LIST` | all but the deprecated ones | Comma-separated endpoints to offer. See the list in [Security](security.md#endpoints). `default` stands for the default list (`default,ecc-nistp256-encrypt` adds one deprecated endpoint). |
| `--pki DIR` | `pki` | Certificate store. |
| `--users FILE` | none | Enables user name and password login. |
| `--anonymous off\|read\|write` | `read` | Rights of anonymous users (`off` refuses anonymous). |
| `--x509-users read\|write` | `write` | Rights of users authenticated by certificate. |
| `--trust-all-clients` | off | Accepts any client certificate. **Development only.** |

### Subscriptions and performance

| Option | Default | Effect |
|---|---|---|
| `--min-publishing-interval MS` | 1 | Fastest accepted publishing interval (at least 0.05 ms). |
| `--min-sampling-interval MS` | 1 | Fastest accepted sampling interval (at least 0.05 ms). |
| `--busy-poll US` | off (Windows: 50) | Each connection spins on its socket for `US` µs before sleeping. Lowest latency, at the cost of busy cores. See [Performance](performance.md#adaptive-busy-polling). |
| `--busy-poll-threads N` | cores − 1 | Maximum number of connections spinning at once. |

### History and diagnostics

| Option | Default | Effect |
|---|---|---|
| `--history-dir DIR` | off | Persists the history of historized variables (written every second). |
| `--event-history N` | 0 | Keeps the last N events for HistoryRead on the Server object. |
| `--session-diagnostics` | off | Counts requests per session and per service (`SessionDiagnosticsArray`, `EnabledFlag` true). |
| `--log-file FILE` | stderr | Appends the log to FILE (parent directory created), renamed to `FILE.1` at 10 MB. The Windows service defaults to `logs\fastua.log` beside `fastua.exe`. |

### Subcommand

`echo -n 's3cret' | fastua hash-password` prints the PBKDF2 hash of a password for the users file ([Security](security.md#users)).

On Windows, `fastua service install|uninstall|start|stop|status [--service-name NAME] [options]` manages the Windows service ([Windows and the Windows service](windows-service.md)).

## Internal limits

These values are set in `Limits` ([`server.rs`](../crates/fastua/src/server.rs)) and published in `Server/ServerCapabilities` ([Part 5 §6.3.2](https://reference.opcfoundation.org/Core/Part5/v105/docs/6.3.2)):

| Limit | Value |
|---|---|
| Chunk size (send and receive) | 65 535 bytes |
| Largest reassembled message | 16 MiB |
| Largest number of chunks per message | 4 096 |
| Sessions | 100 |
| Operations per request (Read, Write, Browse…) | 10 000 |
| Browse continuation points per session | 16 |
| References per Browse result | 1 000 |
| Session timeout | 10 s to 1 h |
| Channel token lifetime | 10 s to 1 h |
| Delay between TCP connect and HEL | 10 s |
| Subscriptions per session | 100 |
| MonitoredItems per subscription | 100 000 |
| Queued Publish requests per session | 32 |
| Messages kept for Republish per subscription | 64 |
| Largest MonitoredItem queue | 10 000 |
| Notifications per Publish | 100 000 |

## Docker

One command builds the image and starts the server on port 4840:

```bash
docker compose up -d --build
docker compose logs -f          # endpoints and connections
docker compose down             # stop (the certificate store is kept)
```

Clients connect to `opc.tcp://localhost:4840`. The image is a multi-stage build: the release binary (same LTO profile) on `gcr.io/distroless/cc-debian12:nonroot`, about 12 MB compressed, no shell, non-root user.

- `config/machines` is mounted read-only on `/config`: editing, adding or removing a file on the host is picked up without a restart.
- The `fastua-data` volume (`/data`) keeps the server certificate, the accepted and rejected client certificates (`/data/pki`) and the history (`/data/history`, with `--history-dir /data/history`).
- The advertised endpoint must be the address clients use, not the container's hostname. Set `FASTUA_HOST` (and `FASTUA_PORT` for another host port), for example `FASTUA_HOST=192.168.1.20 docker compose up -d`.
- Other options go in the `command:` list of `docker-compose.yml`, which replaces the image's default arguments.
- `docker build --build-arg TARGET_CPU=native -t fastua .` builds a binary tuned to the build machine's CPU, to run on that machine only.
- The image's binary is built with PGO (an instrumented build runs the benchmark first, about 4 minutes more); `--build-arg PGO=0` builds it in one plain pass.

Without Compose:

```bash
docker build -t fastua .
docker run -d -p 4840:4840 -v "$PWD/config/machines:/config:ro" -v fastua-data:/data fastua \
  --config /config --pki /data/pki --endpoint opc.tcp://localhost:4840
```

## Recipes

**Trust a new secure client.** On its first attempt its certificate is rejected and copied into `pki/rejected/certs/`. Move the file into `pki/trusted/certs/`: the server re-reads the directory on the next connection, without a restart ([Security](security.md#certificates)).

**Allow only encrypted, authenticated connections.**

```bash
fastua --endpoints aes256-encrypt,ecc-nistp256-aesgcm-encrypt --anonymous off --users users.json
```

**Lowest latency on a dedicated machine.**

```bash
taskset -c 2-3 fastua --busy-poll 200 --min-publishing-interval 0.1 --min-sampling-interval 0.1
```

**History that survives restarts, with event history.**

```bash
fastua --history-dir /var/lib/fastua/history --event-history 10000
```
