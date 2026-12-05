# Step 9 — Write

A client changes a variable with **Write**: it sends (node, attribute, value) triples and gets one status per triple. The server checks that the variable may be written, that the value has the variable's type and rank, and then stores it, so that every other client sees it on its next read. In this step the address space, until now read-only after start-up, becomes shared mutable state between the connection threads.

| | |
|---|---|
| **Specification** | [Part 4 §5.10.4](https://reference.opcfoundation.org/Core/Part4/v105/docs/5.10.4) (Write), [§7.44](https://reference.opcfoundation.org/Core/Part4/v105/docs/7.44) (WriteValue), [Part 3 §5.6.2](https://reference.opcfoundation.org/Core/Part3/v105/docs/5.6.2) (variables: DataType, ValueRank, AccessLevel) |
| **You write** | Write in `src/services/attribute.rs` |
| **Tests** | [`tests/step09.rs`](../tests/step09.rs) · `cargo course scratch check 9` |
| **Solution** | [solutions/09-write.md](../solutions/09-write.md) |
| **Prerequisite** | step 8 |

## What you build

The fastua client's `write` changes Setpoint, Count, Message and Temperatures; a second connection reads the new values. Writing an Int32 into a Double, a scalar into an array, the read-only SerialNumber, an object, an unknown node or another attribute than Value gets a bad status for that item, and leaves the value unchanged.

## Learning goals

- check a Variant against a DataType and a ValueRank;
- update shared state from several threads with an `RwLock`;
- set timestamps on a write.

## 1. What the specification says

### 1.1 The request (673) and response (676)

The request: NodesToWrite (array of WriteValue):

```
NodeId | AttributeId (UInt32) | IndexRange (String) | Value (DataValue)
```

The response: Results (array of StatusCode, one per WriteValue), DiagnosticInfos (empty).

### 1.2 The checks, in order

1. The node exists: else Bad_NodeIdUnknown.
2. The attribute is writable: miniua writes only the Value of variables whose AccessLevel has CurrentWrite; anything else is Bad_NotWritable (`0x803B0000`).
3. (Step 12) the user may write: else Bad_UserAccessDenied (`0x801F0000`).
4. An IndexRange (writing part of an array): Bad_WriteNotSupported (`0x80730000`) in miniua.
5. The value matches the variable: its built-in type is the DataType (for the built-in types, the DataType node id *is* the built-in type number: Double is `i=11` and type 11) and its rank matches the ValueRank (-1 scalar, 1 array). Else Bad_TypeMismatch (`0x80740000`). A DataValue with no value is a mismatch too.

### 1.3 Timestamps of a write

The client may send a SourceTimestamp (when its value was produced); if it does not, the server uses the time of the write. The server sets the ServerTimestamp. A subsequent Read with TimestampsToReturn Source returns the new SourceTimestamp: clients use it to know the value changed.

## 2. The public items

None new: the tests use the fastua client's `write`, `write_ranges` and `read`.

## 3. Tasks

### Task 9.1 — Type check ★★☆

`type_matches(value, data_type, value_rank) -> bool`. You need `Variant::type_id()` (the built-in type number of a scalar, the element type of an array) and `Variant::is_array()`: add them to `types.rs` if your Variant does not have them.

**Pitfalls:** an array of Double (`Array(11, ..)`) has type 11, like a Double scalar: the rank decides between them.

### Task 9.2 — Write one value ★★☆

`write_value(space: &mut AddressSpace, node, attribute, range, dv) -> u32`: the checks of § 1.2 in order, then replace the variable's DataValue (value, status, source timestamp or now, server timestamp now) and return Good.

**Pitfalls:** do every check *before* changing anything: a rejected write must leave the stored value as it was.

### Task 9.3 — The service ★★☆

**How to proceed:** read the WriteValues (element size 11: 2 + 4 + 4 + 1), refuse an empty list and too many, take the **write** lock once, write each value and its status code. Add Write to the gated arm of the dispatch.

**Pitfalls:** hold the write lock as briefly as you can: every Read of every connection waits while you hold it. Decode the whole request before taking it.

### Validate

```sh
cargo course scratch check 9
```

### When you are done

In UaExpert, double-click the value of Setpoint in the Data Access view and type a new one. Connect a second UaExpert (or the fastua client) and read it.

## 4. Toward fastua

fastua does not lock the address space to write a value: each variable's value is a seqlock [`ValueCell`](../../../crates/fastua/src/value.rs#L19) that one writer updates while readers copy it without waiting, and the address space itself is only replaced as a whole (on a configuration reload). Its [`write`](../../../crates/fastua/src/services/attribute.rs#L378) supports index ranges ([`splice_range`](../../../crates/fastua/src/services/attribute.rs#L198)), writes through to files or scripts, and emits audit events. Main course: [module 4](../../modules/04-values-and-reload.md) and [module 6](../../modules/06-attribute-and-view.md).
