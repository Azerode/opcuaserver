# Step 26 — The session services over every policy

Since step 22 your part 1 session code has stayed behind the new dispatcher: it creates and activates sessions for Basic256Sha256 and anonymous users. This step rewrites it as fastua's `services/session.rs`. A session is where the secure channel's guarantees meet the user's identity: the server proves it holds its certificate's key, the client proves the same, both proofs are bound to the channel, and the user shows a password or a certificate of their own. Every policy of steps 23 and 25 has its own way to sign and to protect a password, and this step handles all of them.

| | |
|---|---|
| **Specification** | [Part 4 §5.6.2](https://reference.opcfoundation.org/Core/Part4/v105/docs/5.6.2) (CreateSession), [§5.6.3](https://reference.opcfoundation.org/Core/Part4/v105/docs/5.6.3) (ActivateSession), [§5.6.4](https://reference.opcfoundation.org/Core/Part4/v105/docs/5.6.4) (CloseSession), [§7.41](https://reference.opcfoundation.org/Core/Part4/v105/docs/7.41) (user identity tokens, encrypted secrets), [Part 6 §6.8](https://reference.opcfoundation.org/Core/Part6/v105/docs/6.8) (ECC: channel-bound signatures, EccEncryptedSecret), [Part 2 §5](https://reference.opcfoundation.org/Core/Part2/v105/docs/5) (security threats the session handshake answers) |
| **You write** | `src/services/session.rs` complete except the audit events (step 30) and the subscriptions that follow a session (step 29); `RequestHeader::ecdh` and `requests_ecdh` in `src/services/mod.rs`; `Session::ecdh` in `src/server.rs` |
| **Tests** | [`tests/step26.rs`](../tests/step26.rs) · `cargo course scratch check 26` |
| **Benchmark** | [`bench/step26.rs`](../bench/step26.rs) · `cargo course scratch bench 26` |
| **Solution** | [solutions/26-session-services.md](../solutions/26-session-services.md) · reference code: fastua's [`services/session.rs`](../../../crates/fastua/src/services/session.rs) |
| **Prerequisite** | step 25 |
| **Main course** | [module 5](../../modules/05-sessions.md), [module 8](../../modules/08-security-ecc.md), exercises 8.6, 8.7, 8.10 and 8.11 |

## What you build

`create_session`, `activate_session` and `close_session` behind step 22's dispatcher, for every channel: None, the three RSA policies, the six AEAD ECC policies and the two deprecated ones. User tokens: anonymous (if the configuration allows it), user name with a password in clear (SignAndEncrypt only), RSA-encrypted or sent as an EccEncryptedSecret, and X.509 certificates checked against step 24's user store. A session can move to another channel with the same security, as a reconnecting client does. With this step, part 3 is complete: your crate holds fastua's whole security layer.

## Learning goals

- **OPC UA:** what each signature of the handshake proves and against which attack; why the session certificate must be the channel's; the legacy encrypted secret (`length | secret | nonce`) and the EccEncryptedSecret; why a password may travel in clear only inside an encrypted channel; token policies on an unsecured endpoint; channel-bound signatures; what moving a session between channels requires.
- **Rust:** `Option::transpose` to turn an `Option<Result>` inside out; `let ... else` for early returns; slice concatenation (`[a, b].concat()`); `Mutex<Option<T>>::take` for a value that may be used once; constant-time comparison of secrets; `split_off` to replace the tail of a buffer.
- **Performance:** a session costs one or two asymmetric operations on each side, not per request; why fastua keeps `endpoints_encoded()` pre-encoded; why the password check is slow on purpose (PBKDF2) and constant time for unknown users.

## Before you start

`cargo course scratch check 25` passes. Read Part 4 §5.6.2 and §5.6.3 (the signature fields of each request and response) and §7.41.2 (the two encrypted secret formats).

## 1. OPC UA: the rules

### 1.1 CreateSession

The request carries the client's ApplicationDescription, a session name, a `clientNonce`, the `clientCertificate` (possibly followed by its chain) and a requested timeout. On a secure channel the server checks that:

- the client certificate's leaf is the **channel's** client certificate (else Bad_SecurityChecksFailed): a session cannot borrow another application's identity;
- the ApplicationDescription's `applicationUri` is the certificate's URI (Bad_CertificateUriInvalid);
- the client nonce has at least 32 bytes (Bad_NonceInvalid).

It answers with the session id, the authentication token (a secret NodeId that later requests carry), the revised timeout (the request's within the limits, 60 s when none is asked), a fresh 32-byte `serverNonce`, its certificate **for the channel's policy** (`certificate_for`), the endpoint list, and its **signature**:

| Policy | Signed data | Algorithm field |
|---|---|---|
| RSA | client certificate \| client nonce | the policy's `asym_signature_uri` |
| ECC AEAD | ChannelThumbprint \| client nonce \| H(server certificate) \| H(client certificate) \| server nonce | empty |
| ECC deprecated | client certificate \| client nonce | empty |

H is SHA-256, or SHA-384 on P-384 (`Suite::certificate_hash`). The ChannelThumbprint is step 25's response signature: a session signature cannot be replayed on another channel.

### 1.2 ActivateSession

The client proves it holds its certificate's key: `clientSignature` over **server certificate | server nonce** (RSA and deprecated ECC), or over ChannelThumbprint | server nonce | H(server cert) | H(server cert) | H(client cert) | client nonce (ECC AEAD). A wrong signature is Bad_ApplicationSignatureInvalid. Then the user token (§1.3). On success the session is activated, bound to the calling channel, and the response carries a **new** server nonce: the next ActivateSession must sign that one, so a recorded request cannot be replayed.

ActivateSession on another channel moves the session there, if the new channel has the same policy, mode and client certificate (else Bad_SecurityChecksFailed). Requests on the old channel then get Bad_SecureChannelIdInvalid.

### 1.3 User tokens

| Token | Check | Failure |
|---|---|---|
| Anonymous | allowed by the configuration | Bad_IdentityTokenRejected |
| UserName | password matches the users file (PBKDF2) | Bad_UserAccessDenied; Bad_IdentityTokenInvalid if the secret is malformed or users are not configured |
| X509 | certificate valid in the **user** store (step 24), `userTokenSignature` with its key | Bad_IdentityTokenRejected, Bad_UserSignatureInvalid |

**Passwords.** On RSA channels and on None, the secret is either in clear (allowed only inside a SignAndEncrypt channel), or RSA-OAEP encrypted for the server's RSA certificate with the token policy's algorithm URI: plain text `length (UInt32) | password | server nonce`, where length counts the password and the nonce; clients may pad after it. On None, the token policy is Basic256Sha256's (that is what fastua's endpoints advertise). On ECC channels the secret is always an **EccEncryptedSecret**: the client asks for an ephemeral server key by putting `ECDHPolicyUri` in the request's AdditionalHeader, the server answers with a signed key (`ECDHKey`) in the response's AdditionalHeader, and the client encrypts `nonce | password | padding | padding size` with keys derived from both ephemeral keys (label `opcua-secret`), then signs the whole token with its application key.

**X.509 users.** `userTokenSignature` over server certificate | server nonce with the policy's RSA algorithm, or the channel-bound data with four certificate hashes (server, server, client, client) for ECC, signed by a user key on the channel's curve.

### 1.4 CloseSession

Only from the session's channel (Bad_SecureChannelIdInvalid otherwise). The token becomes unknown: the next request with it gets Bad_SessionIdInvalid.

## 2. The Rust you need

### 2.1 `transpose`

```rust
let server_signature: Option<Vec<u8>> =
    channel_cert.map(|cert| sign_client_nonce(&security, pki, &cert, &req.client_nonce, &nonce)).transpose()?;
```

`map` gives `Option<Result<Vec<u8>, u32>>`; `transpose` turns it into `Result<Option<Vec<u8>>, u32>`, so `?` can return the error: no signature on None, the signature or an error otherwise.

### 2.2 A value used once

```rust
pub ecdh: Mutex<Option<crate::ecc::Ephemeral>>,              // in Session
let eph = s.ecdh.lock().unwrap_or_else(|e| e.into_inner()).take().ok_or(bad)?;
```

`take` leaves `None` behind: the ephemeral key serves one EccEncryptedSecret, and a second token encrypted for it is refused. With `Ephemeral::agree(self, ..)` of step 25, the type system and the mutex together guarantee single use.

### 2.3 Comparing secrets

`aws_lc_rs::constant_time::verify_slices_are_equal(a, b)` takes the same time wherever the slices differ. Use it for the nonce inside a decrypted secret: `==` would tell an attacker, by its timing, how many leading bytes were right.

## 3. Performance: what to expect

| Measure (`bench/step26.rs`, connect to activated session, loopback) | fastua, dev VM |
|---|---|
| no security | ~0.3 ms |
| Basic256Sha256 SignAndEncrypt | ~5 ms |
| ECC_nistP256_AesGcm | ~1.1 ms |
| ECC_curve25519_AesGcm | ~0.8 ms |
| ECC_nistP256_AesGcm with a user name and password | ~85 ms |

**Sessions are a connection cost.** Both columns include the client's work (key generation, signatures); on the server, an RSA session costs about four private-key operations (OpenSecureChannel decryption and signature, CreateSession signature, password decryption), an ECC one an ECDH, two signatures and one verification. Neither touches the per-request path, where step 22's ~33 ns Read is unchanged.

**The password check is slow on purpose.** PBKDF2-SHA256 with fastua's default iteration count takes ~80 ms: an attacker who steals the users file must pay that for every guess. `Users::authenticate` runs it for unknown users too, with a dummy hash, so that response times do not reveal which user names exist.

**Pre-encoded endpoints.** The CreateSession response includes every endpoint with its certificate (tens of kilobytes with every policy offered): fastua encodes that list once at start (`endpoints_encoded()`) and copies it.

## 4. The public items

The three service functions are `pub(super)`, called by step 22's `dispatch`. What the tests rely on is the wire behaviour of §1. The supporting items:

```rust
// src/services/mod.rs
pub struct RequestHeader { .., pub ecdh: bool, .. }   // set when the AdditionalHeader holds ("ECDHPolicyUri", ..)
// src/server.rs
pub struct Session { .., pub ecdh: Mutex<Option<crate::ecc::Ephemeral>>, .. }
pub const ANONYMOUS_POLICY_ID: &str = "anonymous"; pub const USERNAME_POLICY_ID: &str = "username";
pub const CERTIFICATE_POLICY_ID: &str = "certificate";
// src/users.rs (step 19): Users::load, authenticate, is_empty; hash_password
```

## 5. Tasks

### Task 26.1 — CreateSession ★★☆

**How to proceed:** decode the request into a struct (`read_application_uri` reads an ApplicationDescription and returns its URI; keep the raw description bytes for the session diagnostics of step 19). `check_channel`: on None, nothing to check (HTTPS adds its own rule at step 35); otherwise the three checks of §1.1, returning the channel's `CertInfo`. `revised_timeout`. A 32-byte nonce from `random_bytes`. `sign_client_nonce` per the table of §1.1 (`ecc_signature_data(security, first, certs, last)` builds the channel-bound data). `server.create_session(NewSession { .. })`. Then the response: `begin`, the ids, the timeout, the nonce, `certificate_for(policy)`, `endpoints_encoded()`, an empty software certificate array, the SignatureData (null on None), `max_message_size`.

**Pitfalls:** comparing the request's certificate with the channel's without first taking its leaf (a client may send its chain); signing with the RSA key on an ECC channel.

### Task 26.2 — ActivateSession ★★★

**How to proceed:** find the session (`session(ctx, h, false)`: not yet active is fine here). Decode the request: client signature (algorithm, bytes), software certificates (skip), locale ids (skip), the user token as a raw extension object (type id and body), user token signature. Refuse a channel whose policy, mode or client certificate differ from the session's. `verify_client_signature` per §1.2 (on RSA the algorithm must also be the policy's). `authenticate` (task 26.3). `bind`: store the channel id, `can_write`, the identity (`anonymous`, `user:<name>`, `x509:<thumbprint>`) and its history for the diagnostics, then `activated`. A new nonce, stored in the session and sent.

