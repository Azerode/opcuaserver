# Solutions — Module 5, dispatch, discovery and sessions

[Statements](../modules/05-sessions.md) · `cargo course solution <id>` prints the reference code.

## Solution 5.1

**The RequestHeader** · [`RequestHeader::decode`](../../crates/fastua/src/services/mod.rs#L77)

**Approach, step by step:**

1. Peek 46 bytes; if they match the three markers, read the fields from the array with `from_le_bytes`, advance by 46, set `now`, return.
2. Otherwise decode field by field, in wire order, with the Reader.
3. For the AdditionalHeader, compare its type with `ids::ADDITIONAL_PARAMETERS_ENCODING` and ask `requests_ecdh(body)`.

```rust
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
// generic path …
```

The offsets, from the field sizes:

| Offset | Size | Field |
|---|---|---|
| 0 | 1 | NodeId encoding `0x04` (Guid) |
| 1 | 2 | namespace |
| 3 | 16 | Guid |
| 19 | 8 | Timestamp (ignored) |
| 27 | 4 | RequestHandle |
| 31 | 4 | ReturnDiagnostics |
| 35 | 4 | AuditEntryId length, `FF FF FF FF` = null |
| 39 | 4 | TimeoutHint |
| 43 | 3 | AdditionalHeader: null NodeId (`00 00`) + encoding `00` |

How it works:

- `peek::<46>()` returns `Option<&[u8; 46]>`: after it, every index below 46 is checked at compile time, so the field reads have no bounds checks at all.
- The three comparisons are exactly the conditions under which the generic decoder reads the same 46 bytes. Any other layout (an AuditEntryId, an AdditionalHeader, a numeric or opaque token) goes to the generic path, which the test checks for each case; it also checks that both paths stop at the same position (`0xAA` is read next) and that a truncated header fails.
- `ecdh` can only be true with an AdditionalHeader, so the fast path sets it to false.
- The token is the session's Guid. `CreateSession` (no session yet) sends a null token `00 00`, which does not match `0x04`: the generic path handles it.

**Common mistakes:**

- Advancing the reader before checking the markers: the generic path then starts in the wrong place.

## Solution 5.2

**Responses and faults** · [`write_response_header`](../../crates/fastua/src/services/mod.rs#L126), [`begin_raw`](../../crates/fastua/src/services/mod.rs#L142), [`write_fault`](../../crates/fastua/src/services/mod.rs#L157)

**Approach, step by step:**

1. `write_response_header`: i64 timestamp, u32 handle, u32 result, byte 0 (DiagnosticInfo), i32 -1 (StringTable), then the null ExtensionObject (NodeId 0 and encoding byte 0).
2. `begin_raw`: fill a `[u8; 32]` with the four-byte NodeId (4 bytes) and the 24-byte header, then `raw_prefix(&buf[..28])`.
3. `write_fault`: the ServiceFault NodeId, then `write_response_header` with the code.

```rust
pub fn begin_raw(w: &mut Writer, response_type: u32, now: i64, handle: u32) {
    debug_assert!(response_type <= 0xFFFF);
    let mut b = [0u8; 32];
    b[0] = 0x01;                                                   // four-byte NodeId, namespace 0 (b[1])
    b[2..4].copy_from_slice(&(response_type as u16).to_le_bytes());
    b[4..12].copy_from_slice(&now.to_le_bytes());                  // Timestamp
    b[12..16].copy_from_slice(&handle.to_le_bytes());              // RequestHandle
    // 16..20 ServiceResult Good (0), 20 empty DiagnosticInfo (mask 0)
    b[21..25].copy_from_slice(&(-1i32).to_le_bytes());             // null StringTable
    // 25..28 null AdditionalHeader
    w.raw_prefix(&b, 28);
}
```

How it works:

- 4 + 8 + 4 + 4 + 1 + 4 + 3 = 28 bytes. Zeros are free (the array starts zeroed): Good is 0, an empty DiagnosticInfo is a 0 mask byte, the null ExtensionObject is three zero bytes.
- The array is 32 bytes and `raw_prefix` copies all 32 then keeps 28: a fixed 32-byte copy is two vector stores, cheaper than a 28-byte `memcpy`.
- `response_type <= 0xFFFF` holds for every OPC UA response encoding id (the largest used is a few thousand), and the `debug_assert!` documents it.
- `write_fault` uses `now_ticks()` (the precise clock): faults are rare, and they may be written before any header was decoded.

**Common mistakes:**

- Counting the bytes wrong in `begin_raw`: compare your block with what `write_response_header` produces.

## Solution 5.3

**The dispatcher** · [`dispatch`](../../crates/fastua/src/services/mod.rs#L166)

**Approach, step by step:**

1. Decode the type id and the header; on failure write a `BadDecodingError` fault with handle 0.
2. Remember `w.buf.len()`; `match type_id.as_ns0()` on every request type, calling the handler; `_ => Err(BadServiceUnsupported)`.
3. Count the request if session diagnostics are on.
4. On `Err(code)`: record it, truncate the buffer, write the fault. Return the handle.

```rust
let start = w.len();
let (type_id, header) = match r.node_id().and_then(|t| Ok((t, RequestHeader::decode(r)?))) {
    Ok(v) => v,
    Err(_) => { write_fault(w, 0, status::BAD_DECODING_ERROR); return 0; }
};
let handle = header.handle;
let result = match type_id.as_ns0() {
    Some(ids::READ_REQUEST) => read(ctx, &header, r, w),
    // … one arm per service …
    _ => Err(status::BAD_SERVICE_UNSUPPORTED),
};
if ctx.server.config.session_diagnostics { count_request(ctx, &header, &type_id, result); }
if let Err(code) = result {
    let session_service = matches!(type_id.as_ns0(), Some(ids::CREATE_SESSION_REQUEST | ids::ACTIVATE_SESSION_REQUEST));
    ctx.server.store.info().diagnostics.rejected(session_service, code);
    w.buf.truncate(start);
    write_fault(w, handle, code);
}
handle
```

How it works:

- `match` on a `u32` compiles to a jump table or a binary search: the dispatch cost is a few instructions whatever the number of services.
- `w.buf.truncate(start)` is what makes `?` safe everywhere in the handlers: a handler that fails halfway (a decoding error in the 500th item) leaves no partial response behind.
- `count_request` is `#[cold]` and only called with `--session-diagnostics`: per-session counters cost one branch when they are off.
- The diagnostics distinguish rejected session requests (`RejectedSessionCount`, `SecurityRejectedSessionCount`) from other rejected requests, as the ServerDiagnosticsSummary of Part 5 requires; `server_diagnostics_summary` sends an unknown service and checks that `RejectedRequestsCount` is 1.
- The handle is returned so that `channel.rs` can write a `BadResponseTooLarge` fault with the right handle if the response does not fit the client's limits (module 2).

**Common mistakes:**

- Forgetting a service in the routing table: its test then gets `BadServiceUnsupported`.

## Solution 5.4

**The session of a request** · [`session_ref`](../../crates/fastua/src/services/mod.rs#L254), [`check_count`](../../crates/fastua/src/services/mod.rs#L280)

**Approach, step by step:**

1. If the cached session's token differs from the header's, look it up with `find_session` (`BadSessionIdInvalid` if absent) and cache it.
2. If it is closed, clear the cache and fail.
3. With `must_be_active`, require `activated` (`BadSessionNotActivated`) and the same channel (`BadSecureChannelIdInvalid`).
4. Set `touched` and return it. `check_count`: two comparisons.

```rust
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
    if !s.activated.load(Ordering::Acquire) { return Err(status::BAD_SESSION_NOT_ACTIVATED); }
    if s.channel_id.load(Ordering::Acquire) != ctx.channel_id { return Err(status::BAD_SECURE_CHANNEL_ID_INVALID); }
}
s.touched.store(true, Ordering::Relaxed);
Ok(s)
```

How it works:

- Returning `&'c Arc<Session>` (borrowed from `ctx.session`) instead of a clone avoids an atomic increment and decrement of the reference count on every request: that is the difference between `session_ref` and `session`, which clones for the handlers that need to keep it.
- Comparing the token with the cached session's is a 16-byte comparison for a Guid; the global table is only reached when a connection serves several sessions or after a reconnect.
- `closed` is checked even on a cache hit: the sweeper or another connection (CloseSession, a transfer) may have closed the session since this connection cached it.
- `touched` is written with Relaxed: the sweeper does not need to see it at any precise moment, only within a second. A store of the same value to a line the thread already owns costs about nothing.
- With HTTPS, one session's requests arrive on several TLS connections of the same virtual channel (they share a channel id), which is what `session_over_several_connections` tests.

**Common mistakes:**

- Using `Relaxed` to read `activated`: the session's other fields, written before it was set, might not be visible yet; use `Acquire`.

## Solution 5.5

**The session table and its sweeper** · [`Server::create_session`](../../crates/fastua/src/server.rs#L591), [`Server::remove_session`](../../crates/fastua/src/server.rs#L634), [`Server::expire_sessions`](../../crates/fastua/src/server.rs#L642)

The sweeper is the interesting part:

**Approach, step by step:**

1. `create_session`: lock, check the count, build the session with a random token and the next id, insert, unlock; then diagnostics and counters.
2. `find_session`: lock and clone the `Arc`. `remove_session`: lock, remove, unlock, mark closed, decrement.
3. `expire_sessions`: lock; for each session, refresh `last_seen` from `touched`; collect and remove the expired ones; unlock; update counters and raise the audit events; then clean orphaned subscriptions.

```rust
pub fn expire_sessions(&self) {
    let now = self.uptime_ms();
    let mut expired = Vec::new();
    let mut sessions = self.sessions.lock().unwrap_or_else(|e| e.into_inner());
    sessions.retain(|_, s| {
        if s.touched.swap(false, Ordering::Relaxed) {
            s.last_seen.store(now, Ordering::Relaxed);
            s.diag.last_contact.store(now_ticks(), Ordering::Relaxed);
        }
        let idle = now.saturating_sub(s.last_seen.load(Ordering::Relaxed)) as f64;
        let keep = idle <= s.timeout_ms;
        if !keep {
            s.closed.store(true, Ordering::Release);
            crate::log!("session '{}' ({}) timed out", s.name, s.id);
            expired.push(s.clone());
        }
        keep
    });
    drop(sessions);
    let d = &self.store.info().diagnostics;
    for s in expired {
        crate::diagnostics::dec(&d.current_sessions);
        crate::diagnostics::inc(&d.session_timeouts);
        self.session_event(crate::events::types::AUDIT_SESSION_EVENT_TYPE, &s, "Session/Timeout", true, |e| e);
    }
    self.orphans.lock().unwrap_or_else(|e| e.into_inner()).retain(|o| o.expires_ms > now);
}
```

How it works:

- `touched.swap(false)` reads and clears the flag in one atomic operation: a request that sets it right after the swap is seen at the next sweep, never lost.
- `retain` removes expired sessions in place while holding the lock; events and diagnostics are handled **after** `drop(sessions)`. Raising an event takes the event bus lock and may wake subscribers: doing that under the session table lock would make every new request of every client wait for it.
- `closed` is set with Release before the session leaves the table: a connection that still has it cached sees it closed on its next request (`session_ref`).
- In `create_session`, the token is 128 random bits from the OS (`random_bytes`): guessing a live token is not feasible, which matters because the token is the only thing that ties a request to a session on a None channel.
- The session id (public, visible in diagnostics) and the token (secret) are different NodeIds on purpose: Part 4 requires that the SessionId may be shown to other clients, the AuthenticationToken never.
- `idle_session_expires` creates two sessions with a 300 ms timeout, keeps one busy for 2.5 s and checks that the other one is gone (`BadSessionIdInvalid`) while the busy one still works.

**Common mistakes:**

- Using a numeric token: tokens must be unguessable, which is why they are 16 random bytes.

## Solution 5.6

**Passwords** · [`hash_password`](../../crates/fastua/src/users.rs#L73), [`Users::load`](../../crates/fastua/src/users.rs#L83), [`Users::authenticate`](../../crates/fastua/src/users.rs#L110)

**Approach, step by step:**

1. `hash_password`: random salt, `derive` into 32 bytes, format the four parts.
2. `load`: parse JSON; for each user split on `$`, check four parts and the scheme, parse a `NonZeroU32`, decode salt and hash; errors name the file and the user.
3. `authenticate`: find the user; take their parameters or dummy ones; always run `verify`; return the access only if the user exists and the check passed.

```rust
pub fn authenticate(&self, name: &str, password: &[u8]) -> Option<Access> {
    let user = self.users.iter().find(|u| u.name == name);
    let (it, salt, hash) = match user {
        Some(u) => (u.iterations, u.salt.as_slice(), u.hash.as_slice()),
        None => (NonZeroU32::new(DEFAULT_ITERATIONS).unwrap(), &[0u8; 16][..], &[0u8; 32][..]),
    };
    let ok = pbkdf2::verify(pbkdf2::PBKDF2_HMAC_SHA256, it, salt, password, hash).is_ok();
    match user {
        Some(u) if ok => Some(u.access),
        _ => None,
    }
}
```

How it works:

- **Why PBKDF2 with 600 000 iterations**: if the users file leaks, each password guess costs the attacker 600 000 HMAC computations. That is the OWASP recommendation for PBKDF2-HMAC-SHA256. The salt (16 random bytes per user) prevents precomputed tables and makes equal passwords hash differently.
- **Why the dummy computation**: without it, an unknown user answers in microseconds and a known one in a few hundred milliseconds, and the difference tells an attacker which names exist. With it, both take the same time. The result is still `None` for an unknown user even if the dummy verification succeeded (it cannot, but the `match` does not rely on that).
- `pbkdf2::verify` compares the derived key with the stored hash in constant time.
- The cost lands on ActivateSession only, never on the request path. 600 000 iterations take a few hundred milliseconds of one core per login: fine for an industrial server with few logins; a brute-force attempt over the network is slowed down by the same amount.
- `Users::load` refuses plain-text passwords: a file with `"password": "s3cret"` does not split into four `$` parts and fails to load, naming the user. There is no way to configure a password in clear.
- `ecc_user_name_login` logs in with a password over every ECC policy, where the password travels as an EccEncryptedSecret (module 8) before reaching `authenticate`.

**Common mistakes:**

- Logging the password or the hash on failure.

## Solution 5.7

**Discovery: GetEndpoints and FindServers** · [`get_endpoints`](../../crates/fastua/src/services/discovery.rs#L6), [`find_servers`](../../crates/fastua/src/services/discovery.rs#L23)

**Approach, step by step:**

1. Read the three request fields of each service.
2. GetEndpoints: compute the three booleans (empty list or contains the profile), write the header, call `write_endpoints`.
3. FindServers: write the header, then the encoded description or an empty array.

```rust
fn get_endpoints(ctx: &mut Ctx, h: &RequestHeader, r: &mut Reader, w: &mut Writer) -> SResult {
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

fn find_servers(ctx: &mut Ctx, h: &RequestHeader, r: &mut Reader, w: &mut Writer) -> SResult {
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
```

How it works:

- **No session.** Neither function calls `session()`: a client that has not yet chosen an endpoint has no session to name. They also work on a channel with policy None, which is how a client fetches the server certificate it must trust before opening a secure channel.
- **Reading only what matters.** `endpointUrl` is read and dropped (`_url`): the server answers with its own URLs whatever the client typed. `skip_string_array` walks over the locales without building a vector. Only the URI lists are kept, as `Vec<Option<&str>>`: each element borrows from the request buffer (no copy), and `Option` because an OPC UA String can be null.
- **`contains(&Some(…))`.** The list holds `Option<&str>`, so the value searched for must have the same type: `Some(TRANSPORT_PROFILE_BINARY)`. A null entry never matches a profile.
- **The selection array.** `[bool; 3]` is computed in one expression, `any || profiles.contains(…)` per transport: an empty list means "every transport" (Part 4 §5.4.4). `write_endpoints` writes the count and the matching EndpointDescriptions, which were encoded once when the server started; GetEndpoints therefore costs a few memory copies, not an encoding of certificates and policies.
- **FindServers filtering.** Part 4 §5.4.2: with `serverUris` empty, return every known server; otherwise only those whose ApplicationUri is listed. fastua knows only itself, so the answer is either its one description or an empty array, never an error.
- **No trailing DiagnosticInfo.** Unlike most responses, these two end with the array itself: writing an extra empty array would shift every following byte for a strict client.
- **The tests.** `request_split_in_chunks_is_reassembled` sends a GetEndpoints in several chunks and decodes the endpoints in the reassembled answer; `services_over_https` asks for each HTTPS profile and checks that only the matching endpoints come back.
