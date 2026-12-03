# Solutions — Module 14, HTTPS and the JSON encoding

[Statements](../modules/14-https-and-json.md) · `cargo course solution <id>` prints the reference code.

## Solution 14.1

**Reading an HTTP request head** · [`read_head`](../../crates/fastua/src/https.rs#L204)

**Approach, step by step:**

1. Read lines, skipping empty ones before the request line; a clean end of stream there is `Ok(None)`.
2. Parse the request line (method, path, version; HTTP/1.0 means close).
3. For each header line until an empty one: split at `:`, trim, compare names ignoring case, record the four headers of interest.
4. Track the total size and fail past `MAX_HEAD`.

```rust
fn read_head(r: &mut impl BufRead, line: &mut String) -> io::Result<Option<Head>> {
    let mut head = Head { post: false, length: None, chunked: false, close: false, json: false };
    let mut total = 0;
    let mut first = true;
    loop {
        line.clear();
        let n = r.read_line(line)?;
        if n == 0 {
            return if first { Ok(None) } else { Err(io::ErrorKind::UnexpectedEof.into()) };
        }
        total += n;
        if total > MAX_HEAD {
            return Err(io::Error::new(io::ErrorKind::InvalidData, "HTTP header too large"));
        }
        let l = line.trim_end_matches(['\r', '\n']);
        if first {
            if l.is_empty() {
                continue; // stray CRLF between requests
            }
            first = false;
            let mut parts = l.split(' ');
            head.post = parts.next() == Some("POST");
            head.close = parts.nth(1) == Some("HTTP/1.0");
            continue;
        }
        if l.is_empty() {
            return Ok(Some(head));
        }
        let Some((name, value)) = l.split_once(':') else { continue };
        let value = value.trim();
        if name.eq_ignore_ascii_case("content-length") {
            head.length = Some(value.parse().map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "bad length"))?);
        } else if name.eq_ignore_ascii_case("transfer-encoding") {
            head.chunked = value.eq_ignore_ascii_case("chunked");
        } else if name.eq_ignore_ascii_case("connection") {
            head.close = value.eq_ignore_ascii_case("close");
        } else if name.eq_ignore_ascii_case("content-type") {
            head.json = value.as_bytes().windows(4).any(|w| w.eq_ignore_ascii_case(b"json"));
        }
    }
}
```

How it works:

- **Reused buffer.** The caller passes the same `String` for every request of the connection: `read_line` appends to it, so it is cleared before each line, and no allocation happens once it has grown to the longest header.
- **Clean close or truncation.** A client that closes a keep-alive connection between requests produces end of stream before any byte: `Ok(None)`, and the connection loop ends quietly. End of stream in the middle of a head is an error (`UnexpectedEof`, which the thread does not log either, since clients do it).
- **Bounded.** `total` counts every byte of the head; beyond 16 KiB the request is refused. Without it, a client sending an endless header line would make the server buffer it without limit.
- **Request line.** Only the method and version matter: the path is ignored (every POST is an OPC UA request). A stray CRLF before the request line is tolerated (RFC 9112 asks servers to ignore at least one).
- **Headers.** Names are compared case-insensitively, as HTTP requires. A header line without `:` is skipped. A Content-Length that is not a number is an error rather than a guess. `Connection: close` (or HTTP/1.0) makes the server answer with `Connection: close` and end the connection after the response.
- **JSON detection.** Any Content-Type containing `json` (`application/json`, `application/json; charset=utf-8`…) selects the JSON encoding; the test compares bytes case-insensitively without allocating a lowercase copy.

**Common mistakes:**

- Treating a missing Content-Length as an error: a request may be chunked instead.

## Solution 14.2

**Virtual channels and request ids** · [`Shared::channel_for`](../../crates/fastua/src/https.rs#L139), [`Shared::next_request_id`](../../crates/fastua/src/https.rs#L154)

**Approach, step by step:**

1. `channel_for`: lock the map; return the id for this certificate (or the shared id for none); otherwise clear the map if it holds 4096 entries, allocate a new id, insert, return.
2. `next_request_id`: `fetch_add`, skipping 0 as in R.10.

```rust
fn channel_for(&self, server: &Server, cert: &[u8]) -> u32 {
    let mut map = self.by_cert.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(&id) = map.get(cert) {
        return id;
    }
    // Bounded: a client cycling through certificates gets new channels
    // without growing the map forever.
    if map.len() >= 4096 {
        map.clear();
    }
    let id = server.next_channel_id();
    map.insert(cert.to_vec(), id);
    id
}

fn next_request_id(&self) -> u32 {
    loop {
        let id = self.request_ids.fetch_add(1, Ordering::Relaxed).wrapping_add(1);
        if id != 0 {
            return id;
        }
    }
}
```

How it works:

- **One identity, one channel.** Sessions check that the request's channel id is the one they were activated on (module 6). Mapping each client certificate (its DER chain) to one channel id lets a session follow the client across its connections; the anonymous connections share `shared.anonymous`. In `session_over_several_connections`, a second connection uses the first one's authentication token and works.
- **Isolation.** A session activated by a client with a certificate lives on that certificate's channel: a connection without that certificate has another channel id, and the session refuses it. `client_certificates` checks the certificate side: an untrusted certificate is refused, a trusted one gets a working session, and a connection without a certificate still works.
- **Bounded map.** A client cycling through certificates would otherwise grow the map forever. Clearing it at 4096 entries means existing certificates get new channel ids at their next connection, so their sessions must be activated again: rare, and safe.
- **Request ids.** The id is what the session's Publish queue uses to find a request (`request_position`). Two connections numbering their requests independently would collide in the shared queue, so all HTTPS connections draw from one atomic counter. Zero is never handed out; `wrapping_add` makes the wrap-around explicit.

**Common mistakes:**

- Never clearing the map: a client cycling certificates would grow it forever.

## Solution 14.3

**Answering Publish over HTTP** · [`wait_publish`](../../crates/fastua/src/https.rs#L424)

**Approach, step by step:**

1. Loop: refresh the snapshot; check the session; lock `subs`; `tick`; find the request's position.
2. Dropped: stop. At position 0 with a response written: keep a copy and return.
3. Compute the next deadline, unlock, sleep (bounded), loop.

```rust
fn wait_publish(
    server: &Arc<Server>,
    channel_id: u32,
    request_id: u32,
    session: Option<Arc<crate::server::Session>>,
    conn: &mut services::ConnState,
    space: &mut Option<Arc<crate::address_space::AddressSpace>>,
    tx: &mut Vec<u8>,
) {
    let limits = server.limits();
    let gone = |tx: &mut Vec<u8>| {
        tx.clear();
        tx.resize(MSG_HEADER_LEN, 0);
        services::write_fault(&mut Writer::new(tx), 0, crate::types::status::BAD_SESSION_CLOSED);
    };
    let Some(s) = session else { return gone(tx) };
    loop {
        let now = mono_ns();
        server.store.cached(space);
        if s.closed.load(Ordering::Acquire) || s.channel_id.load(Ordering::Acquire) != channel_id {
            return gone(tx);
        }
        let (front, deadline) = {
            let mut st = s.subs.lock().unwrap_or_else(|e| e.into_inner());
            st.tick(now, space.as_ref().unwrap());
            let front = match st.request_position(request_id, channel_id) {
                // Dropped (the session moved to another channel).
                None => return gone(tx),
                Some(p) => p == 0,
            };
            if front {
                tx.clear();
                tx.resize(MSG_HEADER_LEN, 0);
                if st.write_next(limits, now, channel_id, conn.max_response, &mut Writer::new(tx), true).is_some() {
                    // Kept for Republish (a copy: `tx` is sent after this).
                    let mut copy = tx.clone();
                    st.keep_sent(&mut copy, true);
                    return;
                }
            }
            (front, st.next_deadline())
        };
        let now = mono_ns();
        // Behind another connection's request: check again shortly after
        // the deadline, when that request has been answered.
        let wake = if front { deadline } else { deadline.max(now + 200_000) };
        if wake > now {
            std::thread::sleep(Duration::from_nanos((wake - now).min(1_000_000_000)));
        }
    }
}
```

How it works:

- **The connection thread does the session thread's job.** Over opc.tcp, the server's own threads run `tick` and answer queued Publish requests on the channel when they are due. An HTTP response can only be written by the thread that holds the connection, so this loop runs the same steps for its own request: evaluate the subscriptions, and answer if its request is first in the queue and something is due.
- **Queue order.** Publish requests are answered in the order they arrived, whichever connection they came from. A request that is not first must wait for the others to be answered by their own threads. `session_over_several_connections` keeps one Publish waiting on each of two connections, writes twice, and checks that the first request gets the first change and the second the next sequence number.
- **Leaving.** The session may close, or be activated on another channel (a client reconnecting without its certificate, say); then the request will never be answered from this queue, and the thread answers `BadSessionClosed` instead of waiting forever. `request_position` returning `None` covers a request dropped from the queue.
- **Republish.** A sent NotificationMessage must be available to Republish. `keep_sent` takes ownership of a buffer, so the thread gives it a copy and keeps `tx` to send.
- **Sleeping.** The lock is released before sleeping. The next deadline (`next_deadline`) is when something may be due: a publishing interval, a keep-alive, a sampling time. At the front, the thread sleeps until then. Behind, it re-checks soon after (at least 200 µs later), since the request ahead may be answered at that same deadline. A sleep never exceeds one second, so the closed checks run regularly.

**Common mistakes:**

- Writing the response at the start of `tx`: leave room for the message header.

## Solution 14.4

**Built-in types and value ranks** · [`Types::builtin`](../../crates/fastua/src/json.rs#L165), [`Transcoder::write_value`](../../crates/fastua/src/json.rs#L240), [`Transcoder::write_scalar`](../../crates/fastua/src/json.rs#L260)

**Approach, step by step:**

1. `builtin(id)`: walk supertypes until a built-in id or the bound; unknown is a structure.
2. `write_value`: negative rank is a scalar (`write_scalar`); otherwise null is a null array, a JSON array writes count and elements, anything else is an error.
3. `write_scalar`: dispatch by built-in type to the right encoder, structures to `write_structure`.

```rust
pub fn builtin(&self, mut id: u32) -> u32 {
    for _ in 0..32 {
        if (1..=25).contains(&id) {
            return id;
        }
        let Some(t) = self.by_id(id) else { return 22 };
        match t.kind {
            Kind::Enumeration => return 6,
            Kind::Structure | Kind::StructureWithOptionalFields | Kind::Union => return 22,
            Kind::Other => id = t.supertype,
        }
    }
    22
}

fn write_value(&self, v: Option<&Value>, data_type: u32, rank: i32, w: &mut Writer, depth: u32) -> JResult<()> {
    if depth > MAX_DEPTH {
        return Err("nested too deeply".into());
    }
    if rank >= 0 {
        match v {
            None | Some(Value::Null) => w.i32(-1),
            Some(Value::Array(items)) => {
                w.i32(items.len() as i32);
                for item in items {
                    self.write_scalar(Some(item), data_type, w, depth + 1)?;
                }
            }
            Some(_) => return Err("an array was expected".into()),
        }
        return Ok(());
    }
    self.write_scalar(v, data_type, w, depth)
}

fn write_scalar(&self, v: Option<&Value>, data_type: u32, w: &mut Writer, depth: u32) -> JResult<()> {
    let v = v.filter(|v| !v.is_null());
    if let Some(t) = self.types.by_id(data_type) {
        match t.kind {
            Kind::Structure | Kind::StructureWithOptionalFields | Kind::Union => {
                return self.write_structure(t, v, w, depth + 1)
            }
            Kind::Enumeration => {
                w.i32(enum_value(t, v)?);
                return Ok(());
            }
            Kind::Other => {}
        }
    }
    // The abstract Enumeration is an Int32 in a structure.
    let builtin = if data_type == 29 { 6 } else { self.types.builtin(data_type) };
    self.write_builtin(builtin, v, w, depth)
}
```

How it works:

- **Built-in resolution.** Ids 1 to 25 are the built-in types themselves. A type with a definition is encoded by its kind: enumerations as Int32, structures (all three kinds) as ExtensionObject. A type without a definition (Duration, UtcTime, LocaleId, Counter…) is encoded as its supertype, so the loop walks up. The bound of 32 steps protects against a corrupt table with a cycle; an unknown type is treated as a structure, the most general encoding. `types_table` checks Duration (290) → Double (11).
- **Value rank.** A field with a value rank of 0 or more is an array in binary: an `Int32` length (−1 for null) then the elements. The JSON side is a JSON array or null; a scalar where an array is expected is an error rather than an array of one.
- **`write_scalar`.** Structures and enumerations are found by their own id in the table; everything else goes through `builtin`. The abstract type `Enumeration` (29) has no values in the table but is encoded as Int32 where a structure field is declared with it.
- **Null and absent are the same.** `v.filter(|v| !v.is_null())` makes `"Field": null` and a missing field both write the default value, which is what the compact form means by leaving a field out.
- **Depth.** `write_value` checks the depth before going down. Arrays add a level per element nesting, structures one per structure.

**Common mistakes:**

- Writing an empty array for a null JSON value: a null array is the length -1.

## Solution 14.5

**Structures, optional fields and unions** · [`Transcoder::write_structure`](../../crates/fastua/src/json.rs#L279), [`Transcoder::read_structure`](../../crates/fastua/src/json.rs#L679)

**Approach, step by step:**

1. Plain structure: each field in order through `write_value` / `read_value`.
2. Union: choose the switch value, write it, then only that field.
3. Optional fields: compute or take the mask, write it, then the present fields.

```rust
fn write_structure(&self, t: &DataType, v: Option<&Value>, w: &mut Writer, depth: u32) -> JResult<()> {
    let empty = Map::new();
    let obj = match v {
        None | Some(Value::Null) => &empty,
        Some(Value::Object(o)) => o,
        Some(_) => return Err(format!("{} must be a JSON object", t.name)),
    };
    let present = |f: &Field| obj.get(&*f.name).is_some_and(|v| !v.is_null());
    match t.kind {
        Kind::Union => {
            let switch = match obj.get("SwitchField").and_then(Value::as_u64) {
                Some(s) => s as usize,
                None => t.fields.iter().position(present).map_or(0, |i| i + 1),
            };
            w.u32(switch as u32);
            if switch > 0 {
                let f = t.fields.get(switch - 1).ok_or("SwitchField out of range")?;
                self.write_value(obj.get(&*f.name), f.data_type, f.value_rank, w, depth)?;
            }
        }
        Kind::StructureWithOptionalFields => {
            let given = obj.get("EncodingMask").and_then(Value::as_u64);
            let mut mask = 0u32;
            for (bit, f) in t.fields.iter().filter(|f| f.optional).enumerate() {
                let on = match given {
                    Some(m) => m & (1 << bit) != 0,
                    None => present(f),
                };
                if on {
                    mask |= 1 << bit;
                }
            }
            w.u32(mask);
            let mut bit = 0;
            for f in t.fields.iter() {
                if f.optional {
                    let on = mask & (1 << bit) != 0;
                    bit += 1;
                    if !on {
                        continue;
                    }
                }
                self.write_value(obj.get(&*f.name), f.data_type, f.value_rank, w, depth)?;
            }
        }
        _ => {
            for f in t.fields.iter() {
                self.write_value(obj.get(&*f.name), f.data_type, f.value_rank, w, depth)?;
            }
        }
    }
    Ok(())
}

fn read_structure(&self, t: &DataType, r: &mut Reader, depth: u32) -> JResult<Value> {
    let mut m = Map::new();
    match t.kind {
        Kind::Union => {
            let switch = r.u32().map_err(dec)? as usize;
            if switch > 0 {
                let f = t.fields.get(switch - 1).ok_or("invalid union switch")?;
                m.insert("SwitchField".into(), switch.into());
                let v = self.read_value(r, f.data_type, f.value_rank, depth)?;
                m.insert(f.name.to_string(), v.unwrap_or(Value::Null));
            }
        }
        Kind::StructureWithOptionalFields => {
            let mask = r.u32().map_err(dec)?;
            m.insert("EncodingMask".into(), mask.into());
            let mut bit = 0;
            for f in t.fields.iter() {
                if f.optional {
                    let on = mask & (1 << bit) != 0;
                    bit += 1;
                    if !on {
                        continue;
                    }
                }
                if let Some(v) = self.read_value(r, f.data_type, f.value_rank, depth)? {
                    m.insert(f.name.to_string(), v);
                }
            }
        }
        _ => {
            for f in t.fields.iter() {
                if let Some(v) = self.read_value(r, f.data_type, f.value_rank, depth)? {
                    m.insert(f.name.to_string(), v);
                }
            }
        }
    }
    Ok(Value::Object(m))
}
```

How it works:

- **The type drives the order.** Binary structures are positional: the fields must be written in their declared order, whatever the order of the JSON members. Iterating `t.fields` and looking each one up by name does exactly that, and ignores unknown members.
- **Optional fields.** The mask has one bit per **optional** field, in declaration order (mandatory fields take no bit). When the JSON gives an `EncodingMask`, it is used as is; otherwise each optional field present sets its bit. Writing then walks all fields, skipping the optional ones whose bit is off. The same walk decodes it. The unit tests send plain structures (ResponseHeader, WriteValue, Range); no message they use has optional fields, so this branch is only exercised by clients that send such types.
- **Unions.** The binary form is the switch value (1-based field index, 0 for none) and that field alone. Without a `SwitchField` member, the first field present is taken.
- **Reading.** `read_structure` writes `EncodingMask` and `SwitchField` into the JSON, so that a round trip preserves them, and inserts a field only when `read_value` returns something: default values disappear, as the compact form wants. The test that a Good `ServiceResult` is absent from the CreateSession response (`json_encoding`) comes from this rule.

**Common mistakes:**

- Numbering union switch values from 0: 0 means no field; the first field is 1.

## Solution 14.6

**Variant and DataValue** · [`Transcoder::write_variant`](../../crates/fastua/src/json.rs#L432), [`Transcoder::read_variant`](../../crates/fastua/src/json.rs#L828), [`Transcoder::write_data_value`](../../crates/fastua/src/json.rs#L472), [`Transcoder::read_data_value`](../../crates/fastua/src/json.rs#L875)

**Approach, step by step:**

1. `write_variant`: encoding byte, then scalar or array (count, elements, dimensions).
2. `read_variant`: depth check, encoding byte, scalar or bounded array, dimensions.
3. `write_data_value`: mask from present members, then fields in wire order.
4. `read_data_value`: mask, fields in wire order, merge into one object, `None` if empty.

```rust
fn write_variant(&self, v: Option<&Value>, w: &mut Writer, depth: u32) -> JResult<()> {
    let Some(o) = v.and_then(Value::as_object) else {
        w.u8(0);
        return Ok(());
    };
    let ty = o.get("UaType").and_then(Value::as_u64).unwrap_or(0) as u32;
    if ty == 0 {
        w.u8(0);
        return Ok(());
    }
    if ty > 25 {
        return Err("invalid Variant type".into());
    }
    let dims: Option<Vec<i32>> = o
        .get("Dimensions")
        .and_then(Value::as_array)
        .map(|d| d.iter().map(|x| x.as_i64().unwrap_or(0) as i32).collect());
    let value = o.get("Value");
    match value {
        Some(Value::Array(items)) => {
            w.u8(ty as u8 | 0x80 | if dims.is_some() { 0x40 } else { 0 });
            w.i32(items.len() as i32);
            for item in items {
                self.write_builtin(ty, Some(item).filter(|i| !i.is_null()), w, depth + 1)?;
            }
            if let Some(d) = dims {
                w.i32(d.len() as i32);
                for x in d {
                    w.i32(x);
                }
            }
        }
        _ => {
            w.u8(ty as u8);
            self.write_builtin(ty, value.filter(|v| !v.is_null()), w, depth + 1)?;
        }
    }
    Ok(())
}

fn read_variant(&self, r: &mut Reader, depth: u32) -> JResult<Option<Map<String, Value>>> {
    if depth > MAX_DEPTH {
        return Err("nested too deeply".into());
    }
    let mask = r.u8().map_err(dec)?;
    let ty = (mask & 0x3F) as u32;
    if ty == 0 {
        return Ok(None);
    }
    let mut m = Map::new();
    m.insert("UaType".into(), ty.into());
    if mask & 0x80 != 0 {
        let n = r.i32().map_err(dec)?;
        let mut items = Vec::new();
        if n > 0 {
            if n as usize > r.remaining() {
                return Err("invalid array length".into());
            }
            for _ in 0..n {
                items.push(self.read_builtin_element(r, ty, depth + 1)?);
            }
        }
        m.insert("Value".into(), Value::Array(items));
        if mask & 0x40 != 0 {
            let d = r.i32().map_err(dec)?.max(0);
            let mut dims = Vec::new();
            for _ in 0..d {
                dims.push(Value::from(r.i32().map_err(dec)?));
            }
            m.insert("Dimensions".into(), Value::Array(dims));
        }
    } else if let Some(v) = self.read_builtin(r, ty, depth + 1)? {
        m.insert("Value".into(), v);
    } else {
        m.insert("Value".into(), default_value(ty));
    }
    Ok(Some(m))
}

fn write_data_value(&self, v: Option<&Value>, w: &mut Writer, depth: u32) -> JResult<()> {
    let Some(o) = v.and_then(Value::as_object) else {
        w.u8(0);
        return Ok(());
    };
    let has = |k: &str| o.get(k).is_some_and(|v| !v.is_null());
    let mut mask = 0u8;
    if has("UaType") {
        mask |= 0x01;
    }
    if has("Status") {
        mask |= 0x02;
    }
    if has("SourceTimestamp") {
        mask |= 0x04;
    }
    if has("ServerTimestamp") {
        mask |= 0x08;
    }
    if has("SourcePicoseconds") {
        mask |= 0x10;
    }
    if has("ServerPicoseconds") {
        mask |= 0x20;
    }
    w.u8(mask);
    if mask & 0x01 != 0 {
        self.write_variant(v, w, depth)?;
    }
    if mask & 0x02 != 0 {
        w.u32(status_code(o.get("Status"))?);
    }
    if mask & 0x04 != 0 {
        self.write_builtin(13, o.get("SourceTimestamp"), w, depth)?;
    }
    if mask & 0x10 != 0 {
        self.write_builtin(5, o.get("SourcePicoseconds"), w, depth)?;
    }
    if mask & 0x08 != 0 {
        self.write_builtin(13, o.get("ServerTimestamp"), w, depth)?;
    }
    if mask & 0x20 != 0 {
        self.write_builtin(5, o.get("ServerPicoseconds"), w, depth)?;
    }
    Ok(())
}

fn read_data_value(&self, r: &mut Reader, depth: u32) -> JResult<Option<Value>> {
    let mask = r.u8().map_err(dec)?;
    let mut m = Map::new();
    if mask & 0x01 != 0 {
        if let Some(v) = self.read_variant(r, depth + 1)? {
            m.extend(v);
        }
    }
    if mask & 0x02 != 0 {
        if let Some(s) = self.read_builtin(r, 19, depth)? {
            m.insert("Status".into(), s);
        }
    }
    for (bit, ty, name) in [
        (0x04, 13, "SourceTimestamp"),
        (0x10, 5, "SourcePicoseconds"),
        (0x08, 13, "ServerTimestamp"),
        (0x20, 5, "ServerPicoseconds"),
    ] {
        if mask & bit != 0 {
            if let Some(v) = self.read_builtin(r, ty, depth)? {
                m.insert(name.into(), v);
            }
        }
    }
    Ok((!m.is_empty()).then_some(Value::Object(m)))
}
```

How it works:

- **Variant.** The type comes from `UaType`, not from the JSON value: `1` and `1.0` are the same JSON number, but an Int32 and a Double are not the same Variant. Type 0 is an empty Variant. An array writes its elements with `write_builtin` (a Variant array holds built-in values, not structures); a null element is the type's default. Dimensions follow the elements, as in UA Binary.
- **Defaults stay.** In `read_variant`, a scalar whose binary value is the default (0, false…) is still written: `{"UaType": 6, "Value": 0}`, with `default_value`. Leaving `Value` out would make the Variant ambiguous. Array elements use `read_builtin_element` for the same reason.
- **Allocation checks.** An array length is compared with the remaining bytes before the loop: every element takes at least one byte, so a larger length is malformed, and a request cannot make the server reserve gigabytes with four bytes.
- **DataValue inline.** In the JSON form, the DataValue's value is not nested: its `UaType`, `Value` and `Dimensions` sit next to `Status` and the timestamps. `read_variant` returns a map so that `read_data_value` can `extend` it; `write_data_value` passes the DataValue's own object to `write_variant`, which picks out the Variant members. `json_encoding` checks `Results[0]` of a Read: `UaType` 11, `Value` 2.5, a `ServerTimestamp` ending in `Z`.
- **Field order.** The mask bits do not follow the wire order: picoseconds come right after their timestamp (source timestamp, source picoseconds, server timestamp, server picoseconds). Both sides list the four fields in that order.

**Common mistakes:**

- Leaving a null scalar Variant without a value: write `default_value`.

## Solution 14.7

**Numbers, enumerations and dates** · [`int`](../../crates/fastua/src/json.rs#L996), [`float`](../../crates/fastua/src/json.rs#L1011), [`float_value`](../../crates/fastua/src/json.rs#L1025), [`enum_value`](../../crates/fastua/src/json.rs#L1054), [`parse_date_time`](../../crates/fastua/src/json.rs#L1088), [`format_date_time`](../../crates/fastua/src/json.rs#L1095)

**Approach, step by step:**

1. `int`: number (integral), numeric string, or boolean, as `i128`.
2. `float`: absent is 0.0; a number; a string `"NaN"`, `"Infinity"`, `"-Infinity"` or a numeric string; anything else is an error. `float_value`: `None` for +0.0 (bit pattern 0), the value otherwise.
3. `enum_value`: number, `Name_N`, numeric string, or a name looked up in the type.
4. Dates: convert between RFC 3339 and ticks with saturating arithmetic.

```rust
fn int(v: Option<&Value>) -> JResult<i128> {
    match v {
        None => Ok(0),
        Some(Value::Number(n)) => n
            .as_i64()
            .map(i128::from)
            .or_else(|| n.as_u64().map(i128::from))
            .or_else(|| n.as_f64().filter(|f| f.fract() == 0.0).map(|f| f as i128))
            .ok_or_else(|| format!("invalid integer {n}")),
        Some(Value::String(s)) => s.trim().parse().map_err(|_| format!("invalid integer {s}")),
        Some(Value::Bool(b)) => Ok(*b as i128),
        Some(other) => Err(format!("invalid integer {other}")),
    }
}

fn float(v: Option<&Value>) -> JResult<f64> {
    match v {
        None => Ok(0.0),
        Some(Value::Number(n)) => n.as_f64().ok_or_else(|| format!("invalid number {n}")),
        Some(Value::String(s)) => match s.as_str() {
            "NaN" => Ok(f64::NAN),
            "Infinity" => Ok(f64::INFINITY),
            "-Infinity" => Ok(f64::NEG_INFINITY),
            s => s.parse().map_err(|_| format!("invalid number {s}")),
        },
        Some(other) => Err(format!("invalid number {other}")),
    }
}

fn float_value(f: f64) -> Option<Value> {
    if f == 0.0 && f.is_sign_positive() {
        return None;
    }
    Some(match Number::from_f64(f) {
        Some(n) => Value::Number(n),
        None if f.is_nan() => Value::String("NaN".into()),
        None if f > 0.0 => Value::String("Infinity".into()),
        None => Value::String("-Infinity".into()),
    })
}

fn enum_value(t: &DataType, v: Option<&Value>) -> JResult<i32> {
    match v {
        Some(Value::String(s)) => {
            if let Some((_, n)) = s.rsplit_once('_') {
                if let Ok(n) = n.parse() {
                    return Ok(n);
                }
            }
            if let Ok(n) = s.parse() {
                return Ok(n);
            }
            t.values
                .iter()
                .find(|(name, _)| **name == **s)
                .map(|&(_, v)| v as i32)
                .ok_or_else(|| format!("invalid {} value {s}", t.name))
        }
        v => Ok(int(v)? as i32),
    }
}

fn parse_date_time(s: &str) -> JResult<i64> {
    use time::format_description::well_known::Rfc3339;
    let t = time::OffsetDateTime::parse(s, &Rfc3339).map_err(|_| format!("invalid DateTime {s}"))?;
    let ticks = t.unix_timestamp_nanos() / 100 + UNIX_EPOCH_TICKS as i128;
    Ok(ticks.clamp(0, i64::MAX as i128) as i64)
}

fn format_date_time(ticks: i64) -> String {
    use time::format_description::well_known::Rfc3339;
    let nanos = (ticks as i128 - UNIX_EPOCH_TICKS as i128) * 100;
    match time::OffsetDateTime::from_unix_timestamp_nanos(nanos) {
        Ok(t) if t.year() <= 9999 => t.format(&Rfc3339).unwrap_or_default(),
        _ => "9999-12-31T23:59:59Z".into(),
    }
}
```

How it works:

- **One integer parser.** `i128` holds every value of every integer type from SByte to UInt64, so `int` parses once and each built-in narrows it with `try_into`, which fails for out-of-range values. `float` rejects a non-numeric string (`errors` sends `"MaxAge": "x"`). Strings are needed for Int64 and UInt64 (`"18446744073709551615"` in `builtins_round_trip`); integral floats (`5.0`) and booleans are tolerated from lenient clients.
- **Special floats.** JSON has no NaN or infinity: they travel as strings both ways. `Number::from_f64` returns `None` for them, which is how `float_value` detects them. Only +0.0 is the default: −0.0 has a different bit pattern and is written.
- **Enumerations.** The compact form writes numbers, but the non-reversible form writes `"Name_N"`; reading the number after the last `_` accepts both, and a bare name is looked up in the type's values. `structures_round_trip` sends `"Neither_3"` and gets 3 back.
- **Dates.** A DateTime is 100 ns ticks since 1601-01-01 UTC. RFC 3339 parsing gives Unix nanoseconds; dividing by 100 and adding the 1601→1970 offset gives ticks. The input is clamped to the valid range instead of overflowing. On output, RFC 3339 has four-digit years, so a later date is written as the latest representable value, `9999-12-31T23:59:59Z`. The round-trip test uses seven decimal places (`.1234567`), the full tick precision.

**Common mistakes:**

- Comparing `f == 0.0` for the default: true for −0.0 too; compare bits.

## Solution 14.8

**NodeIds with namespace URIs** · [`Transcoder::node_id`](../../crates/fastua/src/json.rs#L564), [`Transcoder::node_id_string`](../../crates/fastua/src/json.rs#L932), [`Transcoder::expanded_node_id`](../../crates/fastua/src/json.rs#L581), [`Transcoder::qualified_name`](../../crates/fastua/src/json.rs#L606)

**Approach, step by step:**

1. `node_id`: if it starts with `nsu=`, split at the first `;`, decode the URI, find its index, parse the rest and move it with `with_namespace`; else `NodeId::parse`.
2. `node_id_string`: namespace 0 plain; known index as `nsu=` with the encoded URI; else `ns=`.
3. `expanded_node_id`: like `node_id`, but keep an unknown URI.
4. `qualified_name`: `nsu=uri;name`, `n:name` or a plain name.

```rust
fn node_id(&self, s: &str) -> JResult<NodeId> {
    match s.strip_prefix("nsu=") {
        Some(rest) => {
            let (uri, id) = rest.split_once(';').ok_or_else(|| format!("invalid NodeId {s}"))?;
            let uri = percent_decode(uri);
            let ns = self
                .namespaces
                .iter()
                .position(|u| **u == *uri)
                .ok_or_else(|| format!("unknown namespace {uri}"))?;
            let id = NodeId::parse(id)?;
            Ok(with_namespace(id, ns as u16))
        }
        None => NodeId::parse(s),
    }
}

fn node_id_string(&self, id: &NodeId) -> String {
    let ns = id.namespace();
    match self.namespaces.get(ns as usize).filter(|_| ns != 0) {
        Some(uri) => format!("nsu={};{}", percent_encode(uri), identifier(id)),
        None if ns == 0 => identifier(id),
        None => format!("ns={ns};{}", identifier(id)),
    }
}

fn expanded_node_id(&self, s: &str) -> JResult<ExpandedNodeId> {
    let (server_index, rest) = match s.strip_prefix("svr=") {
        Some(r) => {
            let (n, rest) = r.split_once(';').ok_or_else(|| format!("invalid ExpandedNodeId {s}"))?;
            (n.parse().map_err(|_| format!("invalid ExpandedNodeId {s}"))?, rest)
        }
        None => (0, s),
    };
    // A namespace URI the server does not know stays a URI.
    if let Some(r) = rest.strip_prefix("nsu=") {
        if let Some((uri, id)) = r.split_once(';') {
            let uri = percent_decode(uri);
            if !self.namespaces.iter().any(|u| **u == *uri) {
                return Ok(ExpandedNodeId {
                    node_id: NodeId::parse(id)?,
                    namespace_uri: Some(uri.into()),
                    server_index,
                });
            }
        }
    }
    Ok(ExpandedNodeId { node_id: self.node_id(rest)?, namespace_uri: None, server_index })
}

fn qualified_name<'s>(&self, s: &'s str) -> JResult<(u16, Option<&'s str>)> {
    if let Some(rest) = s.strip_prefix("nsu=") {
        let (uri, name) = rest.split_once(';').ok_or_else(|| format!("invalid QualifiedName {s}"))?;
        let uri = percent_decode(uri);
        let ns =
            self.namespaces.iter().position(|u| **u == *uri).ok_or_else(|| format!("unknown namespace {uri}"))?;
        return Ok((ns as u16, Some(name)));
    }
    if let Some((n, name)) = s.split_once(':') {
        if let Ok(ns) = n.parse::<u16>() {
            return Ok((ns, Some(name)));
        }
    }
    Ok((0, Some(s)))
}
```

How it works:

- **URIs, not indexes.** A namespace index depends on the server's namespace array, which can change; a URI does not. Reading `nsu=`, the URI is looked up in the array and the parsed identifier gets its index (`with_namespace`). An unknown URI is an error for a NodeId (it cannot name a node of this server). `json_encoding` writes and reads `nsu=urn:press;i=1`.
- **Escaping.** A string identifier may contain `;` (`s=x;y` in the test), and so may a URI in theory. Percent-encoding `;` and `%` in the URI means the first `;` always ends it. `%` is encoded first and decoded last, so `%3B` written literally in a URI survives.
- **Output.** Namespace 0 is written bare (`i=2256`); a known namespace with its URI; an index outside the array (which should not happen) as `ns=N;`.
- **ExpandedNodeId.** It may point to another server (`svr=1;`) or to a namespace this server does not know, which is legal for an ExpandedNodeId: the URI is then kept in `namespace_uri` instead of failing (`svr=1;nsu=urn:other;b=AAE=` in the test).
- **QualifiedName.** `nsu=uri;Name` and `2:Name` give the namespace; anything else is a name in namespace 0. A name that itself contains `:` but no numeric prefix stays whole, because `n.parse::<u16>()` fails.

**Common mistakes:**

- Splitting the URI at the last `;`: identifiers may contain `;`; the URI cannot (it is percent-encoded).
