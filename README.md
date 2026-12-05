# fastua — ultra-fast OPC UA server

fastua is an OPC UA server written from scratch in Rust, designed for the lowest possible latency and a minimal footprint. Its address space is described by a directory of JSON files, hot-reloaded on every change. It runs natively on Linux **x86_64** and **aarch64**, and on **Windows x86_64** and **ARM64**, where it can run as a Windows service.

- **Fast**: a Read costs 34 ns in the service layer; a loopback round trip takes 8.5 µs with `--busy-poll`; 1.5 to 3 times lower latency than the open62541 server on the same machine.
- **Complete**: complete namespace 0 of the 1.05 specification, every subscription service, events, history, 37 aggregates, alarms and conditions, RSA and ECC policies, HTTPS and JSON.
- **Verified**: four independent client stacks in CI, the OPC Foundation's reference stack among them. Standard 2017 UA Server profile announced, self-assessed (no CTT certification).

📖 **Full documentation: [docs/](docs/README.md)**

🎓 **Course: [course/](course/README.md)**, 17 modules and 126 exercises to rebuild the server function by function, with separate detailed solutions; modules R (Rust) and 0 (foundations) start from the basics. Or [build your own server from an empty project](course/scratch/README.md): a simple server in 12 steps, then step by step up to fastua.

## Quick start

```bash
cargo build --release
./target/release/fastua --config config/machines --listen 0.0.0.0:4840
```

Or with Docker:

```bash
docker compose up -d --build      # opc.tcp://localhost:4840
```

Or as a Windows service (elevated prompt, in the folder of `fastua.exe`, built with `cargo build --release` or downloaded from the CI artifacts `fastua-windows-x86_64` / `fastua-windows-aarch64`):

```powershell
.\fastua.exe service install --listen 0.0.0.0:4840
.\fastua.exe service start          # logs in logs\fastua.log
```

Details: [Windows and the Windows service](docs/windows-service.md).

A minimal namespace file (`config/machines/my-machine.json`):

```json
{
  "Name": "Machine1",
  "Namespace": "urn:example:machine1",
  "Subscriptions": [
    { "Name": "Process",
      "Items": [
        { "Name": "Level", "NodeId": "s=Level", "Type": "Double", "EURange": [0, 200],
          "Historizing": true, "Alarm": { "High": 170, "HighHigh": 190 } } ] }
  ]
}
```

The variable appears under `Objects/Machine1/Process/Level`, historized, with a limit alarm. The file is picked up 50 ms after it is saved, without a restart. Every option: [Configuration and operation](docs/configuration.md).

## Features

Each row links to the page that explains the feature (usage and internals) and to the part of the OPC UA specification (OPC 10000 / IEC 62541) it implements.

