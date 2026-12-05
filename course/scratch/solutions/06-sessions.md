# Solution — Step 6, sessions

[Statement](../steps/06-sessions.md) · Reference code: [`session.rs`](../reference/src/session.rs), [`services/session.rs`](../reference/src/services/session.rs), [`crypto.rs`](../reference/src/crypto.rs).

The reference sessions also hold the client certificate (step 11), the user's rights (step 12), continuation points (step 7) and subscriptions (step 10); the reference services sign and check signatures (step 11) and passwords (step 12). The code below is the state after step 6.

## Solution 6.1 — Random bytes

[`random_bytes`](../../../course/scratch/reference/src/crypto.rs#L60)

```rust
pub const NONCE_LEN: usize = 32;

pub fn random_bytes(buf: &mut [u8]) {
    aws_lc_rs::rand::fill(buf).expect("random generator");
}
```

**How it works:** `fill` reads the operating system's generator (`getrandom` on Linux). It can only fail if that generator is unavailable, in which case there is nothing safe to do but stop: hence `expect`.

## Solution 6.2 — The Session struct

[`Session`](../../../course/scratch/reference/src/session.rs#L15) · [`Connection::session`](../../../course/scratch/reference/src/session.rs#L48) · [`Connection::active_session`](../../../course/scratch/reference/src/session.rs#L39)

```rust
pub struct Session {
    pub id: NodeId,
    pub token: NodeId,
    pub name: String,
    pub activated: bool,
    pub nonce: Vec<u8>,
}

impl Connection {
    pub fn active_session(&self, token: &NodeId) -> Result<usize, u32> {
        let s = self.session(token)?;
        if !self.sessions[s].activated {
            return Err(status::BAD_SESSION_NOT_ACTIVATED);
        }
        Ok(s)
    }

    pub fn session(&self, token: &NodeId) -> Result<usize, u32> {
        self.sessions.iter().position(|s| &s.token == token).ok_or(status::BAD_SESSION_ID_INVALID)
    }
}
```

**How it works:** the lookups return an **index**, not a reference. A reference to a session would borrow `conn` for as long as the service uses it, and the service also needs `conn` for other things (the server's address space, the channel). With an index, each use borrows briefly: `conn.sessions[s].nonce`.

A linear search over at most 10 sessions is faster than a `HashMap`; comparing a `NodeId::Guid` is comparing 16 bytes.

**Common mistakes:** comparing tokens by their *namespace and numeric value* only, or accepting the session **id** as a token: the id is public, the token is the secret.

## Solution 6.3 — The three services

[`create_session`](../../../course/scratch/reference/src/services/session.rs#L24) · [`activate_session`](../../../course/scratch/reference/src/services/session.rs#L100) · [`check_identity`](../../../course/scratch/reference/src/services/session.rs#L145) · [`close_session`](../../../course/scratch/reference/src/services/session.rs#L204)

**Approach, step by step:** for each service, first *all* the reads, then *all* the checks, then the changes, then the response. Copy the field lists of § 1.1 and § 1.2 as comments, and write one read per line under them.

```rust
fn nonce() -> Vec<u8> {
    let mut n = vec![0u8; NONCE_LEN];
    crypto::random_bytes(&mut n);
    n
}

pub fn create_session(conn: &mut Connection, r: &mut Reader, hdr: &RequestHeader, w: &mut Writer) -> Result<Reply, u32> {
    // ApplicationDescription of the client.
    r.str()?;
    r.str()?;
    r.localized_text()?;
    r.u32()?;
    r.str()?;
    r.str()?;
    r.array(4, |r| r.str().map(|_| ()))?;
    let _server_uri = r.str()?;
    let _endpoint_url = r.str()?;
    let name = r.string()?;
    let _client_nonce = r.bytes()?;
    let _client_cert = r.bytes()?;
    let timeout = r.f64()?;
    let _max_response_size = r.u32()?;

    if conn.sessions.len() >= MAX_SESSIONS {
        return Err(status::BAD_TOO_MANY_SESSIONS);
    }
    let number = conn.server.next_session_id.fetch_add(1, Ordering::Relaxed);
    let mut token = [0u8; 16];
    crypto::random_bytes(&mut token);
    let session = Session { id: NodeId::Numeric(1, number), token: NodeId::Guid(1, token), name, activated: false, nonce: nonce() };

    begin(w, ids::CREATE_SESSION_RESPONSE, hdr);
    w.node_id(&session.id);
    w.node_id(&session.token);
    w.f64(timeout.clamp(10_000.0, 3_600_000.0));
    w.bytes(Some(&session.nonce));
    w.bytes(None); // server certificate (step 11)
    write_endpoints(w, &conn.server);
    w.i32(0); // server software certificates
    w.str(None); // signature algorithm (step 11)
    w.bytes(None); // signature
    w.u32(0); // max request message size
    conn.sessions.push(session);
    Ok(Reply::Now)
}

pub fn activate_session(conn: &mut Connection, r: &mut Reader, hdr: &RequestHeader, w: &mut Writer) -> Result<Reply, u32> {
    let s = conn.session(&hdr.auth_token)?;
    let _algorithm = r.str()?;
    let _signature = r.bytes()?;
    r.array(8, |r| {
        r.bytes()?;
        r.bytes().map(|_| ())
    })?; // software certificates
    r.array(4, |r| r.str().map(|_| ()))?; // locale ids
    let token = r.extension_object()?;
    // The user token signature follows; only X.509 identities use it.

    check_identity(conn, &token)?;

    let session = &mut conn.sessions[s];
    session.activated = true;
    session.nonce = nonce();
    begin(w, ids::ACTIVATE_SESSION_RESPONSE, hdr);
    w.bytes(Some(&session.nonce));
    w.i32(0); // results
    w.i32(0); // diagnostic infos
    Ok(Reply::Now)
}

fn check_identity(conn: &Connection, token: &ExtensionObject) -> Result<(), u32> {
    let mut r = Reader::new(&token.body);
    match token.type_id.as_ns0() {
        Some(ids::ANONYMOUS_IDENTITY_TOKEN_ENCODING) => match r.str()? {
            Some(ANONYMOUS_POLICY) => Ok(()),
            _ => Err(status::BAD_IDENTITY_TOKEN_REJECTED),
        },
        _ => Err(status::BAD_IDENTITY_TOKEN_INVALID),
    }
}

pub fn close_session(conn: &mut Connection, r: &mut Reader, hdr: &RequestHeader, w: &mut Writer) -> Result<Reply, u32> {
    let s = conn.session(&hdr.auth_token)?;
    let _delete_subscriptions = r.bool()?;
    conn.sessions.remove(s);
    begin(w, ids::CLOSE_SESSION_RESPONSE, hdr);
    Ok(Reply::Now)
}
```

**How it works:**

- `fetch_add(1, Relaxed)` on an `AtomicU32` in `Shared` gives every session of the server a different number, across threads, without a lock; `Relaxed` is enough because the number is not used to order any other memory access ([module R](../../modules/R-rust.md), exercise R.10).
- The ActivateSession request ends with a UserTokenSignature that we do not read: nothing comes after it, and the dispatch does not require a request to be read to the end. fastua reads it, because it supports X.509 user identities.
- The reference `check_identity` returns the user's `Access` (step 12) and reads `config.anonymous`, which lets an administrator disable anonymous logins.
- The reference `close_session` also answers the Publish requests still waiting in the session (step 10), with Bad_SessionClosed.

**Common mistakes:**

- creating the session in the `Vec` *before* writing the response, then failing on a later check: the client gets a fault and a session leaks. Push last;
- setting `activated` before checking the identity;
- reusing the CreateSession nonce in ActivateSession;
- returning Bad_SessionNotActivated from ActivateSession for a session that does not exist: that is Bad_SessionIdInvalid.

## Solution 6.4 — The gate

[`dispatch`](../../../course/scratch/reference/src/services/mod.rs#L92)

```rust
match type_id {
    GET_ENDPOINTS_REQUEST => discovery::get_endpoints(conn, r, hdr, w),
    FIND_SERVERS_REQUEST => discovery::find_servers(conn, r, hdr, w),
    CREATE_SESSION_REQUEST => session::create_session(conn, r, hdr, w),
    ACTIVATE_SESSION_REQUEST => session::activate_session(conn, r, hdr, w),
    CLOSE_SESSION_REQUEST => session::close_session(conn, r, hdr, w),
    // From step 7: BROWSE_REQUEST | READ_REQUEST | ... => {
    //     let s = conn.active_session(&hdr.auth_token)?;
    //     match type_id { BROWSE_REQUEST => view::browse(conn, s, r, hdr, w), ... }
    // }
    _ => Err(status::BAD_SERVICE_UNSUPPORTED),
}
```

**How it works:** the gate is written once for every session service, so none of them can forget it, and each receives the index of its session. The reference lists the gated services in one arm (an or-pattern), then dispatches again inside it.
