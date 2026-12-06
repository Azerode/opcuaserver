# Solution — Step 26, the session services over every policy

[Statement](../steps/26-session-services.md) · Reference code: fastua's [`services/session.rs`](../../../crates/fastua/src/services/session.rs). The quotes leave out the audit events (`audit_create_session`, the `session_event` calls: step 30) and the subscriptions that follow a session (`ctx.conn.drive`, `server.orphan`: step 29).

## Solution 26.1 — CreateSession

[`create_session`](../../../crates/fastua/src/services/session.rs#L171) · [`check_channel`](../../../crates/fastua/src/services/session.rs#L226) · [`revised_timeout`](../../../crates/fastua/src/services/session.rs#L262) · [`sign_client_nonce`](../../../crates/fastua/src/services/session.rs#L272) · [`ecc_signature_data`](../../../crates/fastua/src/services/session.rs#L320)

**Approach, step by step:**

1. Decode what the server uses (`CreateSessionRequest::decode`), keeping the raw ApplicationDescription for the diagnostics.
2. Check the request against the channel, compute the timeout and a nonce.
3. Sign (on secure channels), create the session in the server's table, answer.

```rust
pub(super) fn create_session(ctx: &mut Ctx, h: &RequestHeader, r: &mut Reader, w: &mut Writer) -> SResult {
    let req = CreateSessionRequest::decode(r).map_err(decode_err)?;
    let security = ctx.security.clone();
    let pki = ctx.server.pki();
    let channel_cert = check_channel(ctx, &req)?;
    let limits = ctx.server.limits();
    let timeout = revised_timeout(req.requested_timeout, limits);
    let mut nonce = vec![0u8; crypto::NONCE_LEN];
    random_bytes(&mut nonce);
    let server_signature =
        channel_cert.map(|cert| sign_client_nonce(&security, pki, &cert, &req.client_nonce, &nonce)).transpose()?;
    let session = ctx.server.create_session(NewSession {
        name: req.name,
        channel_id: ctx.channel_id,
        timeout_ms: timeout,
        security: security.clone(),
        server_nonce: nonce.clone(),
        client_nonce: req.client_nonce.clone(),
        diag: req.diag,
    })?;

    begin(w, ids::CREATE_SESSION_RESPONSE, h);
    write_ecdh_key(ctx, h, &session, w)?;
    w.node_id(&session.id);
    w.node_id(&session.token);
    w.f64(timeout);
    w.bytes(Some(&nonce));
    w.bytes(Some(pki.certificate_for(security.policy)));
    w.raw(ctx.server.endpoints_encoded());
    w.empty_array(); // serverSoftwareCertificates
    match &server_signature {
        Some(sig) => {
            // SecureChannelEnhancements: the algorithm is left empty.
            w.str((!security.policy.is_ecc()).then(|| security.policy.asym_signature_uri()));
            w.bytes(Some(sig));
        }
        None => {
            w.str(None);
            w.bytes(None);
        }
    }
    w.u32(limits.max_message_size);
    *ctx.session = Some(session);
    Ok(())
}

fn check_channel(ctx: &Ctx, req: &CreateSessionRequest) -> Result<Option<Arc<CertInfo>>, u32> {
    let security = ctx.security;
    if security.policy == Policy::None {
        // (step 35 adds the HTTPS client certificate rule here)
        return Ok(None);
    }
    let channel_cert = security.client_cert.as_ref().ok_or(status::BAD_SECURITY_CHECKS_FAILED)?;
    if req.client_cert.as_deref() != Some(&channel_cert.der[..])
        && leaf_certificate(req.client_cert.as_deref()).as_deref() != Some(&channel_cert.der[..])
    {
        return Err(status::BAD_SECURITY_CHECKS_FAILED);
    }
    if req.app_uri.is_none() || channel_cert.application_uri != req.app_uri {
        return Err(status::BAD_CERTIFICATE_URI_INVALID);
    }
    if req.client_nonce.len() < crypto::NONCE_LEN {
        return Err(BAD_NONCE_INVALID);
    }
    Ok(Some(channel_cert.clone()))
}

fn sign_client_nonce(security: &Security, pki: &Pki, channel_cert: &CertInfo, client_nonce: &[u8], nonce: &[u8])
    -> Result<Vec<u8>, u32> {
    match security.policy {
        Policy::Ecc(suite) => {
            let own = pki.ecc_own(suite.curve).ok_or(status::BAD_INTERNAL_ERROR)?;
            let data = if suite.is_aead() {
                ecc_signature_data(security, client_nonce, &[&own.cert_der, &channel_cert.der], nonce)?
            } else {
                [&channel_cert.der[..], client_nonce].concat()
            };
            own.key.sign(&data).map_err(|_| status::BAD_INTERNAL_ERROR)
        }
        p => {
            let mut data = channel_cert.der.clone();
            data.extend_from_slice(client_nonce);
            p.asym_sign(&pki.key.sign, &data).map_err(|_| status::BAD_INTERNAL_ERROR)
        }
    }
}

fn ecc_signature_data(security: &Security, first: &[u8], certs: &[&[u8]], last: &[u8]) -> Result<Vec<u8>, u32> {
    let suite = security.policy.ecc().ok_or(status::BAD_INTERNAL_ERROR)?;
    let tp = security.channel_thumbprint.as_deref().ok_or(status::BAD_SECURITY_CHECKS_FAILED)?;
    let mut data = Vec::with_capacity(tp.len() + first.len() + certs.len() * 48 + last.len());
    data.extend_from_slice(tp);
    data.extend_from_slice(first);
    for c in certs {
        data.extend_from_slice(&suite.certificate_hash(c));
    }
    data.extend_from_slice(last);
    Ok(data)
}
```

**How it works:** the session is created after every check and the signature, so a refused request leaves nothing in the session table. `ctx.security.clone()` copies the channel's `Security` into the session: ActivateSession compares against it later, even if the channel is gone. The checks compare certificates as DER bytes, and `leaf_certificate` (`split_chain(..)[0]`) covers clients that send their chain. `write_ecdh_key` runs right after `begin`, while the null AdditionalHeader is still the last thing in the buffer (task 26.4). The endpoint list is copied pre-encoded: the response is mostly a `memcpy`.

**Common mistakes:** returning the session's `id` where the token belongs (the token is the secret the client must present; the id is public, visible in the diagnostics); an algorithm URI on ECC signatures (clients following the SecureChannelEnhancements expect none).

## Solution 26.2 — ActivateSession

[`activate_session_inner`](../../../crates/fastua/src/services/session.rs#L422) · [`verify_client_signature`](../../../crates/fastua/src/services/session.rs#L452) · [`bind`](../../../crates/fastua/src/services/session.rs#L572)

```rust
fn activate_session_inner(ctx: &mut Ctx, h: &RequestHeader, r: &mut Reader, w: &mut Writer) -> SResult {
    let s = session(ctx, h, false)?;
    let req = ActivateSessionRequest::decode(r).map_err(decode_err)?;
    let pki = ctx.server.pki();
    let nonce = s.server_nonce.lock().unwrap_or_else(|e| e.into_inner()).clone();

    let same_cert =
        s.security.client_cert.as_ref().map(|c| &c.der) == ctx.security.client_cert.as_ref().map(|c| &c.der);
    if s.security.policy != ctx.security.policy || s.security.mode != ctx.security.mode || !same_cert {
        return Err(status::BAD_SECURITY_CHECKS_FAILED);
    }
    verify_client_signature(ctx, pki, &s, &req, &nonce)?;
    let (access, identity) = authenticate(ctx, pki, &s, &req, &nonce)?;
    bind(ctx, &s, access, identity);

    let mut nonce = vec![0u8; crypto::NONCE_LEN];
    random_bytes(&mut nonce);
    *s.server_nonce.lock().unwrap_or_else(|e| e.into_inner()) = nonce.clone();
    begin(w, ids::ACTIVATE_SESSION_RESPONSE, h);
    write_ecdh_key(ctx, h, &s, w)?;
    w.bytes(Some(&nonce));
    w.empty_array(); // results
    w.empty_array(); // diagnosticInfos
    Ok(())
}

fn verify_client_signature(ctx: &Ctx, pki: &Pki, s: &Session, req: &ActivateSessionRequest, nonce: &[u8]) -> SResult {
    let Some(cert) = ctx.security.client_cert.as_ref().filter(|_| !ctx.security.https) else { return Ok(()) };
    let ok = match ctx.security.policy {
        Policy::Ecc(suite) => {
            let own = &pki.ecc_own(suite.curve).ok_or(status::BAD_INTERNAL_ERROR)?.cert_der;
            let data = if suite.is_aead() {
                ecc_signature_data(ctx.security, nonce, &[own, own, &cert.der], &s.client_nonce)?
            } else {
                [&own[..], nonce].concat()
            };
            suite.verify(&cert.rsa_public_key, &data, &req.client_sig).is_ok()
        }
        policy => {
            let mut data = pki.cert_der.clone();
            data.extend_from_slice(nonce);
            req.client_alg.as_deref() == Some(policy.asym_signature_uri())
                && policy.asym_verify(&cert.rsa_public_key, &data, &req.client_sig).is_ok()
        }
    };
    if ok { Ok(()) } else { Err(BAD_APPLICATION_SIGNATURE_INVALID) }
}

fn bind(ctx: &mut Ctx, s: &Arc<Session>, access: Access, identity: Arc<str>) {
    s.channel_id.store(ctx.channel_id, Ordering::Release);
    s.can_write.store(access.can_write(), Ordering::Release);
    {
        let mut history = s.diag.identities.lock().unwrap_or_else(|e| e.into_inner());
        if history.len() < 16 && history.last() != Some(&identity) {
            history.push(identity.clone());
        }
    }
    *s.identity.lock().unwrap_or_else(|e| e.into_inner()) = identity;
    s.activated.store(true, Ordering::Release);
    // step 29: if the session has subscriptions, ctx.conn.drive(s) moves them to this channel
}
```

**How it works:**

- **Moving a session.** `session(ctx, h, false)` finds the session by its token on any channel (the server's table is shared). The security check makes moving safe: only a channel with the same certificate, so the same application, can take it. `bind` then stores the new channel id; requests on the old channel fail the `channel_id` check in `session_ref` with Bad_SecureChannelIdInvalid.
- **Order of the stores.** `activated` is stored last with `Release`: a request on another thread that sees `activated == true` (`Acquire` in `session_ref`) also sees the channel id and the write permission written before it.
- **The nonce.** The client signs the nonce it last received; the server reads it before checking and replaces it only on success. A failed attempt keeps the old one, so a client can retry; a successful one consumes it, so a recorded request cannot be replayed.
- **The data the ECC signature covers.** The server certificate's hash appears twice, as the SecureChannelEnhancements lay the data out (Part 6 §6.8); with one certificate per curve, both hashes are the same in fastua.

**Common mistakes:** replacing the nonce before verifying (a failed activation then forces the client to recreate the session); `Relaxed` on `activated`.

## Solution 26.3 — User tokens

[`authenticate`](../../../crates/fastua/src/services/session.rs#L482) · [`user_name_login`](../../../crates/fastua/src/services/session.rs#L501) · [`decrypt_secret`](../../../crates/fastua/src/services/session.rs#L343) · [`x509_login`](../../../crates/fastua/src/services/session.rs#L527) · [`token_policy`](../../../crates/fastua/src/services/session.rs#L335)

```rust
fn authenticate(ctx: &Ctx, pki: &Pki, s: &Session, req: &ActivateSessionRequest, nonce: &[u8])
    -> Result<(Access, Arc<str>), u32> {
    let body = &mut Reader::new(&req.token_body);
    match req.token_type.as_ns0() {
        Some(0) | Some(ids::ANONYMOUS_IDENTITY_TOKEN_ENCODING) => {
            Ok((ctx.server.config.anonymous.ok_or(status::BAD_IDENTITY_TOKEN_REJECTED)?, Arc::from("anonymous")))
        }
        Some(ids::USERNAME_IDENTITY_TOKEN_ENCODING) => user_name_login(ctx, s, body, nonce),
        Some(ids::X509_IDENTITY_TOKEN_ENCODING) => x509_login(ctx, pki, s, req, body, nonce),
        _ => Err(status::BAD_IDENTITY_TOKEN_INVALID),
    }
}

fn decrypt_secret(ctx: &Ctx, data: &[u8], algorithm: Option<&str>, nonce: &[u8]) -> Result<Vec<u8>, u32> {
    let policy = token_policy(ctx); // the channel's, or Basic256Sha256 on None
    let plain = match algorithm.filter(|a| !a.is_empty()) {
        None => {
            if ctx.security.mode != Mode::SignAndEncrypt {
                return Err(status::BAD_IDENTITY_TOKEN_INVALID);
            }
            return Ok(data.to_vec());
        }
        Some(a) if a == policy.asym_encryption_uri() => {
            let mut out = Vec::new();
            policy
                .asym_decrypt(&ctx.server.pki().key.decrypt, data, &mut out)
                .map_err(|_| status::BAD_IDENTITY_TOKEN_INVALID)?;
            out
        }
        Some(_) => return Err(status::BAD_IDENTITY_TOKEN_INVALID),
    };
    if plain.len() < 4 {
        return Err(status::BAD_IDENTITY_TOKEN_INVALID);
    }
    let len = u32::from_le_bytes(plain[..4].try_into().unwrap()) as usize;
    if len > plain.len() - 4 || len < nonce.len() {
        return Err(status::BAD_IDENTITY_TOKEN_INVALID);
    }
    let (secret, tail) = plain[4..4 + len].split_at(len - nonce.len());
    if aws_lc_rs::constant_time::verify_slices_are_equal(tail, nonce).is_err() {
        return Err(status::BAD_IDENTITY_TOKEN_INVALID);
    }
    Ok(secret.to_vec())
}
```

`user_name_login` reads the token (policy id, user name, password bytes, algorithm), requires the policy id `username` and a users file, calls `decrypt_ecc_secret` on ECC channels and `decrypt_secret` otherwise, then `users.authenticate`. `x509_login` reads the policy id `certificate` and the certificate, validates it with `pki.validate_user` (any failure becomes Bad_IdentityTokenRejected, the reason is logged), then checks `userTokenSignature`: RSA over own certificate | nonce with the policy's algorithm, or on ECC the channel-bound data over `[own, own, client, client]` with the user key on the channel's curve; the identity is `x509:<thumbprint>` and the rights are `config.x509_users`.

**How it works:** the decrypted secret is checked in the order that leaks least: format, then the nonce in constant time, then the password through PBKDF2. Extra bytes after `len` are padding some stacks add to hide the password's length. A token encrypted for an old nonce fails even with the right password: a recorded ActivateSession cannot be replayed.

**Common mistakes:** `plain[4..4 + len]` before checking `len` (a hostile length panics the connection thread); Bad_UserAccessDenied for a malformed token (that code means "wrong credentials", the client then asks the user to type them again).

## Solution 26.4 — The EccEncryptedSecret

[`requests_ecdh`](../../../crates/fastua/src/services/mod.rs#L115) · [`write_ecdh_key`](../../../crates/fastua/src/services/session.rs#L19) · [`decrypt_ecc_secret`](../../../crates/fastua/src/services/session.rs#L58) · [`unpack_ecc_secret`](../../../crates/fastua/src/services/session.rs#L114)

```rust
fn decrypt_ecc_secret(ctx: &Ctx, s: &Session, data: &[u8], nonce: &[u8]) -> Result<Vec<u8>, u32> {
    let bad = status::BAD_IDENTITY_TOKEN_INVALID;
    let suite = ctx.security.policy.ecc().ok_or(bad)?;
    let client = ctx.security.client_cert.as_ref().ok_or(status::BAD_SECURITY_CHECKS_FAILED)?;
    let eph = s.ecdh.lock().unwrap_or_else(|e| e.into_inner()).take().ok_or(bad)?;
    let mut r = Reader::new(data);
    let (ty, enc, end, uri, key_len) = read_ecc_secret_header(&mut r).map_err(|_| bad)?;
    if ty.as_ns0() != Some(ids::ECC_ENCRYPTED_SECRET) || enc != 1 || uri.as_deref() != Some(suite.uri()) {
        return Err(bad);
    }
    let sig_len = suite.signature_len();
    let tag_len = if suite.is_aead() { crate::ecc::TAG_LEN } else { 0 };
    if end != data.len() || end < r.position() + sig_len + tag_len {
        return Err(bad);
    }
    let signed = end - sig_len;
    suite.verify(&client.rsa_public_key, &data[..signed], &data[signed..]).map_err(|_| bad)?;
    let keys_at = r.position();
    let sender = r.bytes().map_err(|_| bad)?.unwrap_or(&[]);
    let receiver = r.bytes().map_err(|_| bad)?.unwrap_or(&[]);
    let payload_at = r.position();
    if payload_at - keys_at != key_len as usize || payload_at + tag_len > signed {
        return Err(bad);
    }
    if receiver != eph.public.as_slice() {
        return Err(bad);
    }
    let tag_at = signed - tag_len;
    let mut plain = data[payload_at..tag_at].to_vec();
    if suite.is_aead() {
        let keys = eph.secret_keys(suite, sender, sender, receiver).map_err(|_| bad)?;
        keys.open(0, 0, &data[..payload_at], &mut plain, &data[tag_at..signed]).map_err(|_| bad)?;
    } else {
        let cbc = eph.secret_cbc(suite, sender, sender, receiver).map_err(|_| bad)?;
        cbc.decrypt(&mut plain).map_err(|_| bad)?;
    }
    unpack_ecc_secret(&plain, nonce)
}
```

`write_ecdh_key` builds the AdditionalParametersType `{ ECDHPolicyUri: String, ECDHKey: EphemeralKeyType { publicKey, signature } }` in a separate buffer, removes the three bytes of the null AdditionalHeader that `begin` wrote last (`w.buf.split_off(end)`), appends the new one, and stores the key in `s.ecdh`. `unpack_ecc_secret` reads `nonce | secret`, compares the nonce in constant time, then checks that the bytes before the final UInt16 `n` are `n` bytes of value `n`.

**How it works:** every check that needs no private-key work comes first: the header, the lengths, then the signature with the **channel's** client key (the certificate inside the token is ignored: a token signed by another application is refused). Only then the ECDH. The header up to the payload is the AEAD's additional data, so its fields cannot be changed without breaking the tag. The key is taken before anything can fail: whatever happens, it served once.

**Common mistakes:** `secret_keys(suite, sender, receiver, sender)` (the sender's nonce comes first, as in step 25's HKDF); replacing the AdditionalHeader somewhere other than right after `begin` (the three null bytes are then no longer the end of the buffer).

## Solution 26.5 — CloseSession

[`close_session`](../../../crates/fastua/src/services/session.rs#L589)

```rust
pub(super) fn close_session(ctx: &mut Ctx, h: &RequestHeader, r: &mut Reader, w: &mut Writer) -> SResult {
    let s = session(ctx, h, false)?;
    let _delete_subscriptions = r.bool().map_err(decode_err)?; // step 29 keeps them for TransferSubscriptions
    if s.channel_id.load(Ordering::Acquire) != ctx.channel_id {
        return Err(status::BAD_SECURE_CHANNEL_ID_INVALID);
    }
    ctx.server.remove_session(&s.token);
    *ctx.session = None;
    begin(w, ids::CLOSE_SESSION_RESPONSE, h);
    Ok(())
}
```

**How it works:** `remove_session` marks the session closed and takes it out of the table; a connection that still holds an `Arc<Session>` sees `closed` in `session_ref` and answers Bad_SessionIdInvalid.

## When you are done — the answer

The attacker relays the client's OpenSecureChannel to the server that trusts the attacker (an RSA-style session signature covers only certificates and nonces, all of which the attacker can see), opens its own channel to the server that trusts the client, and forwards the client's CreateSession and ActivateSession to it. Without channel binding, the client's ActivateSession signature (over server certificate | server nonce) is valid on any channel to that server: the attacker's channel ends up with a session activated by the client's proof of identity. With the ChannelThumbprint in the signed data, the signature is valid only on the channel whose OpenSecureChannel produced that thumbprint, the client's own: on the attacker's channel it fails. That is the gap the ECC policies close; for passwords, the RSA policies rely on encryption instead, which is why a clear password is accepted inside a SignAndEncrypt channel only.

## Going further

- Main course: [module 8](../../modules/08-security-ecc.md), exercises 8.6 (channel-bound signature data), 8.7 (EccEncryptedSecret), 8.10 (CreateSession) and 8.11 (ActivateSession); [module 5](../../modules/05-sessions.md) for the session table.
- Connect UaExpert (or any OPC UA client) to your server with an X.509 user certificate: find it in `pki/users/rejected/certs`, move it to `pki/users/trusted/certs`, log in again.
- Measure the server side alone: wrap `create_session` and `activate_session` in timers and log them for each policy; compare with the client-side numbers of `bench/step26.rs`.
