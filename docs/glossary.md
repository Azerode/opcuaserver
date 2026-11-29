# Glossary and OPC UA primer

This page recalls the OPC UA notions needed to read the rest of the documentation. It does not replace [Part 1 (Overview and Concepts)](https://reference.opcfoundation.org/Core/Part1/v105/docs/) of the specification, but it is enough to follow along.

## OPC UA in one minute

OPC UA (Open Platform Communications Unified Architecture) is a standard for exchanging industrial data. A **server** exposes an **address space**: a graph of **nodes** (machines, sensors, variables, methods, types) linked by **references**. A **client** connects, browses that graph, reads and writes values, calls methods and subscribes to changes and events.

The exchanges go through standard **services** (Part 4), carried in binary over TCP or over HTTPS (Part 6), and protected by a **secure channel** (Part 2, Part 6). fastua is a server: it only answers clients.

```mermaid
flowchart LR
    C[OPC UA client] -- "HEL / ACK" --> T[TCP connection]
    T -- "OpenSecureChannel" --> SC[SecureChannel<br/>encryption, signatures]
    SC -- "CreateSession / ActivateSession" --> S[Session<br/>user, rights]
    S -- "Read, Write, Browse, Call,<br/>CreateSubscription, Publish…" --> AS[(Address space)]
```

## Vocabulary

| Term | Meaning | Specification |
|---|---|---|
| **Node** | Element of the address space. It has a class (NodeClass), attributes and references. | [Part 3 §4](https://reference.opcfoundation.org/Core/Part3/v105/docs/4) |
| **NodeClass** | Kind of node: Object, Variable, Method, ObjectType, VariableType, ReferenceType, DataType, View. | [Part 3 §5](https://reference.opcfoundation.org/Core/Part3/v105/docs/5) |
| **NodeId** | Unique identifier of a node: a namespace index and a numeric (`i=`), string (`s=`), GUID (`g=`) or opaque (`b=`) identifier. Example: `ns=2;s=Level`. | [Part 3 §8.2](https://reference.opcfoundation.org/Core/Part3/v105/docs/8.2) |
| **Namespace** | Naming scope identified by a URI. Its **index** (the `ns=`) is assigned by the server and published in `NamespaceArray`. Namespace 0 is the specification's. | [Part 3 §8.2](https://reference.opcfoundation.org/Core/Part3/v105/docs/8.2) |
| **Attribute** | Property of a node: `NodeId`, `BrowseName`, `DisplayName`, `Value`, `DataType`, `AccessLevel`, `Historizing`… Read with the Read service. | [Part 3 §5](https://reference.opcfoundation.org/Core/Part3/v105/docs/5) |
| **Reference** | Typed link between two nodes (`Organizes`, `HasComponent`, `HasProperty`, `HasTypeDefinition`, `HasCondition`…). The Browse service follows them. | [Part 3 §4](https://reference.opcfoundation.org/Core/Part3/v105/docs/4) |
| **DataValue** | Value of a variable with its **StatusCode** (quality) and its source and server timestamps. | [Part 4 §7.11](https://reference.opcfoundation.org/Core/Part4/v105/docs/7.11) |
| **StatusCode** | 32-bit result code: `Good…`, `Uncertain…` or `Bad…` (for example `BadUserAccessDenied`). | [Part 4 §7 (StatusCode)](https://reference.opcfoundation.org/Core/Part4/v105/docs/7) |
| **Endpoint** | Access point offered by the server: a URL, a SecurityPolicy, a security mode and the accepted user tokens. The client picks one after GetEndpoints. | [Part 4 §7.14](https://reference.opcfoundation.org/Core/Part4/v105/docs/7.14) |
| **SecurityPolicy** | Set of cryptographic algorithms (for example Basic256Sha256 or ECC_nistP256_AesGcm). | [Part 7](https://reference.opcfoundation.org/Core/Part7/v105/docs/) |
| **MessageSecurityMode** | `None` (clear text), `Sign` (signed) or `SignAndEncrypt` (signed and encrypted). | [Part 4 §7 (MessageSecurityMode)](https://reference.opcfoundation.org/Core/Part4/v105/docs/7) |
| **SecureChannel** | Secure communication channel opened by `OpenSecureChannel`, with symmetric keys renewed periodically (security token). | [Part 4 §5.6](https://reference.opcfoundation.org/Core/Part4/v105/docs/5.6), [Part 6 §6.7](https://reference.opcfoundation.org/Core/Part6/v105/docs/6.7) |
| **Session** | Application context of an authenticated client (user identity, subscriptions). It survives the loss of a channel and can be reactivated on another one. | [Part 4 §5.7](https://reference.opcfoundation.org/Core/Part4/v105/docs/5.7) |
| **Subscription** | Groups MonitoredItems and sends their notifications at its **publishing interval**, in answer to the client's Publish requests. | [Part 4 §5.14](https://reference.opcfoundation.org/Core/Part4/v105/docs/5.14) |
| **MonitoredItem** | Monitoring of an attribute (usually `Value`) or of the events of a node, with a **sampling interval**, a filter and a queue. | [Part 4 §5.13](https://reference.opcfoundation.org/Core/Part4/v105/docs/5.13) |
| **Deadband** | Change threshold below which a change is not reported (absolute, or as a percentage of the EURange). | [Part 4 §7.22.2](https://reference.opcfoundation.org/Core/Part4/v105/docs/7.22.2) |
| **Event** | One-off notification (audit, alarm, model change) carrying the fields defined by its type (BaseEventType and subtypes). | [Part 3](https://reference.opcfoundation.org/Core/Part3/v105/docs/), [Part 5](https://reference.opcfoundation.org/Core/Part5/v105/docs/) |
| **EventFilter** | Filter of an event MonitoredItem: *select clauses* (wanted fields) and *where clause* (condition). | [Part 4 §7.22.3](https://reference.opcfoundation.org/Core/Part4/v105/docs/7.22.3) |
| **Condition / Alarm** | State object (active, acknowledged, confirmed…) that raises events on every state change. | [Part 9](https://reference.opcfoundation.org/Core/Part9/v105/docs/) |
| **Historizing** | A historized variable keeps its past values, readable with HistoryRead. | [Part 11](https://reference.opcfoundation.org/Core/Part11/v105/docs/) |
| **Aggregate** | Computation over a time interval of the history (average, minimum, duration in good state…). | [Part 13](https://reference.opcfoundation.org/Core/Part13/v105/docs/) |
| **Profile / Facet** | Named set of features an application declares it supports (ServerProfileArray). | [Part 7](https://reference.opcfoundation.org/Core/Part7/v105/docs/) |
| **CTT** | The OPC Foundation's Compliance Test Tool, the official certification tool (members only). | [Conformance](conformance.md) |
| **PKI** | Certificate infrastructure: trusted certificates, intermediate authorities, revocation lists (CRL). | [Part 4 §6.1](https://reference.opcfoundation.org/Core/Part4/v105/docs/6.1), [Part 12 Annex F](https://reference.opcfoundation.org/GDS/v105/docs/F.1) |

## fastua terms

| Term | Meaning |
|---|---|
| **Snapshot** | Immutable version of the address space, rebuilt on each configuration reload and published by an atomic pointer swap. See [Architecture](architecture.md#hot-reload). |
| **Value cell (ValueCell)** | Memory slot holding the current value of a variable, protected by a *seqlock*. See [Architecture](architecture.md#value-storage). |
| **Seqlock** | Sequence lock: the writer bumps a counter before and after writing, the reader retries if the counter moved. Reads never block and never write to shared memory. |
| **Busy-poll** | Mode where a connection thread spins on its socket for a few microseconds instead of sleeping, removing the scheduler wake-up time. See [Performance](performance.md#adaptive-busy-polling). |
| **Group** | In a namespace file, the `Subscriptions` list describes groups of variables (folders under the namespace object). It is not an OPC UA Subscription: the name comes from the repository's original configuration format. |
