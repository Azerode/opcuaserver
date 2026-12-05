# Solution — Step 4, the secure channel

[Statement](../steps/04-secure-channel.md) · Reference code: [`channel.rs`](../reference/src/channel.rs), [`services/mod.rs`](../reference/src/services/mod.rs).

The reference `channel.rs` also holds the security of step 11 (`unprotect_open`, `protect_open`, `unprotect`, `protect`); the code below is the state after step 4, without it.

## Solution 4.1 — Ids

[`ids`](../../../course/scratch/reference/src/types.rs#L163): the encoding ids of the messages. A message type is the NodeId of its **binary encoding** (446 is "OpenSecureChannelRequest_Encoding_DefaultBinary"), not of its data type (444): that is what goes on the wire.

## Solution 4.2 — Headers and ServiceFault

[`RequestHeader`](../../../course/scratch/reference/src/services/mod.rs#L25) · [`read_request_header`](../../../course/scratch/reference/src/services/mod.rs#L33) · [`write_response_header`](../../../course/scratch/reference/src/services/mod.rs#L45) · [`service_fault`](../../../course/scratch/reference/src/services/mod.rs#L61) · [`handle`](../../../course/scratch/reference/src/services/mod.rs#L79)

```rust
pub fn read_request_header(r: &mut Reader) -> Result<RequestHeader, DecodeError> {
    let auth_token = r.node_id()?;
    let _timestamp = r.i64()?;
    let handle = r.u32()?;
    let _return_diagnostics = r.u32()?;
    let _audit_entry_id = r.str()?;
    let _timeout_hint = r.u32()?;
    let _additional_header = r.extension_object()?;
    Ok(RequestHeader { auth_token, handle })
}

pub fn write_response_header(w: &mut Writer, handle: u32, result: u32) {
    w.i64(now());
    w.u32(handle);
    w.u32(result);
    w.empty_diagnostic_info();
    w.i32(0); // string table
    w.null_extension_object(); // additional header
}

pub fn handle(conn: &mut Connection, request_id: u32, body: &[u8]) -> Option<Vec<u8>> {
    let mut r = Reader::new(body);
    let Ok(_type_id) = r.node_id() else { return Some(service_fault(0, status::BAD_DECODING_ERROR)) };
    let Ok(hdr) = read_request_header(&mut r) else { return Some(service_fault(0, status::BAD_DECODING_ERROR)) };
    Some(service_fault(hdr.handle, status::BAD_SERVICE_UNSUPPORTED)) // step 5 dispatches here
}
```

**How it works:**

- Every field is read, even those we ignore (prefixed with `_`): the next field starts after them.
- The AdditionalHeader is read as a whole ExtensionObject, whatever its type: a client may send extensions we do not know (ECC clients do), and the body length lets us skip them.
- The reference `handle` (after step 10) dispatches on the type id and maps every `Err(code)` of a service to `service_fault(hdr.handle, code)`; the services also implement `From<DecodeError> for u32`, so a truncated request inside a service becomes Bad_DecodingError with the right handle.

**Common mistakes:** answering a ServiceFault with handle 0 when the header did decode; forgetting the string table (an empty array is the Int32 0, a null one -1: both are valid).

## Solution 4.3 — OpenSecureChannel

[`Channel`](../../../course/scratch/reference/src/channel.rs#L49) · [`Connection::open_channel`](../../../course/scratch/reference/src/channel.rs#L71)

**Approach, step by step:** read the clear part (channel id, policy), refuse what you do not support, read the request, then create or renew the channel, then answer. Without security (step 4), the "plain" message is the rest of the chunk.

```rust
pub fn open_channel(&mut self, frame: &Frame) -> Result<(), Fatal> {
    let mut r = Reader::new(&frame.body);
    let channel_id = r.u32()?;
    let policy = r.string()?;
    let _sender_cert = r.bytes()?;
    let _receiver_thumbprint = r.bytes()?;
    if policy != POLICY_NONE {
        return Err(Fatal::Protocol(status::BAD_SECURITY_POLICY_REJECTED, "security policy not supported"));
    }
    let seq = r.u32()?;
    let request_id = r.u32()?;
    if r.node_id()?.as_ns0() != Some(ids::OPEN_SECURE_CHANNEL_REQUEST) {
        return Err(Fatal::Protocol(status::BAD_TCP_MESSAGE_TYPE_INVALID, "OPN without OpenSecureChannelRequest"));
    }
    let hdr = services::read_request_header(&mut r)?;
    let _client_version = r.u32()?;
    let request_type = r.u32()?;
    let mode = r.u32()?;
    let _client_nonce = r.bytes()?;
    let lifetime = r.u32()?;
    if mode != 1 {
        return Err(Fatal::Protocol(status::BAD_SECURITY_MODE_REJECTED, "security mode rejected"));
    }
    match (request_type, &mut self.channel) {
        (0, None) => {
            let id = self.server.next_channel_id.fetch_add(1, Ordering::Relaxed);
            self.channel = Some(Channel { id, token_id: 1, send_seq: 1, last_recv_seq: seq });
        }
        (1, Some(ch)) if ch.id == channel_id => {
            ch.token_id += 1;
            ch.last_recv_seq = seq;
        }
        _ => return Err(Fatal::Protocol(status::BAD_SECURE_CHANNEL_ID_INVALID, "bad OpenSecureChannel request")),
    }
    let ch = self.channel.as_mut().unwrap();
    let mut out = Vec::new();
    let mut w = Writer::new(&mut out);
    w.raw(b"OPNF");
    w.u32(0);
    w.u32(ch.id);
    w.string(&policy);
    w.bytes(None);
    w.bytes(None);
    w.u32(ch.send_seq);
    w.u32(request_id);
    w.node_id(&NodeId::ns0(ids::OPEN_SECURE_CHANNEL_RESPONSE));
    write_response_header(&mut w, hdr.handle, status::GOOD);
    w.u32(0); // server protocol version
    w.u32(ch.id);
    w.u32(ch.token_id);
    w.i64(now());
    w.u32(lifetime.clamp(MIN_LIFETIME, MAX_LIFETIME));
    w.bytes(Some(&[])); // server nonce
    let len = w.len() as u32;
    w.patch_u32(4, len);
    ch.send_seq = ch.send_seq.wrapping_add(1);
    self.stream.write_all(&out)?;
    Ok(())
}
```

**How it works:**

- `match (request_type, &mut self.channel)` covers the four cases in one place: Issue on a new connection, Renew on the open channel, and the two invalid ones.
- `fetch_add(1, Relaxed)` on an atomic counter gives unique ids across threads without a lock; `Relaxed` is enough because only uniqueness matters, not ordering with other memory.
- The reference version splits this function in two halves around the security of step 11: the plain message comes either from the chunk as it is or from `unprotect_open`, and the response is wrapped by `protect_open`.

**Common mistakes:** answering an OPN in a MSG chunk; forgetting the three asymmetric header fields in the response (the client then reads the policy URI as its sequence number); channel id 0 (it means "no channel" in an Issue request).

## Solution 4.4 — MSG and CLO

[`Connection::message`](../../../course/scratch/reference/src/channel.rs#L166) · [`Connection::send_response`](../../../course/scratch/reference/src/channel.rs#L198)

```rust
pub fn message(&mut self, frame: &Frame) -> Result<(), Fatal> {
    let Some(ch) = &mut self.channel else {
        return Err(Fatal::Protocol(status::BAD_SECURE_CHANNEL_ID_INVALID, "no secure channel"));
    };
    match frame.chunk {
        b'F' => {}
        b'A' => return Ok(()),
        _ => return Err(Fatal::Protocol(status::BAD_TCP_MESSAGE_TYPE_INVALID, "multi-chunk messages")),
    }
    let mut r = Reader::new(&frame.body);
    if r.u32()? != ch.id {
        return Err(Fatal::Protocol(status::BAD_SECURE_CHANNEL_ID_INVALID, "wrong secure channel id"));
    }
    if r.u32()? != ch.token_id {
        return Err(Fatal::Protocol(status::BAD_SECURE_CHANNEL_TOKEN_UNKNOWN, "wrong token id"));
    }
    let seq = r.u32()?;
    let request_id = r.u32()?;
    if seq != ch.last_recv_seq.wrapping_add(1) {
        return Err(Fatal::Protocol(status::BAD_SEQUENCE_NUMBER_INVALID, "sequence number out of order"));
    }
    ch.last_recv_seq = seq;
    if let Some(response) = services::handle(self, request_id, &frame.body[16..]) {
        self.send_response(request_id, &response)?;
    }
    Ok(())
}

pub fn send_response(&mut self, request_id: u32, body: &[u8]) -> std::io::Result<()> {
    let ch = self.channel.as_mut().expect("secure channel");
    let mut chunk = Vec::with_capacity(24 + body.len());
    let mut w = Writer::new(&mut chunk);
    w.raw(b"MSGF");
    w.u32(0);
    w.u32(ch.id);
    w.u32(ch.token_id);
    w.u32(ch.send_seq);
    w.u32(request_id);
    w.raw(body);
    let len = w.len() as u32;
    w.patch_u32(4, len);
    ch.send_seq = ch.send_seq.wrapping_add(1);
    self.stream.write_all(&chunk)
}
```

**How it works:**

- `let Some(ch) = &mut self.channel else { ... }` borrows the channel for the checks; the borrow ends before `services::handle(self, ...)`, which needs the whole connection.
- `&frame.body[16..]` skips channel id, token id, sequence number and request id (4 × 4 bytes) after the 8-byte header that `read_frame` already removed.
- `wrapping_add` makes the wrap from 2³² - 1 to 0 legal; the legacy RSA rule (wrap below 1 024 after 2³² - 1 024) is ignored: a channel would need four billion messages to meet it.

**Common mistakes:** checking the sequence number before the channel id (any error is fatal, but the test expects Bad_SecureChannelIdInvalid for a wrong channel); answering a CLO; starting our own sequence numbers anywhere but where the OPN response left them.

## In fastua

[`Connection::open_channel_inner`](../../../crates/fastua/src/channel.rs#L622), [`Connection::issue_token`](../../../crates/fastua/src/channel.rs#L762), [`Connection::message`](../../../crates/fastua/src/channel.rs#L959) and [`Connection::send_response`](../../../crates/fastua/src/channel.rs#L1035), with chunking, token overlap and sequence wrap rules; [`write_response_header`](../../../crates/fastua/src/services/mod.rs#L133) and [`write_fault`](../../../crates/fastua/src/services/mod.rs#L165). Modules [2](../../modules/02-ua-tcp.md) and [5](../../modules/05-sessions.md) of the main course.