| Feature | What fastua does | Documentation | Specification |
|---|---|---|---|
| UA TCP transport | HEL/ACK/ERR, chunks in both directions, pipelined requests | [Transports](docs/transport.md#ua-tcp-opctcp) | [Part 6 §7.1](https://reference.opcfoundation.org/Core/Part6/v105/docs/7.1), [§6.7](https://reference.opcfoundation.org/Core/Part6/v105/docs/6.7) |
| HTTPS and JSON | opc.https with UA Binary and UA JSON (compact form), TLS client certificates | [Transports](docs/transport.md#https) | [Part 6 §7.4](https://reference.opcfoundation.org/Core/Part6/v105/docs/7.4), [§5.4](https://reference.opcfoundation.org/Core/Part6/v105/docs/5.4) |
| RSA security | Basic256Sha256, Aes128_Sha256_RsaOaep, Aes256_Sha256_RsaPss in Sign and SignAndEncrypt | [Security](docs/security.md#rsa-policies) | [Part 6 §6.7](https://reference.opcfoundation.org/Core/Part6/v105/docs/6.7), [Part 7](https://reference.opcfoundation.org/Core/Part7/v105/docs/) |
| ECC security | nistP256, nistP384, curve25519 with AES-GCM or ChaCha20-Poly1305, SecureChannelEnhancements; deprecated ECC policies optional | [Security](docs/security.md#ecc-policies) | [Part 6 §6.8](https://reference.opcfoundation.org/Core/Part6/v105/docs/6.8) |
| PKI | Chain, CRL, ApplicationUri, trust without restart | [Security](docs/security.md#certificates) | [Part 4 §6.1.3](https://reference.opcfoundation.org/Core/Part4/v105/docs/6.1.3), [Part 12 Annex F](https://reference.opcfoundation.org/GDS/v105/docs/F.1) |
| Users | Anonymous, user name and password (PBKDF2), X.509; read-only or read-write rights | [Security](docs/security.md#users) | [Part 4 §7.41](https://reference.opcfoundation.org/Core/Part4/v105/docs/7.41) |
| Services | GetEndpoints, FindServers, sessions, Read, Write (IndexRange), Browse, BrowseNext, TranslateBrowsePaths, RegisterNodes, Call | [Services](docs/services.md) | [Part 4 §5](https://reference.opcfoundation.org/Core/Part4/v105/docs/5) |
| Address space | Complete namespace 0 (5 477 nodes, 1.05.07) with DataTypeDefinition, Server object, live diagnostics | [Address space](docs/address-space.md) | [Part 3](https://reference.opcfoundation.org/Core/Part3/v105/docs/), [Part 5](https://reference.opcfoundation.org/Core/Part5/v105/docs/) |
| Subscriptions | Every MonitoredItem and Subscription service, absolute and percent deadbands, queues, transfer; intervals down to 0.05 ms; no allocation in steady state | [Subscriptions](docs/subscriptions.md) | [Part 4 §5.13](https://reference.opcfoundation.org/Core/Part4/v105/docs/5.13), [§5.14](https://reference.opcfoundation.org/Core/Part4/v105/docs/5.14), [Part 8](https://reference.opcfoundation.org/Core/Part8/v105/docs/) |
| Events | Complete EventFilter, session and write auditing, configuration events | [Events](docs/events.md) | [Part 4 §7.22.3](https://reference.opcfoundation.org/Core/Part4/v105/docs/7.22.3), [Part 5 §6.4](https://reference.opcfoundation.org/Core/Part5/v105/docs/6.4) |
| History | HistoryRead raw, modified, at time, events; HistoryUpdate; persistence on disk | [History](docs/history.md) | [Part 11](https://reference.opcfoundation.org/Core/Part11/v105/docs/) |
| Aggregates | 37 functions, ReadProcessedDetails and AggregateFilter | [Aggregates](docs/aggregates.md) | [Part 13](https://reference.opcfoundation.org/Core/Part13/v105/docs/) |
| Alarms and conditions | Exclusive limits, OffNormal, dialogs; acknowledgement, confirmation, shelving, suppression, latching, branches, ConditionRefresh | [Alarms](docs/alarms.md) | [Part 9](https://reference.opcfoundation.org/Core/Part9/v105/docs/) |
| Hot reload | inotify, atomic swap, values kept, invalid configuration refused | [Configuration](docs/configuration.md#hot-reload) | — |

## Documentation

| Page | Content |
|---|---|
| [Contents and map of the specification](docs/README.md) | Where to start, which Part of the specification is where |
| [Glossary](docs/glossary.md) | OPC UA basics and vocabulary |
| [Architecture](docs/architecture.md) | Threads, path of a request, value storage, code layout |
| [Configuration and operation](docs/configuration.md) | Namespace files, options, limits, Docker, recipes |
| [Windows and the Windows service](docs/windows-service.md) | Windows build, service install/start/stop, logs, differences with Linux |
| [Performance](docs/performance.md) | Measurements, techniques, comparison with open62541, rejected experiments |
| [Load testing](docs/load-testing.md) | Network benchmark on two machines, endurance (soak), limited CPU / memory and noisy neighbours |
| [Conformance and tests](docs/conformance.md) | Profile, interoperability, what is not implemented, running the tests |

## Tests

```bash
cargo test
cargo clippy --all-targets -- -D warnings
cargo run --release --example bench          # performance measurements
cargo run --release --example netbench -- run host:4840            # latency over a network
cargo run --release --example soak -- run host:4840 --duration 8h  # endurance
```

The interoperability suites (OPC Foundation .NET stack, node-opcua, open62541, asyncua) and the comparison with open62541 run in CI on x86_64 and aarch64; Windows jobs (x86_64 and ARM64) run the test suite and the benchmark and install, start and stop the service; every job also runs short soaks under CPU and memory limits ([Load testing](docs/load-testing.md)) ([`.github/workflows/rust.yml`](.github/workflows/rust.yml)). To run them locally: [Conformance and tests](docs/conformance.md#tests-and-ci).

## License
MIT License

Copyright (c) 2025 Azerode

Permission is hereby granted, free of charge, to any person obtaining a copy
of this software and associated documentation files (the "Software"), to deal
in the Software without restriction, including without limitation the rights
to use, copy, modify, merge, publish, distribute, sublicense, and/or sell
copies of the Software, and to permit persons to whom the Software is
furnished to do so, subject to the following conditions:

The above copyright notice and this permission notice shall be included in all
copies or substantial portions of the Software.

THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR
IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY,
FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE
AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER
LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM,
OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE
SOFTWARE.
