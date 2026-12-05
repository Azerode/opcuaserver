# Step 6 — Sessions

A secure channel connects two applications; a **session** connects a client application *and its user* to the server. The client creates a session, then activates it with a user identity; from then on every request carries the session's **authentication token** in its header, and the server refuses requests that do not name an activated session. A session is where the server keeps the state of a client: its browse continuation points (step 7), its subscriptions (step 10), its user's rights (step 12).

| | |
|---|---|
| **Specification** | [Part 4 §5.6](https://reference.opcfoundation.org/Core/Part4/v105/docs/5.6) (Session service set: §5.6.2 CreateSession, §5.6.3 ActivateSession, §5.6.4 CloseSession), [§7.41](https://reference.opcfoundation.org/Core/Part4/v105/docs/7.41) (user identity tokens) |
| **You write** | `src/session.rs`, `src/services/session.rs`, `src/crypto.rs` (random bytes only); the session gate in the dispatch |
| **Tests** | [`tests/step06.rs`](../tests/step06.rs) · `cargo course scratch check 6` |
| **Solution** | [solutions/06-sessions.md](../solutions/06-sessions.md) |
| **Prerequisite** | step 5 |

## What you build

The fastua client's `create_session` works against your server: CreateSession returns a session id, a secret token and a nonce; ActivateSession with an anonymous identity activates it and returns a new nonce; CloseSession forgets it. A request with an unknown token gets Bad_SessionIdInvalid.

## Learning goals

- tell apart the session **id** (public) and the **authentication token** (a secret, like a cookie);
- check a user identity token, wrapped in an ExtensionObject;
- see why sessions are separate from channels, and what a nonce is for;
- generate random bytes with a cryptographic generator.

## 1. What the specification says

### 1.1 CreateSession (request 461, response 464)

The request, after its header:

```
ClientDescription (ApplicationDescription, as in step 5)
ServerUri (String) | EndpointUrl (String) | SessionName (String)
ClientNonce (ByteString) | ClientCertificate (ByteString)
RequestedSessionTimeout (Double, ms) | MaxResponseMessageSize (UInt32)
```

The response:

```
SessionId (NodeId) | AuthenticationToken (NodeId) | RevisedSessionTimeout (Double)
ServerNonce (ByteString) | ServerCertificate (ByteString)
ServerEndpoints (array of EndpointDescription, as in step 5)
ServerSoftwareCertificates (array: empty)
ServerSignature (SignatureData: Algorithm String, Signature ByteString; both null without security)
MaxRequestMessageSize (UInt32: 0, no limit)
```

- The **SessionId** identifies the session in diagnostics: anyone may see it.
- The **AuthenticationToken** is a secret: whoever knows it uses the session. The specification asks for a random value ([§5.6.2](https://reference.opcfoundation.org/Core/Part4/v105/docs/5.6.2)): a GUID made of 16 random bytes is the usual choice.
- The **ServerNonce** is a fresh random value (at least 32 bytes). At step 11 the client proves it owns its certificate by signing it; at step 12 it is mixed into the encrypted password, so an old encrypted password cannot be replayed.
- The server returns its endpoints again: with security, the client compares them with those of GetEndpoints, to detect a man in the middle that changed them.

### 1.2 ActivateSession (request 467, response 470)

```
ClientSignature (SignatureData) | ClientSoftwareCertificates (array of SignedSoftwareCertificate)
LocaleIds (array of String) | UserIdentityToken (ExtensionObject) | UserTokenSignature (SignatureData)
```

The response: ServerNonce (a **new** one), Results (array of StatusCode), DiagnosticInfos (array): both arrays empty.

The **UserIdentityToken** is an ExtensionObject whose type says the kind of identity. Anonymous is type 321 (AnonymousIdentityToken, binary encoding) and holds a single String: the PolicyId of the UserTokenPolicy the client chose in the endpoint (step 5). The server checks that it offered that policy:

- a PolicyId it did not offer: Bad_IdentityTokenRejected (`0x80210000`);
- a token type it does not know: Bad_IdentityTokenInvalid (`0x80200000`).

A failed activation leaves the session as it was: the client may try again.

### 1.3 CloseSession (request 473, response 476)

DeleteSubscriptions (Boolean). The response has nothing but its header. A session that was created but never activated can be closed too.

### 1.4 The session gate

ActivateSession and CloseSession need a session that *exists* (Bad_SessionIdInvalid `0x80250000` otherwise). Every other service from step 7 on needs a session that is *activated* (Bad_SessionNotActivated `0x80270000` if it is not). Only the discovery services and CreateSession work without one.

## 2. The public items

None new. The tests drive your server with the fastua client (`create_session`) and with hand-written ActivateSession requests.

## 3. Tasks

### Task 6.1 — Random bytes ★☆☆

**Why it matters:** a token or a nonce that can be guessed lets an attacker take over a session. `rand`-style generators seeded from the clock are not enough: use the operating system's cryptographic generator.

**How to proceed:** add the crate that step 11 needs anyway, `cargo add aws-lc-rs`, and in a new `src/crypto.rs` write `pub fn random_bytes(buf: &mut [u8])` with `aws_lc_rs::rand::fill`. Add `pub const NONCE_LEN: usize = 32`.

**Pitfalls:** aws-lc-rs needs a C compiler and CMake to build; if `cargo build` fails, see its [requirements](https://aws.github.io/aws-lc-rs/requirements/index.html). The fastua repository builds the same crate, so if the tests of step 5 ran, it builds.

### Task 6.2 — The Session struct ★☆☆

In `src/session.rs`: a `Session` with its id, its token, its name, `activated: bool` and its current nonce. Keep the sessions in the `Connection`, as a `Vec<Session>`. Add two lookups on `Connection`: `session(token) -> Result<usize, u32>` (Bad_SessionIdInvalid if no session has this token) and `active_session(token)` (the same, plus Bad_SessionNotActivated).

**Before you start:** why on the connection, and not in `Shared`? The specification lets a client move a session to another channel; miniua does not support that (fastua does), so the simplest owner is the connection, with no lock. Limit the number of sessions per connection (10) with Bad_TooManySessions (`0x80560000`).

### Task 6.3 — The three services ★★★

**How to proceed:**

1. `create_session`: read every request field (the client's ApplicationDescription field by field). Build the session: id `NodeId::Numeric(1, n)` with `n` from a counter in `Shared`; token `NodeId::Guid(1, random)`; nonce random. Write the response of § 1.1, with `write_endpoints` from step 5, then push the session. Revise the timeout into a sane range (10 s to 1 h).
2. `activate_session`: find the session with `conn.session(&hdr.auth_token)?`; read the request; check the identity token; then set `activated`, take a new nonce, write the response.
3. `check_identity(token)`: match on `token.type_id.as_ns0()`. For 321, read the PolicyId from `token.body` and compare it with the policy you offered.
4. `close_session`: find the session, read the Boolean, remove the session, answer.
5. Add the three to the dispatch.

**Pitfalls:**

- CreateSession needs no session: it must not go through the gate;
- the token goes in the header of later requests, not in their body: `hdr.auth_token`;
- check everything **before** changing the session, so a failed ActivateSession leaves it untouched;
- the nonce returned by ActivateSession must be new (the test checks it differs from CreateSession's).

### Task 6.4 — The gate ★☆☆

In the dispatch, prepare the arm for the services of the next steps: for them, `let s = conn.active_session(&hdr.auth_token)?;` before calling the service, which receives the index `s`. There is no such service yet: the arm is ready for Browse at step 7.

### Validate

```sh
cargo course scratch check 6
```

### When you are done

UaExpert connects (anonymous, None): it creates and activates a session, then tries to browse the root folder and gets Bad_ServiceUnsupported. Step 7 gives it something to browse.

## 4. Toward fastua

fastua's sessions live in the server, not the connection ([`Server::create_session`](../../../crates/fastua/src/server.rs#L607)): a client can reconnect and activate its session on a new channel, sessions time out, and diagnostics list them. Its services, [`create_session`](../../../crates/fastua/src/services/session.rs#L171), [`activate_session_inner`](../../../crates/fastua/src/services/session.rs#L422) and [`close_session`](../../../crates/fastua/src/services/session.rs#L589), also handle ECC policies, X.509 user certificates and audit events. Main course: [module 5](../../modules/05-sessions.md); exercises 8.10 and 8.11 of [module 8](../../modules/08-security-ecc.md) rebuild CreateSession and ActivateSession step by step.
