# Solution — Step 22, the services

[Statement](../steps/22-services.md) · Reference code: fastua's [`services/mod.rs`](../../../crates/fastua/src/services/mod.rs), [`attribute.rs`](../../../crates/fastua/src/services/attribute.rs), [`view.rs`](../../../crates/fastua/src/services/view.rs), [`discovery.rs`](../../../crates/fastua/src/services/discovery.rs). The dispatcher quoted below routes every service; until steps 26 to 33 bring them, the session, subscription and history arms call your part 1 code or answer Bad_ServiceUnsupported.

## Solution 22.1 — Header, responses, faults

**Approach, step by step:**

1. Write the generic decoder first and test it; then add the fast path in front of it and check that both give the same header for the common layout (the test `request_header_fast_and_slow_paths` does exactly that).
2. Write `begin_raw` as a byte array: the 28 bytes never change except the type id, the timestamp and the handle.

[`RequestHeader::decode`](../../../crates/fastua/src/services/mod.rs#L83) · [`write_response_header`](../../../crates/fastua/src/services/mod.rs#L133) · [`begin_raw`](../../../crates/fastua/src/services/mod.rs#L149) · [`write_fault`](../../../crates/fastua/src/services/mod.rs#L165)

```rust
impl RequestHeader {
    /// Decodes the header, with a fast path for the common layout.
    pub fn decode(r: &mut Reader) -> DResult<RequestHeader> {
        // Fast path, one bounds check: Guid token (what this server issues),
        // null auditEntryId, null additionalHeader.
        if let Some(b) = r.peek::<46>() {
            if b[0] == 0x04 && b[35..39] == [0xFF; 4] && b[43..46] == [0, 0, 0] {
                let u32_at = |i: usize| u32::from_le_bytes(b[i..i + 4].try_into().unwrap());
                let auth_token = NodeId::Guid(u16::from_le_bytes([b[1], b[2]]), b[3..19].try_into().unwrap());
                let h = RequestHeader {
                    auth_token,
                    handle: u32_at(27),
                    return_diagnostics: u32_at(31),
                    timeout_hint: u32_at(39),
                    ecdh: false,
                    now: coarse_now_ticks(),
                };
                r.advance(46);
                return Ok(h);
            }
        }
        let auth_token = r.node_id()?;
        let _timestamp = r.i64()?;
        let handle = r.u32()?;
        let return_diagnostics = r.u32()?;
        let _audit = r.str()?;
        let timeout_hint = r.u32()?;
        let (additional, _, body) = r.extension_object_raw()?;
        let ecdh = additional.as_ns0() == Some(ids::ADDITIONAL_PARAMETERS_ENCODING) && requests_ecdh(body);
        Ok(RequestHeader { auth_token, handle, return_diagnostics, timeout_hint, ecdh, now: coarse_now_ticks() })
    }
}

#[inline]
pub fn write_response_header(w: &mut Writer, now: i64, handle: u32, result: u32) {
    w.i64(now);
    w.u32(handle);
    w.u32(result);
    w.empty_diagnostic_info();
    w.null_array(); // stringTable
    w.null_extension_object();
}

#[inline]
pub fn begin_raw(w: &mut Writer, response_type: u32, now: i64, handle: u32) {
    // Every response type id fits the 4-byte NodeId encoding: type id and
    // ResponseHeader go out as one 32-byte block.
    debug_assert!(response_type <= 0xFFFF);
    let mut b = [0u8; 32];
    b[0] = 0x01;
    b[2..4].copy_from_slice(&(response_type as u16).to_le_bytes());
    b[4..12].copy_from_slice(&now.to_le_bytes());
    b[12..16].copy_from_slice(&handle.to_le_bytes());
    // 16..20 serviceResult Good, 20 empty DiagnosticInfo
    b[21..25].copy_from_slice(&(-1i32).to_le_bytes()); // null stringTable
    // 25..28 null additionalHeader
    w.raw_prefix(&b, 28);
}

pub fn write_fault(w: &mut Writer, handle: u32, code: u32) {
    w.node_id(&NodeId::ns0(ids::SERVICE_FAULT));
    write_response_header(w, now_ticks(), handle, code);
}
```

**How it works:**

- The layout of the fast path: byte 0 is the NodeId encoding (`0x04`, Guid), 1-2 its namespace, 3-18 the Guid; 19-26 the client's timestamp (ignored); 27 the handle; 31 return diagnostics; 35-38 the AuditEntryId length, `-1` for null; 39 the timeout hint; 43-45 a null ExtensionObject (two-byte NodeId 0, encoding byte 0).
- `peek::<46>()` gives `Option<&[u8; 46]>`: after the one check that 46 bytes are there, every `b[i]` with a constant `i` is known in bounds at compile time and compiles to a plain load.
- `b[3..19].try_into().unwrap()` turns a slice of constant length into `[u8; 16]`; the `unwrap` cannot fail and the compiler removes it.
- `raw_prefix(&b, 28)` copies the 32-byte array and keeps 28 bytes: a 32-byte copy is two vector stores, cheaper than a 28-byte one.
- The fault uses the precise clock (`now_ticks`): it is rare. The responses use the header's `now`, read once from the coarse clock when the request was decoded.

**Common mistakes:** taking the fast path on the length alone (any header of 46 bytes or more passes a length check); forgetting that the AuditEntryId may be an empty string (length 0, not `-1`): that is the slow path, correctly; writing the response header with the field-by-field writer in `begin` (correct, but five calls and five capacity checks per response).

## Solution 22.2 — The dispatcher

[`dispatch`](../../../crates/fastua/src/services/mod.rs#L174) · [`session_ref`](../../../crates/fastua/src/services/mod.rs#L262) · [`check_count`](../../../crates/fastua/src/services/mod.rs#L288)

```rust
pub fn dispatch(ctx: &mut Ctx, r: &mut Reader, w: &mut Writer) -> u32 {
    let start = w.len();
    let (type_id, header) = match r.node_id().and_then(|t| Ok((t, RequestHeader::decode(r)?))) {
        Ok(v) => v,
        Err(_) => {
            write_fault(w, 0, status::BAD_DECODING_ERROR);
            return 0;
        }
    };
    let handle = header.handle;
    let result = match type_id.as_ns0() {
        Some(ids::READ_REQUEST) => attribute::read(ctx, &header, r, w),
        Some(ids::WRITE_REQUEST) => attribute::write(ctx, &header, r, w),
        Some(ids::BROWSE_REQUEST) => view::browse(ctx, &header, r, w),
        Some(ids::BROWSE_NEXT_REQUEST) => view::browse_next(ctx, &header, r, w),
        Some(ids::TRANSLATE_BROWSE_PATHS_REQUEST) => view::translate(ctx, &header, r, w),
        Some(ids::REGISTER_NODES_REQUEST) => view::register_nodes(ctx, &header, r, w),
        Some(ids::UNREGISTER_NODES_REQUEST) => view::unregister_nodes(ctx, &header, r, w),
        Some(ids::GET_ENDPOINTS_REQUEST) => discovery::get_endpoints(ctx, &header, r, w),
        Some(ids::FIND_SERVERS_REQUEST) => discovery::find_servers(ctx, &header, r, w),
        Some(ids::CREATE_SESSION_REQUEST) => session::create_session(ctx, &header, r, w),
        Some(ids::ACTIVATE_SESSION_REQUEST) => session::activate_session(ctx, &header, r, w),
        Some(ids::CLOSE_SESSION_REQUEST) => session::close_session(ctx, &header, r, w),
        Some(ids::PUBLISH_REQUEST) => subscription::publish(ctx, &header, r, w),
        // ... the other subscription services (steps 28 and 29), HistoryRead and HistoryUpdate (part 5) ...
        _ => Err(status::BAD_SERVICE_UNSUPPORTED),
    };
    if ctx.server.config.session_diagnostics {
        count_request(ctx, &header, &type_id, result);
    }
    if let Err(code) = result {
        let session_service =
            matches!(type_id.as_ns0(), Some(ids::CREATE_SESSION_REQUEST | ids::ACTIVATE_SESSION_REQUEST));
        ctx.server.store.info().diagnostics.rejected(session_service, code);
        w.buf.truncate(start);
        write_fault(w, handle, code);
    }
    handle
}

#[inline]
pub(crate) fn session_ref<'c>(
    ctx: &'c mut Ctx,
    header: &RequestHeader,
    must_be_active: bool,
) -> Result<&'c Arc<Session>, u32> {
    if !ctx.session.as_ref().is_some_and(|s| s.token == header.auth_token) {
        let s = ctx.server.find_session(&header.auth_token).ok_or(status::BAD_SESSION_ID_INVALID)?;
        *ctx.session = Some(s);
    }
    if ctx.session.as_ref().is_some_and(|s| s.closed.load(Ordering::Acquire)) {
        *ctx.session = None;
        return Err(status::BAD_SESSION_ID_INVALID);
    }
    let s = ctx.session.as_ref().unwrap();
    if must_be_active {
        if !s.activated.load(Ordering::Acquire) {
            return Err(status::BAD_SESSION_NOT_ACTIVATED);
        }
        if s.channel_id.load(Ordering::Acquire) != ctx.channel_id {
            return Err(status::BAD_SECURE_CHANNEL_ID_INVALID);
        }
    }
    s.touched.store(true, Ordering::Relaxed);
    Ok(s)
}

pub(crate) fn check_count(ctx: &Ctx, n: usize) -> SResult {
    if n == 0 {
        return Err(status::BAD_NOTHING_TO_DO);
    }
    if n > ctx.server.limits().max_operations_per_request {
        return Err(status::BAD_TOO_MANY_OPERATIONS);
    }
    Ok(())
}
```

**How it works:**

- `w.buf.truncate(start)` erases everything the handler wrote, whatever it was (a header, a count, half the results): the fault takes its place in the same buffer, and the channel still sends one response.
- `r.node_id().and_then(|t| Ok((t, RequestHeader::decode(r)?)))` decodes both with one error path. A request whose header does not decode has no handle to echo: 0.
- The cached session turns the common case into one comparison of two Guid NodeIds; `find_session` (a hash lookup under a read lock, ~22 ns at step 19) only runs when the connection changes session. `session` (without `_ref`) clones the `Arc` for the handlers that keep it.
- `touched` is a relaxed store of `true`: the sweeper of step 19 turns it into a "last activity" time once a second. Reading the clock here would cost more than the whole Read.
- `match` on `Option<u32>` with constants compiles to a jump table or a short binary search: the order of the arms does not matter for speed.

**Common mistakes:** `ctx.session` kept after the session closed (a closed session must be refused even when cached); checking the channel for GetEndpoints (no session at all is required); returning the error code of the first failed **operation** as the service result.

## Solution 22.3 — Read and the attributes

[`read`](../../../crates/fastua/src/services/attribute.rs#L323) · [`write_attribute`](../../../crates/fastua/src/services/attribute.rs#L122) · [`write_cell`](../../../crates/fastua/src/services/attribute.rs#L64) · [`write_value`](../../../crates/fastua/src/services/attribute.rs#L96) · [`attribute_value`](../../../crates/fastua/src/services/attribute.rs#L275)

```rust
pub(super) fn read(ctx: &mut Ctx, h: &RequestHeader, r: &mut Reader, w: &mut Writer) -> SResult {
    let can_write = session_ref(ctx, h, true)?.can_write.load(Ordering::Relaxed);
    let max_age = r.f64().map_err(decode_err)?;
    let ttr = r.u32().map_err(decode_err)?;
    if max_age.is_nan() || max_age < 0.0 {
        return Err(status::BAD_MAX_AGE_INVALID);
    }
    let ts = match ttr {
        0 => Timestamps { source: true, server: false },
        1 => Timestamps { source: false, server: true },
        2 => Timestamps { source: true, server: true },
        3 => Timestamps { source: false, server: false },
        _ => return Err(status::BAD_TIMESTAMPS_TO_RETURN_INVALID),
    };
    // Minimum encoded sizes: NodeId 2, UInt32 4, String 4, QualifiedName 6.
    let n = r.length(16).map_err(decode_err)?.unwrap_or(0);
    check_count(ctx, n)?;

    let space = ctx.server.store.cached(ctx.space);
    begin(w, ids::READ_RESPONSE, h);
    w.i32(n as i32);
    for _ in 0..n {
        let (id, attribute, range, enc_name) = match r.numeric_value_id(true) {
            Some((id, attribute)) => (id, attribute, None, None),
            None => {
                let id = r.node_id().map_err(decode_err)?;
                let attribute = r.u32().map_err(decode_err)?;
                let range = r.str().map_err(decode_err)?;
                let (_, enc_name) = r.qualified_name_ref().map_err(decode_err)?;
                (id, attribute, range, enc_name)
            }
        };
        let Some(node) = space.get(&id) else {
            write_bad(w, status::BAD_NODE_ID_UNKNOWN);
            continue;
        };
        if let Some(range) = range.filter(|s| !s.is_empty()) {
            read_range(w, space, node, attribute, range, ts, can_write);
            continue;
        }
        if enc_name.is_some_and(|s| !s.is_empty()) {
            let bad = if attribute == attr::VALUE {
                status::BAD_DATA_ENCODING_UNSUPPORTED
            } else {
                status::BAD_DATA_ENCODING_INVALID
            };
            write_bad(w, bad);
            continue;
        }
        write_attribute(w, space, node, attribute, ts, can_write);
    }
    w.empty_array(); // diagnosticInfos
    Ok(())
}

fn write_attribute(w: &mut Writer, space: &AddressSpace, node: &Node, attribute: u32, ts: Timestamps, can_write: bool) {
    if let (attr::VALUE, NodeKind::Variable { value, access, .. }) = (attribute, &node.kind) {
        if access & ACCESS_READ == 0 {
            return write_bad(w, status::BAD_NOT_READABLE);
        }
        return write_value(w, space, value, ts);
    }
    match attribute_value(node, attribute, can_write) {
        Some(v) => write_attr(w, &v, ts),
        None => write_bad(w, status::BAD_ATTRIBUTE_ID_INVALID),
    }
}

#[inline]
fn write_cell(w: &mut Writer, cell: &ValueCell, ts: Timestamps) {
    let mut buf = [0u8; crate::value::ENCODED_MAX];
    if let Some(n) = cell.encode(ts.source, ts.server, &mut buf) {
        return w.raw_prefix(&buf, n);
    }
    let s = cell.read();
    // ... mask, variant, status, timestamps, field by field ...
}

fn write_value(w: &mut Writer, space: &AddressSpace, src: &ValueSource, ts: Timestamps) {
    match src {
        ValueSource::Cell(c) => write_cell(w, c, ts),
        ValueSource::Static(v) => write_dynamic(w, v, ts, now_ticks()),
        ValueSource::CurrentTime => {
            let now = now_ticks();
            write_dynamic(w, &Variant::DateTime(now), ts, now)
        }
        ValueSource::ServerStatus => write_dynamic(w, &encode_server_status(&space.info), ts, now_ticks()),
        ValueSource::Diagnostics(i) => write_dynamic(w, &space.info.diagnostics.value(*i), ts, now_ticks()),
    }
}

pub fn attribute_value(node: &Node, attribute: u32, can_write: bool) -> Option<Variant> {
    use attr::*;
    Some(match (attribute, &node.kind) {
        (NODE_ID, _) => Variant::NodeId(Box::new(node.id.clone())),
        (NODE_CLASS, _) => Variant::Int32(node.class() as i32),
        (BROWSE_NAME, _) => Variant::QualifiedName(Box::new(node.browse_name.clone())),
        (DISPLAY_NAME, _) => Variant::LocalizedText(Box::new(node.display_name.clone())),
        (DESCRIPTION, _) => Variant::LocalizedText(Box::new(node.description.clone()?)),
        (WRITE_MASK | USER_WRITE_MASK, _) => Variant::UInt32(0),
        (IS_ABSTRACT, NodeKind::ObjectType { is_abstract })
        | (IS_ABSTRACT, NodeKind::VariableType { is_abstract, .. })
        | (IS_ABSTRACT, NodeKind::DataType { is_abstract, .. })
        | (IS_ABSTRACT, NodeKind::ReferenceType { is_abstract, .. }) => Variant::Boolean(*is_abstract),
        (SYMMETRIC, NodeKind::ReferenceType { symmetric, .. }) => Variant::Boolean(*symmetric),
        (INVERSE_NAME, NodeKind::ReferenceType { inverse_name: Some(n), .. }) => {
            Variant::LocalizedText(Box::new(n.clone()))
        }
        (EVENT_NOTIFIER, NodeKind::Object { event_notifier }) => Variant::Byte(*event_notifier),
        (DATA_TYPE, NodeKind::Variable { data_type, .. }) | (DATA_TYPE, NodeKind::VariableType { data_type, .. }) => {
            Variant::NodeId(Box::new(data_type.clone()))
        }
        (VALUE_RANK, NodeKind::Variable { value_rank, .. })
        | (VALUE_RANK, NodeKind::VariableType { value_rank, .. }) => Variant::Int32(*value_rank),
        (ARRAY_DIMENSIONS, NodeKind::Variable { value_rank, .. }) if *value_rank >= 1 => {
            Variant::Array(Box::new(VariantArray {
                type_id: builtin::UINT32,
                items: vec![Variant::UInt32(0); *value_rank as usize],
                dims: None,
            }))
        }
        (ACCESS_LEVEL, NodeKind::Variable { access, .. }) => Variant::Byte(*access),
        (USER_ACCESS_LEVEL, NodeKind::Variable { access, .. }) => {
            let mask = ACCESS_WRITE | crate::history::ACCESS_HISTORY_WRITE;
            Variant::Byte(if can_write { *access } else { *access & !mask })
        }
        (ACCESS_LEVEL_EX, NodeKind::Variable { access, .. }) => Variant::UInt32(*access as u32),
        (MINIMUM_SAMPLING_INTERVAL, NodeKind::Variable { .. }) => Variant::Double(0.0),
        (HISTORIZING, NodeKind::Variable { access, .. }) => {
            Variant::Boolean(access & crate::history::ACCESS_HISTORY_READ != 0)
        }
        (EXECUTABLE, NodeKind::Method { executable }) | (USER_EXECUTABLE, NodeKind::Method { executable }) => {
            Variant::Boolean(*executable)
        }
        (DATA_TYPE_DEFINITION, NodeKind::DataType { definition: Some(d), .. }) => (**d).clone(),
        _ => return None,
    })
}
```

Until part 5, define `ACCESS_HISTORY_READ` (bit 2, value 4) and `ACCESS_HISTORY_WRITE` (bit 3, value 8) next to `ACCESS_READ` and `ACCESS_WRITE`; fastua keeps them in `history.rs`.

**How it works:**

- The response is written while the request is read: the count goes out first (`w.i32(n)`), then one DataValue per item. A bad item is two bytes (`0x02` and the code): no allocation, no struct.
- `length(16)` bounds the announced count by the bytes left (each ReadValueId takes at least 16): a client announcing 2³¹ items cannot make the server reserve anything.
- `store.cached(ctx.space)` returns `&AddressSpace` borrowed from the connection's cache: no reference count touched per request.
- The `if let (attr::VALUE, NodeKind::Variable { .. }) = (attribute, &node.kind)` tuple pattern is the hot case, checked first; everything else goes through the general `match`.
- `write_cell` tries the cell's pre-encoded bytes (step 15): a copy of up to `ENCODED_MAX` bytes; only a value too large for it (a long string) is read and encoded field by field.
- `node.description.clone()?` inside `Some(match ...)`: the `?` on an `Option` returns `None` from the function, so a node without a description has no Description attribute (Bad_AttributeIdInvalid).

**Common mistakes:** treating NaN as a valid MaxAge (`max_age < 0.0` is false for NaN: test `is_nan()` too); reading the clock for every `Cell` value; using `space.find` instead of `space.get` (both work, `get` is step 17's lookup that returns the node itself); forgetting `w.empty_array()` at the end (the client then fails to decode the response).

## Solution 22.4 — Index ranges

[`parse_range`](../../../crates/fastua/src/services/attribute.rs#L137) · [`apply_range`](../../../crates/fastua/src/services/attribute.rs#L161) · [`splice_range`](../../../crates/fastua/src/services/attribute.rs#L198) · [`read_range`](../../../crates/fastua/src/services/attribute.rs#L226) · [`write_range`](../../../crates/fastua/src/services/attribute.rs#L183)

```rust
pub fn parse_range(s: &str) -> Result<(usize, usize), bool> {
    if s.contains(',') {
        let valid = s.split(',').all(|d| parse_range(d).is_ok());
        return Err(!valid);
    }
    let num = |x: &str| -> Result<usize, bool> {
        if x.is_empty() || !x.bytes().all(|b| b.is_ascii_digit()) {
            return Err(true);
        }
        x.parse().map_err(|_| true)
    };
    match s.split_once(':') {
        None => num(s).map(|i| (i, i)),
        Some((a, b)) => {
            let (a, b) = (num(a)?, num(b)?);
            if a >= b {
                return Err(true);
            }
            Ok((a, b))
        }
    }
}

pub fn apply_range(v: &Variant, (lo, hi): (usize, usize)) -> Result<Variant, u32> {
    let no_data = status::BAD_INDEX_RANGE_NO_DATA;
    let span = |len: usize| if lo >= len { Err(no_data) } else { Ok(lo..hi.min(len - 1) + 1) };
    Ok(match v {
        Variant::Array(a) => Variant::Array(Box::new(VariantArray {
            type_id: a.type_id,
            items: a.items[span(a.items.len())?].to_vec(),
            dims: None,
        })),
        Variant::String(Some(s)) => {
            let chars: Vec<char> = s.chars().collect();
            Variant::String(Some(chars[span(chars.len())?].iter().collect::<String>().into()))
        }
        Variant::ByteString(Some(b)) => Variant::ByteString(Some(b[span(b.len())?].into())),
        _ => return Err(no_data),
    })
}

pub fn splice_range(cur: &Variant, (lo, hi): (usize, usize), new: &Variant) -> Result<Variant, u32> {
    fn splice<T: Clone>(cur: &[T], lo: usize, hi: usize, new: &[T]) -> Result<Vec<T>, u32> {
        if hi >= cur.len() {
            return Err(status::BAD_INDEX_RANGE_NO_DATA);
        }
        if new.len() != hi - lo + 1 {
            return Err(status::BAD_INDEX_RANGE_INVALID);
        }
        let mut out = cur.to_vec();
        out[lo..=hi].clone_from_slice(new);
        Ok(out)
    }
    match (cur, new) {
        (Variant::String(Some(c)), Variant::String(Some(n))) => {
            let c: Vec<char> = c.chars().collect();
            let n: Vec<char> = n.chars().collect();
            Ok(Variant::String(Some(splice(&c, lo, hi, &n)?.into_iter().collect::<String>().into())))
        }
        (Variant::ByteString(Some(c)), Variant::ByteString(Some(n))) => {
            Ok(Variant::ByteString(Some(splice(c, lo, hi, n)?.into())))
        }
        (Variant::String(_) | Variant::ByteString(_), _) => Err(status::BAD_TYPE_MISMATCH),
        _ => Err(status::BAD_INDEX_RANGE_NO_DATA),
    }
}

#[cold]
fn write_range(cell: &ValueCell, range: &str, dv: &DataValue, now: i64) -> Result<(), u32> {
    let (lo, hi) = match parse_range(range) {
        Ok(r) => r,
        Err(true) => return Err(status::BAD_INDEX_RANGE_INVALID),
        Err(false) => return Err(status::BAD_INDEX_RANGE_NO_DATA),
    };
    let cur = cell.read().value;
    let new = dv.value.as_ref().ok_or(status::BAD_TYPE_MISMATCH)?;
    let value = splice_range(&cur, (lo, hi), new)?;
    cell.write(&value, dv.status.unwrap_or(status::GOOD), dv.source_timestamp.unwrap_or(now), now);
    Ok(())
}
```

`read_range` (also `#[cold]`) parses the range the same way, builds the attribute's `DataValue` (`cell.to_data_value()` for a cell, the generated value otherwise, `attribute_value` for the other attributes), applies the range and encodes the result with `w.data_value`, keeping the source timestamp and the status as TimestampsToReturn asks.

**How it works:**

- `Result<_, bool>` carries the one bit the callers need: `Err(true)` → Bad_IndexRangeInvalid, `Err(false)` → Bad_IndexRangeNoData. A multi-dimensional range is checked for syntax and then refused for data: no configured value has two dimensions.
- `x.bytes().all(is_ascii_digit)` before `parse`: `usize::from_str` accepts a leading `+`, which NumericRange does not.
- `hi.min(len - 1) + 1` clips on Read; `splice` refuses on Write. The two operations disagree on purpose (§1.4 of the statement).
- Strings go through `Vec<char>`: the range counts characters. `"héllo"` is 6 bytes and 5 characters; slicing its bytes at 1..3 would cut `é` in half and panic.
- The generic inner `fn splice<T: Clone>` serves `char` and `u8` alike; it is a nested function, visible only inside `splice_range`.

**Common mistakes:** `a > b` instead of `a >= b` (`"1:1"` is not a valid range: a single element is written `"1"`); clipping on Write; computing `len - 1` with `len == 0` (an empty string: `lo >= len` must be tested first, as `span` does).

## Solution 22.5 — Write

[`write`](../../../crates/fastua/src/services/attribute.rs#L378)

```rust
pub(super) fn write(ctx: &mut Ctx, h: &RequestHeader, r: &mut Reader, w: &mut Writer) -> SResult {
    let can_write = session_ref(ctx, h, true)?.can_write.load(Ordering::Relaxed);
    let n = r.length(11).map_err(decode_err)?.unwrap_or(0);
    check_count(ctx, n)?;
    let space = ctx.server.store.cached(ctx.space);
    let now = now_ticks(); // server timestamp of the written values
    begin(w, ids::WRITE_RESPONSE, h);
    w.i32(n as i32);
    for _ in 0..n {
        let id = r.node_id().map_err(decode_err)?;
        let attribute = r.u32().map_err(decode_err)?;
        let range = r.str().map_err(decode_err)?;
        let dv = r.data_value().map_err(decode_err)?;
        let code = (|| {
            let node = space.get(&id).ok_or(status::BAD_NODE_ID_UNKNOWN)?;
            if attribute == 0 || attribute > attr::ACCESS_LEVEL_EX {
                return Err(status::BAD_ATTRIBUTE_ID_INVALID);
            }
            let NodeKind::Variable { access, value, .. } = &node.kind else {
                return Err(if attribute == attr::VALUE {
                    status::BAD_ATTRIBUTE_ID_INVALID
                } else {
                    status::BAD_NOT_WRITABLE
                });
            };
            if attribute != attr::VALUE {
                return Err(status::BAD_NOT_WRITABLE);
            }
            if access & ACCESS_WRITE == 0 {
                return Err(status::BAD_NOT_WRITABLE);
            }
            if !can_write {
                return Err(status::BAD_USER_ACCESS_DENIED);
            }
            let ValueSource::Cell(cell) = value else {
                return Err(status::BAD_NOT_WRITABLE);
            };
            if dv.server_timestamp.is_some() {
                return Err(status::BAD_WRITE_NOT_SUPPORTED);
            }
            if let Some(range) = range.filter(|s| !s.is_empty()) {
                return write_range(cell, range, &dv, now);
            }
            let v = dv.value.as_ref().ok_or(status::BAD_TYPE_MISMATCH)?;
            if matches!(v, Variant::Array(_)) || v.type_id() != cell.kind() {
                return Err(status::BAD_TYPE_MISMATCH);
            }
            if matches!(v, Variant::String(None) | Variant::ByteString(None)) {
                return Err(status::BAD_TYPE_MISMATCH);
            }
            cell.write(v, dv.status.unwrap_or(status::GOOD), dv.source_timestamp.unwrap_or(now), now);
            Ok(())
        })();
        w.u32(code.err().unwrap_or(status::GOOD));
    }
    w.empty_array();
    Ok(())
}
```

fastua's version also keeps the old value and raises an AuditWriteUpdateEvent when someone subscribes to events (`space.events.active()`, `audit_write`): you add those lines at step 30.

**How it works:**

- The four fields of the item are decoded **before** the closure: whatever the outcome, the reader ends at the next item.
- `let ... else` binds the variable's fields or returns from the closure: the happy path stays unindented.
- `now` is read once per request, with the precise clock: a written value's server timestamp is data a client may compare, so it gets the real time; one clock read per request, not per value.
- `cell.kind()` is the built-in type of the cell (step 15); comparing type ids is one integer comparison.

**Common mistakes:** a `?` on a decoding error inside the closure (it would become the item's status instead of failing the request); accepting a null `String` for a String variable (the specification lets a server refuse it, and a null breaks clients that display the value); writing with the client's server timestamp.

## Solution 22.6 — Browse, BrowseNext, paths, registration

[`BrowseSpec::matches`](../../../crates/fastua/src/services/view.rs#L22) · [`write_reference`](../../../crates/fastua/src/services/view.rs#L34) · [`browse_refs`](../../../crates/fastua/src/services/view.rs#L65) · [`browse_one`](../../../crates/fastua/src/services/view.rs#L91) · [`browse`](../../../crates/fastua/src/services/view.rs#L140) · [`browse_next`](../../../crates/fastua/src/services/view.rs#L194) · [`translate`](../../../crates/fastua/src/services/view.rs#L230) · [`follow_path`](../../../crates/fastua/src/services/view.rs#L290) · [`register_nodes`](../../../crates/fastua/src/services/view.rs#L328)

```rust
fn browse_one(
    w: &mut Writer,
    session: &Session,
    space: &Arc<AddressSpace>,
    node: u32,
    spec: BrowseSpec,
    from: usize,
    max: usize,
    scratch: &mut Vec<u8>,
    limit_cps: usize,
) {
    scratch.clear();
    let (count, more) = browse_refs(space, node, &spec, from, max, scratch);
    let mut cp_id = None;
    if let Some(next_ref) = more {
        let mut cps = session.continuation_points.lock().unwrap_or_else(|e| e.into_inner());
        if cps.len() >= limit_cps {
            write_browse_error(w, status::BAD_NO_CONTINUATION_POINTS);
            return;
        }
        let mut id = [0u8; 16];
        random_bytes(&mut id);
        cps.push(ContinuationPoint {
            id,
            space: space.clone(),
            node,
            direction: spec.direction,
            ref_type: spec.ref_type,
            include_subtypes: spec.include_subtypes,
            class_mask: spec.class_mask,
            result_mask: spec.result_mask,
            max_refs: max,
            next_ref,
        });
        cp_id = Some(id);
    }
    w.u32(status::GOOD);
    w.bytes(cp_id.as_ref().map(|c| &c[..]));
    w.i32(count as i32);
    w.raw(scratch);
}

pub(super) fn browse_next(ctx: &mut Ctx, h: &RequestHeader, r: &mut Reader, w: &mut Writer) -> SResult {
    let s = session(ctx, h, true)?;
    let release = r.bool().map_err(decode_err)?;
    let n = r.length(4).map_err(decode_err)?.unwrap_or(0);
    check_count(ctx, n)?;
    let limit_cps = ctx.server.limits().max_browse_continuation_points;
    let mut scratch = Vec::with_capacity(1024);
    begin(w, ids::BROWSE_NEXT_RESPONSE, h);
    w.i32(n as i32);
    for _ in 0..n {
        let id = r.bytes().map_err(decode_err)?.unwrap_or(&[]);
        let cp = {
            let mut cps = s.continuation_points.lock().unwrap_or_else(|e| e.into_inner());
            cps.iter().position(|c| c.id[..] == *id).map(|i| cps.swap_remove(i))
        };
        let Some(cp) = cp else {
            write_browse_error(w, status::BAD_CONTINUATION_POINT_INVALID);
            continue;
        };
        if release {
            write_browse_error(w, status::GOOD);
            continue;
        }
        let spec = BrowseSpec {
            direction: cp.direction,
            ref_type: cp.ref_type,
            include_subtypes: cp.include_subtypes,
            class_mask: cp.class_mask,
            result_mask: cp.result_mask,
        };
        browse_one(w, &s, &cp.space, cp.node, spec, cp.next_ref, cp.max_refs, &mut scratch, limit_cps);
    }
    w.empty_array();
    Ok(())
}

fn follow_path(
    space: &crate::address_space::AddressSpace,
    start: &NodeId,
    path: &[PathElement],
    current: &mut Vec<u32>,
    next: &mut Vec<u32>,
) -> Result<(), u32> {
    let start = space.find(start).ok_or(status::BAD_NODE_ID_UNKNOWN)?;
    if path.is_empty() {
        return Err(status::BAD_NOTHING_TO_DO);
    }
    if path.iter().any(|e| e.name.name.is_empty()) {
        return Err(status::BAD_BROWSE_NAME_INVALID);
    }
    current.clear();
    current.push(start);
    for e in path {
        let (ref_type, subtypes) = e.reference()?;
        next.clear();
        for &c in current.iter() {
            for rf in &space.node(c).refs {
                if rf.forward != e.inverse
                    && ref_type_matches(rf.type_id, ref_type, subtypes)
                    && space.node(rf.target).browse_name == e.name
                    && !next.contains(&rf.target)
                {
                    next.push(rf.target);
                }
            }
        }
        std::mem::swap(current, next);
        if current.is_empty() {
            return Err(status::BAD_NO_MATCH);
        }
    }
    Ok(())
}

pub(super) fn register_nodes(ctx: &mut Ctx, h: &RequestHeader, r: &mut Reader, w: &mut Writer) -> SResult {
    session(ctx, h, true)?;
    let ids_in = r.array(2, |r| r.node_id()).map_err(decode_err)?;
    check_count(ctx, ids_in.len())?;
    begin(w, ids::REGISTER_NODES_RESPONSE, h);
    w.i32(ids_in.len() as i32);
    for id in &ids_in {
        w.node_id(id);
    }
    Ok(())
}
```

`browse` decodes the view (non-null: Bad_ViewIdUnknown), the requested maximum (capped by `max_references_per_browse`, 0 meaning the cap) and each BrowseDescription, rejects an unknown node, a direction above 2 or an unknown reference type for that item only, then calls `browse_one` with `from = 0`. `translate` decodes each path with `r.array(10, PathElement::decode)`, calls `follow_path` with two vectors reused across paths, and writes each target with `RemainingPathIndex = u32::MAX`. A null reference type in a path element means `References` with subtypes (`PathElement::reference`).

**How it works:**

- `browse_refs` encodes into `scratch` because the count comes **before** the references in the encoding, and is only known at the end. One copy of a few hundred bytes per node, instead of patching the count afterwards with an offset.
- The continuation point stores `space.clone()`: an `Arc` of the snapshot. After a reload, the session's continuation points still hold the old version, whose node indexes and reference lists they refer to; it is freed when the last one is used or released.
- `swap_remove` takes the point out of the list in O(1) (order does not matter). A point is used **once**: BrowseNext creates a new one when more remains.
- The lock on the session's continuation points is taken only when a point is created or used: a Browse that fits in one response never touches it.
- `std::mem::swap(current, next)` swaps two `Vec` headers (three words each); both allocations are reused for the next element and the next path.
- `!next.contains(..)` removes duplicates when two current nodes reach the same target. A linear scan is right here: paths have few targets per element.

**Common mistakes:** a continuation point with only the node index (after a reload, the index means another node); generating the id with a counter (a client could guess another session's point; it is checked per session anyway, but random ids cost nothing); `rf.forward == e.inverse` (inverted: a forward element follows forward references).

## Solution 22.7 — Discovery and counters

[`get_endpoints`](../../../crates/fastua/src/services/discovery.rs#L8) · [`find_servers`](../../../crates/fastua/src/services/discovery.rs#L25) · [`count_request`](../../../crates/fastua/src/services/mod.rs#L231)

```rust
pub(super) fn get_endpoints(ctx: &mut Ctx, h: &RequestHeader, r: &mut Reader, w: &mut Writer) -> SResult {
    let _url = r.str().map_err(decode_err)?;
    r.skip_string_array().map_err(decode_err)?;
    let profiles = r.array(4, |r| r.str()).map_err(decode_err)?;
    begin(w, ids::GET_ENDPOINTS_RESPONSE, h);
    let any = profiles.is_empty();
    ctx.server.write_endpoints(
        w,
        [
            any || profiles.contains(&Some(TRANSPORT_PROFILE_BINARY)),
            any || profiles.contains(&Some(crate::https::TRANSPORT_PROFILE_HTTPS)),
            any || profiles.contains(&Some(crate::https::TRANSPORT_PROFILE_HTTPS_JSON)),
        ],
    );
    Ok(())
}

pub(super) fn find_servers(ctx: &mut Ctx, h: &RequestHeader, r: &mut Reader, w: &mut Writer) -> SResult {
    let _url = r.str().map_err(decode_err)?;
    r.skip_string_array().map_err(decode_err)?;
    let uris = r.array(4, |r| r.str()).map_err(decode_err)?;
    begin(w, ids::FIND_SERVERS_RESPONSE, h);
    let own = ctx.server.store.info().application_uri.as_str();
    if uris.is_empty() || uris.contains(&Some(own)) {
        w.raw(ctx.server.application_encoded());
    } else {
        w.empty_array();
    }
    Ok(())
}

#[cold]
#[inline(never)]
fn count_request(ctx: &Ctx, header: &RequestHeader, type_id: &NodeId, result: SResult) {
    let Some(s) = ctx.session.as_ref().filter(|s| s.token == header.auth_token) else { return };
    let c = &s.diag.counters;
    let bad = result.is_err();
    let total = crate::diagnostics::TOTAL_REQUESTS;
    c[total].fetch_add(1, Ordering::Relaxed);
    if bad {
        c[total + 1].fetch_add(1, Ordering::Relaxed);
    }
    if result == Err(status::BAD_USER_ACCESS_DENIED) {
        c[crate::diagnostics::UNAUTHORIZED_REQUESTS].fetch_add(1, Ordering::Relaxed);
    }
    if let Some(i) = type_id.as_ns0().and_then(crate::diagnostics::service_slot) {
        c[2 * i].fetch_add(1, Ordering::Relaxed);
        if bad {
            c[2 * i + 1].fetch_add(1, Ordering::Relaxed);
        }
    }
}
```

The HTTPS profile constants come with step 35; until then, use the same URIs as `&str` constants in `discovery.rs` (`http://opcfoundation.org/UA-Profile/Transport/https-uabinary` and `.../https-uajson`), and `write_endpoints` of step 19 has nothing to write for them.

**How it works:**

- `r.array(4, |r| r.str())` borrows each string from the request (`Option<&str>`): no allocation for the filters.
- Both services copy buffers built once when the server started (step 19): an endpoint description with its certificate is ~1.3 KB, re-encoding it per request would be wasted work.
- `count_request` filters on the cached session: a request of another session, or one without a session, is not counted for this one. `Relaxed` is enough: the counters are independent tallies, read together by nobody who needs them consistent to the nanosecond.
- `#[cold]` plus `#[inline(never)]`: `dispatch` keeps a test and a call, and none of the counting code sits in its hot path. With the option off, the test reads a `bool` from the server configuration, already in cache.

**Common mistakes:** counting before the handler ran; counting on the session found by token in the global table (a lookup per request just for diagnostics); `SeqCst` increments (correct, and on ARM measurably slower for no benefit here).

## When you are done — the answer

`store.cached(ctx.space)` returns `&'c AddressSpace`, a reference borrowed from the connection's cache for as long as `ctx.space` is borrowed: it lives at most as long as the request, and the next reload replaces what the cache holds. A continuation point must keep its snapshot **after** the request, until a later BrowseNext, possibly after several reloads: it needs an owned `Arc<AddressSpace>`. `load_full()` gives one (an atomic increment). Cloning the `Arc` inside the cache would cost the same increment, and holding `&mut ctx.space` borrowed would also stop `browse` from calling `session(ctx, ...)` while the snapshot is in use. Browse is not a per-value hot path: the clear version wins. Read and Write never keep the snapshot past the request, so they take the borrow and touch no reference count.

## Going further

- Main course: [module 5](../../modules/05-sessions.md) exercises 5.1-5.4 and 5.7, [module 6](../../modules/06-attribute-and-view.md) exercises 6.1-6.6 on the same functions.
- Run `bench/step22.rs` with the line "Read x100 Values" on a release build with `codegen-units = 16` and without `lto`: how much of the 10 ns per value comes from inlining across modules?
- `cargo course scratch bench net` measures the same Read over loopback: compare its "Read x1" round trip with the 33 ns here. Where does the rest of the time go (step 20)?
