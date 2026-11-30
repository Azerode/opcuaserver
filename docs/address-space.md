# Address space

## In short

The address space is what a client sees when it browses the server. It holds:

- the complete **namespace 0** of the specification: the 5 477 nodes of `Opc.Ua.NodeSet2.xml` 1.05.07 (object, variable, data and reference types, the `Server` object…), so that any generic client finds the types it expects;
- the **Server object** with live values: state, capabilities, limits, diagnostics;
- the **configured variables**, one tree per namespace file;
- the **conditions** (alarms and dialogs) attached to those variables.

## What the specification says

- [Part 3](https://reference.opcfoundation.org/Core/Part3/v105/docs/) defines the meta-model: node classes ([§5](https://reference.opcfoundation.org/Core/Part3/v105/docs/5)), attributes, references and their type hierarchy, DataTypes ([§5.8.3](https://reference.opcfoundation.org/Core/Part3/v105/docs/5.8.3)) and their `DataTypeDefinition` attribute.
- [Part 5](https://reference.opcfoundation.org/Core/Part5/v105/docs/) defines the standard content of namespace 0, including `ServerType` ([§6.3.1](https://reference.opcfoundation.org/Core/Part5/v105/docs/6.3.1)), `ServerCapabilitiesType` ([§6.3.2](https://reference.opcfoundation.org/Core/Part5/v105/docs/6.3.2)), `OperationLimitsType` ([§6.3.11](https://reference.opcfoundation.org/Core/Part5/v105/docs/6.3.11)) and the `Server` object itself ([§8.3](https://reference.opcfoundation.org/Core/Part5/v105/docs/8.3)).
- [Part 8](https://reference.opcfoundation.org/Core/Part8/v105/docs/5.3.2) defines `AnalogItemType` and its `EURange` property.

## Layout

```
Root
├── Objects
│   ├── Server                         (i=2253, standard object, event notifier)
│   │   ├── ServerStatus               (state, time, BuildInfo)
│   │   ├── NamespaceArray
│   │   ├── ServerCapabilities         (limits, profiles, aggregate functions)
│   │   ├── ServerDiagnostics          (counters, sessions, subscriptions)
│   │   ├── HistoryServerCapabilities
│   │   ├── ServerRedundancy, Auditing…
│   │   └── GetMonitoredItems(), ResendData()
│   └── <Name>                         (one folder per namespace file)
│       └── <group>                    (one folder per group)
│           ├── <item>                 (variable: BaseDataVariableType or AnalogItemType)
│           │   └── HasCondition → <item>Alarm / <item>Dialog
│           └── …
├── Types                              (ObjectTypes, VariableTypes, DataTypes, ReferenceTypes)
└── Views
```

### NodeIds of configured nodes

| Node | NodeId |
|---|---|
| Root folder of a file | `ns=<ns>;s=__folder/<Name>` |
| Group folder | `ns=<ns>;s=__folder/<Name>/<group>` |
| Variable | the one from the file (`i=`, `s=`, `g=`, `b=`) in the file's namespace |
| Alarm condition | `ns=<ns>;s=__alarm/<variable NodeId>` |
| ShelvingState of the alarm | `ns=<ns>;s=__alarm/<NodeId>/ShelvingState` |

The index `<ns>` is assigned by the server in order of appearance of the URIs and stays stable for the life of the process. A client should resolve it through `NamespaceArray` (or use `nsu=` in JSON) rather than hard-code it.

### Variable attributes

| Attribute | Value |
|---|---|
| `DataType` | configured type (`Type`) |
| `ValueRank` | scalar |
| `AccessLevel` | `CurrentRead`, plus `CurrentWrite` if `Writable`, plus `HistoryRead` (and `HistoryWrite` if writable) if `Historizing` |
| `UserAccessLevel` | `AccessLevel` restricted by the rights of the session's user |
| `Historizing` | value of `Historizing` |
| `MinimumSamplingInterval` | 0 (the value can be sampled as fast as the client asks, within `--min-sampling-interval`) |
| `Value` | current value, with status and source and server timestamps |

Only the `Value` attribute is writable with Write; writing another attribute returns `BadNotWritable` (or `BadAttributeIdInvalid` for an attribute that does not exist).

## Namespace 0

### What fastua does

- The nodes fastua serves live values for (ServerStatus, capabilities, history, alarms…) are created first; the rest of the official nodeset is then **merged**: missing nodes and references are added, and a node keeps one type definition and one supertype.
- Every DataType carries its **DataTypeDefinition** attribute (StructureDefinition or EnumDefinition, 1.04+), so generic clients can decode structures without the deprecated type dictionaries.
- Standard methods fastua does not implement have `Executable = false`, so that clients do not call them in vain.
- The Server object announces the `http://opcfoundation.org/UA-Profile/Server/StandardUA2017` profile in `ServerCapabilities/ServerProfileArray` ([Conformance](conformance.md)).

### How it works

- [`tools/gen_ns0.py`](../crates/fastua/tools/gen_ns0.py) compiles the nodeset into `data/ns0.bin` (attributes, static values in UA Binary, references) and [`ns0_ref_types.rs`](../crates/fastua/src/ns0_ref_types.rs) (the reference type hierarchy). The binary embeds the table: no file to ship.
- Cost: about 2 ms per address space build, 1.2 MB of binary, **nothing per request**. Namespace 0 always gets a direct lookup table (130 KB).
- CI regenerates the tables from the tagged nodeset (`UA-1.05.07-2026-07-30`) and fails if they differ. To move to a newer nodeset, change `NODESET_TAG` in the script and run it.

## Server object

| Element | Content |
|---|---|
| `ServerStatus` | `State` (Running), `StartTime`, `CurrentTime`, `SecondsTillShutdown`, `ShutdownReason`, `BuildInfo` (ProductUri, ManufacturerName, ProductName, SoftwareVersion, BuildNumber, BuildDate) |
| `NamespaceArray` | Namespace URIs, the index being the position |
| `ServerCapabilities` | `ServerProfileArray`, `LocaleIdArray`, `MinSupportedSampleRate`, `MaxBrowseContinuationPoints`, `MaxHistoryContinuationPoints`, `MaxArrayLength`, `MaxStringLength`, `MaxByteStringLength`, the 1.05 limits (`MaxSessions`, `MaxSubscriptions`, `MaxMonitoredItems`, `MaxSubscriptionsPerSession`, `MaxMonitoredItemsPerSubscription`, `MaxMonitoredItemsQueueSize`…), `OperationLimits` (`MaxNodesPerRead`, `MaxNodesPerWrite`, `MaxNodesPerBrowse`, `MaxNodesPerMethodCall`, `MaxMonitoredItemsPerCall`, `MaxNodesPerHistoryReadData`…), `AggregateFunctions`, `ModellingRules` |
| `HistoryServerCapabilities` | History access and update capabilities (see [History](history.md)) |
| `ServerDiagnostics` | `ServerDiagnosticsSummary`, `SessionsDiagnosticsSummary/SessionDiagnosticsArray` and `SessionSecurityDiagnosticsArray`, `SubscriptionDiagnosticsArray`, `EnabledFlag` (see below) |
| `ServerRedundancy` | `RedundancySupport` = None |
| `Auditing` | `true`: the server raises audit events ([Events](events.md)) |
| `GetMonitoredItems`, `ResendData` | Implemented methods (see [Subscriptions](subscriptions.md#server-object-methods)) |

The published limits come from the server's `Limits` structure ([Configuration](configuration.md#internal-limits)).

## Diagnostics

### What the specification says

`ServerDiagnosticsSummaryType` and the session and subscription diagnostics arrays are defined in [Part 5 §6.3](https://reference.opcfoundation.org/Core/Part5/v105/docs/6.3). They let a monitoring tool know a server's load and errors.

### What fastua does

**ServerDiagnosticsSummary** is always live, with its twelve counters: current and cumulated sessions and subscriptions, rejected and security-rejected sessions (failed CreateSession or ActivateSession), rejected requests (any other ServiceFault), session timeouts.

**SessionDiagnosticsArray**, **SessionSecurityDiagnosticsArray** and **SubscriptionDiagnosticsArray** are encoded when read, from the live sessions: client description, endpoint, timeouts, connection and last contact times, number of subscriptions, MonitoredItems and queued Publish requests, identity history, security policy and mode, client certificate, encoding and transport profile; and for each subscription its parameters, keep-alive and lifetime counters, unacknowledged messages, item counts and next sequence number.

The **request counters** (total, errors, unauthorized, and one per service) are kept only with `--session-diagnostics`, which sets `EnabledFlag` to true. Counters the server does not track (republish, transfer, late publish) are 0.

### How it works

[`diagnostics.rs`](../crates/fastua/src/diagnostics.rs): plain relaxed atomics, changed only when a session or subscription starts or ends, or when a request is rejected, **never on a successful Read, Write or Publish**. With `--session-diagnostics`, each request costs two relaxed atomic adds on its session's counters (a cold path, skipped by one branch otherwise).

## Limits

- Configured variables are scalars; no configurable arrays or structures.
- No NodeManagement (AddNodes, DeleteNodes…): the address space changes through the configuration files.
- The state variables of conditions (ActiveState, AckedState…) are not browsable nodes: their values travel in the events ([Alarms](alarms.md#limits)).
- No views (`Views` is empty).

## Tests

- [`tests/end_to_end.rs`](../crates/fastua/tests/end_to_end.rs): browsing, attribute reads, diagnostics.
- node-opcua browses the whole address space in pages of 7 references and reads and strictly decodes every mandatory attribute of every node (56 000 attributes); the .NET stack browses and reads about 4 900 nodes and decodes the DataTypeDefinition of every type ([Conformance](conformance.md)).
