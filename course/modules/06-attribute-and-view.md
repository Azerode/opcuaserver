# Module 6 — Attribute and View services

Read and Write are the services a client calls most; Browse and TranslateBrowsePaths are how it finds what to read. This module builds them on top of the address space (module 3), the value cells (module 4) and the dispatcher (module 5), with the cases that make them correct: per-operation status codes, timestamps to return, index ranges, access rights, continuation points.

| | |
|---|---|
| **Specification** | [Part 4 §5.9](https://reference.opcfoundation.org/Core/Part4/v105/docs/5.9) (View: Browse, BrowseNext, TranslateBrowsePathsToNodeIds, RegisterNodes), [§5.11](https://reference.opcfoundation.org/Core/Part4/v105/docs/5.11) (Attribute: Read, Write), Part 4 §7 (NumericRange, TimestampsToReturn) |
| **Code** | [`services/attribute.rs`](../../crates/fastua/src/services/attribute.rs), [`services/view.rs`](../../crates/fastua/src/services/view.rs) |
| **Documentation** | [Services](../../docs/services.md) |
| **Exercises** | 6.1 to 6.6 · [solutions](../solutions/06-attribute-and-view.md) |
| **Prerequisite** | Modules 3, 4 and 5 |

## Learning goals

- answer each operation of a request with its own status, and know which errors fail the whole request instead;
- encode the attributes of every NodeClass;
- apply and splice NumericRanges on arrays, strings and byte strings;
- page a large Browse result with continuation points that survive a configuration reload;
- resolve a relative path by browse names.

## 1. What the specification says

### 1.1 Read

A Read request ([Part 4 §5.11.2](https://reference.opcfoundation.org/Core/Part4/v105/docs/5.11.2)) has a `maxAge` (≥ 0), a `TimestampsToReturn` (Source 0, Server 1, Both 2, Neither 3) and a list of `ReadValueId`: NodeId, AttributeId, IndexRange, DataEncoding. The response has one DataValue per item, **in order**. An unknown node, an attribute the node does not have, an unreadable variable are per-item statuses (`BadNodeIdUnknown`, `BadAttributeIdInvalid`, `BadNotReadable`), never a failure of the whole request. The whole request fails only on its own parameters: `BadMaxAgeInvalid`, `BadTimestampsToReturnInvalid`, `BadNothingToDo` (empty list), `BadTooManyOperations`.

Attributes other than Value have no source timestamp; their DataValue may carry the server timestamp.

### 1.2 Write

A Write ([§5.11.4](https://reference.opcfoundation.org/Core/Part4/v105/docs/5.11.4)) carries `WriteValue`s: NodeId, AttributeId, IndexRange, DataValue. Each gets a StatusCode: `BadNotWritable` (the attribute or variable cannot be written), `BadUserAccessDenied` (this user may not), `BadTypeMismatch` (wrong type), `BadWriteNotSupported` (for example a server timestamp the server will not take from the client).

### 1.3 NumericRange

An IndexRange is a NumericRange string ([Part 4 §7](https://reference.opcfoundation.org/Core/Part4/v105/docs/7)): `i` (one element) or `i:j` with `i < j` (elements i to j inclusive), one per dimension separated by commas. It applies to arrays, and also to String and ByteString (their characters or bytes). On Read, a range past the end is clipped; a range that starts past the end is `BadIndexRangeNoData`. A malformed range is `BadIndexRangeInvalid`. On Write, the new value must have exactly the number of elements of the range.

### 1.4 Browse

A Browse ([§5.9.2](https://reference.opcfoundation.org/Core/Part4/v105/docs/5.9.2)) lists, for each `BrowseDescription` (node, direction Forward 0 / Inverse 1 / Both 2, reference type and whether to include its subtypes, NodeClass mask, result mask), the references of the node that match. The result mask selects which fields of each `ReferenceDescription` are filled: ReferenceType (0x01), IsForward (0x02), NodeClass (0x04), BrowseName (0x08), DisplayName (0x10), TypeDefinition (0x20). When there are more references than `requestedMaxReferencesPerNode`, the server returns a **continuation point**; `BrowseNext` continues from it, or releases it.

`TranslateBrowsePathsToNodeIds` ([§5.9.4](https://reference.opcfoundation.org/Core/Part4/v105/docs/5.9.4)) follows a relative path, element by element: from each current node, the references of the given type (null = any reference; `includeSubtypes` is then ignored) and direction whose target has the given BrowseName.

## 2. How fastua does it

### 2.1 Read, item by item

[`read`](../../crates/fastua/src/services/attribute.rs#L322) checks the session, decodes `maxAge` and `TimestampsToReturn` into a `Timestamps { source, server }`, bounds the item count with `length(16)` (the minimal size of a ReadValueId) and `check_count`, writes the response header and the count, and then, for each item:

1. decodes it with the fast path `numeric_value_id(true)` (module 1) or field by field;
2. finds the node (`space.get`), writes `BadNodeIdUnknown` if absent;
3. with an IndexRange, goes to the cold path `read_range`; with a DataEncoding, writes `BadDataEncodingUnsupported` (Value) or `BadDataEncodingInvalid`;
4. otherwise `write_attribute`: the Value of a variable comes from its `ValueSource` (`Cell` → `ValueCell::encode`, module 4; `Static`, `CurrentTime`, `ServerStatus`, `Diagnostics` → encoded on the fly); every other attribute comes from `attribute_value(node, attribute, can_write)`.

The response is written while the request is decoded: no list of results is built.

### 2.2 Write

[`write`](../../crates/fastua/src/services/attribute.rs#L377) evaluates each `WriteValue` in a closure returning `Result<(), u32>`, so that `?` and `return Err(code)` give the per-item status. Only the Value attribute of a configured variable can be written (its source is a `Cell`); the type of the value must be exactly the cell's (no arrays, no null strings); the client may give a source timestamp (default: now) and a status, but not a server timestamp. When someone subscribes to events, each write also raises an `AuditWriteUpdateEventType` with the old and new values (module 10); otherwise auditing costs one relaxed load per request.

### 2.3 Index ranges

Configured variables are scalars, so ranges apply to String and ByteString values and to the arrays of namespace 0 (NamespaceArray…). `parse_range` returns `Ok((lo, hi))` for one dimension, `Err(true)` for a syntax error and `Err(false)` for a multi-dimensional range (valid syntax, but no value has more than one dimension: `BadIndexRangeNoData`). `apply_range` slices, `splice_range` replaces. Strings are ranged **by character**, not by byte. All of this is `#[cold]`: a Read without a range never reaches it.

### 2.4 Browse and continuation points

`browse` resolves each description, then [`browse_one`](../../crates/fastua/src/services/view.rs#L91) encodes up to `max` matching references (`browse_refs`, which uses `BrowseSpec::matches` and `write_reference`). If more remain, it stores a `ContinuationPoint` in the session: 16 random bytes of id, the **snapshot** (`Arc<AddressSpace>`), the node, the filter and the index in the node's reference list where browsing resumes. Keeping the snapshot makes a continuation point stable across a reload: the client finishes browsing the version it started with. The number of continuation points per session is bounded (`max_browse_continuation_points`, `BadNoContinuationPoints` beyond).

### 2.5 TranslateBrowsePaths

[`translate`](../../crates/fastua/src/services/view.rs#L230) keeps two vectors of node positions, `current` and `next`, swapped at each element of the path: a breadth-first walk where duplicates are removed at each step. A null reference type means `References` with subtypes. The targets are returned with `RemainingPathIndex = u32::MAX` (the whole path was resolved locally).

## 3. Exercises

### Concepts and exercises

Each concept of this module and the exercises where you write its code.

| Concept | Section | Exercises |
|---|---|---|
| Attributes of every NodeClass | §1.1, §2.1 | 6.1 |
| Read | §1.1, §2.1 | 6.2 |
| Write | §1.2, §2.2 | 6.2, 6.3 |
| NumericRange | §1.3, §2.3 | 6.4 |
| Browse, BrowseNext and continuation points | §1.4, §2.4 | 6.5 |
| TranslateBrowsePaths | §2.5 | 6.6 |

### Exercise 6.1

**Attributes of every NodeClass** · ★★☆ · `services/attribute.rs`

Write `attribute_value(node, attribute, can_write) -> Option<Variant>` for every attribute except Value. Return `None` when the node's class does not have the attribute (the caller writes `BadAttributeIdInvalid`). Points to get right:

- NodeId, NodeClass (as Int32), BrowseName, DisplayName for every node; Description only if the node has one; WriteMask and UserWriteMask are 0 (attributes are not writable);
- IsAbstract for the four type classes, Symmetric and InverseName for reference types, EventNotifier for objects, Executable and UserExecutable for methods, DataTypeDefinition for data types that have one;
- for variables: DataType, ValueRank, ArrayDimensions (only when ValueRank ≥ 1: one 0 per dimension), AccessLevel, **UserAccessLevel** (the access level without `ACCESS_WRITE` and `ACCESS_HISTORY_WRITE` when the session may not write), AccessLevelEx (UInt32), MinimumSamplingInterval (0.0), Historizing (from `ACCESS_HISTORY_READ`). DataType and ValueRank also exist on variable types.

**Why it matters.** Generic OPC UA clients (UaExpert, the .NET and Python stacks) read every attribute of a node to display it. An attribute returned for the wrong node class, or missing where the specification requires it, shows up as an error in their tree view, and some clients stop browsing there.

**Before you start**, read:

- §1.1 (the attributes per NodeClass) and the `NodeKind` enum in `address_space.rs`;
- the `attr` constants and the `ACCESS_*` bits in `types.rs`.

**Pitfalls:**

- Returning Description as an empty text for nodes that have none: the statement says only if the node has one (`None` otherwise).
- Giving the same UserAccessLevel as AccessLevel to a read-only session: remove the write bits when `can_write` is false.
- Returning ArrayDimensions for a scalar (ValueRank < 1).

Validate: `cargo test -p fastua --test end_to_end session_read_write_browse` and `cargo test -p fastua --test subscriptions methods_cancel_index_ranges_and_capabilities`

### Exercise 6.2

**Read** · ★★☆ · `services/attribute.rs`

Write `read`, `write_attribute` and `write_cell`, following §2.1. `write_cell` uses `ValueCell::encode` for inline kinds and builds the DataValue from `ValueCell::read` otherwise (status only when not Good, timestamps as requested). `write_attribute` writes `BadNotReadable` for a variable without `ACCESS_READ`.

**What arrives and what leaves.** The request body (after the RequestHeader that the dispatcher already decoded) and the response you write after `begin(w, ids::READ_RESPONSE, h)`:

| ReadRequest | ReadResponse |
|---|---|
| `maxAge`: Double | `results`: array of DataValue, one per item, in order |
| `timestampsToReturn`: Int32 enum, read as `u32` (0 Source, 1 Server, 2 Both, 3 Neither) | `diagnosticInfos`: empty array |
| `nodesToRead`: array of ReadValueId (NodeId, AttributeId UInt32, IndexRange String, DataEncoding QualifiedName) | |

**Helpers that already exist:** `session_ref` (session check, gives `can_write`), `decode_err`, `check_count`, `begin`, `Reader::numeric_value_id`, `space.get`, `write_bad` (a DataValue with only a status), `read_range` (the IndexRange path), `write_value` (the Value of a variable, for every `ValueSource`), `attribute_value` and `write_attr` (every other attribute), `ValueCell::encode` and `ValueCell::read`.

**How to proceed:**

1. Start with `write_cell`, the smallest. Try `cell.encode(ts.source, ts.server, &mut buf)` into a stack buffer of `value::ENCODED_MAX` bytes and copy it with `raw_prefix`. When it returns `None`, build the DataValue yourself: an encoding mask (`0x01` value, `0x02` status, `0x04` source timestamp, `0x08` server timestamp, module 1), then the fields in that order. The status is written only when it is not Good.
2. Then `write_attribute`: the Value of a variable goes to `write_value`, after the `ACCESS_READ` check; anything else goes to `attribute_value`, and `None` means `BadAttributeIdInvalid`.
3. Then `read`, following the four steps of §2.1. Reject a negative or NaN `maxAge` (`BadMaxAgeInvalid`) and a `timestampsToReturn` above 3 (`BadTimestampsToReturnInvalid`) before writing anything. `length(16)` is the smallest encoded ReadValueId.
4. Run `session_read_write_browse` first: it covers the common path. `large_response_is_chunked` reads enough values to need several chunks, and `pipelined_requests_and_busy_poll` sends many reads without waiting.

Hint: never build a `Vec` of results. Each item is decoded and its DataValue written right away; that is what keeps a Read without allocation.

**Why it matters.** Read is the most used service of OPC UA. fastua writes each result straight into the response, often with one copy of bytes prepared by the value cell, which is how it answers a Read of many values with no allocation at all.

**Pitfalls:**

- Rejecting `maxAge` after writing part of the response: check the request parameters first.
- Writing a Good status in `write_cell`: Good is never written (module 1).
- Building a `Vec` of DataValues and encoding them at the end: correct, but allocates on every Read.

Validate: `cargo test -p fastua --test end_to_end session_read_write_browse`, `pipelined_requests_and_busy_poll` and `large_response_is_chunked`

### Exercise 6.3

**Write** · ★★☆ · `services/attribute.rs`

Write `write`. The order of the per-item checks matters (the tests check the codes): node exists (`BadNodeIdUnknown`); attribute id in range (`BadAttributeIdInvalid`); node is a variable (Value on a non-variable: `BadAttributeIdInvalid`, another attribute: `BadNotWritable`); attribute is Value (`BadNotWritable`); variable writable (`BadNotWritable`); session may write (`BadUserAccessDenied`); value has a cell (`BadNotWritable`); no server timestamp given (`BadWriteNotSupported`); with an IndexRange, `write_range`; otherwise a scalar of the cell's exact type, not a null String or ByteString (`BadTypeMismatch`). Then audit the write when events are active (read the old value first).

**Why it matters.** Write changes the plant: the order of the checks is what decides which error a client sees, and clients use the code to tell the operator what is wrong (unknown node, read-only variable, no permission, wrong type). The audit event records who changed what.

**Before you start**, read:

- §1.2 and §2.2 (Write);
- `ValueCell::write` (module 4), `write_range` and the audit helper used by the reference (search for `AUDIT_WRITE` in the code);
- the order of checks in the statement: it is the specification of the exercise.

**Pitfalls:**

- Checking the type before the permissions: a read-only session would get `BadTypeMismatch` instead of `BadUserAccessDenied`.
- Accepting an Int32 for a Double variable: the type must be exactly the cell's kind.
- Reading the old value for the audit after writing the new one.

Validate: `cargo test -p fastua --test end_to_end session_read_write_browse` and `cargo test -p fastua --test events write_audit_events`

### Exercise 6.4

**Index ranges** · ★★☆ · `services/attribute.rs`

Write `parse_range`, `apply_range` and `splice_range`, following §1.3 and §2.3. Digits only (no sign, no spaces), `i < j` strictly for `i:j`. `apply_range` clips the end and works on characters for strings; `splice_range` requires `hi` within the current value and exactly `hi − lo + 1` new elements (`BadIndexRangeInvalid` otherwise), and `BadTypeMismatch` when the new value's type differs from the current one's.

**Why it matters.** An IndexRange lets a client read or write part of an array or string (`2:5`), which matters for large arrays. Parsing it strictly and checking the bounds precisely is what keeps a client from reading outside an array or growing it by accident.

**Before you start**, read:

- §1.3 and §2.3 (NumericRange);
- the `Variant::Array` and `VariantArray` types (module 1).

**Pitfalls:**

- Accepting `5:5` or `5:2`: the rule is `i < j` strictly.
- Slicing a string by bytes: a multi-byte UTF-8 character would be cut; work on `chars()`.
- Letting `splice_range` change the length of the array.

Validate: `cargo test -p fastua --test subscriptions methods_cancel_index_ranges_and_capabilities` and `index_ranges_on_write_and_monitored_items`

### Exercise 6.5

**Browse and BrowseNext** · ★★★ · `services/view.rs`

Write `BrowseSpec::matches`, `write_reference`, `browse_refs`, `browse_one` and `browse_next`.

- `matches`: direction, reference type (with or without subtypes, `ref_type_matches`), NodeClass mask (0 = all).
- `write_reference`: every field of a ReferenceDescription, filled according to the result mask, null or empty when not asked for; the TypeDefinition only for Objects and Variables.
- `browse_refs(space, node, spec, from, max, scratch)`: encode the matching references from index `from`, at most `max`; return their count and the index of the next matching reference if one remains.
- `browse_one`: write `Good`, the continuation point (or null) and the references; store a continuation point when needed, or write `BadNoContinuationPoints` if the session has too many.
- `browse_next(release, ids)`: find and **remove** each continuation point; unknown: `BadContinuationPointInvalid`; with `release`, answer Good with nothing; otherwise continue browsing from it (which may store a new one).

**Wire layouts.** A ReferenceDescription is always written in full, field by field; the result mask only decides whether a field holds its value or a null:

| Field | Type | Mask bit | When the bit is off |
|---|---|---|---|
| ReferenceTypeId | NodeId | `0x01` | null NodeId |
| IsForward | Boolean | `0x02` | `false` |
| NodeId | ExpandedNodeId | always | |
| BrowseName | QualifiedName | `0x08` | namespace 0, null name |
| DisplayName | LocalizedText | `0x10` | encoding byte 0 (empty) |
| NodeClass | Int32 | `0x04` | 0 |
| TypeDefinition | ExpandedNodeId | `0x20` | null NodeId |

A BrowseResult is a StatusCode, a ContinuationPoint (ByteString, null when there is none) and the array of references. `write_browse_error` writes a BrowseResult with only a status.

**How to proceed:**

1. `BrowseSpec::matches`: direction 0 is forward, 1 inverse, 2 both. The NodeClass mask is a bit set of NodeClass values; 0 means all.
2. `write_reference`, with the table above. The target node is `space.node(r.target)`; `type_definition()` gives its type, only meaningful for Objects and Variables.
3. `browse_refs` writes into `scratch` and counts. It must tell the caller where to resume: the index, in the node's `refs`, of the first matching reference that did **not** fit. Stop as soon as you find it.
4. `browse_one` writes the BrowseResult. The reference count goes before the references, which is why `browse_refs` writes into `scratch` first; then `w.raw(scratch)`. A continuation point stores everything needed to resume, including the snapshot `space` (an `Arc`, see §2.4) and `max`.
5. `browse_next`: take each continuation point out of the session's list (`swap_remove`), so it can be used only once, then either answer Good with no references (`release`) or call `browse_one` from `cp.next_ref`.

Hint: the test browses the Objects folder with a small `requestedMaxReferencesPerNode`, so continuation points are used; if the first page is right and the next one is wrong, look at the index returned by `browse_refs`.

**Why it matters.** Browse is how a client discovers the address space. A node can have thousands of references, so results are paged with continuation points, and each continuation point is server memory held for a client: it must be limited and used only once.

**Pitfalls:**

- Returning the index of the last reference written instead of the first one not written: the next page then repeats or skips one.
- Keeping a continuation point after `browse_next` used it.
- Writing the TypeDefinition for Methods or types: only Objects and Variables have one.

Validate: `cargo test -p fastua --test end_to_end session_read_write_browse`

### Exercise 6.6

**TranslateBrowsePaths** · ★★☆ · `services/view.rs`

Write `translate` with its helpers, following §2.5: `PathElement::decode` (one RelativePathElement), `PathElement::reference` (the reference type to follow, `References` with subtypes when null) and `follow_path` (walks the path from the start node, leaving the targets in `current`). Per path: unknown start node `BadNodeIdUnknown`, empty path `BadNothingToDo`, an element with an empty name `BadBrowseNameInvalid`, an unknown reference type `BadReferenceTypeIdInvalid`, no target `BadNoMatch`.

**Wire layouts.**

| Request: array of BrowsePath | Response: array of BrowsePathResult |
|---|---|
| `startingNode`: NodeId | `statusCode`: StatusCode |
| `relativePath`: array of RelativePathElement | `targets`: array of BrowsePathTarget |
| element: `referenceTypeId` NodeId, `isInverse` Boolean, `includeSubtypes` Boolean, `targetName` QualifiedName | target: `targetId` ExpandedNodeId, `remainingPathIndex` UInt32 |

The response ends with an empty `diagnosticInfos` array. A failed path is its status and an empty `targets` array.

**Helpers that already exist:** `session`, `check_count`, `begin`, `Reader::array(min_size, f)` (decodes an array element by element, with the length check of module 1), `space.find(&id)` (the node's position, or `None`), `space.node(i).refs` (each `Ref` has `forward`, `type_id`, `target`), `is_known_ref_type`, `ref_type_matches(t, base, include_subtypes)`, `Writer::local_expanded_node_id`.

**How to proceed:**

0. Like `browse` just above: `session(ctx, h, true)`, the item count with `length(6)` (the smallest BrowsePath) and `check_count`, the snapshot with `ctx.server.store.cached(ctx.space)`, then `begin(w, ids::TRANSLATE_BROWSE_PATHS_RESPONSE, h)` and the count. Decode the elements with `r.array(10, …)` (the smallest RelativePathElement); `Reader::qualified_name` reads a null name as empty.
1. Decode the whole path of an item first, then check it in the order of the statement: start node, empty path, empty name. Each failure writes its code and moves on to the next item: the other paths of the request still get an answer.
2. Walk the path. `current` holds the positions reached so far (the start node at first). For each element, fill `next` with the targets of the references of every node of `current` that go in the right direction (`rf.forward != inverse`), have a matching type and the right BrowseName (compare the whole `QualifiedName`, namespace and name); skip duplicates. Swap the two vectors. If `current` becomes empty, stop: `BadNoMatch`.
3. A null `referenceTypeId` means "any reference": `References` (`ids::REFERENCES`) with subtypes. The reference type is checked when its element is reached: a type that is not a known reference type stops the walk with `BadReferenceTypeIdInvalid`.
4. Write every node of `current` as a target with `remainingPathIndex` = `u32::MAX` (the path was fully resolved).

Hint: allocate `current` and `next` once, outside the loop over the paths, and `clear()` them for each path.

**Why it matters.** TranslateBrowsePaths turns a path of names (`Objects/Pump1/Speed`) into NodeIds. Clients use it at startup to find their variables without hard-coding ids, so a wrong error code or a missing match makes a client configuration fail.

**Pitfalls:**

- Comparing only the name of the BrowseName: the namespace must match too.
- Stopping all paths at the first failure: each path has its own result.
- Treating a null reference type as an error: it means any reference.

Validate: `cargo test -p fastua --test end_to_end translate_browse_paths`

## Going further

- Why does `browse` load the snapshot with `load_full()` (an `Arc`) while `read` uses `cached` (a reference)?
- `read` writes results while decoding. What happens to the half-written response if the 1 000th item fails to decode? (Module 5, `dispatch`.)
- RegisterNodes returns the same NodeIds. Why is that a valid implementation for this server, and what would a server with string NodeIds gain from returning numeric aliases?
