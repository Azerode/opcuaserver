# Step 22 — The services

Part 1 answered Browse, Read and Write correctly. This step makes them fastua's: one dispatcher that decodes the request header in one bounds check and writes every response straight into the transmit buffer, a Read of one value in ~33 ns of server work, attributes of every node class, index ranges, continuation points that survive a reload, TranslateBrowsePathsToNodeIds, RegisterNodes, discovery with filters, and per-session request counters that cost nothing when they are off. After this step, part 2's "fast core" is complete: a client sees fastua, except for the session services (step 26), security beyond Basic256Sha256 (part 3) and the subscription engine (part 4).

| | |
|---|---|
| **Specification** | [Part 4 §5.11](https://reference.opcfoundation.org/Core/Part4/v105/docs/5.11) (Attribute: Read, Write), [§5.9](https://reference.opcfoundation.org/Core/Part4/v105/docs/5.9) (View: Browse, BrowseNext, TranslateBrowsePathsToNodeIds, RegisterNodes), [§5.5](https://reference.opcfoundation.org/Core/Part4/v105/docs/5.5) (Discovery), [§7.33](https://reference.opcfoundation.org/Core/Part4/v105/docs/7.33) (RequestHeader), [Part 4 §7](https://reference.opcfoundation.org/Core/Part4/v105/docs/7) (NumericRange, TimestampsToReturn, ReferenceDescription), [Part 5 §12.9](https://reference.opcfoundation.org/Core/Part5/v105/docs/12.9) (SessionDiagnosticsDataType), [Part 3 §5](https://reference.opcfoundation.org/Core/Part3/v105/docs/5) (the attributes of each node class) |
| **You write** | `src/services/mod.rs` (dispatch, RequestHeader, faults, the session of a request), `src/services/attribute.rs`, `src/services/view.rs`, `src/services/discovery.rs`. The session services (`services/session.rs`, step 26) and the subscription services (`services/subscription.rs`, part 4) keep your part 1 code behind the new dispatcher; HistoryRead and HistoryUpdate answer Bad_ServiceUnsupported until part 5. |
| **Tests** | [`tests/step22.rs`](../tests/step22.rs) · `cargo course scratch check 22` |
| **Benchmark** | [`bench/step22.rs`](../bench/step22.rs) · `cargo course scratch bench 22`; network: `cargo course scratch bench net` |
| **Solution** | [solutions/22-services.md](../solutions/22-services.md) · reference code: fastua's [`services/`](../../../crates/fastua/src/services/mod.rs) |
| **Prerequisite** | step 21 |
| **Main course** | [module 5](../../modules/05-sessions.md) (exercises 5.1-5.4, 5.7: header, faults, dispatch, discovery), [module 6](../../modules/06-attribute-and-view.md) (exercises 6.1-6.6) |

## What you build

`services::dispatch(ctx, r, w)`: decode the request type and header, call the handler of the service, and if it fails, replace whatever it wrote with a ServiceFault. The handlers read their request from the reader and write their response into the writer as they go: no request struct, no response struct, no list of results. Read and Write cover every attribute of every node class and NumericRanges; Browse stores its continuation points with the address space snapshot they started on; TranslateBrowsePathsToNodeIds resolves paths by browse name; RegisterNodes and UnregisterNodes answer what a server that needs no registration answers; GetEndpoints and FindServers filter by transport profile and server URI. With `ServerConfig::session_diagnostics`, every request is counted in its session's diagnostics.

## Learning goals

- **OPC UA:** which failures are per operation (a StatusCode in the result) and which fail the whole request (a ServiceFault); TimestampsToReturn and which attributes have which timestamps; the attributes of each node class; NumericRange on strings, byte strings and arrays; ReferenceDescription and its result mask; continuation points and their lifetime; relative paths; the SessionDiagnostics counters.
- **Rust:** a `Ctx` of disjoint borrows (`&mut` to several fields of the connection at once); `Result<(), u32>` and a closure per operation so that `?` gives the per-item status; `#[cold]` and `#[inline(never)]` to keep rare paths out of the hot loop; `Reader::peek::<N>()` returning `Option<&[u8; N]>` for a fixed-layout fast path; `match` on tuples `(attribute, &node.kind)`.
- **Performance:** what a Read costs once the network is gone (decode, lookup, seqlock read, encode: ~33 ns, ~10 ns per extra value); why a non-Value attribute costs twice that (a `Variant` built and dropped); why an index range costs six times that and does not matter; what the counters of session diagnostics cost on and off.

## Before you start

`cargo course scratch check 21` passes. Open your part 1 Browse, Read and Write next to fastua's [`services/attribute.rs`](../../../crates/fastua/src/services/attribute.rs): the shape is the same (decode an item, write its result), the differences are where the time goes.

## 1. OPC UA: the rules

### 1.1 The whole request or one operation

A service fails as a whole (a **ServiceFault** with the code in its ResponseHeader) only for reasons that concern the whole request ([Part 4 §7.34](https://reference.opcfoundation.org/Core/Part4/v105/docs/7.34)): it does not decode (Bad_DecodingError), the service is unknown (Bad_ServiceUnsupported), the session is unknown, closed or not activated (Bad_SessionIdInvalid, Bad_SessionNotActivated), the list of operations is empty (Bad_NothingToDo) or too long (Bad_TooManyOperations), a parameter of the request is invalid (Bad_MaxAgeInvalid, Bad_TimestampsToReturnInvalid, Bad_ViewIdUnknown). Everything else (an unknown node, a wrong type, a read-only variable) is a StatusCode **of that operation**, and the other operations of the request go ahead. The results come in the order of the request.

GetEndpoints and FindServers need no session: a client calls them before it has one.

### 1.2 Read: timestamps and attributes

TimestampsToReturn ([§7.40](https://reference.opcfoundation.org/Core/Part4/v105/docs/7.40)): 0 Source, 1 Server, 2 Both, 3 Neither; anything else fails the request. Only the Value attribute has a source timestamp; the other attributes may carry a server timestamp. MaxAge must be ≥ 0 (and not NaN); a server that always reads the current value may ignore it otherwise.

Each node class has its own attributes ([Part 3 §5](https://reference.opcfoundation.org/Core/Part3/v105/docs/5)): NodeId, NodeClass, BrowseName, DisplayName, Description, WriteMask, UserWriteMask for all; Value, DataType, ValueRank, ArrayDimensions, AccessLevel, UserAccessLevel, MinimumSamplingInterval, Historizing, AccessLevelEx for variables; EventNotifier for objects; IsAbstract for types; Symmetric and InverseName for reference types; Executable and UserExecutable for methods; DataTypeDefinition for data types. An attribute the node does not have is Bad_AttributeIdInvalid **for that item**. UserAccessLevel is AccessLevel as seen by the user of the session: a read-only user sees the write bit cleared.

A DataEncoding in a ReadValueId asks for a structured value in another encoding ([§7.29](https://reference.opcfoundation.org/Core/Part4/v105/docs/7.29)): fastua has none to offer, so it is Bad_DataEncodingUnsupported for the Value attribute and Bad_DataEncodingInvalid for the others.

### 1.3 Write

Only the Value attribute of a writable variable can be written here: another attribute is Bad_NotWritable, Value on an object is Bad_AttributeIdInvalid, attribute 0 or past the last one is Bad_AttributeIdInvalid. The value must have exactly the variable's type (Bad_TypeMismatch otherwise, including an array for a scalar and a null String). The client may send a StatusCode and a source timestamp (both kept), but not a server timestamp (Bad_WriteNotSupported): the server timestamp is the server's. A user without write access gets Bad_UserAccessDenied.

### 1.4 NumericRange

`i` or `i:j` with `i < j`, one per dimension separated by commas ([§7.27](https://reference.opcfoundation.org/Core/Part4/v105/docs/7.27)). On strings and byte strings, the elements are the characters and the bytes. Read: a range that starts past the end is Bad_IndexRangeNoData, one that ends past it is clipped. Write: the new value must have exactly `j − i + 1` elements (Bad_IndexRangeInvalid), and the range must lie within the current value (Bad_IndexRangeNoData). A malformed range is Bad_IndexRangeInvalid; a valid range with more dimensions than the value is Bad_IndexRangeNoData.

### 1.5 Browse, continuation points, paths

Part 1's rules hold. Two more: a continuation point belongs to its session (another session's BrowseNext gets Bad_ContinuationPointInvalid), and a server may limit how many a session holds at once (Bad_NoContinuationPoints for the result that would need one more). BrowseNext with `releaseContinuationPoints` frees them without returning references. A server may also cap the references per node below what the client asks (fastua: `max_references_per_browse`, 1 000).

TranslateBrowsePathsToNodeIds ([§5.9.4](https://reference.opcfoundation.org/Core/Part4/v105/docs/5.9.4)) starts from a node and follows each element: reference type (null: any) with or without subtypes, forward or inverse, to targets whose BrowseName (namespace **and** name) is the one given. No target at some element: Bad_NoMatch. An empty path is Bad_NothingToDo, an empty name Bad_BrowseNameInvalid, an unknown start Bad_NodeIdUnknown. Each target comes with a RemainingPathIndex, `0xFFFFFFFF` when the whole path was resolved on this server.

RegisterNodes ([§5.9.5](https://reference.opcfoundation.org/Core/Part4/v105/docs/5.9.5)) lets a client announce nodes it will use often; the server may return other, faster ids. fastua's lookups are already as fast as they get, so it returns the same ids.

### 1.6 Session counters

SessionDiagnosticsDataType ([Part 5 §12.9](https://reference.opcfoundation.org/Core/Part5/v105/docs/12.9)) has, per session, a TotalRequestCount (total and errors), an UnauthorizedRequestCount and a ServiceCounter (total, errors) for each service. fastua counts them only with `session_diagnostics` on: they are read by an operator, not by a machine, and counting has a price (§3).

## 2. The Rust you need

### 2.1 A context of disjoint borrows

```rust
pub struct Ctx<'a> {
    pub server: &'a Arc<Server>,
    pub channel_id: u32,
    pub security: &'a Security,
    pub session: &'a mut Option<Arc<Session>>,      // the connection's last session
    pub space: &'a mut Option<Arc<AddressSpace>>,   // its last snapshot (step 18's `Store::cached`)
    pub conn: &'a mut ConnState,                    // state of the services that answer later
}
```

`channel.rs` builds it from four different fields of its `Connection`: the borrow checker accepts several `&mut` to **different fields** of one struct, where a method taking `&mut self` would lock all of them.

### 2.2 One closure per operation

```rust
let code = (|| {
    let node = space.get(&id).ok_or(status::BAD_NODE_ID_UNKNOWN)?;
    if attribute != attr::VALUE { return Err(status::BAD_NOT_WRITABLE); }
    ...
    Ok(())
})();
w.u32(code.err().unwrap_or(status::GOOD));
```

An immediately called closure is a small function with its own `return`: `?` and `return Err(code)` leave the closure, not the handler. The compiler inlines it.

### 2.3 Cold paths

`#[cold]` tells the compiler a function is rarely called: its calls are laid out off the hot path, and it is not inlined into it. `#[inline(never)]` guarantees the second part. The index-range paths and the session counters are both: a Read without a range never jumps into them, and its loop stays small.

### 2.4 A fixed-layout fast path

`Reader::peek::<46>()` returns `Option<&[u8; 46]>` without advancing: one bounds check, after which every index into the array is checked at compile time. Comparing a few bytes of it decides whether the header has the common layout; the fields are then copied out at fixed offsets.

## 3. Performance: what costs here

`bench/step22.rs` calls `dispatch` directly on encoded requests: no socket, no thread wake-up, only the services (4-core x86-64 VM):

| | fastua |
|---|---|
| Read x1 Value (decode, dispatch, encode) | ~33 ns |
| Read x100 Values, per value | ~10 ns |
| Read x1 BrowseName | ~71 ns |
| Read NamespaceArray[0:1] (index range) | ~200 ns |
| Write x1 Double | ~81 ns |
| Browse the Objects folder | ~176 ns |
| TranslateBrowsePaths, 3 elements | ~336 ns |
| GetEndpoints | ~125 ns |
| Read x1 Value, session diagnostics on | ~43 ns |

**33 ns for a whole Read.** The header fast path (one `peek`, three comparisons, the coarse clock), the cached session (one token comparison instead of a table lookup), the cached snapshot (one atomic load instead of an `Arc` clone), the ReadValueId fast path of step 14, the node lookup of step 17, the seqlock read and pre-encoded value of step 15, the 28-byte header block. Each extra value costs ~10 ns: the per-request part is ~23 ns.

**A non-Value attribute costs twice as much.** `attribute_value` builds a `Variant` (BrowseName: a `QualifiedName` in a `Box`, its string cloned), then encodes and drops it. Clients read these attributes when they browse, not in loops: not worth a cache. The Value of a variable is read thousands of times a second, which is why it has its own path.

**An index range costs six times as much, and does not matter.** Parsing the range, building a `DataValue`, slicing a vector of `Variant`s: hundreds of nanoseconds, all in `#[cold]` functions. What matters is that a Read **without** a range pays nothing for them: no branch in the loop beyond `range.filter(|s| !s.is_empty())`.

**Write costs more than Read.** Decoding a whole `DataValue` (a `Variant`, an optional status, optional timestamps), checking the type, then a seqlock write that re-encodes the value and stamps its block (step 15).

**Counting costs 10 ns.** With `session_diagnostics`, every request does two to five atomic increments on the session's counters (a locked instruction each on x86, and a cache line that the diagnostics reads of other connections also touch): ~10 ns more per Read, a third of it. Off, it costs one test of a boolean already in cache.

**Endpoints are encoded once.** GetEndpoints copies a buffer built when the server started (step 19); the 125 ns are the copy of ~5 KB of certificates. FindServers does the same with the ApplicationDescription.

## 4. The public items

```rust
// services/mod.rs
pub struct Ctx<'a> { /* §2.1 */ }
#[derive(Default)] pub struct ConnState { pub request_id: u32, pub deferred: bool, pub reply_to: Option<u32>,
    pub sessions: Vec<Arc<Session>>, pub timers_dirty: bool, pub max_response: usize }
impl ConnState { pub fn new(max_response: usize) -> ConnState; pub fn drive(&mut self, s: &Arc<Session>); }
pub struct RequestHeader { pub auth_token: NodeId, pub handle: u32, pub return_diagnostics: u32,
    pub timeout_hint: u32, pub ecdh: bool, pub now: i64 }
impl RequestHeader { pub fn decode(r: &mut Reader) -> DResult<RequestHeader>; }
pub fn write_response_header(w: &mut Writer, now: i64, handle: u32, result: u32);
pub fn begin_raw(w: &mut Writer, response_type: u32, now: i64, handle: u32);
pub fn write_fault(w: &mut Writer, handle: u32, code: u32);
pub fn dispatch(ctx: &mut Ctx, r: &mut Reader, w: &mut Writer) -> u32;   // returns the request handle
pub use attribute::{apply_range, attr, attribute_value, parse_range, splice_range};
// attribute.rs
pub fn parse_range(s: &str) -> Result<(usize, usize), bool>;   // Err(true): syntax, Err(false): dimensions
pub fn apply_range(v: &Variant, (lo, hi): (usize, usize)) -> Result<Variant, u32>;
pub fn splice_range(cur: &Variant, (lo, hi): (usize, usize), new: &Variant) -> Result<Variant, u32>;
pub fn attribute_value(node: &Node, attribute: u32, can_write: bool) -> Option<Variant>;
pub mod attr { pub const NODE_ID: u32 = 1; /* ... */ pub const ACCESS_LEVEL_EX: u32 = 27; }
```

`RequestHeader::ecdh` is set by the slow path when the AdditionalHeader asks for an ECDH key (step 25); until then, leave it false.

## 5. Tasks

### Task 22.1 — Header, responses, faults ★★☆

**How to proceed:** `RequestHeader::decode`: `peek::<46>()`; if byte 0 is `0x04` (a Guid NodeId), bytes 35..39 are `FF FF FF FF` (null AuditEntryId) and bytes 43..46 are `00 00 00` (null AdditionalHeader), read the token (namespace at 1..3, Guid at 3..19), the handle at 27, return diagnostics at 31, timeout hint at 39, `advance(46)`. Otherwise decode field by field (token, timestamp, handle, return diagnostics, audit entry id, timeout hint, AdditionalHeader as a raw extension object). Both paths stamp `now` with the coarse clock of step 13. `begin_raw`: the four-byte NodeId of the response type, then the ResponseHeader (timestamp, handle, Good, empty DiagnosticInfo, null string table, null AdditionalHeader) as one 28-byte block (`raw_prefix`). `write_fault`: the ServiceFault type id and a ResponseHeader carrying the code.

**Pitfalls:** the fast path taken for a token that is not a Guid (a numeric token has a different length: everything after it shifts); a fast path that forgets to advance the reader.

### Task 22.2 — The dispatcher ★★☆

**How to proceed:** `dispatch`: remember `w.len()`; decode the type id and the header (failure: a fault with handle 0, Bad_DecodingError); `match type_id.as_ns0()` to a handler `fn(&mut Ctx, &RequestHeader, &mut Reader, &mut Writer) -> SResult` (`type SResult = Result<(), u32>`), `_` → Bad_ServiceUnsupported; with `session_diagnostics`, call `count_request` (§2.3, Task 22.7); on `Err(code)`: report it to the server diagnostics (`rejected(session_service, code)`, step 19), `w.buf.truncate(start)` and `write_fault`. Return the handle: the channel needs it to replace a response that is too large (step 21).

`session_ref(ctx, header, must_be_active)`: if the cached session's token is not the header's, look it up (`server.find_session`, Bad_SessionIdInvalid) and cache it; a closed session is dropped from the cache and refused; when it must be active: activated (Bad_SessionNotActivated) and bound to this channel (Bad_SecureChannelIdInvalid); mark it touched (step 19's sweeper). `check_count(ctx, n)`: 0 → Bad_NothingToDo, more than `max_operations_per_request` → Bad_TooManyOperations.

**Pitfalls:** writing the fault after the partial response instead of in its place (the client decodes a Read response followed by garbage); counting the request before the handler ran (its result is not known).

### Task 22.3 — Read and the attributes ★★★

**Why it matters:** this is the hot path of an OPC UA server: everything else is measured against it.

**How to proceed:** `read`: the session (active), `can_write` of the session, MaxAge and TimestampsToReturn (§1.2) into a `Timestamps { source, server }`; `length(16)` and `check_count`; the cached snapshot (`store.cached(ctx.space)`); `begin`, the count, then per item:

1. `numeric_value_id(true)` (step 14), else the four fields;
2. `space.get(&id)` or Bad_NodeIdUnknown;
3. a non-empty range → `read_range` (Task 22.4); a non-empty encoding name → Bad_DataEncodingUnsupported (Value) or Bad_DataEncodingInvalid;
4. `write_attribute`: the Value of a variable with read access through its `ValueSource` (a `Cell`: `write_cell`, which uses `ValueCell::encode` of step 15 and falls back to the field-by-field encoding; the other sources build their value and encode it with the timestamps asked for); any other attribute through `attribute_value`, encoded as a DataValue with at most a server timestamp; `None` → Bad_AttributeIdInvalid.

Finish with an empty DiagnosticInfo array. `attribute_value(node, attribute, can_write)`: one `match (attribute, &node.kind)` over §1.2's table (ArrayDimensions only for `value_rank >= 1`, as many zeros as dimensions; UserAccessLevel without the write bits when `!can_write`; Historizing from the history-read access bit, false until part 5; WriteMask and UserWriteMask 0; MinimumSamplingInterval 0).

**Pitfalls:** a source timestamp on a non-Value attribute; the precise clock read for a `Cell` value (the cell carries its timestamps: the clock is read only for generated values); a `Vec` of results built and then encoded.

### Task 22.4 — Index ranges ★★☆

**How to proceed:** `parse_range` (§1.4; reject empty parts, signs, spaces, `i >= j`). `apply_range`: on an array, the items `lo..=min(hi, len − 1)`; on a String, the **characters**; on a ByteString, the bytes; `lo >= len` or another type → Bad_IndexRangeNoData. `splice_range`: String with String, ByteString with ByteString (else Bad_TypeMismatch), `hi < len` (else Bad_IndexRangeNoData), exactly `hi − lo + 1` new elements (else Bad_IndexRangeInvalid). `read_range` (`#[cold]`): parse, take the attribute's DataValue (for a Value: the cell's `to_data_value()` or the generated value; access checked), apply the range, encode the result with the timestamps asked for. `write_range` (`#[cold]`): parse, read the cell, splice, write the cell.

**Pitfalls:** slicing a String by bytes (`"héllo"[1..3]` panics in the middle of `é`); clipping on Write (the client gave exactly the elements it wants written).

### Task 22.5 — Write ★★☆

**How to proceed:** `write`: session (active) and `can_write`; `length(11)`, `check_count`, the snapshot; `now` once for the request (the server timestamp of every value written); `begin`, the count; per item, decode node, attribute, range and DataValue (always, even when the item fails: the next one follows it), and evaluate §1.3's rules in a closure (§2.2) in this order: node, attribute range, variable (Value on another class: Bad_AttributeIdInvalid, another attribute: Bad_NotWritable), Value only, access level, user, source is a `Cell`, no server timestamp, range → `write_range`, exact type, non-null string; then `cell.write(value, status or Good, source timestamp or now, now)`. Write the code.

In fastua, a write also raises an audit event when someone subscribes to events (`space.events.active()`); leave that out until part 5.

**Pitfalls:** stopping the decoding of the request at the first failed item; checking the user before the access level (a read-only variable is Bad_NotWritable for every user).

### Task 22.6 — Browse, BrowseNext, paths, registration ★★★

**How to proceed:**

- `BrowseSpec { direction, ref_type, include_subtypes, class_mask, result_mask }` with `matches(space, r)` (direction, `ref_type_matches` of step 16, class mask); `write_reference(w, space, r, mask)`: each field of the ReferenceDescription, or its null form when its mask bit is off (NodeId and TypeDefinition null, IsForward false, BrowseName and DisplayName empty, NodeClass 0); the target NodeId always.
- `browse_refs(space, node, spec, from, max, scratch)`: encode into `scratch` up to `max` matching references from index `from`; return the count and, if another matching reference remains, its index.
- `browse_one`: `browse_refs`; if more remain, check the session's count of continuation points, then store `ContinuationPoint { id: 16 random bytes, space: Arc clone of the snapshot, node, filter, max_refs, next_ref }` in the session; write status, the id or null, the count and `scratch`.
- `browse`: session; view must be null (Bad_ViewIdUnknown); the per-node maximum is the client's, capped by `max_references_per_browse` (0: the cap); `load_full()` (an `Arc` to keep in continuation points); per description: unknown node, direction > 2, unknown reference type are per-item errors; then `browse_one`.
- `browse_next`: find the id in **this** session's list and remove it (`swap_remove`); unknown → Bad_ContinuationPointInvalid; release → Good, no references; else `browse_one` from `next_ref` on the stored snapshot.
- `translate`: §1.5 with two vectors `current` and `next`, swapped after each element, without duplicates.
- `register_nodes` / `unregister_nodes`: session, `check_count`, the same ids / an empty response.

**Pitfalls:** a continuation point holding a node index without its snapshot (after a reload, the index points to another node); counting the continuation point before checking the limit.

### Task 22.7 — Discovery and counters ★☆☆

**How to proceed:** `get_endpoints`: URL, locale ids (skipped), profile URIs; an empty list selects every transport, otherwise only those named; `server.write_endpoints(w, [binary, https, https_json])` (step 19). `find_servers`: URL, locale ids, server URIs; an empty list or one containing the server's application URI → the pre-encoded ApplicationDescription array, otherwise an empty array. `count_request` (`#[cold]`, `#[inline(never)]`): only for the cached session whose token is the header's; total +1, errors +1 when the result is an error, unauthorized +1 for Bad_UserAccessDenied, and the service's pair (`diagnostics::service_slot`, step 19).

### Validate

```sh
cargo course scratch check 22
```

### Measure

`cargo course scratch bench 22`, then `cargo course scratch bench net`: the Read x1 round trip should be where step 21 left it (the services were never the large part of a round trip), and the line "Read x100" of the network bench should drop.

### When you are done

`browse` uses `store.load_full()` (an `Arc` clone: one atomic increment and later one decrement) where `read` uses `store.cached(ctx.space)` (no atomic operation at all). Why can't Browse use the cached reference? (Answer in the solution.)

## 6. Next

Part 3 completes the security. Step 23: every RSA security policy (Basic256Sha256, Aes128_Sha256_RsaOaep, Aes256_Sha256_RsaPss); step 24: the PKI, with its trusted, issuer and rejected stores and revocation lists.
