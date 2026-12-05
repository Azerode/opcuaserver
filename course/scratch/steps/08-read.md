# Step 8 — Read

Browse shows the shape of the address space; **Read** returns what is in it: the **attributes** of nodes. Every node has a NodeId, a NodeClass, names; a variable also has a Value, a DataType, an AccessLevel... A client asks for (node, attribute) pairs, many at once, and gets one **DataValue** per pair: the value with its status and timestamps, or a bad status alone. In this step you implement Read for every attribute your nodes have, including the values the server computes when they are read (its clock, its status).

| | |
|---|---|
| **Specification** | [Part 4 §5.10.2](https://reference.opcfoundation.org/Core/Part4/v105/docs/5.10.2) (Read), [§7.29](https://reference.opcfoundation.org/Core/Part4/v105/docs/7.29) (ReadValueId), [§7.40](https://reference.opcfoundation.org/Core/Part4/v105/docs/7.40) (TimestampsToReturn), [Part 3 §5](https://reference.opcfoundation.org/Core/Part3/v105/docs/5) (the attributes of each node class), [Part 6 AttributeIds.csv](https://github.com/OPCFoundation/UA-Nodeset/blob/latest/Schema/AttributeIds.csv), [Part 5 §12.10](https://reference.opcfoundation.org/Core/Part5/v105/docs/12.10) (ServerStatusDataType) |
| **You write** | `src/services/attribute.rs` (Read); `AddressSpace::value` for the dynamic values |
| **Tests** | [`tests/step08.rs`](../tests/step08.rs) · `cargo course scratch check 8` |
| **Solution** | [solutions/08-read.md](../solutions/08-read.md) |
| **Prerequisite** | step 7 |

## What you build

The fastua client's `read` returns the demo values (Setpoint is 20.0), the NamespaceArray, the attributes of a variable and of an object, the server's current time (a new one on every read) and its ServerStatus structure. An unknown node or attribute gets a bad status in its own DataValue; the rest of the request is still read.

## Learning goals

- map attribute ids to the fields of a node, by node class;
- return per-operation errors inside a successful response;
- apply TimestampsToReturn;
- encode a structure into an ExtensionObject.

## 1. What the specification says

### 1.1 The request (631) and response (634)

The request: MaxAge (Double: how old a cached value may be; a server that reads its memory can ignore it), TimestampsToReturn (UInt32), NodesToRead (array of ReadValueId):

```
NodeId | AttributeId (UInt32) | IndexRange (String) | DataEncoding (QualifiedName)
```

The response: Results (array of DataValue, one per ReadValueId, in the same order), DiagnosticInfos (empty).

### 1.2 Attributes

| Id | Attribute | Nodes | Type |
|---|---|---|---|
| 1 | NodeId | all | NodeId |
| 2 | NodeClass | all | Int32 (an enumeration) |
| 3 | BrowseName | all | QualifiedName |
| 4 | DisplayName | all | LocalizedText |
| 5 | Description | all | LocalizedText (an empty one is fine) |
| 6, 7 | WriteMask, UserWriteMask | all | UInt32 (0: no attribute but the value is writable) |
| 12 | EventNotifier | objects | Byte (0: no events) |
| 13 | Value | variables | the value's type |
| 14 | DataType | variables | NodeId |
| 15 | ValueRank | variables | Int32 (-1 scalar, 1 one-dimensional array) |
| 16 | ArrayDimensions | variables | array of UInt32 for arrays (`[0]`: length not fixed), empty for scalars |
| 17, 18 | AccessLevel, UserAccessLevel | variables | Byte: bit 0 CurrentRead, bit 1 CurrentWrite |
| 19 | MinimumSamplingInterval | variables | Double (0: as fast as asked) |
| 20 | Historizing | variables | Boolean (false) |

An attribute the node class does not have, or an unknown id: Bad_AttributeIdInvalid (`0x80350000`). An unknown node: Bad_NodeIdUnknown. An IndexRange (a part of an array, "1:2") that the server does not support: Bad_IndexRangeInvalid (`0x80360000`).

UserAccessLevel is AccessLevel as seen by the *current user*: at step 12 a read-only user sees CurrentWrite cleared.

### 1.3 Timestamps

A DataValue of the Value attribute carries a **SourceTimestamp** (when the value changed at its source) and a **ServerTimestamp** (when the server last knew it; for a Read, the time of the read). TimestampsToReturn says which to send: 0 Source, 1 Server, 2 Both, 3 Neither; anything else is Bad_TimestampsToReturnInvalid (`0x802B0000`) for the whole request. Attributes other than Value carry no timestamps.

### 1.4 Dynamic values

Some values are not stored but computed at read time. In miniua:

- `Server.ServerStatus.CurrentTime` (2258): now.
- `Server.ServerStatus` (2256): a **ServerStatusDataType** structure, sent as an ExtensionObject with the encoding id 864: StartTime (DateTime), CurrentTime (DateTime), State (Int32, 0 Running), BuildInfo (ProductUri, ManufacturerName, ProductName, SoftwareVersion, BuildNumber: Strings; BuildDate: DateTime), SecondsTillShutdown (UInt32), ShutdownReason (LocalizedText).

Clients read ServerStatus to check that a server is alive; UaExpert shows it in its status panel.

## 2. The public items

None new: the tests use the fastua client's `read` and hand-written requests.

## 3. Tasks

### Task 8.1 — Dynamic values ★★☆

**How to proceed:** add `AddressSpace::value(id) -> Option<DataValue>`: the stored value of a variable, except for 2258 and 2256 which you compute (keep the start time in the address space). Write the structure with your `Writer` into a `Vec<u8>` and wrap it in an `ExtensionObject { type_id: ns0(864), body }`.

**Pitfalls:** the computed values need a SourceTimestamp too (now), or TimestampsToReturn Source returns nothing for them.

### Task 8.2 — One attribute ★★☆

`read_attribute(space, item) -> Result<DataValue, u32>`: find the node, refuse an index range, then `match (attribute, node.variable.as_ref())`: the attributes of all nodes first, then those of objects, then those of variables (with `Some(v)`), then `_ => Err(BAD_ATTRIBUTE_ID_INVALID)`.

**Pitfalls:** NodeClass is sent as an Int32, not a UInt32; the AccessLevel of a read-only variable is 1 (CurrentRead), not 0.

### Task 8.3 — The service ★★☆

**How to proceed:**

1. Read MaxAge, TimestampsToReturn and the items; refuse an invalid TimestampsToReturn, an empty list (Bad_NothingToDo) and more than 1 000 items (Bad_TooManyOperations, `0x80100000`).
2. Take the read lock, and for each item write either the attribute's DataValue or `DataValue { status: Some(code), .. }`.
3. For the Value attribute, apply TimestampsToReturn: keep or clear the source timestamp, set or clear the server timestamp to the time of the read.
4. Add Read to the gated arm of the dispatch.

**Pitfalls:** the minimum size of a ReadValueId on the wire is 14 bytes (2 + 4 + 4 + 4), the element size for `r.array`.

### Validate

```sh
cargo course scratch check 8
```

### When you are done

In UaExpert, click a demo variable: the attributes panel fills in. Drag Setpoint and CurrentTime into the Data Access view: the values show (CurrentTime stays still: refreshing it needs a subscription, step 10). Try to write Setpoint: Bad_ServiceUnsupported, step 9.

## 4. Toward fastua

fastua never builds a `DataValue` to read a value: it encodes straight from the variable's storage into the response ([`write_cell`](../../../crates/fastua/src/services/attribute.rs#L64)), and the values live in seqlock cells ([`ValueCell`](../../../crates/fastua/src/value.rs#L19)) that a reader copies without taking a lock. It supports index ranges ([`parse_range`](../../../crates/fastua/src/services/attribute.rs#L137)), every attribute of every node class ([`attribute_value`](../../../crates/fastua/src/services/attribute.rs#L275)) and values from other sources (files, scripts). The service is [`read`](../../../crates/fastua/src/services/attribute.rs#L323). Main course: [module 4](../../modules/04-values-and-reload.md) and [module 6](../../modules/06-attribute-and-view.md).
