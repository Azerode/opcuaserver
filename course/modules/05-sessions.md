# Module 5 — Service dispatch, discovery and sessions

Every request that reaches the service layer has the same shape: a type NodeId, a RequestHeader, a body. The server must find the handler, find and check the session, run the service and answer with a response or a ServiceFault. Before that, the client has discovered the endpoints, created a session and activated it with a user identity. This module builds the dispatcher, the discovery services and the session life cycle.

| | |
|---|---|
| **Specification** | [Part 4 §5.5](https://reference.opcfoundation.org/Core/Part4/v105/docs/5.5) (Discovery), [§5.7](https://reference.opcfoundation.org/Core/Part4/v105/docs/5.7) (Session), [§7.41](https://reference.opcfoundation.org/Core/Part4/v105/docs/7.41) (user identity tokens), [Part 2](https://reference.opcfoundation.org/specs/OPC-10000-2/full) (security model) |
| **Code** | [`services/`](../../crates/fastua/src/services/mod.rs) (dispatch in `mod.rs`, `discovery.rs`, `session.rs`), [`server.rs`](../../crates/fastua/src/server.rs) (session table, sweeper), [`users.rs`](../../crates/fastua/src/users.rs) |
| **Documentation** | [Services](../../docs/services.md), [Security](../../docs/security.md#users) |
| **Exercises** | 5.1 to 5.7 · [solutions](../solutions/05-sessions.md) |
| **Prerequisite** | Modules 1 and 2 |

## Learning goals

- decode a RequestHeader with a fixed-layout fast path that never changes the result;
- write a dispatcher that turns every handler error into a well-formed ServiceFault;
- explain the life of a session: create, activate, use, transfer to another channel, close or expire;
- check a session on every request without a global lock or a clock read;
- store and verify passwords so that neither a stolen file nor timing reveals them.

## 1. What the specification says

### 1.1 Request and response headers

Every request starts with a **RequestHeader** (Part 4 §7, common parameter types): AuthenticationToken (NodeId), Timestamp, RequestHandle, ReturnDiagnostics, AuditEntryId (String), TimeoutHint, AdditionalHeader (ExtensionObject). Every response starts with a **ResponseHeader**: Timestamp, RequestHandle (copied from the request), ServiceResult, ServiceDiagnostics, StringTable, AdditionalHeader. A service that fails as a whole answers with a `ServiceFault` (type i=397), which is just a ResponseHeader with a bad ServiceResult.

### 1.2 Discovery

`GetEndpoints` ([Part 4 §5.5.4](https://reference.opcfoundation.org/Core/Part4/v105/docs/5.5.4)) returns the server's endpoints: URL, server certificate, security mode and policy, user token policies, transport profile, security level. A client may filter by transport profile URI. `FindServers` returns ApplicationDescriptions, filtered by ServerUri. Both work without a session.

### 1.3 Sessions

A session is created with `CreateSession` and becomes usable after `ActivateSession` ([Part 4 §5.7](https://reference.opcfoundation.org/Core/Part4/v105/docs/5.7)):

- CreateSession returns a SessionId (public), an **AuthenticationToken** (secret: it goes into every RequestHeader), a revised timeout, a server nonce, the endpoints and, on a secure channel, the server's signature over the client certificate and nonce;
- ActivateSession carries the client's signature over the server certificate and nonce (proof that the client holds its private key) and a **user identity token**: anonymous, user name and password, X.509 certificate or issued token ([§7.41](https://reference.opcfoundation.org/Core/Part4/v105/docs/7.41)). It may be called again to change the user, or from another secure channel to move the session there;
- a session that receives nothing for longer than its timeout is closed by the server; `CloseSession` closes it explicitly, optionally keeping its subscriptions for a later `TransferSubscriptions`.

Requests that need a session and come without a valid token get `BadSessionIdInvalid`; on a session not yet activated, `BadSessionNotActivated`; from another channel than the one the session is bound to, `BadSecureChannelIdInvalid`.

## 2. How fastua does it

### 2.1 Dispatch

`channel.rs` calls [`dispatch`](../../crates/fastua/src/services/mod.rs#L166) with a `Ctx` (server, channel id and security, the connection's cached session and snapshot, the connection state) and the request body:

1. decode the type NodeId and the RequestHeader; if that fails, answer `ServiceFault(BadDecodingError)`;
2. `match` the type id to a handler `fn(&mut Ctx, &RequestHeader, &mut Reader, &mut Writer) -> SResult` (`SResult = Result<(), u32>`);
3. if the handler returns `Err(code)`, **truncate whatever it already wrote** and write a ServiceFault with that code.

Handlers write their response directly into the send buffer, starting with `begin(w, response_type, h)`, which writes the response type NodeId and a Good ResponseHeader as one 28-byte block (`begin_raw`): every response type id fits the four-byte NodeId form.

### 2.2 The RequestHeader fast path

fastua issues authentication tokens as Guid NodeIds (16 random bytes): decoding one needs no heap allocation, unlike a ByteString token. Nearly every request therefore has a 46-byte header with a fixed layout: Guid token (19 bytes), timestamp, handle, return diagnostics, null AuditEntryId (`FF FF FF FF`), timeout hint, null AdditionalHeader (`00 00 00`). [`RequestHeader::decode`](../../crates/fastua/src/services/mod.rs#L77) recognises it with one `peek::<46>()` and three comparisons, and falls back to the field-by-field decoder otherwise. It also takes the ResponseHeader timestamp from the **coarse** clock (`CLOCK_REALTIME_COARSE`, 1-4 ms resolution, a few nanoseconds to read): reading the precise clock cost 24 to 31 ns, a third of a Read at the time.

### 2.3 The session on every request

[`session_ref`](../../crates/fastua/src/services/mod.rs#L254) resolves the session of a request:

- the connection keeps the last session it used (`ctx.session`); if its token matches, no lookup at all. Otherwise one lookup in the server's table (a mutex-protected `FxHashMap<NodeId, Arc<Session>>`), and the result is cached;
- a session marked `closed` (closed or expired by another thread) is refused and dropped from the cache;
- for services that need an active session, `activated` must be set and the session must be bound to this channel;
- finally, `touched` is set: a plain store of `true`. There is **no clock read** on the request path. The `fastua-sessions` thread wakes every second, turns `touched` into a `last_seen` timestamp and expires sessions idle for longer than their timeout ([`Server::expire_sessions`](../../crates/fastua/src/server.rs#L642)). A session therefore expires up to one second late, which the specification allows.

### 2.4 Creating and activating

`create_session` decodes the request, checks what the channel imposes (on a secure channel: the session certificate must be the channel's, its ApplicationUri must match the certificate, the client nonce must be at least 32 bytes), clamps the timeout to `[min_session_timeout_ms, max_session_timeout_ms]`, signs the client certificate and nonce with the server key, and registers the session ([`Server::create_session`](../../crates/fastua/src/server.rs#L591)). The endpoints are not re-encoded: they were encoded once at startup (`endpoints_encoded`) and are copied.

`activate_session_inner` checks that the calling channel has the same policy, mode and certificate as the session's, verifies the client signature, then the user token:

| Token | Check | Identity |
|---|---|---|
| Anonymous | `--anonymous` allowed | `anonymous` |
| UserName | password decrypted with the server key (RSA) or the ECC secret, then `Users::authenticate` | `user:<name>` |
| X.509 | certificate validated against the user trust list, signature over server certificate + nonce | `x509:<thumbprint>` |

On success the session moves to the calling channel, gets the identity's rights (`can_write`), a new server nonce, and its subscriptions follow it (the calling connection now drives them).

### 2.5 Users

[`users.rs`](../../crates/fastua/src/users.rs) loads a JSON file of users whose passwords are stored as `pbkdf2-sha256$<iterations>$<salt b64>$<hash b64>` (600 000 iterations by default, produced by `fastua hash-password`). `authenticate` is constant-time **with respect to the user name**: for an unknown user, it still runs PBKDF2 with the default iteration count against a dummy hash, so a timing measurement does not tell which user names exist.

## 3. Exercises

### Concepts and exercises

Each concept of this module and the exercises where you write its code.

| Concept | Section | Exercises |
|---|---|---|
| Request and response headers | §1.1, §2.2 | 5.1, 5.2 |
| ServiceFault | §1.1 | 5.2 |
| Discovery: GetEndpoints and FindServers | §1.2 | 5.7 |
| Dispatch | §2.1 | 5.3 |
| The session on every request, operation limits | §2.3 | 5.4 |
| The session table and its sweeper | §1.3 | 5.5 |
| CreateSession | §1.3, §2.4 | 8.10 |
| ActivateSession and identity tokens | §1.3, §2.4 | 8.11 |
| Users and password hashes | §2.5 | 5.6 |

### Exercise 5.1

**The RequestHeader** · ★★☆ · `services/mod.rs`

Write `RequestHeader::decode(r)`.

- Fast path: if 46 bytes are available (`r.peek::<46>()`), the first is `0x04` (Guid NodeId), bytes 35..39 are `FF FF FF FF` (null AuditEntryId) and bytes 43..46 are `00 00 00` (null AdditionalHeader), read the fields at their fixed offsets (namespace at 1, Guid at 3..19, handle at 27, return diagnostics at 31, timeout hint at 39), advance by 46 and return. Work out these offsets yourself from the field sizes before you trust them.
- Generic path: token, timestamp (ignored), handle, return diagnostics, AuditEntryId (ignored), timeout hint, AdditionalHeader with `extension_object_raw`. Set `ecdh` when the AdditionalHeader is an `AdditionalParametersType` (encoding id `ids::ADDITIONAL_PARAMETERS_ENCODING`) that asks for an ECDH key (`requests_ecdh(body)`).
- Both paths set `now` from `coarse_now_ticks()`.

**Why it matters.** Every request starts with a RequestHeader, so it is decoded millions of times. Nearly all clients send the same shape (a GUID token, no audit id, no additional header); recognising that shape in one comparison and reading fields at fixed offsets saves a dozen small decodes per request.

**Before you start**, read:

- §1.1 (header fields) and §2.2 (the fast path);
- `Reader::peek`, `Reader::extension_object_raw`, `requests_ecdh` and `coarse_now_ticks`;
- the test `request_header_fast_path`, which feeds both shapes.

**Pitfalls:**

- Trusting the offsets of the statement without recomputing them: work them out from the field sizes (1 + 2 + 16 for the token, 8 for the timestamp, 4 handle, 4 diagnostics, 4 audit id length, 4 timeout, 3 additional header).
- Taking the fast path when only some of the markers match: all three checks must hold, otherwise use the generic path.
- Forgetting `now` on one of the two paths.

Validate: `cargo test -p fastua --lib services::tests::request_header_fast_path` and `cargo test -p fastua --test end_to_end session_read_write_browse`

### Exercise 5.2

**Responses and faults** · ★☆☆ · `services/mod.rs`

Write `write_response_header(w, now, handle, result)`, `begin_raw(w, response_type, now, handle)` and `write_fault(w, handle, code)`.

- `write_response_header`: timestamp, handle, result, empty DiagnosticInfo, null StringTable, null AdditionalHeader.
- `begin_raw`: the response type id as a four-byte NodeId, then a Good ResponseHeader, written as **one** fixed block of 28 bytes with `raw_prefix` (build it in a `[u8; 32]`).
- `write_fault`: the ServiceFault type id and a ResponseHeader with `code`, timestamped with `now_ticks()`.

**Why it matters.** Every response, good or bad, starts with a ResponseHeader. `begin_raw` writes the common Good case as one 28-byte copy; `write_fault` is what a client receives for any service-level error, so its layout must be exactly what the specification says or the client cannot even read the error.

**Before you start**, read:

- §1.1 (ResponseHeader fields);
- `Writer::raw_prefix` and the four-byte NodeId form (module 1).

**Pitfalls:**

- Writing the empty DiagnosticInfo as a length: it is one encoding byte 0.
- Encoding the response type id in the two-byte form: the statement fixes the four-byte form, so the block is always 28 bytes.
- Timestamping a fault with the request's `now`: `write_fault` uses `now_ticks()`.

Validate: `cargo test -p fastua --test end_to_end requests_without_session_are_rejected` and `session_read_write_browse`

### Exercise 5.3

**The dispatcher** · ★★☆ · `services/mod.rs`

Write `dispatch(ctx, r, w) -> u32` (it returns the request handle). Decode the type id and header (fault `BadDecodingError` with handle 0 if either fails); route every request type of `types::ids` listed in the [Services](../../docs/services.md) page to its handler (the subscription ones live in `sub`, the history ones in `crate::history`); unknown types are `BadServiceUnsupported`. When `config.session_diagnostics` is on, count the request (`count_request`). On error: record it in the server diagnostics (`diagnostics.rejected(is_session_service, code)`, where the session services are CreateSession and ActivateSession), erase what the handler wrote and write the fault.

**Why it matters.** The dispatcher is the single door of every service: it decodes the type, routes to the handler, and turns every error into a ServiceFault. Getting the error path right means a broken request never leaves half a response in the buffer.

**Before you start**, read:

- §2.1 (dispatch) and the Services page of the documentation for the list;
- the `ids` constants, the handlers in the `services/` modules (`attribute::`, `view::`, `session::`, `discovery::`, `subscription::`) and `history.rs`;
- `count_request` (R.10) and `diagnostics.rejected`.

**Pitfalls:**

- Writing the fault after the handler's partial output: remember the buffer length before calling the handler and truncate to it on error.
- Returning handle 0 when the header was decoded: only a header that failed to decode has no handle.

Validate: `cargo test -p fastua --test end_to_end requests_without_session_are_rejected`, `session_read_write_browse` and `server_diagnostics_summary`

### Exercise 5.4

**The session of a request** · ★★☆ · `services/mod.rs`

Write `session_ref(ctx, header, must_be_active)` and `check_count(ctx, n)`, following §2.3. `check_count` refuses an empty operation list (`BadNothingToDo`) and more than `max_operations_per_request` operations (`BadTooManyOperations`).

**Why it matters.** Every service except discovery and session creation needs a session, and must check it the same way: the token names the session, the session must be activated, and it must be used on its own channel. One function does it for all, so no service can forget a check.

**Before you start**, read:

- §2.3 (the session on every request);
- the `Ctx` struct (`session` caches the session of the connection) and `Session` fields `token`, `closed`, `activated`, `channel_id`, `touched`.

**Pitfalls:**

- Looking the session up in the server table on every request: the connection caches it; only look up when the token differs.
- Keeping a closed session in the cache: clear it and return `BadSessionIdInvalid`.
- Forgetting to set `touched`: the session would expire while in use.

Validate: `cargo test -p fastua --test end_to_end requests_without_session_are_rejected`, `session_read_write_browse` and `cargo test -p fastua --test https session_over_several_connections`

### Exercise 5.5

**The session table and its sweeper** · ★★☆ · `server.rs`

Write `Server::create_session`, `Server::find_session`, `Server::remove_session` and `Server::expire_sessions`.

- `create_session` takes a `NewSession` (name, channel, revised timeout, security, nonces, diagnostics). It refuses beyond `max_sessions` (`BadTooManySessions`), draws a 16-byte random token (`random_bytes`) used as a Guid NodeId in namespace 1, gives the session the next numeric id in namespace 1, inserts it, then, **after releasing the table's lock**, registers it with the diagnostics and increments `current_sessions` and `cumulated_sessions`.
- `remove_session` removes it, marks it `closed` and decrements `current_sessions`.
- `expire_sessions` (called every second): for each session, if `touched` was set (swap it to false), record `last_seen` (ms since start) and `diag.last_contact` (now); remove the sessions idle for longer than their timeout, marking them closed. After releasing the lock, update the diagnostics (`current_sessions`, `session_timeouts`) and raise an `AuditSessionEventType` "Session/Timeout" for each. Finally drop the orphaned subscriptions whose lifetime has ended.

**How to proceed:** `find_session` and `remove_session` are a few lines each; write them with `create_session` and run `session_read_write_browse`. Then `expire_sessions`, checked by `idle_session_expires` (a session with a short timeout disappears) and `server_diagnostics_summary` (the counters). Collect the expired sessions into a vector while holding the lock, and do everything else (diagnostics, audit events) after releasing it, so that the requests of other sessions wait as little as possible.

**Why it matters.** The session table is shared by all connections. Every operation on it holds a lock that other requests may wait for, so the work done under the lock must be minimal; the sweeper that expires idle sessions is what protects the server from clients that disappear without closing.

**Before you start**, read:

- §1.3 (sessions and timeouts);
- the `Server` fields for the table and counters, `random_bytes`, and `Session::new` in `server.rs`;
- the How to proceed block above.

**Pitfalls:**

- Registering diagnostics or raising audit events while holding the table lock: other requests stall; do it after.
- Comparing `last_seen` without updating it from `touched` first: an active session would be expired.
- Forgetting to mark removed sessions `closed`: a connection that cached one would keep using it.

Validate: `cargo test -p fastua --test end_to_end idle_session_expires`, `server_diagnostics_summary` and `session_read_write_browse`

### Exercise 5.6

**Passwords** · ★★☆ · `users.rs`

Write `hash_password(password)`, `Users::load(path)` and `Users::authenticate(name, password)`.

- `hash_password`: 16 random bytes of salt, PBKDF2-HMAC-SHA256 (aws-lc-rs `pbkdf2::derive`) with `DEFAULT_ITERATIONS` into 32 bytes, formatted `pbkdf2-sha256$<it>$<b64 salt>$<b64 hash>` (use the module's `b64`).
- `load`: parse the JSON file, split each password on `$` into exactly four parts, check the scheme, parse a non-zero iteration count, decode salt and hash (32 bytes); any problem is an error naming the file and the user.
- `authenticate`: as described in §2.5; use `pbkdf2::verify`, which compares in constant time.

**Why it matters.** User passwords must never be stored in clear. PBKDF2 with a salt and many iterations makes a stolen users file expensive to attack, and a constant-time comparison stops an attacker from guessing a hash byte by byte from response times.

**Before you start**, read:

- §2.5 (users);
- `aws_lc_rs::pbkdf2` (`derive` and `verify`), the module's `b64` helper, and the users file format in the documentation.

**Pitfalls:**

- Returning early for an unknown user: the response is then faster than for a wrong password, which tells an attacker which names exist. Run the same verification with dummy values.
- Comparing hashes with `==`: not constant time; use `pbkdf2::verify`.
- Accepting an iteration count of 0.

Validate: `cargo test -p fastua --lib users::tests::hash_and_verify` and `cargo test -p fastua --test end_to_end ecc_user_name_login`

### Exercise 5.7

**Discovery: GetEndpoints and FindServers** · ★☆☆ · `services/discovery.rs`

Write `get_endpoints` and `find_servers`, following §1.2. Both are called without a session: a client calls them first, to learn which endpoints exist and which certificate to trust.

| GetEndpointsRequest | FindServersRequest |
|---|---|
| `endpointUrl`: String (ignored: the server has one URL) | `endpointUrl`: String (ignored) |
| `localeIds`: array of String (ignored) | `localeIds`: array of String (ignored) |
| `profileUris`: array of String, the transport profiles wanted (empty: all) | `serverUris`: array of String, the servers wanted (empty: all) |

**Helpers that already exist:**

- `Reader::skip_string_array` skips the locales without allocating; `Reader::array(4, |r| r.str())` reads the URI lists as `Vec<Option<&str>>`.
- `begin(w, ids::GET_ENDPOINTS_RESPONSE, h)` (or `FIND_SERVERS_RESPONSE`) writes the response header.
- `ctx.server.write_endpoints(w, select)` writes the **whole array** of EndpointDescriptions, count included, for the transports selected by `select: [bool; 3]` in this order: binary over TCP (`TRANSPORT_PROFILE_BINARY`), HTTPS binary and HTTPS JSON (`crate::https::TRANSPORT_PROFILE_HTTPS` and `TRANSPORT_PROFILE_HTTPS_JSON`).
- `ctx.server.application_encoded()` is the array of ApplicationDescriptions, already encoded (a count of 1 and the server's description); `ctx.server.store.info().application_uri` is the server's ApplicationUri.

**Steps:**

1. GetEndpoints: read the three fields. A transport is selected when the list of profiles is empty or contains its URI. Write the header, then let `write_endpoints` write the array: the endpoints were encoded once at startup, so answering costs a copy.
2. FindServers: read the three fields. If the list of server URIs is empty or contains the server's own ApplicationUri, write `application_encoded()`; otherwise an empty array (`w.empty_array()`).

Neither response ends with diagnostic infos: the array is the last field.

**Why it matters.** Discovery is how a client chooses an endpoint and learns which certificate to trust, before any session exists. It is also called by every client at every connection, so it reuses responses encoded once at startup.

**Pitfalls:**

- Writing a trailing empty DiagnosticInfo array: these two responses end with their array.
- Comparing a profile URI with `==` against a `&str` while the list holds `Option<&str>`: wrap the constant in `Some(…)`.

Validate: `cargo test -p fastua --test chunked_requests request_split_in_chunks_is_reassembled` (a GetEndpoints split into chunks) and `cargo test -p fastua --test https services_over_https` (the endpoints filtered by transport profile)

## Going further

- `dispatch` truncates the buffer on error. Why is it important that handlers never send anything themselves?
- The session table is a single mutex. When is it taken, and why does it not limit throughput? (Count the lookups per request with a warm `ctx.session`.)
- Read `activate_session_inner`: what stops a client from activating someone else's session from its own channel?
