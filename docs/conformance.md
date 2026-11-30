# Conformance and tests

## In short

- fastua announces the **Standard 2017 UA Server** profile in `Server/ServerCapabilities/ServerProfileArray`.
- That conformance is **self-assessed** against [Part 7 (Profiles)](https://reference.opcfoundation.org/Core/Part7/v105/docs/): the server has not been certified with the OPC Foundation's CTT (Compliance Test Tool), which is for members only.
- To make up for it, CI runs **four independent client stacks**, the OPC Foundation's reference .NET stack among them, against the release binary on x86_64 and aarch64, on every change.

## Profiles

### What the specification says

A **profile** ([Part 7 §4](https://reference.opcfoundation.org/Core/Part7/v105/docs/4)) is a named set of *conformance units* (testable features) and other profiles (*facets*). The [Standard 2017 UA Server](https://profiles.opcfoundation.org/UA-Profile/Server/StandardUA2017) profile is the general-purpose server profile: core services, complete namespace 0, subscriptions, methods, security, diagnostics. [profiles.opcfoundation.org](https://profiles.opcfoundation.org/profile/) details each profile.

### Self-assessment

| Area of the Standard 2017 profile | Status | Page |
|---|---|---|
| Discovery, Session, View, Attribute, Method services | Implemented (except NodeManagement and Query, outside the profile) | [Services](services.md) |
| Subscriptions (MonitoredItem and Subscription, every function) | Implemented | [Subscriptions](subscriptions.md) |
| Complete namespace 0 (Opc.Ua.NodeSet2.xml 1.05.07), DataTypeDefinition | Implemented | [Address space](address-space.md) |
| Server object, capabilities, OperationLimits | Implemented | [Address space](address-space.md#server-object) |
| ServerDiagnosticsSummary and diagnostics arrays | Implemented | [Address space](address-space.md#diagnostics) |
| Events and auditing | Implemented | [Events](events.md) |
| Security: recommended RSA policies, PKI, user tokens | Implemented | [Security](security.md) |
| Data Access (AnalogItemType, EURange, percent deadband) | Implemented | [Subscriptions](subscriptions.md#filters) |

Optional facets also implemented:

| Facet | Page |
|---|---|
| Historical access to data and events, updates | [History](history.md) |
| Aggregates (37 functions) | [Aggregates](aggregates.md) |
| Alarms and conditions (limits, OffNormal, acknowledgement, confirmation, shelving, suppression, dialogs, branches, ConditionRefresh) | [Alarms](alarms.md) |
| ECC policies (AEAD 1.05.04+ and deprecated) | [Security](security.md#ecc-policies) |
| HTTPS transport, UA Binary and UA JSON encodings | [Transports](transport.md) |

Audit history: a first audit against the profile found two blockers (incomplete namespace 0, missing ServerDiagnosticsSummary), fixed before announcing StandardUA2017; the optional features found afterwards (write auditing, DataTypeDefinition, event history, persistence, alarm shelving, HTTPS, JSON) have all been added.

## Not implemented

| Feature | Specification | Comment |
|---|---|---|
| NodeManagement (AddNodes…) | [Part 4 §5.8](https://reference.opcfoundation.org/Core/Part4/v105/docs/5.8) | The address space is driven by the configuration files |
| Query | [Part 4 §5.10](https://reference.opcfoundation.org/Core/Part4/v105/docs/5.10) | — |
| Discovery server (LDS, RegisterServer, FindServersOnNetwork) | [Part 12](https://reference.opcfoundation.org/GDS/v105/docs/) | fastua is not an LDS |
| Certificate management through a GDS (push / pull) | [Part 12 §7](https://reference.opcfoundation.org/GDS/v105/docs/7) | Certificates are managed in the `pki/` directories |
| PubSub | Part 14 | — |
| Redundancy | [Part 4 §6.6](https://reference.opcfoundation.org/Core/Part4/v105/docs/6.6) | `RedundancySupport` = None |
| Views | [Part 3](https://reference.opcfoundation.org/Core/Part3/v105/docs/) | — |
| Browsable condition state variables, other alarm types | [Part 9](https://reference.opcfoundation.org/Core/Part9/v105/docs/) | See [Alarms](alarms.md#limits) |
| Annotations, HistoryUpdate of events | [Part 11](https://reference.opcfoundation.org/Core/Part11/v105/docs/) | See [History](history.md#limits) |
| Basic128Rsa15, Basic256 policies | Part 7 | Deprecated by the specification, deliberately absent |

## Interoperability

CI ([`.github/workflows/rust.yml`](../.github/workflows/rust.yml)): each check prints PASS or FAIL; one failure fails the job.

| Client | What it checks |
|---|---|
| [OPC Foundation UA-.NETStandard](https://github.com/OPCFoundation/UA-.NETStandard) 1.5.378 (the reference stack) | GetEndpoints, FindServers; None and every RSA policy in Sign and SignAndEncrypt (multi-chunk responses); user name (wrong password, read-only user, password over None); **opc.https**: session, Read, Browse, subscription; the whole address space browsed (BrowseNext pages sized by MaxBrowseContinuationPoints) and read through the stack's node model (about 4 900 nodes); DataTypeDefinition of every type decoded; type tree; TranslateBrowsePaths; EURange; Write and Read of every built-in type, type mismatch, non-writable attribute; RegisterNodes; data and event items with an OfType where clause; Acknowledge through Call; GetMonitoredItems and argument errors; TransferSubscriptions to a second session; HistoryRead raw, continuation points, processed (Count), at time, events; HistoryUpdate insert. |
| [node-opcua](https://github.com/node-opcua/node-opcua) 2.186 | Discovery; None and every RSA policy and mode; user tokens; the whole address space browsed in pages of 7 references and every mandatory attribute of every node read and strictly decoded (56 000 attributes); DataTypeDefinition; ServerStatus and BuildInfo built from their definitions; inverse browse; TranslateBrowsePaths; Write and Read of every built-in type, IndexRange; RegisterNodes; data changes, audit events, alarm and Acknowledge; GetMonitoredItems; HistoryRead raw, continuation point, processed (Maximum), events. |
| [open62541](https://github.com/open62541/open62541) (master) | Every ECC policy (AEAD and deprecated) in both modes with anonymous, X.509 and user name logins and token renewal ([`open62541_ecc.c`](../crates/fastua/tests/interop/open62541_ecc.c)); None and every RSA policy, user rights, TranslateBrowsePaths, Browse and BrowseNext, Write and Read, RegisterNodes, data and event items, Call, HistoryRead with continuation points ([`open62541_services.c`](../crates/fastua/tests/interop/open62541_services.c)). |
| [asyncua](https://github.com/FreeOpcUa/opcua-asyncio) (Python) | Certificate trust flow (rejected then trusted), RSA policies, 4 096-bit keys, user name and X.509 users, subscriptions with absolute and percent deadbands, hot reload, events and where clauses, history (raw, continuation points, processed), alarms and ConditionRefresh, IndexRange. |

Fixed thanks to these clients: the `Filter` of ReadEventDetails is an EventFilter encoded in place, not an ExtensionObject (node-opcua, .NET); legacy encrypted passwords may carry padding after the secret (.NET); an HTTPS session is no longer tied to a single TLS connection (.NET).

Not covered by a third-party client: the JSON encoding (https-uajson), which none of these stacks implement (covered by fastua's own tests). The ECC policies are checked by open62541 only.

## Tests and CI

```bash
cargo test                                   # unit and end-to-end tests
cargo clippy --all-targets -- -D warnings
```

| File | Content |
|---|---|
| [`tests/end_to_end.rs`](../crates/fastua/tests/end_to_end.rs) | Real server and minimal client: protocol, security, services, reload |
| [`tests/subscriptions.rs`](../crates/fastua/tests/subscriptions.rs) | Subscriptions |
| [`tests/events.rs`](../crates/fastua/tests/events.rs) | Events |
| [`tests/history.rs`](../crates/fastua/tests/history.rs) | History and aggregates |
| [`tests/alarms.rs`](../crates/fastua/tests/alarms.rs) | Alarms and dialogs |
| [`tests/https.rs`](../crates/fastua/tests/https.rs) | HTTPS and JSON |
| [`tests/no_alloc.rs`](../crates/fastua/tests/no_alloc.rs) | No allocation in steady state |
| [`tests/interop`](../crates/fastua/tests/interop) | Interoperability suites |
| [`tests/compare`](../crates/fastua/tests/compare) | Comparison with open62541 |

Run the interoperability suites locally:

```bash
I=crates/fastua/tests/interop B=target/release/fastua
pip install asyncua cryptography
python3 $I/asyncua_interop.py $B config/machines
# open62541 client (built with UA_ENABLE_ENCRYPTION=OPENSSL)
cc $I/open62541_ecc.c -lopen62541 -lssl -lcrypto -o open62541_ecc
$I/open62541_ecc.sh $B config/machines ./open62541_ecc
cc $I/open62541_services.c -lopen62541 -lssl -lcrypto -o open62541_services
$I/serve.sh $B ./open62541_services
# node-opcua (Node.js 22) and the OPC Foundation .NET stack (.NET 8 SDK)
npm ci --prefix $I/node-opcua && $I/serve.sh $B node $I/node-opcua/interop.mjs
dotnet build -c Release -o dotnet-interop $I/dotnet/Interop.csproj
$I/serve.sh $B dotnet dotnet-interop/fastua-interop-dotnet.dll
```

`serve.sh` starts a fresh server (namespace [`tests/interop/config`](../crates/fastua/tests/interop/config/Plant/Plant.json), every default endpoint, HTTPS, users `operator` and `viewer`, event history) and runs the client against it.

CI builds, tests, benchmarks and runs the four interoperability suites natively on x86_64 and aarch64. It also checks that `data/ns0.bin` and `data/types.bin` match the official nodesets.
