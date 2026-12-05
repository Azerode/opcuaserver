# Step 4 — The secure channel (SecurityPolicy None)

After the handshake, every OPC UA message travels inside a **secure channel**. The client opens it with an OpenSecureChannel request, then sends each service request in a MSG chunk numbered with a sequence number, and closes it with CloseSecureChannel. In this step the channel is not secured yet (SecurityPolicy None: no signature, no encryption; step 11 adds them), but all of its framing is: ids, tokens, sequence numbers, request ids. You also decode the header that every request carries, and answer each request with a **ServiceFault**: from step 5 on, the services replace those faults one by one.

| | |
|---|---|
| **Specification** | [Part 6 §6.7](https://reference.opcfoundation.org/Core/Part6/v105/docs/6.7) (UA Secure Conversation), [Part 4 §5.6.2](https://reference.opcfoundation.org/Core/Part4/v105/docs/5.6.2) (OpenSecureChannel), [Part 4 §7.33](https://reference.opcfoundation.org/Core/Part4/v105/docs/7.33) and [§7.34](https://reference.opcfoundation.org/Core/Part4/v105/docs/7.34) (request and response headers), [§7.36](https://reference.opcfoundation.org/Core/Part4/v105/docs/7.36) (ServiceFault) |
| **You write** | `src/channel.rs`, `src/services/mod.rs`; ids in `src/types.rs`; the OPN / MSG / CLO arms of the connection loop |
| **Tests** | [`tests/step04.rs`](../tests/step04.rs) · `cargo course scratch check 4` |
| **Solution** | [solutions/04-secure-channel.md](../solutions/04-secure-channel.md) |
| **Prerequisite** | step 3 |

## What you build

The fastua test client (`Client::connect`) can now open a channel to your server and send requests; each gets a ServiceFault with Bad_ServiceUnsupported. Requests are matched to responses by their request id and request handle, and the server refuses messages that are out of sequence or sent on the wrong channel.

## Learning goals

- decode and encode the OPN, MSG and CLO chunks;
- issue and renew a security token;
- check sequence numbers, and explain what they protect against;
- read a RequestHeader and write a ResponseHeader and a ServiceFault.

## 1. What the specification says

### 1.1 The chunks

After the 8-byte header of step 3, the three message types continue like this ([Part 6 §6.7.2](https://reference.opcfoundation.org/Core/Part6/v105/docs/6.7.2)):

```
OPN: SecureChannelId (UInt32)
     SecurityPolicyUri (String) | SenderCertificate (ByteString) | ReceiverCertificateThumbprint (ByteString)
     SequenceNumber (UInt32) | RequestId (UInt32) | the message
MSG and CLO: SecureChannelId (UInt32) | TokenId (UInt32)
     SequenceNumber (UInt32) | RequestId (UInt32) | the message
```

The three fields after the channel id of an OPN are the **asymmetric security header**: with policy None (`http://opcfoundation.org/UA/SecurityPolicy#None`) the two ByteStrings are null. The **message** is the NodeId of its type (the id of its binary encoding: 446 for OpenSecureChannelRequest), then its fields. Every request begins with a RequestHeader; every response with a ResponseHeader.

- **SequenceNumber**: each side numbers the chunks it sends; each number is the previous one plus 1 ([§6.7.2.4](https://reference.opcfoundation.org/Core/Part6/v105/docs/6.7.2.4)). A receiver that sees anything else closes the channel with Bad_SequenceNumberInvalid: it is how a replayed, dropped or reordered message is detected (once step 11 signs the chunks, an attacker cannot change the number).
- **RequestId**: chosen by the client, copied by the server into the chunk of the response. It matches responses to requests at the channel level.

### 1.2 OpenSecureChannel

The request, after its RequestHeader: ClientProtocolVersion (UInt32), RequestType (UInt32: 0 Issue, 1 Renew), SecurityMode (UInt32: 1 None, 2 Sign, 3 SignAndEncrypt), ClientNonce (ByteString), RequestedLifetime (UInt32, milliseconds).

The response (type 449), after its ResponseHeader: ServerProtocolVersion (UInt32), then the **ChannelSecurityToken**: ChannelId (UInt32), TokenId (UInt32), CreatedAt (DateTime), RevisedLifetime (UInt32); then ServerNonce (ByteString).

- **Issue** creates the channel: the server picks a channel id (unique on the server, not 0) and a token id. The client puts both in every MSG.
- **Renew**, on an open channel, issues a new token (with step 11: new keys). The client renews before the lifetime ends.
- With policy None the mode must be None; an unknown policy is refused with an Error message Bad_SecurityPolicyRejected (`0x80550000`), a wrong mode with Bad_SecurityModeRejected (`0x80540000`).

The OPN response uses the same asymmetric header as the request, and its own sequence number.

### 1.3 Request and response headers

**RequestHeader** ([Part 4 §7.33](https://reference.opcfoundation.org/Core/Part4/v105/docs/7.33)): AuthenticationToken (NodeId, the session: null until step 6), Timestamp (DateTime), RequestHandle (UInt32), ReturnDiagnostics (UInt32), AuditEntryId (String), TimeoutHint (UInt32), AdditionalHeader (ExtensionObject).

**ResponseHeader** ([§7.34](https://reference.opcfoundation.org/Core/Part4/v105/docs/7.34)): Timestamp (DateTime, now), RequestHandle (UInt32, **copied from the request**), ServiceResult (StatusCode), ServiceDiagnostics (DiagnosticInfo: an empty one), StringTable (array of String: an empty one), AdditionalHeader (ExtensionObject: a null one).

A **ServiceFault** (type 397) is a response with nothing but a ResponseHeader, whose ServiceResult says why the request failed. A server answers it for an unknown service (Bad_ServiceUnsupported `0x800B0000`), a request that does not decode (Bad_DecodingError) and, from step 6, a bad session.

### 1.4 Closing

CloseSecureChannel (CLO, type 452) has no response: the server closes the connection.

## 2. The public items

None new: the tests talk to your server over the network, with the fastua client and with hand-written chunks.

## 3. Tasks

### Task 4.1 — Ids ★☆☆

Add to `src/types.rs` a module `pub mod ids` with the numeric ids of namespace 0 you need: `SERVICE_FAULT = 397`, `OPEN_SECURE_CHANNEL_REQUEST = 446`, `OPEN_SECURE_CHANNEL_RESPONSE = 449`, `CLOSE_SECURE_CHANNEL_REQUEST = 452`. Later steps add the services and the standard nodes (they are all in [NodeIds.csv](https://github.com/OPCFoundation/UA-Nodeset/blob/latest/Schema/NodeIds.csv)). Add the new status codes to `status`: Bad_SecureChannelIdInvalid `0x80220000`, Bad_SecurityModeRejected `0x80540000`, Bad_SecurityPolicyRejected `0x80550000`, Bad_SecureChannelTokenUnknown `0x80870000`, Bad_SequenceNumberInvalid `0x80880000`, Bad_ServiceUnsupported `0x800B0000`.

### Task 4.2 — Headers and ServiceFault ★★☆

In `src/services/mod.rs` (declare `pub mod services;` in `lib.rs`): a `RequestHeader` struct with the fields the server uses (the authentication token and the request handle), `read_request_header(r)`, `write_response_header(w, handle, result)` and `service_fault(handle, code) -> Vec<u8>` (the NodeId 397, then the header).

Then the entry point of the services: `handle(conn, request_id, body) -> Option<Vec<u8>>`, which reads the type NodeId and the header, and returns the response to send. For now every request gets `service_fault(handle, BAD_SERVICE_UNSUPPORTED)`; a request whose header does not decode gets Bad_DecodingError with handle 0. It returns an `Option` because step 10 adds a request whose response comes later.

**Pitfalls:** the RequestHandle must be copied into the response header (the test checks it): clients match responses to requests with it.

### Task 4.3 — OpenSecureChannel ★★★

In `src/channel.rs`: a `Channel` struct (channel id, token id, the next sequence number to send, the last one received), kept in the `Connection` as an `Option<Channel>`, and an `open_channel(frame)` method.

**How to proceed:**

1. Read the channel id and the asymmetric header. If the policy is not None, return a protocol error Bad_SecurityPolicyRejected.
2. Read the sequence header, check that the message type is 446, read the RequestHeader and the request fields. The mode must be 1.
3. Issue (0) with no channel yet: take a new id from a counter shared by all connections (an `AtomicU32` in `Shared`, starting at 1), token id 1. Renew (1) on the open channel, with the same channel id: token id + 1. Anything else (Issue twice, Renew without a channel): Bad_SecureChannelIdInvalid.
4. Record the client's sequence number.
5. Write the response: `OPNF`, a placeholder size, the channel id, the policy URI, two null ByteStrings, our sequence number and the request id, then the message (NodeId 449, ResponseHeader, version 0, channel id, token id, `now()`, the revised lifetime, an empty nonce). Patch the size and send.

**Pitfalls:**

- the lifetime is the server's to revise: clamp it (fastua accepts 10 s to 1 h). A lifetime of 0 would mean "renew all the time";
- our own sequence number goes up after every chunk we send, OPN included.

### Task 4.4 — MSG and CLO ★★☆

**How to proceed:**

1. In the connection loop, add `OPN` → `open_channel`, `MSG` → `message`, `CLO` → return (closes the socket).
2. `message(frame)`: without a channel, Bad_SecureChannelIdInvalid. The chunk type must be `F` (`A` aborts a message: ignore it; `C` is a chunk of a larger message: refuse it, we announced a MaxChunkCount of 1). The channel id must be ours (Bad_SecureChannelIdInvalid), the token id ours (Bad_SecureChannelTokenUnknown). The sequence number must be the last one + 1 (`wrapping_add`), otherwise Bad_SequenceNumberInvalid. Then call `services::handle` with the bytes after the sequence header, and send its response.
3. `send_response(request_id, body)`: `MSGF`, size, channel id, token id, our next sequence number, the request id, the body; patch the size; write it with **one** `write_all`.

**Why it matters:** writing a chunk in one system call matters for latency, and keeps a chunk from being interleaved with another if a later step sends from two places.

### Validate

```sh
cargo course scratch check 4
```

### When you are done

Connect UaExpert again: it opens the channel, then asks for the endpoints (GetEndpoints) and gets a ServiceFault. Its log says Bad_ServiceUnsupported: that is step 5.

## 4. Toward fastua

fastua's [`channel.rs`](../../../crates/fastua/src/channel.rs) does the same, with what a production server needs: chunked requests and responses, the previous token still accepted for a while after a renewal, the legacy wrap-around rule of sequence numbers, and the channel lifetime enforced. [Module 2](../../modules/02-ua-tcp.md) of the main course: [`Connection::open_channel_inner`](../../../crates/fastua/src/channel.rs#L622), [`Connection::message`](../../../crates/fastua/src/channel.rs#L959), [`Connection::check_sequence`](../../../crates/fastua/src/channel.rs#L495). The headers are in [`services/mod.rs`](../../../crates/fastua/src/services/mod.rs) ([module 5](../../modules/05-sessions.md)).