**Pitfalls:** checking the client signature against the **new** nonce (it signs the one the client last received); activating before the user token is checked.

### Task 26.3 — User tokens ★★★

**How to proceed:** `authenticate` dispatches on the token's type id (a null type id counts as anonymous). `user_name_login`: policy id `username`, users configured, then `decrypt_ecc_secret` on ECC channels, else `decrypt_secret`: no algorithm means clear text, refused unless SignAndEncrypt; the token policy's `asym_encryption_uri` means RSA-OAEP with the server key, then `length | secret | nonce` with the nonce compared in constant time and extra bytes ignored; any other algorithm is invalid. Then `users.authenticate`. `x509_login`: policy id `certificate`, `pki.validate_user` (Bad_IdentityTokenRejected on failure), then the signature of §1.3.

**Pitfalls:** `len < nonce.len()` underflowing the split; accepting an X.509 user on a curve other than the channel's; using `trust_all` for users (step 24: never).

### Task 26.4 — The EccEncryptedSecret ★★★

**How to proceed:** in `RequestHeader::decode`'s slow path, `requests_ecdh` scans an AdditionalParametersType (array of qualified name + variant) for `ECDHPolicyUri`. `write_ecdh_key`: on ECC channels when asked, a fresh `Ephemeral`, signed with the curve key, written as the response's AdditionalHeader (an AdditionalParametersType with `ECDHPolicyUri` = the policy URI and `ECDHKey` = an EphemeralKeyType {public key, signature}), replacing the null one `begin` wrote; keep the key in `session.ecdh`. Call it in both CreateSession and ActivateSession. `decrypt_ecc_secret`: take the key; read the header (type id `EccEncryptedSecret`, encoding 1, length, policy URI, certificate, signing time, key data length); verify the signature (last `signature_len` bytes) with the **channel's** client key; check the receiver key is the one taken; open the payload with `secret_keys(suite, sender, sender, receiver)` (`open(0, 0, header, ..)`) or `secret_cbc`; `unpack_ecc_secret` checks the nonce (constant time) and the padding (n bytes of value n, then n as UInt16).

**Pitfalls:** keeping the ephemeral key after a failed attempt (it must be gone either way: `take` first); trusting the certificate inside the token instead of the channel's.

### Task 26.5 — CloseSession ★☆☆

**How to proceed:** read `deleteSubscriptions`, refuse another channel, `server.remove_session(&token)`, clear the connection's current session, answer. Keeping the subscriptions for TransferSubscriptions comes with step 29; the audit events of CreateSession, ActivateSession and CloseSession with step 30.

### Validate

```sh
cargo course scratch check 26
```

### Measure

`cargo course scratch bench 26`. Then lower the PBKDF2 iteration count of one user in the users file and measure the last line again: what is the cost per iteration, and how many guesses per second per core would a stolen file allow?

### When you are done

Without the ChannelThumbprint in the ECC signatures, what could an attacker who sits between a client and two servers of the same organisation (one trusting the client, one trusting the attacker) do? (Answer in the solution.)

## 6. Next

Part 4, steps 27 to 29: the complete subscriptions of fastua: the engine (step 27), its services over the network (step 28), and subscriptions that outlive a session or a channel (step 29). A session's subscriptions then follow it when it moves to another channel.
