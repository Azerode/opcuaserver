# Step 19 — The server: sessions, users, certificate and diagnostics

Your part 1 `Server` held a configuration, an address space and a list of sessions. fastua's holds the same things, arranged for many connection threads that must almost never wait for each other: the snapshot store of step 18, a session table that each connection consults once and then caches, endpoint descriptions encoded once at start-up, timeouts checked by a sweeper instead of on every request, and counters that cost one relaxed atomic. This step gives your server that shape and fastua's public API, so that from now on the tests start your server exactly as fastua's own tests start fastua.

| | |
|---|---|
| **Specification** | [Part 4 §5.7.2](https://reference.opcfoundation.org/Core/Part4/v105/docs/5.7.2) (CreateSession: revised timeout, Bad_TooManySessions), [§5.7.3](https://reference.opcfoundation.org/Core/Part4/v105/docs/5.7.3) (ActivateSession), [§5.7.4](https://reference.opcfoundation.org/Core/Part4/v105/docs/5.7.4) (CloseSession), [§5.5.4](https://reference.opcfoundation.org/Core/Part4/v105/docs/5.5.4) (GetEndpoints), [§7.41](https://reference.opcfoundation.org/Core/Part4/v105/docs/7.41) (UserTokenPolicy), [Part 5 §6.3.1](https://reference.opcfoundation.org/Core/Part5/v105/docs/6.3.1) (ServerType: ServerCapabilities, ServerDiagnostics), [Part 5 §12](https://reference.opcfoundation.org/Core/Part5/v105/docs/12) (ServerDiagnosticsSummary, SessionDiagnostics and SessionSecurityDiagnostics structures), [RFC 8018 §5.2](https://www.rfc-editor.org/rfc/rfc8018#section-5.2) (PBKDF2) |
| **You write** | `src/server.rs` (rewritten), `src/diagnostics.rs`, `src/users.rs`, a first `src/pki.rs` (your own certificate; the trust stores come at step 24); in `src/crypto.rs` the `Policy` and `Mode` enums; in `src/channel.rs` a `Security` struct; in `src/address_space.rs` the ServerCapabilities and ServerDiagnostics nodes |
| **Tests** | [`tests/step19.rs`](../tests/step19.rs) · `cargo course scratch check 19` |
| **Benchmark** | [`bench/step19.rs`](../bench/step19.rs) · `cargo course scratch bench 19`; network: `cargo course scratch bench net` |
| **Solution** | [solutions/19-server.md](../solutions/19-server.md) · reference code: fastua's [`server.rs`](../../../crates/fastua/src/server.rs), [`diagnostics.rs`](../../../crates/fastua/src/diagnostics.rs), [`users.rs`](../../../crates/fastua/src/users.rs), [`pki.rs`](../../../crates/fastua/src/pki.rs) (`Pki::open`) |
| **Prerequisite** | step 18 |
| **Main course** | [module 5](../../modules/05-sessions.md), [module 7](../../modules/07-security-rsa-pki.md) (users, certificates) |

## What you build

```rust
let store = Store::open(&config_dir, ServerInfo { application_uri, limits: limits.clone(), ..ServerInfo::default() })?;
let mut config = ServerConfig::all_endpoints(listen, endpoint_url);
config.limits = limits;
config.anonymous = Some(Access::ReadWrite);
let pki = Pki::open(&pki_dir, &application_uri, &hostname, false)?;
let users = Users::load(&users_file)?;              // or Users::default()
let server = Server::new(store, config, pki, users);  // an Arc<Server>
server.serve(listener)?;                              // one thread per connection
```

Your channel and service code from part 1 stays; it now reaches the configuration, the sessions and the address space through `&Arc<Server>`. The server limits the number of sessions, revises each session's timeout into the configured bounds, expires sessions whose client went silent, refuses anonymous logins when configured to, checks passwords against salted PBKDF2 hashes, creates its own certificate on first start, and publishes its limits and diagnostics as nodes.

## Learning goals

- **OPC UA:** what CreateSession revises and refuses; who checks a session's timeout and when; the UserTokenPolicies an endpoint advertises; what a server publishes in ServerCapabilities and ServerDiagnostics.
- **Rust:** `Arc<Server>` with `self: &Arc<Self>` methods; interior mutability in a shared struct (`Mutex`, atomics, `AtomicBool` flags); `Weak` references that do not keep a session alive; `Mutex::lock().unwrap_or_else(|e| e.into_inner())`; a struct of public fields with `..Default::default()`; `#[cfg]` blocks for per-OS file permissions and clocks.
- **Performance:** a lookup under a lock (22 ns) and why fastua does it once per connection; a flag store instead of a clock read on every request; encoding constant responses once; relaxed counters; what a password check costs (75 ms) and why that is the point.

## Before you start

1. Add to `Cargo.toml`: `rcgen = { version = "0.14", default-features = false, features = ["aws_lc_rs", "pem"] }` (certificate generation) and `time = "0.3"` (its validity dates).
2. `cargo course scratch check 19` brings the tests of steps 13 to 19. The tests of step 19 talk to your server over the network again, started as above, with a configuration directory of their own.

## 1. OPC UA: what the server must enforce

### 1.1 Sessions: count, timeout, expiry

CreateSession ([Part 4 §5.7.2](https://reference.opcfoundation.org/Core/Part4/v105/docs/5.7.2)) carries a requested session timeout; the server answers with a **revised** one, within its own bounds (fastua: 10 s to 1 h by default). A server refuses a session beyond its maximum with **Bad_TooManySessions**. A session whose client sends nothing for longer than its timeout is closed by the server: its subscriptions go away and its authentication token becomes invalid (**Bad_SessionIdInvalid**). Any request on the session counts as activity: a client that keeps reading keeps its session.

CloseSession ([§5.7.4](https://reference.opcfoundation.org/Core/Part4/v105/docs/5.7.4)) frees the place at once.

### 1.2 Endpoints and user token policies

GetEndpoints ([§5.5.4](https://reference.opcfoundation.org/Core/Part4/v105/docs/5.5.4)) returns one EndpointDescription per (security policy, mode) offered, each carrying the server's certificate, its ApplicationDescription, a security level (higher is more secure: clients pick the highest they support) and its **UserTokenPolicies** ([§7.41](https://reference.opcfoundation.org/Core/Part4/v105/docs/7.41)): the kinds of identity a client may present. fastua offers `anonymous` (type 0) only when anonymous access is configured, `username` (type 1) only when a users file is loaded, and `certificate` (type 2) always. On the unsecured endpoint, the user name and certificate policies name Basic256Sha256 as their SecurityPolicyUri: the client must encrypt the password with the server's certificate instead of sending it in clear.

The answer depends only on the configuration: fastua encodes it once in `Server::new` and copies the bytes into each GetEndpoints and CreateSession response.

### 1.3 Who may write

ActivateSession ([§5.7.3](https://reference.opcfoundation.org/Core/Part4/v105/docs/5.7.3)) binds an identity to the session. fastua gives each identity an `Access`: anonymous sessions get the configured rights (`--anonymous read|write`, or refused), users get theirs from the users file, certificate users (step 26) theirs from the configuration. A Write from a read-only session gets **Bad_UserAccessDenied** per operation; reading stays allowed. A wrong password gets Bad_UserAccessDenied on ActivateSession, with no hint whether the user exists.

### 1.4 The Server object, completed

[Part 5 §6.3.1](https://reference.opcfoundation.org/Core/Part5/v105/docs/6.3.1) gives the Server object two more components that clients read:

- **ServerCapabilities**: the profile the server claims, its limits (MaxBrowseContinuationPoints 2735, MaxSessions 24095, MaxArrayLength 11702...) and **OperationLimits** (MaxNodesPerRead 11705, MaxNodesPerWrite 11707...). A client sizes its requests from them. fastua takes the values from `Limits`.
- **ServerDiagnostics**: the **ServerDiagnosticsSummary** (2275, a structure of twelve UInt32, also exposed one by one: CurrentSessionCount 2277, CumulatedSessionCount 2278, SessionTimeoutCount 2281, RejectedSessionCount 3705, RejectedRequestsCount 2288...), the **SessionDiagnosticsArray** (3707) and **SessionSecurityDiagnosticsArray** (3708), one structure per live session, and **EnabledFlag** (2294), true when the server counts requests per session (`--session-diagnostics`, step 22).

| Summary field | Index | Counted when |
|---|---|---|
| ServerViewCount | 0 | never (no views) |
| CurrentSessionCount, CumulatedSessionCount | 1, 2 | a session is created (both), closed or expired (current −1) |
| SecurityRejectedSessionCount, RejectedSessionCount | 3, 4 | CreateSession or ActivateSession fails (security errors also count in 3) |
| SessionTimeoutCount, SessionAbortCount | 5, 6 | a session expires; (aborts: never in fastua) |
| CurrentSubscriptionCount, CumulatedSubscriptionCount, PublishingIntervalCount | 7, 8, 9 | part 4 |
| SecurityRejectedRequestsCount, RejectedRequestsCount | 10, 11 | any other service answers with a ServiceFault |

### 1.5 The server's certificate

A server needs an application instance certificate to offer secure endpoints (step 11). fastua keeps it in a directory: `own/certs/fastua.der` and its key in `own/private/fastua.pk8`. On first start it generates a self-signed RSA 2048 certificate whose SubjectAltName holds the application URI and the host name, and writes the key readable by its owner only. On later starts it loads them, and refuses to start if they do not belong together. The trust lists for clients' certificates (`trusted/`, `rejected/`, `issuers/`) come at step 24; until then your server accepts any client certificate that parses, like part 1 did, and the `trust_all` flag of `Pki::open` is stored for later.

## 2. The Rust you need

### 2.1 `Arc<Server>` and `self: &Arc<Self>`

Every connection thread needs the server; it lives as long as the longest of them. `Server::new` returns `Arc<Server>`, and the methods that start threads take `self: &Arc<Self>` so that they can clone the `Arc` into each thread:

```rust
pub fn serve(self: &Arc<Self>, listener: TcpListener) -> std::io::Result<()> {
    let server = self.clone();
    std::thread::spawn(move || loop { std::thread::sleep(Duration::from_secs(1)); server.expire_sessions(); });
    ...
}
```

Everything inside that changes is behind a `Mutex` or an atomic: the session table (`Mutex<FxHashMap<NodeId, Arc<Session>>>`), counters (`AtomicU32`), the id generators (`AtomicU32::fetch_add`). Each `Session` is an `Arc` too, shared by the table, the connection that uses it and the diagnostics.

### 2.2 A poisoned lock is still a valid lock

`Mutex::lock()` returns `Err` when a thread panicked while holding the lock. The data inside is whatever the panicking thread left. For a session table that only ever inserts and removes whole entries, that is still valid data, and stopping the whole server because one request panicked would be worse. fastua writes `lock().unwrap_or_else(|e| e.into_inner())` everywhere: take the guard anyway.

### 2.3 `Weak`

The diagnostics keep a list of sessions to encode SessionDiagnosticsArray. With `Arc` the list would keep closed sessions alive forever; with `Weak<Session>` it does not. `upgrade()` returns `None` once the session is gone, and `register` prunes those entries.

### 2.4 Struct update syntax for configuration

`ServerConfig`, `Limits` and `ServerInfo` are structs with public fields and a constructor or `Default`. A test or `main` changes what it needs: `Limits { max_sessions: 2, ..Limits::default() }`. No builder, no setters: the fields are the documentation.

### 2.5 Per-OS code in small places

Two places need it here: the key file's permissions (`std::os::unix::fs::OpenOptionsExt::mode(0o600)`, Unix only; Windows keeps the directory's ACL) and the coarse millisecond clock of the session timeouts (`CLOCK_MONOTONIC_COARSE` on Linux, `CLOCK_MONOTONIC_RAW_APPROX` on macOS, `GetTickCount64` on Windows: step 13's lesson again). Keep each behind `#[cfg]` inside one small function.

## 3. Performance: what costs here

`bench/step19.rs` on a 4-core x86-64 VM:

| | fastua |
|---|---|
| `find_session` among 50 sessions (lock + FxHash lookup + `Arc` clone) | 22 ns |
| `create_session` + `remove_session` (random token from the OS, diagnostics) | ~870 ns |
| `uptime_ms()` (coarse clock) | 3.5 ns |
| for comparison: `Instant::now()` | 21 ns |
| `write_endpoints()`: the whole GetEndpoints body, a copy | ~110 ns |
| `Users::authenticate`: PBKDF2-HMAC-SHA256, 600 000 iterations | ~75 ms |

**One lookup per connection, not per request.** 22 ns per request is a third of a Read's whole service time in fastua (step 22). A client almost always sends all its requests on one session, so the connection keeps the last `Arc<Session>` it used and only compares the request's authentication token with it (a 16-byte comparison, the token being a Guid). The table is consulted when the token changes. Your services get this cache through their context at step 22; at this step, keep it in your connection loop.

**No clock on the request path.** Expiry needs "when was this session last used". Reading even the coarse clock on every request costs 3.5 ns; fastua only stores `true` in the session's `touched` flag (a plain store, no read-modify-write). The sweeper thread, once a second, turns a set flag into "last seen now" and closes the sessions idle for longer than their timeout. Expiry is up to a second late; the specification asks for no more precision than that.

**Constant answers encoded once.** GetEndpoints and the endpoint list inside CreateSession depend only on the configuration: encoded in `Server::new`, each answer is one `memcpy` of a few kilobytes.

**Relaxed counters.** The diagnostics are `AtomicU32` with `Ordering::Relaxed`: nobody reads them to decide something else, only to display them, so no ordering is needed, and they are only touched when a session starts or ends and when a request fails, never on a successful Read or Write.

**A slow password check is the point.** PBKDF2 with 600 000 iterations (OWASP's recommendation for HMAC-SHA256) makes each guess cost ~75 ms of one core, for the server and for an attacker who stole the users file. The file holds `pbkdf2-sha256$iterations$salt$hash`; a random 16-byte salt per password means two users with the same password have different hashes. For an unknown user name fastua still runs the same computation against a dummy hash, so the response time does not reveal which names exist.

## 4. The public items

```rust
// src/server.rs
pub struct Limits {                                   // Clone, Debug, Default (§1.1, §1.4 values)
    pub buffer_size: u32, pub max_message_size: u32, pub max_chunk_count: u32,
    pub max_sessions: usize, pub max_operations_per_request: usize,
    pub max_browse_continuation_points: usize, pub max_references_per_browse: usize,
    pub min_session_timeout_ms: f64, pub max_session_timeout_ms: f64,
    pub min_token_lifetime_ms: u32, pub max_token_lifetime_ms: u32, pub hello_timeout: Duration,
    pub max_subscriptions_per_session: usize, pub max_monitored_items_per_subscription: usize,
    pub max_publish_requests: usize, pub max_retransmission_queue: usize, pub max_queue_size: u32,
    pub max_notifications_per_publish: u32, pub min_publishing_interval_ms: f64, pub max_publishing_interval_ms: f64,
    pub min_sampling_interval_ms: f64, pub max_sampling_interval_ms: f64,
    pub max_keep_alive_count: u32, pub max_lifetime_count: u32, pub event_history: usize,
}
pub struct ServerConfig {                             // Clone, Debug
    pub listen: String, pub endpoint_url: String, pub limits: Limits,
    pub endpoints: Vec<(Policy, Mode)>, pub anonymous: Option<Access>, pub x509_users: Access,
    pub busy_poll: Duration, pub busy_poll_threads: usize, pub adaptive_busy_poll: bool,   // used at step 20
    pub https_url: Option<String>,                                                         // used at step 35
    pub session_diagnostics: bool,                                                         // used at step 22
}
impl ServerConfig { pub fn all_endpoints(listen: String, endpoint_url: String) -> ServerConfig; }
pub struct Session { pub id: NodeId, pub token: NodeId, pub name: String, pub timeout_ms: f64,
    pub channel_id: AtomicU32, pub activated: AtomicBool, pub closed: AtomicBool, pub touched: AtomicBool,
    pub last_seen: AtomicU64, pub security: Security, pub server_nonce: Mutex<Vec<u8>>, pub client_nonce: Vec<u8>,
    pub can_write: AtomicBool, pub identity: Mutex<Arc<str>>, pub diag: SessionDiag,
    pub continuation_points: Mutex<Vec<ContinuationPoint>>,   // your part 1 Browse continuation points
    pub subs: Mutex<...>,                                     // your part 1 subscriptions until part 4
    // fastua also has: ecdh (step 26)
}
pub struct SessionDiag { .. }   impl SessionDiag { pub fn new(client_description: &[u8], server_uri: Option<String>, endpoint_url: Option<String>, max_response: u32) -> SessionDiag; }
pub struct NewSession { pub name: String, pub channel_id: u32, pub timeout_ms: f64, pub security: Security,
                        pub server_nonce: Vec<u8>, pub client_nonce: Vec<u8>, pub diag: SessionDiag }
impl Server {
    pub fn new(store: Arc<Store>, config: ServerConfig, pki: Arc<Pki>, users: Users) -> Arc<Server>;
    pub fn pki(&self) -> &Pki;   pub fn limits(&self) -> &Limits;   pub fn uptime_ms(&self) -> u64;
    pub fn policy_enabled(&self, p: Policy) -> bool;   pub fn endpoint_enabled(&self, p: Policy, m: Mode) -> bool;
    pub fn endpoints_encoded(&self) -> &[u8];   pub fn write_endpoints(&self, w: &mut Writer, select: [bool; 3]);
    pub fn application_encoded(&self) -> &[u8];   pub fn next_channel_id(&self) -> u32;
    pub fn create_session(&self, new: NewSession) -> Result<Arc<Session>, u32>;
    pub fn find_session(&self, token: &NodeId) -> Option<Arc<Session>>;
    pub fn remove_session(&self, token: &NodeId);   pub fn expire_sessions(&self);
    pub fn sessions(&self) -> Vec<Arc<Session>>;
    pub fn serve(self: &Arc<Self>, listener: TcpListener) -> std::io::Result<()>;
    // fastua also has: busy-poll permits and the load sampler (step 20), session_event / audit_event (step 30),
    // next_subscription_id, orphan, adopt (part 4)
}
pub fn random_bytes(buf: &mut [u8]);
// plus the public fields store, users, config of Server

// src/users.rs
pub enum Access { ReadOnly, ReadWrite }   impl Access { pub fn can_write(self) -> bool; }
pub struct Users { .. }                   // Default: no users
impl Users { pub fn load(path: &Path) -> Result<Users, String>; pub fn is_empty(&self) -> bool;
             pub fn authenticate(&self, name: &str, password: &[u8]) -> Option<Access>; }
pub fn hash_password(password: &str) -> String;
pub const DEFAULT_ITERATIONS: u32 = 600_000;

// src/pki.rs (first version)
pub struct Pki { pub cert_der: Vec<u8>, pub key: ..., pub thumbprint: [u8; 20], pub trust_all: bool,
                 /* fastua also has: applications, users (step 24), ecc (step 25) */ }
impl Pki {
    pub fn open(root: &Path, application_uri: &str, hostname: &str, trust_all: bool) -> Result<Arc<Pki>, String>;
    pub fn certificate_for(&self, policy: Policy) -> &[u8];
}
pub fn generate_self_signed(application_uri: &str, hostname: &str) -> Result<(Vec<u8>, Vec<u8>), CryptoError>;

// src/diagnostics.rs: Diagnostics (twelve AtomicU32 fields, sessions: Mutex<Vec<Weak<Session>>>, counting: AtomicBool),
// inc, dec, is_security_error, service_slot, SUMMARY, SUMMARY_NODE, SUMMARY_ENCODING, FIELD_NODES, COUNTERS,
// TOTAL_REQUESTS, UNAUTHORIZED_REQUESTS, SESSIONS_ARRAY, SECURITY_ARRAY, SUBSCRIPTIONS_ARRAY, ENABLED_FLAG;
// impl Diagnostics { pub fn value(&self, i: u8) -> Variant; pub fn summary(&self) -> Variant;
//                    pub fn register(&self, s: &Arc<Session>); pub fn rejected(&self, session_service: bool, code: u32); }

// src/address_space.rs: ServerInfo gains `pub limits: Limits` and `pub diagnostics: Arc<Diagnostics>`;
// ValueSource gains `Diagnostics(u8)`.
// src/crypto.rs: pub enum Policy { None, Basic256Sha256 /* step 23: two more, step 25: Ecc(Suite) */ },
//                pub enum Mode { None = 1, Sign = 2, SignAndEncrypt = 3 },
//                Policy::SECURE, uri, from_uri, security_level.
// src/channel.rs: #[derive(Clone)] pub struct Security { pub policy: Policy, pub mode: Mode, pub client_cert: ... }
//                 with `pub const NONE: Security`.
```

## 5. Tasks

### Task 19.1 — Users ★★☆

**Why it matters:** the users file is the one file of the server an attacker would want; this is what makes it useless to them.

**How to proceed:** `Access` moves here from part 1. `Users::load`: the file is `{"users": [{"name": ..., "password": "pbkdf2-sha256$600000$<salt b64>$<hash b64>", "write": true}]}`; split the password on `$`, require four parts, the first `pbkdf2-sha256`, a non-zero iteration count, Base64 salt and a 32-byte hash (`types::decode_base64`, step 13); any problem is an error naming the file and the user. `hash_password`: 16 random bytes of salt (`random_bytes`), `aws_lc_rs::pbkdf2::derive` with `PBKDF2_HMAC_SHA256`, `DEFAULT_ITERATIONS`, a 32-byte output, and Base64 for both. `authenticate`: find the user; with `aws_lc_rs::pbkdf2::verify`, check the password against its hash, or against a dummy hash with the default iteration count if the user does not exist; return its `Access` only when the user exists **and** the check passed.

**Pitfalls:** comparing hashes with `==` (stops at the first difference: `verify` compares in constant time); returning early for an unknown user (the answer comes 75 ms sooner: a free way to list user names).

### Task 19.2 — Your certificate ★★☆

**How to proceed:** `generate_self_signed(uri, host)`: an RSA 2048 key from aws-lc-rs (`rsa::KeyPair::generate(KeySize::Rsa2048)`, then its PKCS#8 DER, which rcgen takes with `KeyPair::from_pkcs8_der_and_sign_algo(..., &PKCS_RSA_SHA256)`), and with `rcgen`: CN and O, the URI and the host name as SubjectAltNames, key usages digital signature, content commitment, key encipherment, data encipherment, key cert sign, extended usages server and client auth, not a CA, an authority key identifier, a random 16-byte positive serial number, a validity from yesterday to five years ahead (`time`). Return the DER certificate and the PKCS#8 DER key. `Pki::open(root, uri, host, trust_all)`: create `own/certs` and `own/private`; if `fastua.der` or `fastua.pk8` is missing, generate both and write the key with `write_private` (mode 0600 on Unix); load both, parse the certificate (your part 1 parser), and refuse a key whose public key is not the certificate's (`... does not match ...`). `certificate_for(_policy)` returns `cert_der` (one certificate per ECC curve at step 25). `thumbprint`: SHA-1 of the DER (step 11).

**Pitfalls:** regenerating when only one of the two files is missing, without overwriting the other: then they never match; `std::fs::write` for the key (world-readable on most systems).

### Task 19.3 — Policies, modes and the channel's security ★☆☆

**How to proceed:** in `crypto.rs`, `Policy` (`None`, `Basic256Sha256`) with `uri()`, `from_uri()`, `security_level(mode)` (None 0, Basic256Sha256 10, plus 1 for SignAndEncrypt) and `const SECURE: [Policy; 1]`; `Mode` with explicit discriminants 1, 2, 3 (the wire values). In `channel.rs`, `Security { policy, mode, client_cert: Option<Arc<...>> }` with `const NONE`, filled by your OpenSecureChannel and handed to the services.

### Task 19.4 — Configuration and limits ★☆☆

**How to proceed:** `Limits` with `Default` (the values of fastua's `Limits::default`: copy them, they are configuration), `ServerConfig` and `all_endpoints`: (None, None), then Sign and SignAndEncrypt for each policy of `Policy::SECURE`, anonymous read-only, X.509 users read-write, no busy polling, `adaptive_busy_poll: true`, no HTTPS, no per-session counting. `ServerInfo` gets `limits` and `diagnostics`, both defaulted.

### Task 19.5 — Diagnostics ★★☆

**How to proceed:** `Diagnostics` with the twelve counters in the order of §1.4, `sessions: Mutex<Vec<Weak<Session>>>` and `counting: AtomicBool`. `inc` is `fetch_add(1, Relaxed)`; `dec` a compare-exchange loop that stops at 0. `value(i)`: the counter `i` as UInt32 (PublishingIntervalCount is the current subscription count), `SUMMARY` the whole structure (`summary()`: twelve little-endian UInt32 in an ExtensionObject with encoding id 861), `ENABLED_FLAG` the flag, `SESSIONS_ARRAY` and `SECURITY_ARRAY` the arrays, encoded from the live sessions when read (`session_diagnostics`, `security_diagnostics`: follow fastua's field order; subscription counts are your part 1 ones until part 4, service counters zero until step 22). `rejected(session_service, code)`: §1.4's table, with `is_security_error`. In `build_ns0`, set the summary, its twelve field nodes (`FIELD_NODES`), the arrays and EnabledFlag to `ValueSource::Diagnostics(i)`, and add `server_capabilities(b, &info.limits)` (fastua's function: copy the ids and names); Read answers `ValueSource::Diagnostics(i)` with `space.info.diagnostics.value(i)`.

**Pitfalls:** `fetch_sub` for `dec` (a decrement that races ahead of its increment wraps to 4 billion); an `Arc` in the session list (§2.3).

### Task 19.6 — The server ★★★

**Why it matters:** every connection goes through it; it is the only shared mutable state left besides the value cells.

**How to proceed:**

1. `Server::new`: compute everything constant: the encoded endpoints (`encode_endpoints`: per offered endpoint the URL, the ApplicationDescription, the certificate, the mode, the policy URI, the user token policies of §1.2, the transport profile URI, the security level, with the array length first) and the encoded ApplicationDescription array for FindServers; store `config.session_diagnostics` into `info.diagnostics.counting`.
2. `create_session`: lock the table; at `max_sessions`, `Err(BAD_TOO_MANY_SESSIONS)`; else a 16-byte random token as `NodeId::Guid(1, token)` (decoded without allocation on every request, unlike a ByteString), a numeric session id from a counter, `last_seen: uptime_ms()`; insert; then register it with the diagnostics and count it.
3. `find_session`, `remove_session` (mark it closed, current count −1), `sessions`.
4. `expire_sessions`: under the lock, for each session turn a set `touched` into `last_seen = now`; keep it if `now − last_seen <= timeout_ms`, else mark it closed and count a timeout.
5. `serve`: start the sweeper thread (`expire_sessions` every second), then accept connections, one named thread each (`fastua-conn` in fastua), with `set_nodelay(true)` and your part 1 connection loop.
6. `uptime_ms` and `coarse_ms` (§2.5), `next_channel_id` (never 0), `random_bytes` (`getrandom` on Linux, `/dev/urandom` on other Unix systems, `aws_lc_rs::rand::fill` on Windows).

**Pitfalls:** calling `expire_sessions` from the request path; a session table keyed by session id instead of token (requests carry the token); an id counter that can return 0 (a channel or subscription id of 0 means "none").

### Task 19.7 — Your services on the new server ★★☆

**How to proceed:** your channel and service code now receive `&Arc<Server>`:

- every request on a session sets `session.touched` (a `Relaxed` store);
- CreateSession revises the timeout: `requested.clamp(min, max)` for a positive finite request, 60 000 ms otherwise (0 means "the server decides"); creates the session through `create_session` (its errors become the ServiceFault); writes the encoded endpoints (`server.endpoints_encoded()`) and the certificate;
- ActivateSession: anonymous when `config.anonymous` is set (`can_write` from it, identity `"anonymous"`), user name through `users.authenticate` (identity `"user:<name>"`), anonymous refused is Bad_IdentityTokenRejected, a wrong password Bad_UserAccessDenied; set `identity` and push it to `diag.identities`;
- CloseSession: `remove_session`;
- Write: `Bad_UserAccessDenied` per item when the session cannot write;
- GetEndpoints: `write_endpoints(w, [true; 3])`; FindServers: `application_encoded()`;
- a request that ends in a ServiceFault: `info.diagnostics.rejected(is_create_or_activate, code)`.

Your `main` builds the server as in "What you build", with `--pki DIR` (default `pki`), `--users FILE` and `--anonymous off|read|write`.

### Validate

```sh
cargo course scratch check 19
```

### Measure

`cargo course scratch bench 19`; `cargo course scratch bench net`: connect + session should not move much (the random token and the encoded endpoints are cheap next to the round trips); Read x1 should not move either, unless your part 1 looked sessions up in a `Vec` under a lock, in which case it drops.

### When you are done

`expire_sessions` holds the session table's lock while it walks every session. With 10 000 sessions that is a few hundred microseconds every second during which CreateSession waits. Why does no Read or Write wait? (Answer in the solution.)

## 6. Next

Step 20 opens the connection loop itself: one `recv` for several requests, a precise wait that wakes on data or on the next timer, and busy polling for the lowest latency, on Linux, macOS and Windows.
