# Step 41 — The client: services and HTTPS

The last step. Your client connects and opens sessions (step 40); now it calls the services the tests need, Read, Write, Browse, subscriptions and history, and speaks HTTPS. Then `cargo course scratch final` runs fastua's whole test suite on a crate in which every line is yours: the server, its binary and the client that tests it.

| | |
|---|---|
| **Specification** | [Part 4 §5.11](https://reference.opcfoundation.org/Core/Part4/v105/docs/5.11) Read, Write, HistoryRead, HistoryUpdate; [§5.9](https://reference.opcfoundation.org/Core/Part4/v105/docs/5.9) Browse, BrowseNext; [§5.13](https://reference.opcfoundation.org/Core/Part4/v105/docs/5.13) and [§5.14](https://reference.opcfoundation.org/Core/Part4/v105/docs/5.14) monitored items and subscriptions (Publish, Republish, acknowledgements); [Part 6 §7.4](https://reference.opcfoundation.org/Core/Part6/v105/docs/7.4) HTTPS, [§5.4](https://reference.opcfoundation.org/Core/Part6/v105/docs/5.4) the JSON encoding |
| **You write** | `src/client/services.rs` (requests and response parsing, `MonitorSpec`, `Publish`, `Message`, `HistoryResult`, `parse_publish`), `src/client/https.rs` (`connect_https`, `connect_https_as`, `call_json`, the pinned-certificate verifier) |
| **Tests** | [`tests/step41.rs`](../tests/step41.rs) · `cargo course scratch check 41`, then `cargo course scratch final` |
| **Benchmark** | [`bench/step41.rs`](../bench/step41.rs) · `cargo course scratch bench 41` |
| **Solution** | [solutions/41-client-services-and-https.md](../solutions/41-client-services-and-https.md) · reference code: fastua's [`client/services.rs`](../../../crates/fastua/src/client/services.rs), [`client/https.rs`](../../../crates/fastua/src/client/https.rs) |
| **Prerequisite** | step 40 |
| **Main course** | [module 6](../../modules/06-attribute-and-view.md), [module 9](../../modules/09-subscriptions.md), [module 11](../../modules/11-history.md), [module 14](../../modules/14-https-and-json.md) |

## What you build

```rust
c.read(&[(id, 13)])?;                                 // Vec<DataValue>
c.write(&[(id, Variant::Double(1.5))])?;              // Vec<status>
c.write_ranges(&[(id, Some("0:1"), Variant::string("HE"))])?;
c.read_pipelined(&[(id, 13)], 20)?;                   // 20 Reads in one write
c.browse(&folder, max)?; c.browse_next(&cp)?;
let (sub, ..) = c.create_subscription(5.0, 300, 10)?;
c.monitor(sub, &[MonitorSpec::value(id, 1), MonitorSpec::events(server, 2, &["Message"])])?;
let p = c.publish(&[(sub, seq)])?;                    // acknowledges, waits for a message
c.republish(sub, seq)?;
c.history_read(ids::READ_RAW_MODIFIED_DETAILS_ENCODING, &details, 2, false, &[(id, None)])?;
c.history_update(&[(encoding, details)])?;
let mut h = Client::connect_https(addr, "localhost", &server_cert)?;   // then the same calls
h.call_json(r#"{"TypeId":"i=426","Body":{"RequestHeader":{}}}"#)?;
```

## Learning goals

- **OPC UA:** the services seen from the client: which arguments a client must send (TimestampsToReturn, MaxAge, the monitoring mode, the queue size and discard policy, filters), what it must expect back (per-item status codes, revised parameters, continuation points it must release or follow), how Publish works from the client's side (several Publish requests in flight, acknowledgements carried by the next Publish, sequence numbers and Republish to recover a lost message); HTTPS: one POST per request, the same binary bodies or JSON ones.
- **Rust:** a parser that returns a typed result (`Publish`, `Message`, `HistoryResult`) built from the codec's `Reader`; `Result<Result<T, u32>, io::Error>` to separate a transport failure from a service fault; a builder-like struct with a constructor per use (`MonitorSpec::value`, `MonitorSpec::events`) and public fields to adjust; `rustls` on the client side with a custom `ServerCertVerifier` that pins one certificate.
- **Performance:** what limits a client: one round trip per call (pipelining and several requests per call remove it), the Publish loop (one request in flight leaves the server waiting for the next; keep two or three queued), and on HTTPS one HTTP request per service call (keep-alive saves the TLS handshake, about 1 ms, step 35).

## Before you start

`cargo course scratch check 40` passes.

## 1. The services

Each method writes its request body with `call` (step 40), checks the response type id (a ServiceFault becomes an error or a status), skips the ResponseHeader and decodes the results.

- **Read** (`read`, `read_pipelined`): MaxAge 0, TimestampsToReturn Both, one ReadValueId per item. The results are DataValues; the diagnostic infos that follow are ignored.
- **Write** (`write`, `write_ranges`): one WriteValue per item, the Value attribute, an optional NumericRange. The results are status codes.
- **Browse** (`browse`, `browse_next`): forward hierarchical references with subtypes, every node class and every result field, at most `max` references per node; the result is the status, the continuation point and the target NodeIds.
- **Subscriptions** (`create_subscription`, `monitor`, `send_publish` / `receive_publish` / `publish`, `republish`): `MonitorSpec` describes one MonitoredItemCreateRequest: node, attribute, mode, handle, sampling interval, queue, an optional data change filter, an event filter (select clauses by field name, where clause by `FilterOperand`), an index range or an aggregate filter. `parse_publish` decodes a PublishResponse into `Publish`: the subscription, the available sequence numbers, `more`, the NotificationMessage (data changes, status change, events) and the acknowledgement results.
- **History** (`history_read`, `history_update`): the details are passed encoded (ReadRawModifiedDetails, ReadProcessedDetails, ReadAtTimeDetails, ReadEventDetails; UpdateDataDetails, DeleteRawModifiedDetails...); the results are decoded into `HistoryResult` (values, modification infos or event fields).

## 2. HTTPS

`connect_https` opens a TLS connection with rustls and pins the server certificate given by the caller: the verifier accepts exactly that certificate (and checks the handshake signatures with it), whatever the host name. The client then works without a secure channel: `transmit` POSTs each chunk body with `Content-Type: application/octet-stream`, and `read_chunk` reads one HTTP response and places its body where a MSG body would be. `connect_https_as` adds a TLS client certificate, which becomes the client certificate of CreateSession. `call_json` POSTs a JSON body (`application/json`) and returns the JSON response.

## 3. Performance: what to expect

| Measure (`bench/step41.rs`, against fastua's server) | fastua's client, dev VM |
|---|---|
| Read x1, round trip (opc.tcp, None) | ~30 µs |
| Read x100 Values, round trip | ~35 µs |
| Write x1, round trip | ~30 µs |
| 20 pipelined Reads, per Read | ~4 µs |
| Read x1, round trip over HTTPS | ~37 µs |

The round trip is the kernel's: two wake-ups on loopback. 100 values cost little more than one; 20 pipelined requests cost one round trip in total. Your client should be within noise of fastua's.

## 4. Tasks

### Task 41.1 — Read, Write, Browse ★☆☆

**How to proceed:** `read_body`, `parse_read_response`, `read`, `read_pipelined`, `write`, `write_ranges`, `browse`, `browse_next`, `parse_browse_results`.

**Pitfalls:** `read_pipelined` that reads each response before sending the next request (that is n round trips: write all, then read all).

### Task 41.2 — Subscriptions ★★☆

**How to proceed:** `MonitorSpec` (with `value`, `events`, `read_event_details`, `write_request`, `write_filter`, the event filter), `FilterOperand`, `Message` (`is_keep_alive`), `Publish`, `parse_message`, `parse_publish`, `create_subscription`, `monitor`, `send_publish`, `receive_publish`, `publish`, `republish`.

**Pitfalls:** an EventNotificationList decoded as data changes (switch on the encoding id of each notification); acknowledging a message twice (the second gets Bad_SequenceNumberUnknown).

### Task 41.3 — History ★★☆

**How to proceed:** `HistoryResult` and its `decode` (HistoryData, HistoryModifiedData, HistoryEvent), `history_read`, `history_update`.

**Pitfalls:** treating a service fault as an empty result (`Ok(Err(code))` keeps them apart).

### Task 41.4 — HTTPS ★★☆

**How to proceed:** the `Pinned` verifier, `Https` (`post`, `post_as`, `read`), `connect_https`, `connect_https_as`, `call_json`; `transmit` and `read_chunk` of step 40 call them.

**Pitfalls:** a verifier that accepts anything (`dangerous()` is required to install a custom verifier: pin a certificate, do not skip the check); reading the HTTP body with `read_to_end` (the connection stays open: use Content-Length).

### Validate

```sh
cargo course scratch check 41
cargo course scratch final
```

The second command is the end of the course: fastua's integration tests, about 2 800 lines, on your crate.

### Measure

`cargo course scratch bench 41`, then `cargo course scratch bench net` once more against your release binary: the number you wrote down at step 13, before part 2 began, and the one of today.

### When you are done

Look back at the course: which three design decisions of fastua cost the most to get right, and which three brought the most performance? (Our answer is in the solution.)

## 5. Next

Nothing in this course. You have a server that matches fastua, a client, and the tools that prove both. The main course's 126 exercises ([`course/README.md`](../../README.md)) go deeper into each function; fastua's [`docs/`](../../../docs/README.md) explain the decisions; and the server is yours to take further.
