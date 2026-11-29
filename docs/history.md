# History

## In short

A variable marked `"Historizing": true` keeps its latest values (10 000 by default, set by `HistoryCapacity`). A client can then:

- **read the past** (HistoryRead): raw values over a time range, modified values, the value at given times (interpolated), or values aggregated per interval ([Aggregates](aggregates.md));
- **correct the past** (HistoryUpdate): insert, replace, update or delete values, each change being logged with its author.

By default the history lives in memory; with `--history-dir` it survives restarts. With `--event-history N`, the Server object also keeps the last N events.

## What the specification says

| Topic | Specification |
|---|---|
| HistoryRead and HistoryUpdate services | [Part 4 §5.11.3](https://reference.opcfoundation.org/Core/Part4/v105/docs/5.11.3), [§5.11.5](https://reference.opcfoundation.org/Core/Part4/v105/docs/5.11.5) |
| Information model (Historizing attribute, HistoryServerCapabilities) | [Part 11 §5](https://reference.opcfoundation.org/Core/Part11/v105/docs/5) |
| Use of the services, details structures | [Part 11 §6](https://reference.opcfoundation.org/Core/Part11/v105/docs/6) |
| ReadRawModifiedDetails | [Part 11 §6.5.3](https://reference.opcfoundation.org/Core/Part11/v105/docs/6.5.3.1), read modified [§6.5.2.4](https://reference.opcfoundation.org/Core/Part11/v105/docs/6.5.2.4) |
| ReadAtTimeDetails | [Part 11 §6.5.5](https://reference.opcfoundation.org/Core/Part11/v105/docs/6.5.5.2) |
| ReadEventDetails | [Part 11 §6.5.2](https://reference.opcfoundation.org/Core/Part11/v105/docs/6.5.2.1) |
| Result codes | [Part 11 §6.2.2](https://reference.opcfoundation.org/Core/Part11/v105/docs/6.2.2) |
| ReadProcessedDetails | [Part 13](https://reference.opcfoundation.org/Core/Part13/v105/docs/5), see [Aggregates](aggregates.md) |

## Usage

```json
{ "Name": "Level", "NodeId": "s=Level", "Type": "Double", "Historizing": true, "HistoryCapacity": 50000 }
```

The variable then has its `Historizing` attribute set and the `HistoryRead` (and `HistoryWrite` if writable) bits of its `AccessLevel`. Every write, by a client or by a reload, is recorded with its status and timestamps.

`Server/ServerCapabilities/HistoryServerCapabilities` describes what is supported (`AccessHistoryDataCapability`, `InsertDataCapability`, `ReplaceDataCapability`, `UpdateDataCapability`, `DeleteRawCapability`, `DeleteAtTimeCapability`, `AccessHistoryEventsCapability`, `MaxReturnDataValues`, `MaxReturnEventValues`, aggregate functions…).

## HistoryRead

### Raw values (ReadRawModifiedDetails, `IsReadModified = false`)

- **Direction**: forward (start before end) or reverse (start after end, or only an end). Start inclusive, end exclusive (both inclusive when equal).
- **`NumValuesPerNode`** limits the number of values; beyond it, a **continuation point** reads the rest.
- **`ReturnBounds`** adds the values just before and just after the range, or a `BadBoundNotFound` placeholder when there are none.
- At most 10 000 values per node and per call (`MaxReturnDataValues`).

### Modified values (`IsReadModified = true`)

Returns a **HistoryModifiedData**: the values replaced, deleted or inserted by HistoryUpdate, with the time of the change, its type and the user.

### Values at given times (ReadAtTimeDetails)

The value at each requested time: sloped interpolation for numbers, with the Interpolated bit in the status; the last value with `UncertainDataSubNormal` after the end of the history; `BadNoData` before its start.

### Aggregated values (ReadProcessedDetails)

See [Aggregates](aggregates.md).

### Continuation points

They hold the node, the kind of read and where to resume. They **use no server memory** and never run out (`MaxHistoryContinuationPoints` = 0, no limit). Releasing them (`releaseContinuationPoints`) therefore has nothing to do.

## HistoryUpdate

| Details | Effect | Result per value |
|---|---|---|
| UpdateDataDetails, `Insert` | adds a value at a free timestamp | `GoodEntryInserted` or `BadEntryExists` |
| UpdateDataDetails, `Replace` | replaces an existing value | `GoodEntryReplaced` or `BadNoEntryExists` |
| UpdateDataDetails, `Update` | inserts or replaces | `GoodEntryInserted` or `GoodEntryReplaced` |
| DeleteRawModifiedDetails | deletes the raw (or modified) values of a range | — |
| DeleteAtTimeDetails | deletes the values at given times | per time |

- It needs a user with write rights and a writable variable (`BadUserAccessDenied`, `BadNotWritable`).
- Every change goes into the modification log (readable with `IsReadModified`) with the user, and raises an audit event ([Events](events.md)).

## Event history

With `--event-history N`:

- the Server object (EventNotifier `SubscribeToEvents | HistoryRead`) records the last N events it notifies (except ConditionRefresh replays), **even with no subscription**;
- HistoryRead with **ReadEventDetails** returns them through an EventFilter: the *select clause* picks the fields and the *where clause* the events ([Events](events.md#eventfilter));
- the time range works like raw reads (forward, reverse, or the newest `NumValuesPerNode` up to an end time);
- continuation points hold the sequence number of the next event; events dropped from the history in between are skipped;
- `AccessHistoryEventsCapability`, `MaxReturnEventValues` (10 000) and `MaxNodesPerHistoryReadEvents` follow the option.

## Persistence (`--history-dir DIR`)

```mermaid
flowchart LR
    W[Write of a historized variable] -->|under the lock already taken,<br/>once per 32 writes| J[In-memory journal]
    W --> R[(In-memory ring)]
    J -->|background thread,<br/>every second| F[file hash.fh<br/>append + fsync]
    U[HistoryUpdate,<br/>damaged or oversized file] -->|full rewrite<br/>temporary file + rename| F
    F -->|at startup,<br/>before listening| R
```

- One file per historized variable, named by a hash of its namespace URI and identifier: a change of namespace index does not matter.
- Writers **never touch the disk**: a recorded value is also pushed into a journal, under the history lock already taken (once every 32 writes). A background thread wakes every second, encodes each journal, appends it to the file and syncs it.
- HistoryUpdate, a damaged file (torn last record, other type) or a file holding more than twice the capacity trigger a **full rewrite** through a temporary file and a rename. The modification log is persisted too.
- At startup the files are read back **before** the server listens; variables added by a reload are restored on the next pass.
- A crash loses **at most the last second**.
- Format ([`persist.rs`](../crates/fastua/src/persist.rs)): `FUAH`, version, value kind, key, then records: tag 0 and a value (source timestamp, server timestamp, status, Variant), or tag 1, a modification (time, update type, user) and its value.
- Cost: about +4.5 ns per historized write.

## How it works

[`history.rs`](../crates/fastua/src/history.rs):

- **Storage**: a ring of `HistoryCapacity` values per variable, ordered by source timestamp (an out-of-order write is inserted in place). The ring stops allocating once full.
- **Write**: a write tests a flag stored in the cell's padding (no measurable cost for a non-historized variable). A historized numeric, Boolean or DateTime write is first **staged in a lock-free 64-slot buffer**, with plain stores, while the writer still holds the cell's seqlock (which makes it the only producer). The ring mutex is taken only **once every 32 writes**, to move the batch in one go, and by readers, which drain the buffer first. Other types (String, ByteString, Guid) take the mutex on every write.
- **Read**: HistoryRead encodes each DataValue straight from the ring, under the lock, without copying the values.
- **Reload**: the history survives reloads that keep the variable. A reload that turns `Historizing` off keeps the data, and turning it back on resumes the same history.
- **Measured costs** (x86_64): historized write 17 ns (against 8.1 ns without history); raw HistoryRead of 1 000 values: 9.7 ns per value.

## Limits

- No annotations.
- No HistoryUpdate of events.
- Event history only on the Server object.

## Tests

- [`tests/history.rs`](../crates/fastua/tests/history.rs): every kind of read and update, bounds, continuation points, persistence.
- In CI: asyncua (raw, continuation points, processed), node-opcua (raw, continuation point, Maximum, events), open62541 (continuation points), the .NET stack (raw, continuation points, Count, at time, events, HistoryUpdate insert).
