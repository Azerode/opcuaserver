# Services

## In short

An OPC UA client only sends **service requests** and reads the responses. [Part 4](https://reference.opcfoundation.org/Core/Part4/v105/docs/5) groups these services into *Service Sets*. This page describes, for each service fastua implements, what it does and the specifics of the implementation. Subscriptions, history and alarm methods have their own pages.

| Service Set | Implemented services | Specification | Page |
|---|---|---|---|
| Discovery | FindServers, GetEndpoints | [Part 4 §5.5](https://reference.opcfoundation.org/Core/Part4/v105/docs/5.5) | here |
| SecureChannel | OpenSecureChannel, CloseSecureChannel | [Part 4 §5.6](https://reference.opcfoundation.org/Core/Part4/v105/docs/5.6) | [Transports](transport.md), [Security](security.md) |
| Session | CreateSession, ActivateSession, CloseSession, Cancel | [Part 4 §5.7](https://reference.opcfoundation.org/Core/Part4/v105/docs/5.7) | here |
| View | Browse, BrowseNext, TranslateBrowsePathsToNodeIds, RegisterNodes, UnregisterNodes | [Part 4 §5.9](https://reference.opcfoundation.org/Core/Part4/v105/docs/5.9) | here |
| Attribute | Read, Write, HistoryRead, HistoryUpdate | [Part 4 §5.11](https://reference.opcfoundation.org/Core/Part4/v105/docs/5.11) | here, [History](history.md) |
| Method | Call | [Part 4 §5.12](https://reference.opcfoundation.org/Core/Part4/v105/docs/5.12) | here |
| MonitoredItem | Create, Modify, Delete, SetMonitoringMode, SetTriggering | [Part 4 §5.13](https://reference.opcfoundation.org/Core/Part4/v105/docs/5.13) | [Subscriptions](subscriptions.md) |
| Subscription | Create, Modify, Delete, SetPublishingMode, Publish, Republish, TransferSubscriptions | [Part 4 §5.14](https://reference.opcfoundation.org/Core/Part4/v105/docs/5.14) | [Subscriptions](subscriptions.md) |
| NodeManagement | — (not implemented) | [Part 4 §5.8](https://reference.opcfoundation.org/Core/Part4/v105/docs/5.8) | — |
| Query | — (not implemented) | [Part 4 §5.10](https://reference.opcfoundation.org/Core/Part4/v105/docs/5.10) | — |

An unknown or unimplemented service gets `BadServiceUnsupported`.

## Common rules

- **Operation count**: a request carries at most 10 000 operations (nodes to read, write, browse…); beyond that, `BadTooManyOperations`. The limits are published in `OperationLimits`.
- **Session**: every service except discovery and session creation needs an activated session; otherwise `BadSessionIdInvalid` or `BadSessionNotActivated`.
- **Responses**: encoded straight into the send buffer, with no intermediate struct ([Architecture](architecture.md#path-of-a-request)).
- **Timestamps**: the response `Timestamp` comes from a coarse clock (`CLOCK_REALTIME_COARSE`, 1 to 4 ms resolution), read once per request: a precise clock costs 24 to 31 ns, more than the rest of a Read.

## Discovery

### GetEndpoints — [Part 4 §5.5.4](https://reference.opcfoundation.org/Core/Part4/v105/docs/5.5.4)

**Purpose**: before connecting, the client asks for the list of endpoints (URL, security policy, mode, accepted user tokens, server certificate) to choose how to connect.

**fastua**: returns every endpoint of `--endpoints`, plus the HTTPS endpoints (`https-uabinary` and `https-uajson`) when `--https-listen` is on. The client's `ProfileUris` filter is applied. Each endpoint lists the active user token policies (anonymous unless `--anonymous off`, user name with `--users`, X.509) with the security policy that protects the token. The advertised certificate is the one matching the policy (RSA, or the certificate of the ECC curve).

### FindServers — [Part 4 §5.5.2](https://reference.opcfoundation.org/Core/Part4/v105/docs/5.5.2)

**Purpose**: lists the servers known to a discovery server.

**fastua**: is not a discovery server; it describes itself (ApplicationUri, name, Server type, discovery URL).

## Session

### CreateSession — [Part 4 §5.7.2](https://reference.opcfoundation.org/Core/Part4/v105/docs/5.7.2)

**Purpose**: creates a session in the secure channel and proves the server's identity.

**fastua**:

- checks the client certificate and its ApplicationUri (the same as the channel's);
- bounds the requested timeout between 10 s and 1 h; at most 100 sessions (`BadTooManySessions`);
- returns a server nonce and a server signature over the client's certificate and nonce (on the ECC policies the signature is bound to the channel, see [Security](security.md#ecc-policies));
- returns the server's endpoints, which the client must compare with those of GetEndpoints.

### ActivateSession — [Part 4 §5.7.3](https://reference.opcfoundation.org/Core/Part4/v105/docs/5.7.3)

**Purpose**: authenticates the user and makes the session usable. Can be called again to change user or to resume the session on a new channel after a disconnection.

**fastua**:

- checks the client signature (proof of possession of its certificate's key; not needed over HTTPS with a TLS certificate);
- checks the user token (anonymous, password, X.509) and sets the session's rights;
- a session can only move to a channel with the same security and the same client certificate; it then binds to the new connection, which drives its subscriptions from then on;
- returns a new server nonce (and a new ECC ephemeral key when asked);
- raises an `AuditActivateSessionEventType` audit event, failures included.

### CloseSession — [Part 4 §5.7.4](https://reference.opcfoundation.org/Core/Part4/v105/docs/5.7.4)

Closes the session. With `deleteSubscriptions = false`, its subscriptions stay transferable to another session of the same identity until their lifetime ends ([Subscriptions](subscriptions.md#moving-a-subscription)).

### Cancel — [Part 4 §5.7.5](https://reference.opcfoundation.org/Core/Part4/v105/docs/5.7.5)

Cancels pending requests by their `RequestHandle`. In fastua only Publish requests wait: those with this handle are answered with `BadRequestCancelledByClient`, and the number of cancelled requests is returned.

### Expiry

A session without requests for its timeout is closed by the `fastua-sessions` thread (checked every second), with a `Session/Timeout` audit event and the `SessionTimeoutCount` counter.

## View

### Browse — [Part 4 §5.9.2](https://reference.opcfoundation.org/Core/Part4/v105/docs/5.9.2)

**Purpose**: lists the references of a node, to walk the address space.

**fastua**:

- direction (forward, inverse, both; otherwise `BadBrowseDirectionInvalid`), reference type with or without subtypes (`BadReferenceTypeIdInvalid` for an unknown type), node class mask and result mask;
- at most 1 000 references per node and per response, or fewer if the client asks; the rest is reachable through a **continuation point**, at most 16 per session (`BadNoContinuationPoints` beyond);
- views are not supported: a non-null `View` gives `BadViewIdUnknown`.

**How it works**: references are stored as dense indexes resolved when the snapshot is built, so a Browse does a single lookup (the starting node) and then walks an array. The "is a subtype of" test uses the reference type hierarchy compiled from namespace 0.

### BrowseNext — [Part 4 §5.9.3](https://reference.opcfoundation.org/Core/Part4/v105/docs/5.9.3)

Continues a Browse from its continuation points, or releases them (`releaseContinuationPoints`).

### TranslateBrowsePathsToNodeIds — [Part 4 §5.9.4](https://reference.opcfoundation.org/Core/Part4/v105/docs/5.9.4)

**Purpose**: finds the NodeId of a node from a path of BrowseNames (for example `Objects/Machine1/Process/Level`), to avoid hard-coding NodeIds.

**fastua**: follows each element of the path (reference type, subtypes, direction, qualified BrowseName); returns `BadNoMatch` when no node matches.

### RegisterNodes / UnregisterNodes — [Part 4 §5.9.5](https://reference.opcfoundation.org/Core/Part4/v105/docs/5.9.5)

**Purpose**: lets the client announce the nodes it will use often, so that the server can optimise access to them.

**fastua**: every node lookup is already constant time (direct table for numeric NodeIds, hashing otherwise), so there is nothing to prepare: RegisterNodes returns the same NodeIds and UnregisterNodes does nothing.

## Attribute

### Read — [Part 4 §5.11.2](https://reference.opcfoundation.org/Core/Part4/v105/docs/5.11.2)

**Purpose**: reads one or more attributes of one or more nodes.

**fastua**:

- every attribute of every node class, including `DataTypeDefinition`, `UserAccessLevel` (computed from the session's rights) and `AccessLevelEx`;
- `TimestampsToReturn` (source, server, both, neither) honoured; a negative or NaN `maxAge` is refused (`BadMaxAgeInvalid`), otherwise ignored since the value is always the current one;
- **IndexRange** ([Part 4 Annex A.3](https://reference.opcfoundation.org/specs/OPC-10000-4/a-3)) on arrays, Strings and ByteStrings;
- per-operation errors: `BadNodeIdUnknown`, `BadAttributeIdInvalid`, `BadIndexRangeInvalid`, `BadIndexRangeNoData`…

**How it works**: the `ReadValueId` is decoded through a fixed-layout path, the node is found through the direct table, the ValueCell is read through its seqlock (wait-free, no shared write), and the DataValue is encoded straight into the response. Measured service cost: 34 ns for a one-value Read, 11 ns per value for a 100-value Read (x86_64). See [Performance](performance.md).

### Write — [Part 4 §5.11.4](https://reference.opcfoundation.org/Core/Part4/v105/docs/5.11.4)

**Purpose**: writes the value (or another attribute) of nodes.

**fastua**:

- only the `Value` attribute of writable variables can be written; another attribute returns `BadNotWritable`;
- the value's type must be the variable's type (`BadTypeMismatch`);
- a user without write rights gets `BadUserAccessDenied`; a non-writable variable, `BadNotWritable`;
- **IndexRange** on Strings and ByteStrings: the new value must have exactly the number of selected elements;
- each write feeds the variable's history and evaluates its alarm if it has them, and raises an `AuditWriteUpdateEventType` audit event with the old and new values when someone subscribes to events ([Events](events.md#write-auditing)).

**How it works**: the write happens under the cell's seqlock, then updates the change stamp of its block of 64 cells (a `release` store, about 1 ns). Cost: 8.1 ns for a variable without history, 17 ns for a historized variable (x86_64).

### HistoryRead and HistoryUpdate — [Part 4 §5.11.3](https://reference.opcfoundation.org/Core/Part4/v105/docs/5.11.3), [§5.11.5](https://reference.opcfoundation.org/Core/Part4/v105/docs/5.11.5)

See [History](history.md) and [Aggregates](aggregates.md).

## Method: Call — [Part 4 §5.12.2](https://reference.opcfoundation.org/Core/Part4/v105/docs/5.12.2)

**Purpose**: calls a method of an object, with input and output arguments.

**fastua** implements the methods below; the other methods of namespace 0 are marked `Executable = false` and return `BadMethodInvalid`, like a method that is not a component of the called object.

| Method | Object | Page |
|---|---|---|
| `GetMonitoredItems`, `ResendData` | Server | [Subscriptions](subscriptions.md#server-object-methods) |
| `ConditionRefresh`, `ConditionRefresh2` | ConditionType | [Alarms](alarms.md#conditionrefresh) |
| `Enable`, `Disable`, `AddComment` | condition | [Alarms](alarms.md#methods) |
| `Acknowledge`, `Confirm` | condition | [Alarms](alarms.md#methods) |
| `TimedShelve`, `OneShotShelve`, `Unshelve` (and 2 variants) | ShelvingState | [Alarms](alarms.md#shelving) |
| `Suppress`, `Unsuppress`, `RemoveFromService`, `PlaceInService`, `Silence`, `Reset` (and 2 variants) | condition | [Alarms](alarms.md#suppression-out-of-service-silence-latching) |
| `Respond`, `Respond2` | dialog | [Alarms](alarms.md#dialogs) |

Arguments are checked: `BadArgumentsMissing`, `BadTooManyArguments`, or `BadInvalidArgument` with `BadTypeMismatch` in the result of the faulty argument.

## Not implemented

| Service | Reason |
|---|---|
| NodeManagement (AddNodes, AddReferences, DeleteNodes, DeleteReferences) | The address space is driven by the configuration files. |
| Query (QueryFirst, QueryNext) | Rarely implemented and not required by the Standard 2017 profile. |
| FindServersOnNetwork, RegisterServer, RegisterServer2 | The role of a discovery server (LDS), not of an application server. |

## Tests

- [`tests/end_to_end.rs`](../crates/fastua/tests/end_to_end.rs): every service, its errors and its limits.
- The four third-party clients in CI ([Conformance](conformance.md)) call all these services: full browse, Write and Read of every built-in type, IndexRange, RegisterNodes, TranslateBrowsePaths, Call.
