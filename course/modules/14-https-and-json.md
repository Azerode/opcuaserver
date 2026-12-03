# Module 14 — HTTPS and the JSON encoding

OPC UA does not need its own TCP protocol: Part 6 also maps it onto HTTPS, where each request is the body of an HTTP POST and TLS provides the security, and defines a JSON encoding of every structure. This module builds the HTTPS transport (HTTP/1.1 parsing, virtual secure channels shared by several connections, Publish requests held open) and a transcoder between the JSON compact encoding and UA Binary, driven by a table of the data types of namespace 0, so that the service layer only ever sees binary messages.

| | |
|---|---|
| **Specification** | [Part 6 §7.4](https://reference.opcfoundation.org/Core/Part6/v105/docs/7.4) (HTTPS), [§5.4](https://reference.opcfoundation.org/Core/Part6/v105/docs/5.4) (JSON encoding), [§5.4.7](https://reference.opcfoundation.org/Core/Part6/v105/docs/5.4.7) (structures with optional fields), [§5.2](https://reference.opcfoundation.org/Core/Part6/v105/docs/5.2) (UA Binary, for comparison) |
| **Code** | [`https.rs`](../../crates/fastua/src/https.rs), [`json.rs`](../../crates/fastua/src/json.rs) |
| **Documentation** | [Transports](../../docs/transport.md) |
| **Exercises** | 14.1 to 14.8 · [solutions](../solutions/14-https-and-json.md) |
| **Prerequisite** | Module 2 (UA Binary), module 3 (transport, channels), module 9 (Publish) |

## Learning goals

- parse HTTP/1.1 request heads safely and keep connections alive;
- give a session a home that does not depend on one TCP connection;
- answer a long-polling Publish on the connection that sent it, in queue order;
- map data types to the built-in type they are encoded as;
- transcode structures, optional fields, unions and enumerations between JSON and binary;
- encode Variant and DataValue in JSON, including NaN, 64-bit integers and dates;
- write NodeIds with namespace URIs instead of indexes.

## 1. What the specification says

### 1.1 HTTPS

The `opc.https://` URL scheme carries OPC UA over HTTPS. Each request is an HTTP **POST** whose body is one encoded request; the HTTP response body is the encoded response. There is no secure channel framing: no OPN, no chunks, no sequence numbers. TLS protects the messages, so the endpoint is announced with SecurityPolicy None and security mode None; user tokens are protected like on an unsecured endpoint.

Two transport profiles share the URL: `https-uabinary` (`Content-Type: application/octet-stream`, UA Binary) and `https-uajson` (`application/json`, the JSON encoding). The server may ask for a TLS client certificate; a certificate presented in TLS is then the client's application certificate.

An HTTP client may use several connections for one session, and a Publish response simply waits until there is something to send (long polling).

### 1.2 The JSON encoding

The JSON encoding writes each structure as a JSON object with one member per field, by field name. In the **compact** form (the one used on the wire for services), default values are left out: a 0, false, empty string or null field is simply absent. Built-in types map to JSON as follows:

| Built-in | JSON |
|---|---|
| Boolean, integers up to 32 bits, Float, Double | JSON number or boolean; NaN and infinities as the strings `"NaN"`, `"Infinity"`, `"-Infinity"` |
| Int64, UInt64 | a string of decimal digits (JSON numbers lose precision above 2⁵³) |
| String, XmlElement | string |
| DateTime | ISO 8601 string (`2026-01-01T00:00:00Z`) |
| Guid | its string form |
| ByteString | base64 |
| NodeId, ExpandedNodeId | string: `i=85`, `ns=2;s=x`, or with the namespace URI `nsu=urn:x;s=y`; `svr=1;` prefix for a server index |
| StatusCode | `{"Code": n}` |
| QualifiedName | `Name`, or `nsu=urn:x;Name` outside namespace 0 (fastua also accepts `2:Name`) |
| LocalizedText | `{"Locale": …, "Text": …}` |
| ExtensionObject | `{"TypeId": "i=n", "Body": {...}}` (the DataType id, the body as JSON); a body kept binary has `"Encoding": 1` and base64 |
| Variant | `{"UaType": n, "Value": …, "Dimensions": […]}` |
| DataValue | the Variant fields inline, plus `Status`, `SourceTimestamp`, `ServerTimestamp`… |

Enumerations are numbers. Structures with optional fields carry an `EncodingMask`; unions a `SwitchField` (the 1-based index of the field present).

A service message is itself written like an ExtensionObject: `{"TypeId": "i=629", "Body": {...}}` for a ReadRequest.

## 2. How fastua does it

### 2.1 The HTTPS connection loop

[`serve`](../../crates/fastua/src/https.rs#L165) accepts connections and runs each in its own thread. [`connection`](../../crates/fastua/src/https.rs#L265) wraps the socket in rustls and a 64 KiB `BufReader`, then loops: [`read_head`](../../crates/fastua/src/https.rs#L204) parses the request line and headers into a [`Head`](../../crates/fastua/src/https.rs#L195) (POST or not, Content-Length, chunked, close, JSON or not); the body is read with `read_exact`; the request goes through the same `services::dispatch` as opc.tcp; the response is sent with a Content-Length. Anything but a POST with a Content-Length gets an error status and the connection closes; a body larger than the server's maximum message size is refused with 413.

The first request (once the TLS handshake is done) is where the client certificate is checked: against the application trust list, like an opc.tcp client certificate; a rejected certificate gets 403.

For JSON, the body is transcoded to binary before `dispatch` and the response transcoded back after; the service layer knows nothing about JSON (a `security.json` flag only records the encoding, which the session diagnostics report).

### 2.2 Virtual secure channels

On opc.tcp, a session belongs to the secure channel it was activated on. With HTTPS there is no channel, and the requests of one session arrive on several connections. fastua gives every connection a **virtual channel id**: one shared by all connections without a client certificate, and one per client certificate ([`Shared::channel_for`](../../crates/fastua/src/https.rs#L139)). A session then works on any connection of the same identity, and a session activated with a certificate cannot be used by a connection without it. Request ids come from one counter shared by all connections ([`Shared::next_request_id`](../../crates/fastua/src/https.rs#L154)), because the session's Publish queue holds requests from several connections.

### 2.3 Publish over HTTP

`dispatch` marks a Publish as deferred (nothing to send yet). Over opc.tcp the session thread answers it later on the channel. Over HTTP the connection's thread must answer it itself, in the HTTP response: [`wait_publish`](../../crates/fastua/src/https.rs#L424) loops, running the session's subscriptions (`tick`) and checking whether its request is at the front of the session's queue. At the front, `write_next` writes a response if one is due; the response is kept for Republish. Behind another connection's request, it waits until shortly after the next deadline, when that request has been answered. A closed session, or a session moved to another channel, gets `BadSessionClosed`.

### 2.4 The type table

[`Types`](../../crates/fastua/src/json.rs#L42) is a table of every data type of namespace 0, service messages included, generated into `data/types.bin` and decoded once on first use: id, supertype, binary and JSON encoding ids, kind (structure, structure with optional fields, union, enumeration, other), name, fields (name, type, value rank, optional) and enumeration values. `by_id` and `by_encoding` look types up. [`Types::builtin`](../../crates/fastua/src/json.rs#L165) gives the built-in type a data type is encoded as: subtypes of built-ins (Duration is a Double, UtcTime a DateTime) walk up their supertypes; enumerations are Int32 (6); structures are ExtensionObjects (22).

### 2.5 JSON to binary

[`Transcoder`](../../crates/fastua/src/json.rs#L203) holds the table and the server's namespace array. `message_to_binary` reads the `TypeId`, writes the type's binary encoding NodeId and then the body with `write_structure`. The write functions follow the type, not the JSON: each field of the type is written, taking its value from the JSON object by name (absent = default):

- [`Transcoder::write_value`](../../crates/fastua/src/json.rs#L240) handles the value rank: an array (or null, `-1`) or a scalar;
- [`Transcoder::write_scalar`](../../crates/fastua/src/json.rs#L260) dispatches structures and enumerations to their writers and everything else to `write_builtin` (the abstract type Enumeration, id 29, is an Int32 too);
- [`Transcoder::write_structure`](../../crates/fastua/src/json.rs#L279) writes the fields, or for optional fields the mask and the present fields, or for a union the switch and one field;
- `write_builtin` writes each built-in from its JSON form, with helpers [`int`](../../crates/fastua/src/json.rs#L996), [`float`](../../crates/fastua/src/json.rs#L1011), [`enum_value`](../../crates/fastua/src/json.rs#L1054) and [`parse_date_time`](../../crates/fastua/src/json.rs#L1088);
- [`Transcoder::write_variant`](../../crates/fastua/src/json.rs#L432) and [`Transcoder::write_data_value`](../../crates/fastua/src/json.rs#L472) build the encoding masks from the members present.

Every recursive call carries a depth, and more than 64 levels is an error: a request cannot make the transcoder overflow its stack.

### 2.6 Binary to JSON

`message_to_json` mirrors it: [`Transcoder::read_structure`](../../crates/fastua/src/json.rs#L679) produces an object; `read_builtin` returns `None` for a default value so that the field is left out (compact form); [`float_value`](../../crates/fastua/src/json.rs#L1025) and [`format_date_time`](../../crates/fastua/src/json.rs#L1095) produce the special forms. Inside arrays and Variants, a default value cannot be left out (arrays are positional, a Variant must have a value) and is written explicitly. [`Transcoder::read_variant`](../../crates/fastua/src/json.rs#L828) returns the Variant's members as a map, so that [`Transcoder::read_data_value`](../../crates/fastua/src/json.rs#L875) can put them inline.

### 2.7 NodeIds and namespaces

A namespace index means nothing outside the server's namespace array, so the JSON side prefers URIs. [`Transcoder::node_id`](../../crates/fastua/src/json.rs#L564) accepts `nsu=<uri>;<identifier>` (and `ns=` or plain forms through `NodeId::parse`); [`Transcoder::node_id_string`](../../crates/fastua/src/json.rs#L932) writes the URI for every namespace but 0. `;` and `%` in a URI are percent-encoded so that the `;` separator stays unambiguous. [`Transcoder::expanded_node_id`](../../crates/fastua/src/json.rs#L581) keeps an unknown URI as a URI, and [`Transcoder::qualified_name`](../../crates/fastua/src/json.rs#L606) accepts the three forms.

## 3. Exercises

Start an exercise with `cargo course start <id>`; it replaces the listed functions with `todo!()`.

### Concepts and exercises

Each concept of this module and the exercises where you write its code.

| Concept | Section | Exercises |
|---|---|---|
| HTTP request head | §1.1, §2.1 | 14.1 |
| Virtual secure channels | §2.2 | 14.2 |
| Publish over HTTP | §2.3 | 14.3 |
| The type table, built-in types, value ranks | §2.4 | 14.4 |
| Structures, optional fields, unions | §1.2, §2.5, §2.6 | 14.5 |
| Variant and DataValue in JSON | §1.2 | 14.6 |
| Numbers, enumerations, dates | §1.2 | 14.7 |
| NodeIds with namespace URIs | §2.7 | 14.8 |

### Exercise 14.1

**Reading an HTTP request head** · ★☆☆ · `https.rs`

Write `read_head(r, line)`, following §2.1. Read lines into the reused `line` buffer. End of stream before the first line is a clean close (`Ok(None)`), after it an `UnexpectedEof`. More than `MAX_HEAD` bytes is `InvalidData`. Skip empty lines before the request line; HTTP/1.0 means close. Headers are case-insensitive: Content-Length (an invalid number is an error), Transfer-Encoding chunked, Connection close, and a Content-Type containing `json`. An empty line ends the head.

**Why it matters.** Over HTTPS, OPC UA requests arrive as HTTP POSTs. fastua parses the small part of HTTP it needs itself; the head parser must be strict about sizes and lenient about case, because it faces the whole internet when the HTTPS endpoint is exposed.

**Before you start**, read:

- §1.1 and §2.1 (the HTTPS connection loop);
- `BufRead::read_until` (or `read_line`) and the `Head` struct returned.

**Pitfalls:**

- Allocating a new `String` per line: reuse `line`.
- Comparing header names case-sensitively: `content-length` and `Content-Length` are the same header.
- Counting only the current line against `MAX_HEAD`: the limit is for the whole head.

Validate: `cargo test -p fastua --test https services_over_https` and `json_encoding`

### Exercise 14.2

**Virtual channels and request ids** · ★☆☆ · `https.rs`

Write `Shared::channel_for(server, cert)` and `Shared::next_request_id()`, following §2.2. The map is bounded: clear it once it holds 4096 certificates. Request ids skip 0.

**Why it matters.** HTTPS has no secure channel, but OPC UA sessions are tied to one. Virtual channel ids recreate that binding: all connections of one client certificate share an id, so a session can move between them, but not to a connection with another identity.

**Before you start**, read:

- §2.2 (virtual secure channels);
- the `Shared` struct (its map and counter) and `Server::next_channel_id` (R.10).

**Pitfalls:**

- Using a different channel id for each connection of the same certificate: a session could then not be used on the next connection.
- Returning request id 0: it is reserved.

Validate: `cargo test -p fastua --test https session_over_several_connections` and `client_certificates`

### Exercise 14.3

**Answering Publish over HTTP** · ★★★ · `https.rs`

Write `wait_publish(server, channel_id, request_id, session, conn, space, tx)`, following §2.3. On every pass, refresh the address space (`server.store.cached(space)`), check the session (`closed`, `channel_id`), and under the session's `subs` lock: `tick`, `request_position(request_id, channel_id)` (`None` means dropped), and at position 0 `write_next(limits, now, channel_id, conn.max_response, writer, true)` into `tx` after its header room (`MSG_HEADER_LEN`); keep a copy with `keep_sent`. Release the lock before sleeping until the next deadline (at least 200 µs later when behind, at most a second).

**Why it matters.** A Publish over HTTP must be answered in the same HTTP response, so the connection's thread waits for its subscription data itself. The loop must run the timers, respect the order of queued Publish requests, and never hold the session lock while sleeping.

**Before you start**, read:

- §2.3 (Publish over HTTP);
- `SessionSubs::tick`, `request_position`, `write_next` (9.7), `keep_sent`, and `MSG_HEADER_LEN`.

**Pitfalls:**

- Sleeping while holding the `subs` lock: other connections of the session would block.
- Busy-looping when behind another request: sleep until shortly after the next deadline.
- Missing the session-closed and channel-moved checks: answer `BadSessionClosed`.

Validate: `cargo test -p fastua --test https services_over_https` and `session_over_several_connections`

### Exercise 14.4

**Built-in types and value ranks** · ★☆☆ · `json.rs`

Write `Types::builtin(id)`, `Transcoder::write_value(v, data_type, rank, w, depth)` and `Transcoder::write_scalar(v, data_type, w, depth)`, following §2.4 and §2.5. Bound the supertype walk (32 steps); an unknown type is a structure. In `write_value`, a negative rank is a scalar; otherwise null is a null array and anything but a JSON array an error. Treat a JSON `null` scalar like an absent one.

**Why it matters.** The JSON encoding is driven by types: the same JSON number means an Int32 or a Double depending on the field's DataType. The type table and `write_value` decide, for each JSON value, which binary encoding to produce.

**Before you start**, read:

- §2.4 (the type table) and §2.5;
- the `Types` struct and the built-in type ids.

**Pitfalls:**

- An unbounded supertype walk: a malformed type table could loop; stop after 32 steps.
- Treating `null` as an error for a scalar: it is the same as absent (the default value).

Validate: `cargo test -p fastua --lib json::tests::types_table` and `json::tests::builtins_round_trip`

### Exercise 14.5

**Structures, optional fields and unions** · ★★☆ · `json.rs`

Write `Transcoder::write_structure(t, v, w, depth)` and `Transcoder::read_structure(t, r, depth)`, following §1.2, §2.5 and §2.6. Absent or null is an empty object; another JSON type is an error. For optional fields, use the given `EncodingMask` if there is one, else set the bit of each optional field present (bits count optional fields only). For a union, use the given `SwitchField`, else the first field present (none: 0). On the binary side, write `EncodingMask` and `SwitchField` into the JSON and leave out fields whose value is the default.

**How to proceed:** handle the plain structure first (every field in order, through `write_value` and `read_value`), then the union, then optional fields. A worked example: a structure with fields `A` (mandatory), `B` (optional) and `C` (optional), given as `{"A": 1, "C": 3}`, is written as mask `0b10` (bit 0 is `B`, bit 1 is `C`: bits count optional fields only), then `A`, then `C`. Read back, it gives `{"EncodingMask": 2, "A": 1, "C": 3}`. Run `json::tests::structures_round_trip` first, then `builtins_round_trip`.

**Why it matters.** Most user-defined types are structures, some with optional fields or unions. In binary, an EncodingMask or SwitchField says which fields are present; in JSON, fields are simply present or not. Transcoding must compute the mask on the way in and produce clean JSON on the way out.

**Before you start**, read:

- §1.2, §2.5 and §2.6, and the worked example in How to proceed;
- the type table's structure definition (fields, optional flags, union flag).

**Pitfalls:**

- Counting all fields in the mask: bits count optional fields only.
- Writing a field that is absent but optional: the mask says it is not there, so its bytes must not be.
- Writing default values into the JSON on the way back: leave them out.

Validate: `cargo test -p fastua --lib json::tests::structures_round_trip` and `json::tests::builtins_round_trip`

### Exercise 14.6

**Variant and DataValue** · ★★☆ · `json.rs`

Write `Transcoder::write_variant`, `Transcoder::read_variant`, `Transcoder::write_data_value` and `Transcoder::read_data_value`, following §1.2 and §2.6. Variant mask: the type in the low 6 bits, `0x80` for an array, `0x40` for dimensions. DataValue mask: value `0x01`, status `0x02`, source timestamp `0x04`, server timestamp `0x08`, source picoseconds `0x10`, server picoseconds `0x20`; on the wire the source picoseconds come right after the source timestamp. Check array lengths against the remaining bytes before allocating, and the depth in `read_variant`. A scalar default value is written explicitly in a Variant (`default_value`).

**The JSON side.** A Variant is an object with its type and value; a DataValue is the same object with more members, not a nested one:

```json
{"UaType": 6, "Value": [1, 2, 3, 4, 5, 6], "Dimensions": [2, 3]}
{"UaType": 11, "Value": 1.5, "Status": {"Code": 1073741824}, "SourceTimestamp": "2026-11-25T21:00:00Z"}
```

A missing object, or `UaType` 0, is the empty Variant (encoding byte 0). A DataValue's members are `UaType` / `Value`, `Status`, `SourceTimestamp`, `SourcePicoseconds`, `ServerTimestamp`, `ServerPicoseconds`.

**Helpers that already exist:** `write_builtin(ty, value, w, depth)` and `read_builtin(r, ty, depth)` (one value of a built-in type, exercise 14.4 and 14.7), `read_builtin_element` (an array element: null becomes JSON `null`), `default_value(ty)` (the JSON of a type's default), `status_code` (reads `{"Code": n}`), `MAX_DEPTH`, `dec`.

**How to proceed:**

1. `write_variant`: the encoding byte (type, `| 0x80` for a JSON array, and `| 0x40` when that array has `Dimensions`; `Dimensions` on a scalar is ignored), then the scalar, or the count, the elements, and the dimensions as an array of Int32 (their own count, then the values). A null array element is passed as `None`. A `UaType` above 25 is an error. Pass `depth + 1` to `write_builtin`, and to `read_builtin` on the way back.
2. `read_variant`: the reverse. Check the depth first. Check the array count against `r.remaining()` before the loop (each element is at least one byte). A scalar whose value decodes as `None` (null) is written with `default_value`: a Variant always has a value.
3. `write_data_value`: the mask from the members that are present and not null (`UaType` sets the value bit; the picoseconds are UInt16 numbers, built-in type 5), then the fields **in wire order**: value, status, source timestamp, source picoseconds, server timestamp, server picoseconds. Note that the wire order is not the order of the mask bits.
4. `read_data_value`: the reverse, merging the Variant's members into the same object. When no member came out (whatever the mask), the result is `None`.

Run `json::tests::builtins_round_trip` first (a Variant of every built-in type through JSON → binary → JSON); `--test https json_encoding` then sends real requests over HTTPS.

**Why it matters.** Variant and DataValue are the containers of every value in OPC UA. In JSON they are flat objects; in binary they start with mask bytes. This is where the two representations of a value meet, and where a hostile JSON array or nesting must be refused before allocating.

**Pitfalls:**

- Writing the DataValue fields in mask-bit order: source picoseconds come right after the source timestamp.
- Allocating an array from a binary count without checking it against the remaining bytes.
- Nesting a DataValue's members under a `Value` object: they are flat.

Validate: `cargo test -p fastua --lib json::tests::builtins_round_trip` and `cargo test -p fastua --test https json_encoding`

### Exercise 14.7

**Numbers, enumerations and dates** · ★☆☆ · `json.rs`

Write `int(v)`, `float(v)`, `float_value(f)`, `enum_value(t, v)`, `parse_date_time(s)` and `format_date_time(ticks)`, following §1.2. `int` returns an `i128` so that every integer type can check its own range; it accepts numbers (integral floats too), numeric strings and booleans. `float_value` returns `None` for +0.0 only (−0.0 is not the default). An enumeration is a number, `"Name_N"`, a numeric string or a name. Dates use RFC 3339 with the `time` crate; ticks are 100 ns since 1601 (`UNIX_EPOCH_TICKS`), clamped to the `i64` range on input, and a date beyond year 9999 is written as `9999-12-31T23:59:59Z`.

**Why it matters.** JSON has one number type and no date type. These helpers carry the rules that make JSON values exact OPC UA values: range checks per integer type, the distinction between +0.0 and −0.0, enumerations by name or number, and dates as ticks since 1601.

**Before you start**, read:

- §1.2 (JSON encoding rules);
- the `time` crate's RFC 3339 parsing and formatting, and `UNIX_EPOCH_TICKS`.

**Pitfalls:**

- Accepting 1.5 as an integer: only integral floats are integers.
- Treating −0.0 as default: only +0.0 is omitted (`to_bits() == 0`).
- Overflowing on far-future dates: clamp ticks to `i64`, and write dates past 9999 as `9999-12-31T23:59:59Z`.

Validate: `cargo test -p fastua --lib json::tests`

### Exercise 14.8

**NodeIds with namespace URIs** · ★★☆ · `json.rs`

Write `Transcoder::node_id(s)`, `Transcoder::node_id_string(id)`, `Transcoder::expanded_node_id(s)` and `Transcoder::qualified_name(s)`, following §2.7. Use `NodeId::parse`, `with_namespace`, `identifier`, `percent_encode` and `percent_decode`. A namespace index outside the array is written as `ns=N;`.

**Why it matters.** Namespace indexes are local to one server; URIs are global. JSON clients usually prefer `nsu=` forms, so the transcoder converts between URIs and indexes in both directions, with percent-encoding so that a URI containing `;` cannot be confused with the separator.

**Before you start**, read:

- §2.7 (NodeIds and namespaces);
- `NodeId::parse` (1.1), `with_namespace` (R.2), `identifier`, `percent_encode` and `percent_decode`.

**Pitfalls:**

- Writing `nsu=` for namespace 0: namespace 0 has no prefix.
- Failing on an index outside the array: write `ns=N;`.
- Forgetting to decode `%3B` in a URI before looking it up.

Validate: `cargo test -p fastua --lib json::tests::builtins_round_trip` and `cargo test -p fastua --test https json_encoding`

## Going further

- One thread per HTTPS connection is simple, and Publish holds a thread while it waits. How many idle Publish requests can the server hold this way, and what would an event loop change?
- `read_head` refuses chunked bodies with 411. Which HTTP clients send chunked requests, and what would accepting them cost?
- The transcoder goes JSON → binary → service → binary → JSON. Measure the overhead against the binary endpoint (the `latency_https_vs_tcp` test prints both round trips) and say where it goes.
- The compact JSON form leaves out defaults. Why must a Variant inside an array still write its zeros, and what would a reader do with `[1, , 3]`?
