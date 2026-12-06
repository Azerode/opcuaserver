# Solution — Step 19, the server: sessions, users, certificate and diagnostics

[Statement](../steps/19-server.md) · Reference code: fastua's [`server.rs`](../../../crates/fastua/src/server.rs), [`diagnostics.rs`](../../../crates/fastua/src/diagnostics.rs), [`users.rs`](../../../crates/fastua/src/users.rs), [`pki.rs`](../../../crates/fastua/src/pki.rs). fastua's `Server` also holds the busy-poll permits (step 20), raises audit events (step 30) and keeps orphaned subscriptions (part 4); its `Pki` also has trust stores (step 24) and ECC certificates (step 25). The code below is fastua's, with those parts left out where it says so.

## Solution 19.1 — Users

[`Users::load`](../../../crates/fastua/src/users.rs#L86) · [`Users::authenticate`](../../../crates/fastua/src/users.rs#L114) · [`hash_password`](../../../crates/fastua/src/users.rs#L75)

**Approach, step by step:**

1. Parse the file with serde into raw users, then check each password string and decode it into `(iterations, salt, hash)`.
2. Hash with a fresh salt; verify with the stored parameters.
3. Make an unknown user cost exactly what a known one costs.

```rust
pub fn hash_password(password: &str) -> String {
    let mut salt = [0u8; 16];
    crate::server::random_bytes(&mut salt);
    let mut hash = [0u8; 32];
    let it = NonZeroU32::new(DEFAULT_ITERATIONS).unwrap();
    pbkdf2::derive(pbkdf2::PBKDF2_HMAC_SHA256, it, &salt, password.as_bytes(), &mut hash);
    format!("pbkdf2-sha256${DEFAULT_ITERATIONS}${}${}", b64(&salt), b64(&hash))
}

impl Users {
    pub fn load(path: &Path) -> Result<Users, String> {
        let text = std::fs::read_to_string(path).map_err(|e| format!("{}: {e}", path.display()))?;
        let raw: RawFile = serde_json::from_str(&text).map_err(|e| format!("{}: {e}", path.display()))?;
        let mut users = Vec::with_capacity(raw.users.len());
        for u in raw.users {
            let bad = || format!("{}: user '{}': password must be a pbkdf2-sha256 hash", path.display(), u.name);
            let parts: Vec<&str> = u.password.split('$').collect();
            if parts.len() != 4 || parts[0] != "pbkdf2-sha256" {
                return Err(bad());
            }
            let iterations = parts[1].parse::<u32>().ok().and_then(NonZeroU32::new).ok_or_else(bad)?;
            let salt = crate::types::decode_base64(parts[2]).ok_or_else(bad)?;
            let hash = crate::types::decode_base64(parts[3]).ok_or_else(bad)?;
            if hash.len() != 32 {
                return Err(bad());
            }
            let access = if u.write { Access::ReadWrite } else { Access::ReadOnly };
            users.push(User { name: u.name, iterations, salt, hash, access });
        }
        Ok(Users { users })
    }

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
}
```

**How it works:**

- The iteration count is stored with each hash, so raising `DEFAULT_ITERATIONS` later does not invalidate existing files: old hashes keep verifying with their own count.
- `NonZeroU32` is what aws-lc-rs takes: zero iterations cannot even be expressed. `.ok().and_then(NonZeroU32::new)` turns "not a number" and "zero" into the same `None`.
- `pbkdf2::verify` recomputes the hash and compares it in constant time. The dummy branch runs the same 600 000 iterations, so the time of a failed login does not depend on whether the name exists.
- `bad` is a closure that formats the message only when called: the happy path allocates nothing for errors.

**Common mistakes:** storing the password in clear "for now" (the file outlives the "for now"); a fixed salt for every user (equal passwords give equal hashes, and one precomputed table attacks the whole file).

## Solution 19.2 — Your certificate

[`Pki::open`](../../../crates/fastua/src/pki.rs#L429) · [`generate_self_signed`](../../../crates/fastua/src/pki.rs#L502) · [`write_private`](../../../crates/fastua/src/pki.rs#L489)

```rust
pub fn open(root: &Path, application_uri: &str, hostname: &str, trust_all: bool) -> Result<Arc<Pki>, String> {
    let cert_path = root.join("own/certs/fastua.der");
    let key_path = root.join("own/private/fastua.pk8");
    let io = |e: std::io::Error| format!("{}: {e}", root.display());
    std::fs::create_dir_all(root.join("own/certs")).map_err(io)?;
    std::fs::create_dir_all(root.join("own/private")).map_err(io)?;
    if !cert_path.exists() || !key_path.exists() {
        let (cert, key) = generate_self_signed(application_uri, hostname).map_err(|e| format!("{e:?}"))?;
        write_private(&key_path, &key).map_err(io)?;
        std::fs::write(&cert_path, &cert).map_err(io)?;
        crate::log!("generated self-signed certificate {}", cert_path.display());
    }
    let cert_der = std::fs::read(&cert_path).map_err(io)?;
    let key_der = std::fs::read(&key_path).map_err(io)?;
    let key =
        PrivateKey::from_pkcs8(&key_der).map_err(|_| format!("{}: invalid private key", key_path.display()))?;
    let info =
        inspect(&cert_der).map_err(|c| format!("{}: invalid certificate (0x{c:08X})", cert_path.display()))?;
    if info.rsa_public_key != key.public_key_der() {
        return Err(format!("{} does not match {}", cert_path.display(), key_path.display()));
    }
    // fastua also opens the trust stores here (step 24) and one ECC certificate per curve (step 25)
    Ok(Arc::new(Pki { thumbprint: thumbprint(&cert_der), cert_der, key, trust_all, /* ... */ }))
}

fn write_private(path: &Path, data: &[u8]) -> std::io::Result<()> {
    use std::io::Write;
    let mut opts = std::fs::OpenOptions::new();
    opts.write(true).create(true).truncate(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600);
    }
    opts.open(path)?.write_all(data)
}
```

`generate_self_signed` is quoted in the statement's task: an aws-lc-rs RSA key handed to rcgen, two SubjectAltNames, the usages OPC UA requires of an application instance certificate ([Part 6 §6.2](https://reference.opcfoundation.org/Core/Part6/v105/docs/6.2)).

**How it works:**

- If either file is missing, both are regenerated and both overwritten: a lone certificate or a lone key is useless.
- The comparison of the certificate's public key with the key's own public key (both DER SubjectPublicKeyInfo) catches a certificate replaced by hand without its key: the server would start, then fail every OpenSecureChannel with a signature error far from the cause.
- `mode(0o600)` applies when the file is **created**; `truncate(true)` on an existing file keeps its old mode. Windows has no such mode: the key inherits the directory's ACL, which the service installer restricts.
- In your step-19 `Pki`, `key` is your part 1 RSA key type; step 23 replaces it with `crypto::PrivateKey`.

**Common mistakes:** `std::fs::write` for the key; generating a new certificate on every start (clients that trusted the old one reject the new one).

## Solution 19.3 — Policies, modes and the channel's security

[`Policy`](../../../crates/fastua/src/crypto.rs#L35) · [`Policy::security_level`](../../../crates/fastua/src/crypto.rs#L116) · [`Security`](../../../crates/fastua/src/channel.rs#L34)

```rust
pub fn security_level(self, mode: Mode) -> u8 {
    let base = match self {
        Policy::None => 0,
        Policy::Basic256Sha256 => 10,
        // step 23: Aes128Sha256RsaOaep 20, Aes256Sha256RsaPss 30; step 25: ECC suites
    };
    match mode {
        Mode::None => 0,
        Mode::Sign => base,
        Mode::SignAndEncrypt => base + 1,
    }
}
```

**How it works:** the security level only orders endpoints for clients; the numbers are the server's choice. Encrypting ranks above signing with the same policy, and a stronger policy above any mode of a weaker one.

## Solution 19.4 — Configuration and limits

[`Limits`](../../../crates/fastua/src/server.rs#L26) · [`ServerConfig`](../../../crates/fastua/src/server.rs#L95) · [`ServerConfig::all_endpoints`](../../../crates/fastua/src/server.rs#L128)

```rust
pub fn all_endpoints(listen: String, endpoint_url: String) -> ServerConfig {
    let mut endpoints = vec![(Policy::None, Mode::None)];
    // fastua also chains the ECC suites here (step 25)
    for p in Policy::SECURE {
        endpoints.push((p, Mode::Sign));
        endpoints.push((p, Mode::SignAndEncrypt));
    }
    ServerConfig {
        listen,
        endpoint_url,
        limits: Limits::default(),
        endpoints,
        anonymous: Some(Access::ReadOnly),
        x509_users: Access::ReadWrite,
        busy_poll: Duration::ZERO,
        busy_poll_threads: 0,
        adaptive_busy_poll: true,
        https_url: None,
        session_diagnostics: false,
    }
}
```

**How it works:** `endpoints` is a list of pairs rather than two sets because a server may offer Sign for one policy and not another (`--endpoints` in fastua's command line). Its order is the order of GetEndpoints.

## Solution 19.5 — Diagnostics

[`Diagnostics`](../../../crates/fastua/src/diagnostics.rs#L19) · [`dec`](../../../crates/fastua/src/diagnostics.rs#L104) · [`Diagnostics::value`](../../../crates/fastua/src/diagnostics.rs#L155) · [`Diagnostics::register`](../../../crates/fastua/src/diagnostics.rs#L187) · [`Diagnostics::rejected`](../../../crates/fastua/src/diagnostics.rs#L224) · [`diagnostics_values`](../../../crates/fastua/src/address_space.rs#L805) · [`server_capabilities`](../../../crates/fastua/src/address_space.rs#L929)

```rust
pub fn dec(c: &AtomicU32) {
    let mut v = c.load(Ordering::Relaxed);
    while v > 0 {
        match c.compare_exchange_weak(v, v - 1, Ordering::Relaxed, Ordering::Relaxed) {
            Ok(_) => return,
            Err(now) => v = now,
        }
    }
}

pub fn register(&self, s: &Arc<crate::server::Session>) {
    let mut v = self.sessions.lock().unwrap_or_else(|e| e.into_inner());
    v.retain(|w| w.upgrade().is_some_and(|s| !s.closed.load(Ordering::Relaxed)));
    v.push(Arc::downgrade(s));
}

pub fn rejected(&self, session_service: bool, code: u32) {
    let security = is_security_error(code);
    if session_service {
        inc(&self.rejected_sessions);
        if security {
            inc(&self.security_rejected_sessions);
        }
    } else {
        inc(&self.rejected_requests);
        if security {
            inc(&self.security_rejected_requests);
        }
    }
}
```

**How it works:**

- `compare_exchange_weak` may fail spuriously on ARM (it compiles to a load-linked/store-conditional pair); the loop retries with the value it saw. `Relaxed` everywhere: the counter is independent of every other memory location.
- `register` prunes dead entries each time a session is added, so the list stays as long as the number of live sessions without a separate cleanup task.
- The arrays are encoded when read (`array(which)`): a client reading SessionDiagnosticsArray pays for it, nobody else does.
- In the address space, `diagnostics_values` turns the static nodes that the NodeSet merge added into `ValueSource::Diagnostics(i)`; `server_capabilities` creates ServerCapabilities and its properties from `Limits` before the merge, so the merge keeps their values.

**Common mistakes:** counting a rejected request in the service itself and again in the dispatcher; holding the diagnostics' session lock while encoding (each session's own locks are taken inside: take the list, release, then encode, as `live()` does).

## Solution 19.6 — The server

[`Server`](../../../crates/fastua/src/server.rs#L255) · [`Server::new`](../../../crates/fastua/src/server.rs#L506) · [`encode_endpoints`](../../../crates/fastua/src/server.rs#L331) · [`write_user_token_policies`](../../../crates/fastua/src/server.rs#L373) · [`Server::create_session`](../../../crates/fastua/src/server.rs#L607) · [`Server::expire_sessions`](../../../crates/fastua/src/server.rs#L660) · [`Server::serve`](../../../crates/fastua/src/server.rs#L763) · [`coarse_ms`](../../../crates/fastua/src/server.rs#L816) · [`random_bytes`](../../../crates/fastua/src/server.rs#L290)

**Approach, step by step:**

1. Everything that does not change after start-up is computed in `new` and stored as bytes.
2. Everything that changes is behind one lock (the session table) or an atomic.
3. Time-based work (expiry) runs in its own thread, never in a request.

```rust
pub fn create_session(&self, new: NewSession) -> Result<Arc<Session>, u32> {
    let NewSession { name, channel_id, timeout_ms, security, server_nonce, client_nonce, diag } = new;
    let mut sessions = self.sessions.lock().unwrap_or_else(|e| e.into_inner());
    if sessions.len() >= self.limits().max_sessions {
        return Err(status::BAD_TOO_MANY_SESSIONS);
    }
    let mut token = [0u8; 16];
    random_bytes(&mut token);
    let session = Arc::new(Session {
        id: NodeId::Numeric(1, self.next_session.fetch_add(1, Ordering::Relaxed)),
        token: NodeId::Guid(1, token),
        name,
        channel_id: AtomicU32::new(channel_id),
        activated: AtomicBool::new(false),
        closed: AtomicBool::new(false),
        timeout_ms,
        touched: AtomicBool::new(false),
        last_seen: AtomicU64::new(self.uptime_ms()),
        continuation_points: Mutex::new(Vec::new()),
        security,
        server_nonce: Mutex::new(server_nonce),
        client_nonce,
        can_write: AtomicBool::new(false),
        identity: Mutex::new(Arc::from("")),
        subs: Mutex::new(SessionSubs::default()),
        diag,
        // fastua also has: ecdh (step 25)
    });
    sessions.insert(session.token.clone(), session.clone());
    drop(sessions);
    let d = &self.store.info().diagnostics;
    d.register(&session);
    crate::diagnostics::inc(&d.current_sessions);
    crate::diagnostics::inc(&d.cumulated_sessions);
    Ok(session)
}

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
        // fastua also raises an AuditSessionEventType here (step 30)
    }
    // fastua also drops expired orphaned subscriptions here (part 4)
}
```

```rust
pub fn serve(self: &Arc<Self>, listener: TcpListener) -> std::io::Result<()> {
    {
        let server = self.clone();
        std::thread::Builder::new().name("fastua-sessions".into()).spawn(move || loop {
            std::thread::sleep(Duration::from_secs(1));
            server.expire_sessions();
            // fastua also ends timed alarm shelves here (step 33)
        })?;
    }
    // fastua also starts the load sampler here when busy polling (step 20)
    for stream in listener.incoming() {
        match stream {
            Ok(s) => self.spawn_connection(s),
            Err(e) => crate::log!("accept failed: {e}"),
        }
    }
    Ok(())
}
```

**How it works:**

- `let NewSession { .. } = new;` destructures the argument once, moving each field into the session: no clones.
- The lock is released (`drop(sessions)`) before the diagnostics are touched: hold a lock for as little as possible, and never take a second one while holding the first unless every caller takes them in the same order.
- `touched.swap(false)` reads and clears the flag in one atomic step: a request that sets it again right after is seen at the next sweep.
- `closed` is stored with `Release` and read with `Acquire` by the connection that still holds the `Arc<Session>`: it sees the session as closed even though its `Arc` keeps it in memory.
- `encode_endpoints` writes the endpoint array once with fastua's `Writer`; the bounds of each transport profile are kept so that a GetEndpoints filtered by profile URI (step 35) copies only its part.
- `coarse_ms` is the per-OS clock of §2.5, in one function with three `#[cfg]` consts.

**Common mistakes:** `SystemTime` for timeouts (it jumps when the clock is set: sessions expire or live forever); a `Vec<Session>` searched by token (fine for 3 sessions, a lock held for O(n) on every request at 1 000).

## Solution 19.7 — Your services on the new server

[`revised_timeout`](../../../crates/fastua/src/services/session.rs#L262) · [`authenticate`](../../../crates/fastua/src/services/session.rs#L482) · [`dispatch`](../../../crates/fastua/src/services/mod.rs#L174)

```rust
fn revised_timeout(requested_ms: f64, limits: &Limits) -> f64 {
    if requested_ms.is_finite() && requested_ms > 0.0 {
        requested_ms.clamp(limits.min_session_timeout_ms, limits.max_session_timeout_ms)
    } else {
        60_000.0
    }
}
```

The anonymous case of ActivateSession in fastua is one line: `ctx.server.config.anonymous.ok_or(status::BAD_IDENTITY_TOKEN_REJECTED)?`. The rejected-request accounting is in fastua's dispatcher, after the service ran: `diagnostics.rejected(session_service, code)` where `session_service` is true for CreateSession and ActivateSession. fastua's complete session services (signatures, X.509 users, ECC secrets) are step 26; its dispatcher is step 22.

**Common mistakes:** `f64::clamp` with a NaN request (returns NaN: the session never expires, or expires at once); forgetting `touched` on requests other than Read (a client that only Publishes would see its session expire).

## When you are done — the answer

A Read never takes the session table's lock: its connection already holds the session's `Arc` (the per-connection cache of §3) and only sets the session's `touched` flag, an atomic store. Only CreateSession, CloseSession and a change of session on a connection take the lock. If expiry ever became a problem with very many sessions, the sweeper could collect the idle ones under the lock and do the closing work (events, subscriptions) after releasing it, which fastua already does.

## Going further

- Main course: [module 5](../../modules/05-sessions.md) (exercises on CreateSession and ActivateSession) and [module 7](../../modules/07-security-rsa-pki.md) (the PKI).
- Raise `max_sessions` to 10 000 in `bench/step19.rs`, create them all, and time `expire_sessions`.
