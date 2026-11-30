# Transports and encodings

## In short

A client can talk to fastua in two ways:

- **opc.tcp** (UA TCP + UA Secure Conversation + UA Binary): OPC UA's native transport, the fastest, offered by default on port 4840;
- **opc.https** (HTTPS): each request is an HTTP POST over TLS, in binary (`https-uabinary`) or in JSON (`https-uajson`). Useful to go through HTTP proxies, or for a web client that does not speak binary OPC UA.

Both transports give access to the same sessions and the same services.

| Transport profile | URL | Encoding | Security | Specification |
|---|---|---|---|---|
| UA TCP UA-SC UA-Binary | `opc.tcp://host:4840` | UA Binary | OPC UA SecureChannel (None, RSA, ECC) | [Part 6 §7.1](https://reference.opcfoundation.org/Core/Part6/v105/docs/7.1), [§6.7](https://reference.opcfoundation.org/Core/Part6/v105/docs/6.7), [§5.2](https://reference.opcfoundation.org/Core/Part6/v105/docs/5.2) |
| HTTPS UA-Binary | `opc.https://host:port` | UA Binary | TLS 1.2 / 1.3 | [Part 6 §7.4](https://reference.opcfoundation.org/Core/Part6/v105/docs/7.4) |
| HTTPS UA-JSON | same URL | UA JSON (compact form) | TLS 1.2 / 1.3 | [Part 6 §7.4](https://reference.opcfoundation.org/Core/Part6/v105/docs/7.4), [§5.4](https://reference.opcfoundation.org/Core/Part6/v105/docs/5.4) |

## UA TCP (opc.tcp)

### What the specification says

The UA TCP connection protocol ([Part 6 §7.1](https://reference.opcfoundation.org/Core/Part6/v105/docs/7.1)) starts with a **Hello / Acknowledge** exchange that negotiates buffer sizes, the largest message size and the largest chunk count. Fatal errors are reported in an **Error** message before closing. On top of it, UA Secure Conversation ([Part 6 §6.7](https://reference.opcfoundation.org/Core/Part6/v105/docs/6.7)) carries three message types: `OPN` (OpenSecureChannel), `MSG` (service requests) and `CLO` (CloseSecureChannel). A message too large for one buffer is split into **chunks** ([§6.7.3](https://reference.opcfoundation.org/Core/Part6/v105/docs/6.7.3)): intermediate (`C`), final (`F`) or abort (`A`).

### What fastua does

```mermaid
sequenceDiagram
    participant C as Client
    participant S as fastua
    C->>S: HEL (buffer sizes, EndpointUrl)
    S-->>C: ACK (revised sizes)
    C->>S: OPN OpenSecureChannel (Issue)
    S-->>C: OPN response (ChannelId, TokenId, lifetime)
    loop requests
        C->>S: MSG (one or more chunks)
        S-->>C: MSG response
    end
    C->>S: OPN OpenSecureChannel (Renew) before 75 % of the lifetime
    S-->>C: OPN response (new TokenId)
    C->>S: CLO
```

- **Negotiation**: fastua offers chunks of at most 65 535 bytes, refuses a client buffer below 8 192 bytes (the minimum set by the specification) and closes a connection that does not send a valid `HEL` within 10 seconds.
- **Chunks both ways**: a multi-chunk request is reassembled (up to 16 MiB and 4 096 chunks), an `A` chunk aborts the message in progress, and interleaved chunks of two messages are a protocol error. A response larger than one chunk is split; if it exceeds what the client announced, the client gets `BadResponseTooLarge`.
- **Pipelining**: a client may send several requests without waiting for the responses; they are processed in order, often brought in by a single `recv`.
- **Security tokens**: an `OpenSecureChannel` of type *Renew* creates a new token and new keys. The previous token stays accepted for messages still in flight, and a token is usable up to 125 % of its lifetime ([Part 4 §5.6.2](https://reference.opcfoundation.org/Core/Part4/v105/docs/5.6.2)). The requested lifetime is bounded between 10 s and 1 h.
- **Sequence numbers**: they must follow each other; a gap or a step back closes the connection (`BadSequenceNumberInvalid`). For the ECC policies they start at 0 and wrap from 2³²−1 to 0.
- **Errors**: every protocol error is sent in an `ERR` message with its code (`BadTcpMessageTypeInvalid`, `BadTcpMessageTooLarge`, `BadSecureChannelIdInvalid`…), then the connection is closed.

### How it works

See also [Architecture](architecture.md#path-of-a-request). In [`channel.rs`](../crates/fastua/src/channel.rs):

- The receive, reassembly and send buffers are allocated once per connection. A reassembly buffer that grew for a large message is shrunk afterwards.
- The response body is written behind a reserved 24-byte header. Once the body is known, the header is filled in, the chunk is signed and encrypted in place and sent with one `write`.
- `MSG` headers are checked in order: channel id, token (current or previous), expiry, then signature or AEAD tag, and finally sequence number.

## UA Binary encoding

### What the specification says

UA Binary ([Part 6 §5.2](https://reference.opcfoundation.org/Core/Part6/v105/docs/5.2)) is a compact little-endian encoding of the built-in types (integers, floats, length-prefixed UTF-8 strings, NodeIds in several compact forms, Variant, DataValue, ExtensionObject) and of the request and response structures.

### What fastua does

[`codec.rs`](../crates/fastua/src/codec.rs) and [`types.rs`](../crates/fastua/src/types.rs) implement the encoding:

- **Zero copy** decoding: strings and ByteStrings are slices borrowed from the receive buffer.
- **Robustness**: every length (array, string) is bounded by what is left in the message before any allocation. A malicious client cannot make the server allocate more than the size of what it sent.
- **NodeId**: numeric identifiers, by far the most common, are stored inline (8 bytes, no heap) and hashed in a couple of instructions.
- **Fast paths**: the `RequestHeader` and the `ReadValueId`s of Read requests have specialised decoders for their most common layout.

## HTTPS

### What the specification says

The HTTPS transport ([Part 6 §7.4](https://reference.opcfoundation.org/Core/Part6/v105/docs/7.4)) sends each OPC UA request in the body of an HTTP POST and gets the response in the body of the HTTP response. TLS provides confidentiality and integrity; the endpoint is announced with SecurityPolicy `None` (security comes from TLS). The `https-uabinary` profile uses UA Binary, `https-uajson` uses UA JSON.

### Usage

```bash
fastua --https-listen 0.0.0.0:4843 --https-endpoint opc.https://my-server:4843
```

GetEndpoints then lists the HTTPS endpoint twice (once per transport profile), filtered by the transport profiles the client asks for.

### What fastua does

- **TLS**: rustls with aws-lc-rs, TLS 1.2 and 1.3. The TLS certificate is the RSA application certificate of the PKI store.
- **Requests**: HTTP/1.1, keep-alive connections, requests answered in order. Each POST carries one encoded request (type NodeId then body, no chunk header). A body larger than the largest message size gets `413`, a request without `Content-Length` gets `411`, any method other than POST gets `405`.
- **User tokens**: protected as on the opc.tcp `None` endpoint (password encrypted with the server key).
- **One session over several connections**: HTTP clients spread the requests of one session over several TLS connections (the OPC Foundation .NET stack opens a new one whenever the others wait on a Publish). fastua groups the connections of one client identity into a **virtual channel**: all connections without a TLS client certificate share one, and each client certificate gets its own. A session works from any connection of its channel, but a session activated with a certificate is out of reach of a connection that does not present it. Request ids are unique across connections.
- **Publish**: a Publish request holds its HTTP response until a notification or a keep-alive is due; meanwhile the waiting connection evaluates the session's subscriptions. The session's Publish queue is shared by its connections and answered in order: a connection answers only when its own request is at the head, so every response goes out on its request's connection.
- **Cost**: a one-value Read round trip on loopback takes 41 µs over HTTPS against 34 µs over opc.tcp (dev VM). opc.tcp stays the fast path.

### TLS client certificates

`--https-client-certs off|optional|required` (default `optional`) controls the certificate request during the TLS handshake ([Part 6 §7.4](https://reference.opcfoundation.org/Core/Part6/v105/docs/7.4)):

- a presented certificate is validated against the application trust list (`pki/trusted`, CRLs, `--trust-all-clients`), like an opc.tcp certificate. A rejected certificate gets `403` and the connection closes;
- an accepted certificate becomes the connection's client certificate: `CreateSession` must present the same certificate and its ApplicationUri (`BadSecurityChecksFailed`, `BadCertificateUriInvalid` otherwise); `ActivateSession` needs no client signature, the handshake having proved possession of the key; session diagnostics show the certificate.

### Limits

- No `Transfer-Encoding: chunked` request bodies.

## UA JSON encoding (https-uajson)

### What the specification says

UA JSON ([Part 6 §5.4](https://reference.opcfoundation.org/Core/Part6/v105/docs/5.4)) encodes the same structures in JSON. The **compact** form omits default values and identifies types by NodeId. A message is an ExtensionObject `{"TypeId": ..., "Body": {...}}`.

### Usage

A POST with `Content-Type: application/json` (any type containing `json`) on the HTTPS endpoint. Full sequence, as [`tests/https.rs`](../crates/fastua/tests/https.rs) tests it (one message per POST, `-k` because the certificate is self-signed):

```bash
post() { curl -sk https://localhost:4843 -H 'Content-Type: application/json' -d "$1"; }

# 1. GetEndpoints (no session) -> TypeId i=429
post '{"TypeId":"i=426","Body":{"RequestHeader":{}}}'

# 2. CreateSession -> TypeId i=462, keep Body.AuthenticationToken
post '{"TypeId":"i=459","Body":{"RequestHeader":{"Timestamp":"2026-01-01T00:00:00Z","RequestHandle":7},
  "ClientDescription":{"ApplicationUri":"urn:json","ApplicationName":{"Text":"json"},"ApplicationType":1},
  "EndpointUrl":"opc.https://localhost:4843","SessionName":"json","RequestedSessionTimeout":60000}}'

# 3. Anonymous ActivateSession -> TypeId i=468
post '{"TypeId":"i=465","Body":{"RequestHeader":{"AuthenticationToken":"<token>"},
  "UserIdentityToken":{"TypeId":"i=319","Body":{"PolicyId":"anonymous"}}}}'

# 4. Read ServerStatus/State (i=2259) by NodeId, and a variable by its namespace URI -> TypeId i=632
post '{"TypeId":"i=629","Body":{"RequestHeader":{"AuthenticationToken":"<token>"},
  "NodesToRead":[{"NodeId":"i=2259","AttributeId":13},{"NodeId":"nsu=urn:example:machine1;s=Level","AttributeId":13}]}}'
```

The TypeId may be the request's DataType or the NodeId of its binary encoding. The response comes back as `application/json`, its TypeId being the response's DataType (`i=632` for a ReadResponse, `i=395` for a ServiceFault). A DataValue carries its Variant's fields inline: `{"UaType": 11, "Value": 2.5, "ServerTimestamp": "…"}`.

### Encoding rules applied

- default values omitted; Int64 and UInt64 as strings; NaN and Infinity as strings;
- DateTime as RFC 3339 with 100 ns precision;
- NodeIds as `i=`, `s=`, `g=`, `b=`, with `nsu=<uri>;` for namespaces other than 0 (`ns=<index>;` is accepted on input);
- StatusCode as `{"Code": n}`; Variant as `{"UaType", "Value", "Dimensions"}`; DataValue with the Variant fields inline plus `Status`, timestamps and picoseconds;
- structures with optional fields with `EncodingMask` ([§5.4.7](https://reference.opcfoundation.org/Core/Part6/v105/docs/5.4.7)), unions with `SwitchField`, enumerations as numbers (`"Name_N"` accepted);
- ExtensionObjects of known types written as JSON, others keep their binary body in base64 (`Encoding: 1`); the field names `UaTypeId`, `UaEncoding` and `UaBody` are accepted.

An invalid JSON body or an unknown type gets `400` with the reason as text.

### How it works

The service layer only knows UA Binary. `json::Transcoder` ([`json.rs`](../crates/fastua/src/json.rs)) turns the JSON request into binary, calls the service, then turns the binary response into JSON. It relies on `data/types.bin`, the structure and enumeration definitions of the **497 DataTypes** of namespace 0, generated by [`tools/gen_types.py`](../crates/fastua/tools/gen_types.py) from the official `Opc.Ua.NodeSet2.Services.xml` nodeset. CI checks that the file matches the nodeset.

As a result every service works in JSON with no dedicated code, and a binary request pays only one header check. Session diagnostics show the encoding ("UA JSON") and the transport profile CreateSession used.

## Tests

- [`tests/end_to_end.rs`](../crates/fastua/tests/end_to_end.rs): UA TCP protocol, chunks, token renewal.
- [`tests/https.rs`](../crates/fastua/tests/https.rs): HTTPS binary and JSON, client certificates, one session over several connections (`session_over_several_connections`), latency (`cargo test --release --test https latency -- --ignored --nocapture`).
- The OPC Foundation .NET stack tests opc.https in CI (session, Read, Browse, subscription). None of the third-party clients tested implements JSON: it is covered by fastua's own tests only ([Conformance](conformance.md)).
