# Solutions — Module 8, security: elliptic curve policies

[Statements](../modules/08-security-ecc.md) · `cargo course solution <id>` prints the reference code.

## Solution 8.1

**Ephemeral key agreement** · [`Ephemeral::generate`](../../crates/fastua/src/ecc.rs#L251), [`Ephemeral::agree`](../../crates/fastua/src/ecc.rs#L260)

**Approach, step by step:**

1. `generate`: create the private key for the suite's algorithm, compute its public key, drop the leading 0x04 for NIST curves, keep both (the public bytes become the server nonce).
2. `agree`: check the nonce length, rebuild the point (0x04 in front for NIST curves), wrap it as `UnparsedPublicKey`, call `agree_ephemeral` and copy the shared secret out.

```rust
pub fn generate(suite: Suite) -> CResult<Ephemeral> {
    let key = agreement::EphemeralPrivateKey::generate(suite.agreement(), &rand::SystemRandom::new())?;
    let pk = key.compute_public_key()?;
    let bytes = pk.as_ref();
    let public = if suite.is_ec() { bytes[1..].to_vec() } else { bytes.to_vec() };
    Ok(Ephemeral { key, public })
}

pub fn agree(self, suite: Suite, peer_nonce: &[u8]) -> CResult<Vec<u8>> {
    if peer_nonce.len() != suite.nonce_len() {
        return Err(CryptoError);
    }
    let mut point = Vec::with_capacity(peer_nonce.len() + 1);
    if suite.is_ec() {
        point.push(0x04);
    }
    point.extend_from_slice(peer_nonce);
    let peer = agreement::UnparsedPublicKey::new(suite.agreement(), &point);
    agreement::agree_ephemeral(self.key, peer, CryptoError, |s| Ok(s.to_vec()))
}
```

How it works:

- aws-lc encodes a NIST public key as an uncompressed SEC1 point, `04 | x | y`. OPC UA sends `x | y` only, so `generate` drops the first byte and `agree` restores it. An X25519 key is already the raw 32 bytes.
- The length check comes first: it gives a clean error for a short or long nonce before aws-lc parses anything. aws-lc then checks that the point is **on the curve** (`rejects_bad_peer_keys` sends 64 bytes of `0x01`, which is not a point). Skipping that check enables invalid-curve attacks, which can leak the private key bit by bit; that is one reason to use a library's agreement API rather than raw point multiplication.
- `agree_ephemeral` consumes the private key, and so does `agree(self, …)`. The compiler forbids using one ephemeral key for two agreements: the property that makes the keys "ephemeral" is enforced, not just documented.
- The last argument of `agree_ephemeral` is a closure that receives the shared secret and copies it out. The secret is 32 bytes for P-256 and X25519, 48 for P-384 (`secret_len`, checked by the test).
- On the channel, a failed agreement is reported as `BadNonceInvalid`: the client's nonce **is** its public key.

**Common mistakes:**

- Reusing the ephemeral key for a second agreement: `agree` takes `self` by value, the key is consumed, as the protocol intends.

## Solution 8.2

**HKDF as Part 6 lays it out** · [`derive`](../../crates/fastua/src/ecc.rs#L295)

**Approach, step by step:**

1. Build the buffer: L as 2 little-endian bytes, the label, the sender nonce, the receiver nonce.
2. Extract with that buffer as salt; expand with the same buffer as info and length L.
3. Return the L bytes.

```rust
pub fn derive(suite: Suite, ikm: &[u8], label: &[u8], sender: &[u8], receiver: &[u8], len: usize) -> Vec<u8> {
    let mut salt = Vec::with_capacity(2 + label.len() + sender.len() + receiver.len());
    salt.extend_from_slice(&(len as u16).to_le_bytes());
    salt.extend_from_slice(label);
    salt.extend_from_slice(sender);
    salt.extend_from_slice(receiver);
    struct Len(usize);
    impl hkdf::KeyType for Len {
        fn len(&self) -> usize {
            self.0
        }
    }
    let prk = hkdf::Salt::new(suite.hkdf(), &salt).extract(ikm);
    let mut out = vec![0u8; len];
    prk.expand(&[&salt], Len(len)).and_then(|okm| okm.fill(&mut out)).expect("HKDF length within limits");
    out
}
```

How it works:

- HKDF has two steps: **Extract** turns the input keying material and a salt into a pseudo-random key (one HMAC), **Expand** stretches it to `len` bytes with an "info" string (one HMAC per output block). Part 6 uses the same byte string as salt and info.
- The length L is part of the salt: deriving 16 bytes and deriving 48 bytes give unrelated outputs, not prefixes of each other. `legacy_keys_roundtrip` checks exactly that for the Sign-mode keys (L = signing key only) against the SignAndEncrypt ones. A client that computed L for the wrong mode would get other keys and fail the first signature.
- The sender nonce comes first. With the labels, that makes the four inputs of the two directions all different.
- `expect` is safe: HKDF-Expand can produce up to 255 hash blocks (8 160 bytes with SHA-256), and the longest material here is 48 + 32 + 16 bytes.
- `hkdf_rfc5869_case1` checks the aws-lc primitive with RFC 5869's first vector, then recomputes `derive` by hand with a literal salt `30 00 "opcua-serverSC"`, which pins down the layout (little-endian L, then label, sender, receiver).

**Common mistakes:**

- Passing the label with a trailing NUL or another case: it is exactly `opcua-client` or `opcua-server`.

## Solution 8.3

**Channel keys with IKM chaining** · [`EccKeys::derive`](../../crates/fastua/src/ecc.rs#L373), [`LegacyKeys::derive`](../../crates/fastua/src/ecc.rs#L500)

**Approach, step by step:**

1. `EccKeys::derive`: check lengths, XOR the secret into `ikm`; derive the server's material (label `opcua-server`, server nonce first) and the client's (label `opcua-client`, client nonce first); cut each into key and IV and build the two `AeadKeys`.
2. `LegacyKeys::derive`: refuse AEAD suites; derive from the secret with the right length (signing key, plus key and IV when encrypting); build the two `CbcKeys`.

```rust
// EccKeys
pub fn derive(suite: Suite, ikm: &mut [u8], secret: &[u8], client_nonce: &[u8], server_nonce: &[u8]) -> CResult<EccKeys> {
    if ikm.len() != secret.len() {
        return Err(CryptoError);
    }
    for (a, b) in ikm.iter_mut().zip(secret) {
        *a ^= b;
    }
    let len = suite.sym_key_len() + IV_LEN;
    let local = derive(suite, ikm, b"opcua-server", server_nonce, client_nonce, len);
    let remote = derive(suite, ikm, b"opcua-client", client_nonce, server_nonce, len);
    Ok(EccKeys { remote: AeadKeys::new(suite, &remote)?, local: AeadKeys::new(suite, &local)? })
}

// LegacyKeys
pub fn derive(suite: Suite, secret: &[u8], client_nonce: &[u8], server_nonce: &[u8], encrypt: bool) -> CResult<LegacyKeys> {
    if suite.is_aead() {
        return Err(CryptoError);
    }
    let s = suite.sym_signature_len();
    let len = if encrypt { s + suite.sym_key_len() + CBC_BLOCK } else { s };
    let local = derive(suite, secret, b"opcua-server", server_nonce, client_nonce, len);
    let remote = derive(suite, secret, b"opcua-client", client_nonce, server_nonce, len);
    Ok(LegacyKeys { remote: CbcKeys::new(suite, &remote)?, local: CbcKeys::new(suite, &local)? })
}
```

How it works:

- **IKM chaining.** `ikm` is the channel's accumulator, passed by `&mut` so the new value is kept for the next renewal. The caller (`Connection::derive_keys`) starts from zeros for a new channel and from `Channel::ikm` for a renewal. After the first exchange `IKM = secret₁`; after the next one `IKM = secret₁ ⊕ secret₂`, and so on.
- The test checks the chaining with a trick: deriving twice with the **same** secret XORs it in and then out again, so the IKM returns to zero and differs from the first value. With real renewals the secrets differ and the IKM never repeats.
- **Directions.** The server's own keys (`local`) use the label `opcua-server` and its nonce as sender; the client's (`remote`) the label `opcua-client` and the client nonce first. `both_sides_agree_and_roundtrip` derives the client's sending keys independently and checks that `remote` opens what they sealed while `local` does not.
- Each AEAD half is a key (16 or 32 bytes) and a 12-byte IV. `AeadKeys::new` refuses a non-AEAD suite, so a deprecated suite cannot reach the AEAD path by mistake.
- **Deprecated policies.** No IKM: each exchange derives from its own secret. The layout is the RSA one (signing key, encryption key, IV) with HMAC-SHA256 or SHA-384 signing keys of 32 or 48 bytes. In Sign mode only the signing key is derived, and because L is in the salt, it is **not** the first bytes of the SignAndEncrypt material. `CbcKeys::new` creates the AES part only when the material is longer than the signing key.

**Common mistakes:**

- Deriving the encryption key in Sign mode for the deprecated policies: the length must not include it, or the client's keys differ.

## Solution 8.4

**Per-message nonce, seal and open** · [`AeadKeys::nonce`](../../crates/fastua/src/ecc.rs#L334), [`AeadKeys::seal`](../../crates/fastua/src/ecc.rs#L348), [`AeadKeys::open`](../../crates/fastua/src/ecc.rs#L355)

**Approach, step by step:**

1. `nonce`: copy the base IV, XOR the token into bytes 0-3 and `prev_seq` into 4-7.
2. `seal`: encrypt `data` in place with `aad`, return the tag.
3. `open`: decrypt `data` in place after checking `tag`; any failure is an error.

```rust
fn nonce(&self, token: u32, prev_seq: u32) -> aead::Nonce {
    let mut iv = self.iv;
    for (b, x) in iv[..4].iter_mut().zip(token.to_le_bytes()) {
        *b ^= x;
    }
    for (b, x) in iv[4..8].iter_mut().zip(prev_seq.to_le_bytes()) {
        *b ^= x;
    }
    aead::Nonce::assume_unique_for_key(iv)
}

pub fn seal(&self, token: u32, prev_seq: u32, aad: &[u8], data: &mut [u8]) -> CResult<[u8; TAG_LEN]> {
    let tag = self.key.seal_in_place_separate_tag(self.nonce(token, prev_seq), aead::Aad::from(aad), data)?;
    tag.as_ref().try_into().map_err(|_| CryptoError)
}

pub fn open(&self, token: u32, prev_seq: u32, aad: &[u8], data: &mut [u8], tag: &[u8]) -> CResult<()> {
    self.key.open_in_place_separate_tag(self.nonce(token, prev_seq), aead::Aad::from(aad), tag, data)?;
    Ok(())
}
```

How it works:

- **Why the nonce must be unique.** AES-GCM and ChaCha20-Poly1305 are stream ciphers with a one-time authenticator: two messages encrypted with the same key and nonce reveal the XOR of their plain texts and allow forging tags. The keys change with every token, and within a token the sequence number of a direction never repeats (module 2 refuses a sequence number that is not exactly the previous one plus one, and a token lives far shorter than the 2³² chunks a wrap would take), so `(token, prev_seq)` is unique per key. `assume_unique_for_key` is aws-lc's way of making the caller state that promise.
- **Previous sequence number.** The sender uses `seq − 1` (`finish_chunk`), the receiver the last number it accepted (`last_client_seq`). They agree only if no chunk was lost, duplicated or reordered: any of those makes the tag check fail, before the sequence check of `accept` even runs.
- **In place, tag apart.** `seal_in_place_separate_tag` encrypts the chunk where it sits in the send buffer and returns the 16-byte tag, which `finish_chunk` appends. `open_in_place_separate_tag` takes the tag from the end of `rx`. No copy of the payload is made.
- **Sign mode.** `data` is empty and `aad` is the whole chunk: the tag then works as a MAC. The test does this with `b"whole message"`.
- The test also checks that a different sequence number, a one-byte change in the AAD, or the wrong direction's key all fail.

**Common mistakes:**

- Calling `open_in_place` (tag appended) instead of the separate-tag form: the tag is not contiguous with the data in fastua's buffers.

## Solution 8.5

**Checking an ECC OpenSecureChannel** · [`Connection::unprotect_ecc`](../../crates/fastua/src/channel.rs#L583)

**Approach, step by step:**

1. Certificate present and valid; key on the suite's curve (`BadSecurityPolicyRejected` otherwise); thumbprint of our certificate for that curve; same certificate on renewal.
2. Split the signature off the end (its length comes from the suite) and verify it over the header and everything before it.
3. Return the plain text, the certificate and the signature.

```rust
let pki = self.server.pki();
let own = pki.ecc_own(suite.curve).ok_or(checks_failed("no certificate for the curve"))?;
let cert = sender_cert.filter(|c| !c.is_empty()).ok_or(checks_failed("missing client certificate"))?;
let info = pki.validate_application(cert).map_err(|code| {
    crate::log!("client certificate rejected (0x{code:08X})");
    Fatal::Protocol(code, "client certificate rejected")
})?;
if info.curve != Some(suite.curve) {
    return Err(Fatal::Protocol(status::BAD_SECURITY_POLICY_REJECTED, "client key not on the policy curve"));
}
if thumbprint != Some(&own.thumbprint[..]) {
    return Err(checks_failed("receiver certificate thumbprint mismatch"));
}
if let Some(ch) = &self.channel {
    if ch.security.client_cert.as_ref().map(|c| &c.der) != Some(&info.der) {
        return Err(checks_failed("certificate changed on renew"));
    }
}
let sig_len = suite.signature_len();
let end = rx.len().checked_sub(sig_len).filter(|&e| e >= asym_end + 8).ok_or(checks_failed("message too short"))?;
let mut signed = Vec::with_capacity(8 + end);
signed.extend_from_slice(&self.hdr);
signed.extend_from_slice(&rx[..end]);
suite.verify(&info.rsa_public_key, &signed, &rx[end..]).map_err(|_| checks_failed("signature invalid"))?;
Ok((rx[asym_end..end].to_vec(), Arc::new(info), rx[end..].to_vec()))
```

How it works:

- The same order as exercise 7.6: certificate checks and comparisons before the signature verification, which is the only costly step (no private-key operation at all on the receiving side).
- **The curve check.** An RSA certificate, or a P-256 certificate on a P-384 policy, is refused with `BadSecurityPolicyRejected`: the policy fixes the signature algorithm, and `inspect` records the curve of the key (`CertInfo::curve`).
- **One certificate per curve.** The client encrypts nothing but must name the server certificate it trusts: the thumbprint is compared with the certificate of the policy's curve, not the RSA one.
- **The signature** has a fixed length per suite (raw `r | s` or Ed25519), so the end of the signed part is known without parsing the body. `checked_sub` and the `asym_end + 8` floor (room for a sequence header) turn a short chunk into an error rather than a panic.
- `CertInfo::rsa_public_key` holds the SubjectPublicKey bits whatever the algorithm (the name is historical): for ECDSA the uncompressed point, for Ed25519 the 32-byte key, which is what `Suite::verify` expects.
- **The returned signature.** For the first exchange on an AEAD policy, `send_open_response` signs its response followed by this request signature, and stores its own signature as the channel's ChannelThumbprint (§1.5).
- The padding byte stays at the end of the plain text: `decode_open_request` decodes the request and never looks past it.

**Common mistakes:**

- Stripping the padding byte: not needed, the statement says it can stay.

## Solution 8.6

**Channel-bound signature data** · [`ecc_signature_data`](../../crates/fastua/src/services/session.rs#L320)

**Approach, step by step:**

1. Take the thumbprint or fail.
2. Concatenate: thumbprint, `first`, the hash of each certificate in order, `last`.

```rust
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

How it works:

- The ChannelThumbprint is the server's signature of the first OpenSecureChannel response; it exists only on AEAD ECC channels. A session signature that includes it cannot be replayed on another channel, even by someone who captured it.
- Certificates are included by hash (SHA-256, or SHA-384 for P-384, `certificate_hash`), not in full: shorter data to sign, same binding. The capacity reserves 48 bytes per hash, the largest case.
- The callers decide what is signed. CreateSession's server signature: `clientNonce` first, the server and client certificates, `serverNonce` last. ActivateSession's client signature and user-token signature use the server nonce first and the client nonce last, with their own certificate lists (see the three calls in `services/session.rs`). Getting the order or a certificate wrong on either side gives `BadApplicationSignatureInvalid` or `BadUserSignatureInvalid`.
- The deprecated policies do not call it: they sign `certificate | nonce` like the RSA policies.

**Common mistakes:**

- Concatenating the certificates themselves instead of their hashes.

## Solution 8.7

**EccEncryptedSecret** · [`decrypt_ecc_secret`](../../crates/fastua/src/services/session.rs#L58)

**Approach, step by step:**

1. Parse the header (`read_ecc_secret_header`), then check the ExtensionObject type, encoding and policy URI.
2. Verify the signature with the client's certificate and check the receiver key is the one the server issued.
3. Derive the keys with `secret_keys`, open (AEAD) or decrypt (CBC) the payload.
4. `unpack_ecc_secret`: check the nonce, then the padding, and return the secret.

```rust
fn decrypt_ecc_secret(ctx: &Ctx, s: &Session, data: &[u8], nonce: &[u8]) -> Result<Vec<u8>, u32> {
    let bad = status::BAD_IDENTITY_TOKEN_INVALID;
    let suite = ctx.security.policy.ecc().ok_or(bad)?;
    let client = ctx.security.client_cert.as_ref().ok_or(status::BAD_SECURITY_CHECKS_FAILED)?;
    // The ephemeral key is good for one secret.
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

fn read_ecc_secret_header(r: &mut Reader) -> DResult<(NodeId, u8, usize, Option<String>, u16)> {
    let ty = r.node_id()?;
    let enc = r.u8()?;
    // Length counts the bytes after itself.
    let end = r.u32()? as usize + r.position();
    let uri = r.str()?.map(str::to_string);
    r.bytes()?; // certificate: the channel's, checked by the signature
    r.i64()?; // signingTime
    let key_len = r.u16()?;
    Ok((ty, enc, end, uri, key_len))
}

fn unpack_ecc_secret(plain: &[u8], nonce: &[u8]) -> Result<Vec<u8>, u32> {
    let bad = status::BAD_IDENTITY_TOKEN_INVALID;
    let mut p = Reader::new(plain);
    let got_nonce = p.bytes().map_err(|_| bad)?.unwrap_or(&[]);
    if aws_lc_rs::constant_time::verify_slices_are_equal(got_nonce, nonce).is_err() {
        return Err(status::BAD_SECURITY_CHECKS_FAILED);
    }
    let secret = p.bytes().map_err(|_| bad)?.unwrap_or(&[]).to_vec();
    let pad_at = p.position();
    let n = plain.len().checked_sub(2).filter(|&n| n >= pad_at).ok_or(bad)?;
    let size = u16::from_le_bytes([plain[n], plain[n + 1]]) as usize;
    if n - pad_at != size || plain[pad_at..n].iter().any(|&b| b != size as u8) {
        return Err(bad);
    }
    Ok(secret)
}
```

How it works:

- **One key, one secret.** `take()` removes the ephemeral key from the session before anything is checked: whether this secret is accepted or not, the key cannot be used again, and the client must ask for a new one. A failed guess costs the attacker the key.
- **Header.** The `length` field counts the bytes after itself, hence `+ r.position()`; it must reach exactly the end of `data`. The encoding byte must be 1 (binary body). The policy URI must be the channel's: a secret made for another policy is refused rather than decrypted with the wrong algorithms.
- **Signature first.** The client signs everything before its signature with its **application** key, the same certificate as the channel (`client.rsa_public_key`). The signature is checked before decryption, so a forged secret costs one verification and no key agreement.
- **Key data.** The sender key is the client's ephemeral key; the receiver key must be the one the server issued. Its length must equal `key_len` from the header, which ties the header to what follows.
- **Decryption.** `secret_keys` runs the ECDH with the client's ephemeral key, then HKDF with the label `opcua-secret`, the client key as sender and the server key as receiver. The AEAD nonce is the IV unmasked (token 0, sequence 0: this key is used once), and the AAD is everything before the payload, so the header and keys cannot be swapped. The deprecated policies use AES-CBC without a tag; their integrity comes from the signature alone.
- **Payload.** `serverNonce | secret | padding | paddingSize(UInt16)`. The nonce must be the one the server sent with its last response (CreateSession or ActivateSession): a secret captured from an earlier session or activation is useless. It is compared in constant time and is the only failure reported with its own code, `BadSecurityChecksFailed`.
- **Padding.** `n` bytes of value `n` (low byte) followed by `n` as a UInt16. The check runs on bytes that the tag or the signature already authenticated, so it does not act as a padding oracle.
- `ecc_user_name_login` logs in with `operator` / `s3cret` on every ECC policy and mode, and checks that a wrong password and anonymous login are refused.

**Common mistakes:**

- Checking the padding before decrypting: the padding is inside the encrypted payload.

## Solution 8.8

**Opening and renewing a secure channel** · [`Connection::open_channel_inner`](../../crates/fastua/src/channel.rs#L623), [`Connection::unprotect_open`](../../crates/fastua/src/channel.rs#L647), [`Connection::derive_keys`](../../crates/fastua/src/channel.rs#L721), [`Connection::issue_token`](../../crates/fastua/src/channel.rs#L763), [`Connection::send_open_response`](../../crates/fastua/src/channel.rs#L812), [`sign_open_ecc`](../../crates/fastua/src/channel.rs#L1237), [`sign_and_encrypt_open_rsa`](../../crates/fastua/src/channel.rs#L1270)

**Approach, step by step:**

1. Read the asymmetric header and choose the policy.
2. Unprotect according to the policy and read the sequence header (resetting the numbering on a new channel).
3. Decode the request body and check type, mode and nonce.
4. Derive the keys and the server nonce for the policy.
5. Issue or renew the channel.
6. Build the response body, then the chunk for the policy, and send it.

```rust
impl Connection<'_> {
    /// OpenSecureChannel (Part 6 §6.7.4): issues a token on a new channel or
    /// renews the token of this connection's channel, and answers.
    fn open_channel_inner(&mut self, rx: &[u8]) -> Result<(), Fatal> {
        let msg = self.unprotect_open(rx)?;
        let req = self.decode_open_request(&msg)?;
        self.check_security_mode(msg.policy, &req)?;
        let mut server_nonce = vec![0u8; msg.policy.nonce_len()];
        let (keys, ikm) = self.derive_keys(msg.policy, req.mode, &req.client_nonce, &mut server_nonce)?;
        let limits = self.server.limits();
        let lifetime = req.requested_lifetime.clamp(limits.min_token_lifetime_ms, limits.max_token_lifetime_ms);
        let security = Security {
            policy: msg.policy,
            mode: req.mode,
            client_cert: msg.client_cert.clone(),
            channel_thumbprint: None,
            https: false,
            json: false,
        };
        let (id, token_id) = self.issue_token(req.request_type, msg.channel_id, security, keys, ikm, lifetime)?;
        let seq_out = self.next_sequence();
        let body = open_response_body(seq_out, &req, id, token_id, lifetime, &server_nonce);
        self.send_open_response(&msg, id, body, req.request_type == 0)
    }

    /// Reads the asymmetric security header of an OPN message, then checks
    /// and decrypts it.
    fn unprotect_open(&self, rx: &[u8]) -> Result<OpenMessage, Fatal> {
        let mut r = Reader::new(rx);
        let channel_id = r.u32()?;
        let policy_uri = r.str()?.unwrap_or("");
        let sender_cert = r.bytes()?;
        let thumbprint = r.bytes()?;
        let asym_end = r.position();
        let policy = Policy::from_uri(policy_uri)
            .filter(|p| *p == Policy::None || self.server.policy_enabled(*p))
            .ok_or(Fatal::Protocol(status::BAD_SECURITY_POLICY_REJECTED, "security policy not supported"))?;
        if let Some(ch) = &self.channel {
            if ch.security.policy != policy {
                return Err(checks_failed("security policy changed on renew"));
            }
        }

        let mut request_sig = Vec::new();
        let (plain, client_cert) = match policy {
            Policy::None => (rx[asym_end..].to_vec(), None),
            Policy::Ecc(suite) => {
                let (p, c, sig) = self.unprotect_ecc(suite, rx, asym_end, sender_cert, thumbprint)?;
                request_sig = sig;
                (p, Some(c))
            }
            _ => {
                let (p, c) = self.unprotect_asymmetric(policy, rx, asym_end, sender_cert, thumbprint)?;
                (p, Some(c))
            }
        };
        Ok(OpenMessage { channel_id, policy, plain, client_cert, request_sig })
    }

    /// Checks the sequence header and decodes the OpenSecureChannelRequest.
    fn decode_open_request(&mut self, msg: &OpenMessage) -> Result<OpenRequest, Fatal> {
        let mut r = Reader::new(&msg.plain);
        let seq = r.u32()?;
        let request_id = r.u32()?;
        // A new channel restarts the client's sequence numbering.
        if self.channel.is_none() {
            self.last_client_seq = None;
            self.legacy_seq = !msg.policy.is_ecc();
        }
        self.check_sequence(seq)?;
        let type_id = r.node_id()?;
        if type_id.as_ns0() != Some(ids::OPEN_SECURE_CHANNEL_REQUEST) {
            return Err(Fatal::Protocol(status::BAD_TCP_MESSAGE_TYPE_INVALID, "OPN without OpenSecureChannelRequest"));
        }
        let header = services::RequestHeader::decode(&mut r)?;
        let _client_protocol = r.u32()?;
        let request_type = r.u32()?;
        let mode = Mode::from_u32(r.u32()?).ok_or(checks_failed("invalid security mode"))?;
        let client_nonce = r.bytes()?.unwrap_or(&[]).to_vec();
        let requested_lifetime = r.u32()?;
        Ok(OpenRequest { request_id, header, request_type, mode, client_nonce, requested_lifetime })
    }

    /// The mode must be offered with the policy, and the client nonce have
    /// the policy's length.
    fn check_security_mode(&self, policy: Policy, req: &OpenRequest) -> Result<(), Fatal> {
        let mode_ok = match policy {
            Policy::None => req.mode == Mode::None,
            p => req.mode != Mode::None && self.server.endpoint_enabled(p, req.mode),
        };
        if !mode_ok {
            return Err(Fatal::Protocol(status::BAD_SECURITY_POLICY_REJECTED, "security mode not supported"));
        }
        if policy != Policy::None && req.client_nonce.len() != policy.nonce_len() {
            return Err(Fatal::Protocol(BAD_NONCE_INVALID, "client nonce has wrong length"));
        }
        Ok(())
    }

    /// Fills `server_nonce` and derives the symmetric keys of the new token.
    /// Returns them with the ECC input keying material to keep.
    fn derive_keys(
        &self,
        policy: Policy,
        mode: Mode,
        client_nonce: &[u8],
        server_nonce: &mut [u8],
    ) -> Result<(Option<Keys>, Vec<u8>), Fatal> {
        let kd = || checks_failed("key derivation");
        match policy {
            Policy::None => Ok((None, Vec::new())),
            Policy::Ecc(suite) => {
                // Ephemeral key agreement; the nonces are the public keys.
                let eph = ecc::Ephemeral::generate(suite).map_err(|_| kd())?;
                server_nonce.copy_from_slice(&eph.public);
                let secret = eph
                    .agree(suite, client_nonce)
                    .map_err(|_| Fatal::Protocol(BAD_NONCE_INVALID, "bad client nonce"))?;
                if suite.is_aead() {
                    let mut ikm = match &self.channel {
                        Some(ch) => ch.ikm.clone(),
                        None => vec![0u8; suite.secret_len()],
                    };
                    let keys =
                        EccKeys::derive(suite, &mut ikm, &secret, client_nonce, server_nonce).map_err(|_| kd())?;
                    Ok((Some(Keys::Ecc(keys)), ikm))
                } else {
                    // No IKM chaining: each exchange derives from its secret.
                    let encrypt = mode == Mode::SignAndEncrypt;
                    let k = LegacyKeys::derive(suite, &secret, client_nonce, server_nonce, encrypt);
                    Ok((Some(Keys::EccCbc(k.map_err(|_| kd())?)), Vec::new()))
                }
            }
            p => {
                random_bytes(server_nonce);
                let keys = ChannelKeys::derive(p, client_nonce, server_nonce).map_err(|_| kd())?;
                Ok((Some(Keys::Rsa(keys)), Vec::new()))
            }
        }
    }

    /// Issue (request type 0, new channel) or Renew (1, this channel).
    /// Returns the channel id and the new token id.
    fn issue_token(
        &mut self,
        request_type: u32,
        channel_id: u32,
        security: Security,
        keys: Option<Keys>,
        ikm: Vec<u8>,
        lifetime: u32,
    ) -> Result<(u32, u32), Fatal> {
        let ch = match (request_type, self.channel.as_mut()) {
            (0, None) => {
                if channel_id != 0 {
                    return Err(Fatal::Protocol(status::BAD_SECURE_CHANNEL_ID_INVALID, "issue on unknown channel"));
                }
                // ECC sequence numbers start at 0 with this response.
                if security.policy.is_ecc() {
                    self.next_seq = 0;
                }
                self.channel.insert(Channel {
                    id: self.server.next_channel_id(),
                    token_id: 1,
                    prev_token_id: None,
                    token_created: crate::server::coarse_ms(),
                    lifetime_ms: lifetime,
                    security,
                    keys,
                    prev_keys: None,
                    ikm,
                })
            }
            (1, Some(ch)) if ch.id == channel_id && ch.security.mode == security.mode => {
                ch.prev_token_id = Some(ch.token_id);
                ch.prev_keys = ch.keys.take();
                ch.keys = keys;
                ch.ikm = ikm;
                ch.token_id = ch.token_id.wrapping_add(1).max(1);
                ch.token_created = crate::server::coarse_ms();
                ch.lifetime_ms = lifetime;
                ch
            }
            _ => {
                return Err(Fatal::Protocol(status::BAD_SECURE_CHANNEL_ID_INVALID, "invalid OpenSecureChannel request"))
            }
        };
        Ok((ch.id, ch.token_id))
    }

    /// Secures the response body with the asymmetric algorithms of the
    /// policy and sends it in one chunk.
    fn send_open_response(&mut self, msg: &OpenMessage, id: u32, body: Vec<u8>, first: bool) -> Result<(), Fatal> {
        let policy = msg.policy;
        self.tx.clear();
        let mut w = Writer::new(&mut self.tx);
        w.raw(b"OPNF");
        w.u32(0);
        w.u32(id);
        w.string(policy.uri());
        match (&msg.client_cert, policy) {
            (None, _) => {
                w.bytes(None);
                w.bytes(None);
                w.raw(&body);
                let len = w.len() as u32;
                w.patch_u32(4, len);
            }
            (Some(client), Policy::Ecc(suite)) => {
                let own =
                    self.server.pki().ecc_own(suite.curve).ok_or(checks_failed("no certificate for the curve"))?;
                // First exchange (SecureChannelEnhancements): the signature
                // also covers the client's request signature and becomes the
                // ChannelThumbprint.
                let first = first && suite.is_aead();
                let chained = first.then_some(&msg.request_sig[..]);
                let sig = sign_open_ecc(&mut w, suite, own, client, body, chained)?;
                if first {
                    if let Some(ch) = self.channel.as_mut() {
                        ch.security.channel_thumbprint = Some(sig.into());
                    }
                }
            }
            (Some(client), _) => sign_and_encrypt_open_rsa(&mut w, policy, self.server.pki(), client, body)?,
        }
        if self.tx.len() > self.send_buffer as usize {
            return Err(Fatal::Protocol(status::BAD_TCP_MESSAGE_TOO_LARGE, "OPN response larger than client buffer"));
        }
        self.stream.write_all(&self.tx)?;
        Ok(())
    }
}

/// An OPN message once checked and decrypted.
struct OpenMessage {
    channel_id: u32,
    policy: Policy,
    /// Sequence header and OpenSecureChannelRequest.
    plain: Vec<u8>,
    client_cert: Option<Arc<CertInfo>>,
    /// ECC: the client's signature, chained into the server's.
    request_sig: Vec<u8>,
}

/// The fields of an OpenSecureChannelRequest the server uses.
struct OpenRequest {
    request_id: u32,
    header: services::RequestHeader,
    request_type: u32,
    mode: Mode,
    client_nonce: Vec<u8>,
    requested_lifetime: u32,
}

/// Sequence header and OpenSecureChannelResponse.
fn open_response_body(seq: u32, req: &OpenRequest, id: u32, token_id: u32, lifetime: u32, nonce: &[u8]) -> Vec<u8> {
    let mut body = Vec::with_capacity(256);
    let mut w = Writer::new(&mut body);
    w.u32(seq);
    w.u32(req.request_id);
    w.node_id(&NodeId::ns0(ids::OPEN_SECURE_CHANNEL_RESPONSE));
    services::write_response_header(&mut w, req.header.now, req.header.handle, status::GOOD);
    w.u32(PROTOCOL_VERSION);
    w.u32(id);
    w.u32(token_id);
    w.i64(now_ticks());
    w.u32(lifetime);
    w.bytes(Some(nonce));
    body
}

/// ECC OPN: signed, never encrypted. `w` holds the message header and the
/// policy; `chained` is the client's request signature on the first
/// exchange. Returns the signature.
fn sign_open_ecc(
    w: &mut Writer,
    suite: ecc::Suite,
    own: &EccOwn,
    client: &CertInfo,
    mut body: Vec<u8>,
    chained: Option<&[u8]>,
) -> Result<Vec<u8>, Fatal> {
    w.bytes(Some(&own.cert_der));
    w.bytes(Some(&client.thumbprint));
    // No encryption: one padding byte (no padding), then the signature.
    body.push(0);
    let sig_len = suite.signature_len();
    let len = (w.len() + body.len() + sig_len) as u32;
    w.patch_u32(4, len);
    w.raw(&body);
    let sig = match chained {
        Some(request_sig) => {
            let mut signed = Vec::with_capacity(w.len() + request_sig.len());
            signed.extend_from_slice(w.buf);
            signed.extend_from_slice(request_sig);
            own.key.sign(&signed)
        }
        None => own.key.sign(w.buf),
    };
    let sig = sig.map_err(|_| checks_failed("signing failed"))?;
    w.raw(&sig);
    debug_assert_eq!(w.buf.len() as u32, len);
    Ok(sig)
}

/// RSA OPN: padded, signed with the server key, then encrypted for the
/// client (Part 6 §6.7.2.5).
fn sign_and_encrypt_open_rsa(
    w: &mut Writer,
    policy: Policy,
    pki: &Pki,
    client: &CertInfo,
    mut body: Vec<u8>,
) -> Result<(), Fatal> {
    w.bytes(Some(&pki.cert_der));
    w.bytes(Some(&client.thumbprint));
    let client_bytes = client.key_bits / 8;
    let block_in = client_bytes - policy.oaep_overhead();
    let sig_len = pki.key.size_bytes();
    let extra = client_bytes > 256;
    let (pad, _) = crypto::padding(body.len(), sig_len, block_in, extra);
    body.extend(std::iter::repeat_n((pad & 0xFF) as u8, pad + 1));
    if extra {
        body.push((pad >> 8) as u8);
    }
    let encrypted_len = (body.len() + sig_len) / block_in * client_bytes;
    let len = (w.len() + encrypted_len) as u32;
    w.patch_u32(4, len);
    let mut signed = Vec::with_capacity(w.len() + body.len());
    signed.extend_from_slice(w.buf);
    signed.extend_from_slice(&body);
    let sig = policy.asym_sign(&pki.key.sign, &signed).map_err(|_| checks_failed("signing failed"))?;
    body.extend_from_slice(&sig);
    policy.asym_encrypt(&client.spki, &body, w.buf).map_err(|_| checks_failed("encryption failed"))?;
    debug_assert_eq!(w.buf.len() as u32, len);
    Ok(())
}
```

How it works:

- **Two readers.** The first `Reader` walks the asymmetric security header, which is never encrypted; `asym_end` marks where the protected part starts. The second reads the plain bytes that the unprotect function returned: for None they are a copy of `rx[asym_end..]`, otherwise the decrypted, verified part.
- **Policy before anything else.** `Policy::from_uri` (exercise R.3) followed by `filter` turns "unknown" and "known but disabled" into the same `None`, and `ok_or` into the same error. A renewal may not change the policy: the keys and the certificate of a channel belong to one policy.
- **`Fatal`, not `StatusCode`.** Any error here closes the connection: there is no channel yet to carry a ServiceFault. `Fatal::Protocol(code, reason)` is sent as an ERR message (module 2 §2.7); `checks_failed` is a short form for `BAD_SECURITY_CHECKS_FAILED`.
- **Sequence numbers per channel.** A new channel resets the expected client sequence (`last_client_seq = None`: the first number is accepted as is) and chooses the wrap-around rule: the legacy rule (below 1024 after 2³² − 1024) for None and RSA, plain wrapping for ECC (Part 6 §6.7.2.4). A renewal keeps the numbering: it is the same channel.
- **Mode and nonce checks.** The mode must agree with the policy and match an endpoint the server offers, otherwise a client could ask for Sign on a server configured for SignAndEncrypt only. The nonce length check comes before any cryptography: for RSA it is the key derivation's input, for ECC it is the client's ephemeral public key.
- **Three key schedules.** RSA: both nonces are random, and P_SHA256 derives the keys from them (exercise 7.2). ECC: the server's nonce is its ephemeral public key, so both sides compute the same ECDH secret, then HKDF (AEAD suites, with an IKM chained across renewals, which binds each renewal to the previous keys) or the deprecated derivation (exercise 8.3). `kd` is a closure that builds the error on demand, so the error value is only created on failure.
- **Issue and renew as one `match`.** `(request_type, self.channel.as_mut())` puts the two conditions in one pattern: Issue needs no channel, Renew needs one with the same id and mode (the guard `if …`). Renew keeps the previous token and keys, because messages already in flight were protected with them; they are dropped when the client first uses the new token (`accept`, exercise 8.9). `wrapping_add(1).max(1)` makes token ids cycle without ever producing 0.
- **ECC sequence numbers start at 0** with the OpenSecureChannel response, a rule specific to the ECC policies; `next_sequence` takes the value before incrementing it.
- **Body in a separate buffer.** The response body is built in `body` first, because for ECC and RSA it must be followed by padding and a signature computed over the header and the body together, and for RSA encrypted as a whole.
- **Size known before signing.** The message size in the header is part of what is signed. For ECC it is header + body + padding byte + signature length; for RSA the plain size (body, padding, signature) is converted to the encrypted size block by block before `patch_u32(4, len)`. `debug_assert_eq!` checks the prediction in test builds.
- **Channel binding.** On the first exchange of an AEAD suite, the server's signature covers the client's request signature too, which proves both signatures belong to the same handshake; the result is kept as `channel_thumbprint`, which the session signatures of exercises 8.10 and 8.11 include.
- **The tests.** `renew_channel_keeps_session` renews a None channel and keeps using the session; `secure_channels_end_to_end` opens RSA channels in Sign and SignAndEncrypt; `ecc_channels_end_to_end` opens every ECC suite, renews, and reads through the channel.

**Common mistakes:**

- Setting the ECC `next_seq = 0` on a renewal: only a new channel restarts at 0.
- Encrypting the RSA response before knowing its final size: the size is in the signed header, so compute it first.

## Solution 8.9

**Checking and decrypting a MSG chunk** · [`Connection::unprotect`](../../crates/fastua/src/channel.rs#L856)

**Approach, step by step:**

1. Check the length and the channel id.
2. Choose the token (current or previous) and check expiry.
3. With mode None, accept directly.
4. Otherwise pick the keys and verify/decrypt according to their kind.
5. Finish with `accept`.

```rust
fn unprotect(&mut self) -> Result<(u32, usize, usize), Fatal> {
    let rx = &mut self.rx;
    if rx.len() < 16 {
        return Err(Fatal::Protocol(status::BAD_DECODING_ERROR, "message too short"));
    }
    let channel_id = u32::from_le_bytes(rx[0..4].try_into().unwrap());
    let token_id = u32::from_le_bytes(rx[4..8].try_into().unwrap());
    let ch =
        self.channel.as_mut().ok_or(Fatal::Protocol(status::BAD_SECURE_CHANNEL_ID_INVALID, "no secure channel"))?;
    if ch.id != channel_id {
        return Err(Fatal::Protocol(status::BAD_SECURE_CHANNEL_ID_INVALID, "wrong secure channel id"));
    }
    let use_prev = if token_id == ch.token_id {
        false
    } else if Some(token_id) == ch.prev_token_id {
        true
    } else {
        return Err(Fatal::Protocol(status::BAD_SECURE_CHANNEL_ID_INVALID, "unknown security token"));
    };
    // Part 4 §5.5.2: the token stays valid for 125% of its lifetime.
    // Coarse clock (1-4 ms ticks, ~16 ms on Windows): an expired token is
    // refused at most one tick late.
    if !use_prev && crate::server::coarse_ms().wrapping_sub(ch.token_created) > ch.lifetime_ms as u64 * 5 / 4 {
        return Err(Fatal::Protocol(status::BAD_SECURE_CHANNEL_ID_INVALID, "security token expired"));
    }

    let mut end = rx.len();
    let encrypt = ch.security.mode == Mode::SignAndEncrypt;
    if ch.security.mode != Mode::None {
        let keys = if use_prev { ch.prev_keys.as_ref() } else { ch.keys.as_ref() };
        let keys = match keys.ok_or(checks_failed("no keys"))? {
            Keys::Rsa(k) => &k.remote,
            Keys::Ecc(k) => {
                // AEAD: the IV is masked with the token and the last
                // sequence number received.
                let prev = self.last_client_seq.unwrap_or(0);
                end = end.checked_sub(TAG_LEN).filter(|&e| e >= 16).ok_or(checks_failed("message too short"))?;
                let (msg, tag) = rx.split_at_mut(end);
                let ok = if encrypt {
                    let mut aad = [0u8; 16];
                    aad[..8].copy_from_slice(&self.hdr);
                    aad[8..].copy_from_slice(&msg[..8]);
                    k.remote.open(token_id, prev, &aad, &mut msg[8..], tag)
                } else {
                    // Sign: the tag authenticates the whole chunk.
                    let aad = &mut self.out;
                    aad.clear();
                    aad.extend_from_slice(&self.hdr);
                    aad.extend_from_slice(msg);
                    k.remote.open(token_id, prev, aad, &mut [], tag)
                };
                ok.map_err(|_| checks_failed("authentication failed"))?;
                return self.accept(use_prev, end);
            }
            Keys::EccCbc(k) => {
                // As RSA, with the policy's HMAC length.
                let k = &k.remote;
                if encrypt {
                    k.decrypt(&mut rx[8..]).map_err(|_| checks_failed("decryption failed"))?;
                }
                end =
                    end.checked_sub(k.sig_len()).filter(|&e| e >= 16).ok_or(checks_failed("message too short"))?;
                if !k.verify_parts(&[&self.hdr, &rx[..end]], &rx[end..]) {
                    return Err(checks_failed("signature invalid"));
                }
                if encrypt {
                    end = 8 + strip_padding(&rx[8..end], false).ok_or(checks_failed("padding invalid"))?;
                }
                return self.accept(use_prev, end);
            }
        };
        if encrypt {
            keys.decrypt(&mut rx[8..]).map_err(|_| checks_failed("decryption failed"))?;
        }
        if end < 8 + 8 + SYM_SIGNATURE_LEN {
            return Err(checks_failed("message too short"));
        }
        end -= SYM_SIGNATURE_LEN;
        if !keys.verify_parts(&[&self.hdr, &rx[..end]], &rx[end..]) {
            return Err(checks_failed("signature invalid"));
        }
        if encrypt {
            end = 8 + strip_padding(&rx[8..end], false).ok_or(checks_failed("padding invalid"))?;
        }
    }
    self.accept(use_prev, end)
}
```

How it works:

- **Fixed header fields.** The channel id and token id are at fixed offsets, so they are read with `u32::from_le_bytes` on a slice: `try_into()` turns the `&[u8]` into a `[u8; 4]`, which cannot fail after the length check, hence `unwrap`.
- **Two valid tokens.** During a renewal both the old and the new token are accepted (`use_prev`), each with its own keys. Only the current token is checked for expiry: the previous one is retired as soon as the client uses the new one.
- **125 %.** Part 4 §5.5.2 lets a token be used for 25 % longer than its lifetime, so that a client that renews late is not cut off; the arithmetic is done in `u64` to avoid overflow on large lifetimes.
- **Decrypt in place.** `decrypt(&mut rx[8..])` overwrites the ciphertext with the plaintext in the receive buffer: no allocation per message. Only the 8 header bytes (channel and token id) stay outside the encryption.
- **RSA and deprecated ECC order: decrypt, verify, strip.** These policies sign the plain text, then encrypt plain text + signature. So the signature can only be checked after decryption, and the padding only removed after the signature has proved it authentic; checking the padding first would leak information about bad ciphertexts (a padding oracle). `verify_parts` hashes the message header and the chunk as two slices, so they never have to be copied together.
- **AEAD: one operation.** AES-GCM and ChaCha20-Poly1305 decrypt and authenticate at once; `open` fails if a single bit changed. The IV mixes the token id and the last client sequence number, so the same key never encrypts twice with the same IV. In SignAndEncrypt the additional data is the message header and the two ids (authenticated, not encrypted); in Sign everything is additional data and nothing is decrypted.
- **`split_at_mut`.** `open` needs the message (mutable, decrypted in place) and the tag (read) at once. Two borrows of `rx` would be refused by the borrow checker; `split_at_mut` returns two non-overlapping slices, which it allows.
- **`self.out` as scratch space.** In Sign mode the additional data is the whole chunk preceded by the header; it is assembled in the connection's output buffer, already allocated and unused at this point, instead of a new `Vec`.
- **Ending with `accept`.** Each branch returns through `accept`, which retires the old token if the current one was used, reads the sequence header and checks the sequence number (exercise 2.4). It must run after authentication: an attacker could otherwise inject a sequence number. The local `rx` borrows `self.rx`; it is no longer used when `self.accept` is called, which is what lets the borrow checker accept that call.
- **The tests.** Every request of `secure_channels_end_to_end` and `ecc_channels_end_to_end` goes through this function; a wrong offset, IV or padding makes the very first Read fail.

**Common mistakes:**

- Checking the 125 % expiry on the previous token too: a renewal in progress would then fail.

## Solution 8.10

**CreateSession** · [`create_session`](../../crates/fastua/src/services/session.rs#L171), [`CreateSessionRequest`](../../crates/fastua/src/services/session.rs#L144), [`check_channel`](../../crates/fastua/src/services/session.rs#L226), [`revised_timeout`](../../crates/fastua/src/services/session.rs#L262), [`sign_client_nonce`](../../crates/fastua/src/services/session.rs#L272), [`audit_create_session`](../../crates/fastua/src/services/session.rs#L300)

**Approach, step by step:**

1. Decode the whole request.
2. Run the channel checks (None or secured).
3. Revise the timeout and draw the server nonce.
4. Sign for the client when the channel is secured.
5. Register the session and raise the audit event.
6. Write the response and remember the session on the connection.

```rust
/// The fields of a CreateSessionRequest the server uses (Part 4 §5.6.2.2).
struct CreateSessionRequest {
    app_uri: Option<String>,
    name: String,
    client_nonce: Vec<u8>,
    client_cert: Option<Vec<u8>>,
    requested_timeout: f64,
    diag: crate::server::SessionDiag,
}

impl CreateSessionRequest {
    fn decode(r: &mut Reader) -> DResult<CreateSessionRequest> {
        let description = r.rest();
        let at = r.position();
        let app_uri = read_application_uri(r)?;
        let description = &description[..r.position() - at];
        let server_uri = r.str()?.map(str::to_string);
        let endpoint_url = r.str()?.map(str::to_string);
        let name = r.str()?.unwrap_or("").to_string();
        let client_nonce = r.bytes()?.unwrap_or(&[]).to_vec();
        let client_cert = r.bytes()?.filter(|c| !c.is_empty()).map(<[u8]>::to_vec);
        let requested_timeout = r.f64()?;
        let max_response = r.u32()?;
        let diag = crate::server::SessionDiag::new(description, server_uri, endpoint_url, max_response);
        Ok(CreateSessionRequest { app_uri, name, client_nonce, client_cert, requested_timeout, diag })
    }
}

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
    audit_create_session(ctx, &session, req.client_cert.as_deref(), timeout);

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
    crate::log!("session '{}' ({}) created, {:?}/{:?}", session.name, session.id, security.policy, security.mode);
    *ctx.session = Some(session);
    Ok(())
}

/// The leaf of a certificate that may carry its chain.
fn leaf_certificate(cert: Option<&[u8]>) -> Option<Vec<u8>> {
    cert.and_then(|c| crate::pki::split_chain(c).ok()).map(|c| c[0].to_vec())
}

/// Part 4 §5.6.2: checks tying the session to its secure channel. Returns
/// the channel's client certificate when the server must sign for it.
fn check_channel(ctx: &Ctx, req: &CreateSessionRequest) -> Result<Option<Arc<CertInfo>>, u32> {
    let security = ctx.security;
    if security.policy == Policy::None {
        if !security.https && !ctx.server.endpoint_enabled(Policy::None, Mode::None) {
            return Err(status::BAD_SECURITY_POLICY_REJECTED);
        }
        // HTTPS with a TLS client certificate: the session's certificate
        // is that one (Part 6 §7.4.3), with its ApplicationUri.
        if let Some(tls_cert) = security.client_cert.as_ref().filter(|_| security.https) {
            if leaf_certificate(req.client_cert.as_deref()).as_deref() != Some(&tls_cert.der[..]) {
                return Err(status::BAD_SECURITY_CHECKS_FAILED);
            }
            if req.app_uri.is_none() || tls_cert.application_uri != req.app_uri {
                return Err(status::BAD_CERTIFICATE_URI_INVALID);
            }
        }
        return Ok(None);
    }
    let channel_cert = security.client_cert.as_ref().ok_or(status::BAD_SECURITY_CHECKS_FAILED)?;
    // The session certificate must be the channel's (leaf) certificate.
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

/// The session timeout granted: the requested one within the limits, 60 s
/// when the client asks for none.
fn revised_timeout(requested_ms: f64, limits: &Limits) -> f64 {
    if requested_ms.is_finite() && requested_ms > 0.0 {
        requested_ms.clamp(limits.min_session_timeout_ms, limits.max_session_timeout_ms)
    } else {
        60_000.0
    }
}

/// The server's proof of possession of its private key, signed over the
/// client certificate and nonce (Part 4 §5.6.2).
fn sign_client_nonce(
    security: &Security,
    pki: &Pki,
    channel_cert: &CertInfo,
    client_nonce: &[u8],
    nonce: &[u8],
) -> Result<Vec<u8>, u32> {
    match security.policy {
        Policy::Ecc(suite) => {
            // Channel-bound (SecureChannelEnhancements): ChannelThumbprint |
            // clientNonce | H(server cert) | H(client cert) | serverNonce.
            // Deprecated policies: client certificate | clientNonce.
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

fn audit_create_session(ctx: &Ctx, session: &Arc<Session>, client_cert: Option<&[u8]>, timeout: f64) {
    let thumbprint = client_cert.map(|c| crate::pki::hex(&crypto::thumbprint(c)));
    let channel = ctx.channel_id;
    ctx.server.session_event(
        crate::events::types::AUDIT_CREATE_SESSION_EVENT_TYPE,
        session,
        "Session/CreateSession",
        true,
        |e| {
            use crate::events::types::*;
            e.with(CREATE_SECURE_CHANNEL_ID, Variant::string(&channel.to_string()))
                .with(CLIENT_CERTIFICATE, Variant::ByteString(client_cert.map(Into::into)))
                .with(CLIENT_CERTIFICATE_THUMBPRINT, Variant::String(thumbprint.map(Into::into)))
                .with(REVISED_SESSION_TIMEOUT, Variant::Double(timeout))
        },
    );
}
```

How it works:

- **Decode first, check after.** `CreateSessionRequest::decode` reads the whole request into a struct; one `map_err(decode_err)` turns any decoding error into `BAD_DECODING_ERROR`. `create_session` then reads like the steps above: each step is a function named after it. The checks then run on complete data, and nothing is registered until every check has passed.
- **The raw ApplicationDescription.** `r.rest()` takes the remaining bytes before reading; after `read_application_uri` has walked the description, `description[..r.position() - at]` is exactly its encoding. The diagnostics keep those bytes and encode them back later as they are, without decoding the whole structure.
- **Binding the session to the channel.** On a secure channel the certificate of the session must be the one that opened the channel (or a chain whose leaf is that certificate), and the ApplicationUri the client claims must be the one in that certificate. Without this, a client could open a channel with one identity and create a session as another.
- **The None case.** No signature, but still a check: the None policy must be enabled, unless the request came over HTTPS, where TLS already secures the transport. With a TLS client certificate the same binding is checked against it.
- **Timeouts.** A NaN, infinite, zero or negative timeout is not clamped (clamping NaN gives NaN); it is replaced by 60 s. Valid values are clamped to the server's limits, and the revised value is returned to the client.
- **The server signature.** It proves to the client that the server holds the private key of its certificate **now**, for this client: it covers the client's nonce, which the server could not know in advance. With RSA, client certificate ‖ client nonce; with an AEAD ECC suite, the channel-bound data (channel thumbprint, client nonce, hashes of both certificates, server nonce), so the signature cannot be replayed on another channel.
- **Session id and authentication token.** `session.id` is public (it appears in diagnostics); `session.token` is the secret the client sends in every request header, which `session()` compares to find the session.
- **The audit event** is raised after the session exists, with the fields Part 5 lists for AuditCreateSessionEventType; it costs nothing when no client subscribes to events.
- **Writing the endpoints** reuses the array encoded at startup (`endpoints_encoded`), like GetEndpoints (exercise 5.7). For ECC the SignatureData algorithm is left null: the policy defines it.
- **`*ctx.session = Some(session)`** makes the connection remember the new session, which ActivateSession will then find.
- **The tests.** `session_read_write_browse` uses policy None; `secure_channels_end_to_end` checks the RSA server signature in the client; `ecc_channels_end_to_end` the channel-bound ECC signature.

**Common mistakes:**

- Signing the client nonce alone: the RSA signature covers the client certificate followed by the client nonce.

## Solution 8.11

**ActivateSession and user tokens** · [`activate_session_inner`](../../crates/fastua/src/services/session.rs#L422), [`ActivateSessionRequest`](../../crates/fastua/src/services/session.rs#L395), [`verify_client_signature`](../../crates/fastua/src/services/session.rs#L452), [`authenticate`](../../crates/fastua/src/services/session.rs#L482), [`user_name_login`](../../crates/fastua/src/services/session.rs#L501), [`x509_login`](../../crates/fastua/src/services/session.rs#L527), [`bind`](../../crates/fastua/src/services/session.rs#L572)

**Approach, step by step:**

1. Find the session and decode the request.
2. Check that the channel has the session's security.
3. Verify the client signature over the current server nonce.
4. Authenticate the user token.
5. Activate: channel, rights, identity, subscriptions.
6. Draw and store a new server nonce, write the response.

```rust
/// The fields of an ActivateSessionRequest the server uses (Part 4 §5.6.3.2).
struct ActivateSessionRequest {
    client_alg: Option<String>,
    client_sig: Vec<u8>,
    token_type: NodeId,
    token_body: Vec<u8>,
    user_alg: Option<String>,
    user_sig: Vec<u8>,
}

impl ActivateSessionRequest {
    fn decode(r: &mut Reader) -> DResult<ActivateSessionRequest> {
        let client_alg = r.str()?.map(str::to_string);
        let client_sig = r.bytes()?.unwrap_or(&[]).to_vec();
        let software_certificates = r.length(1)?.unwrap_or(0);
        for _ in 0..software_certificates {
            r.bytes()?;
            r.bytes()?;
        }
        r.skip_string_array()?; // localeIds
        let (token_type, _enc, body) = r.extension_object_raw()?;
        let token_body = body.to_vec();
        let user_alg = r.str()?.map(str::to_string);
        let user_sig = r.bytes()?.unwrap_or(&[]).to_vec();
        Ok(ActivateSessionRequest { client_alg, client_sig, token_type, token_body, user_alg, user_sig })
    }
}

fn activate_session_inner(ctx: &mut Ctx, h: &RequestHeader, r: &mut Reader, w: &mut Writer) -> SResult {
    let s = session(ctx, h, false)?;
    let req = ActivateSessionRequest::decode(r).map_err(decode_err)?;
    let pki = ctx.server.pki();
    let nonce = s.server_nonce.lock().unwrap_or_else(|e| e.into_inner()).clone();

    // The session may only move to a channel with the same security and certificate.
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

/// Proof of possession of the client certificate's private key, signed
/// over the server certificate and nonce (over HTTPS, the TLS handshake
/// proved it).
fn verify_client_signature(ctx: &Ctx, pki: &Pki, s: &Session, req: &ActivateSessionRequest, nonce: &[u8]) -> SResult {
    let Some(cert) = ctx.security.client_cert.as_ref().filter(|_| !ctx.security.https) else { return Ok(()) };
    let ok = match ctx.security.policy {
        // Channel-bound (deprecated policies: server certificate |
        // serverNonce); the algorithm field is ignored.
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
    if ok {
        Ok(())
    } else {
        Err(BAD_APPLICATION_SIGNATURE_INVALID)
    }
}

/// Checks the user identity token: the user's rights and a name for the
/// diagnostics (`anonymous`, `user:<name>`, `x509:<thumbprint>`).
fn authenticate(
    ctx: &Ctx,
    pki: &Pki,
    s: &Session,
    req: &ActivateSessionRequest,
    nonce: &[u8],
) -> Result<(Access, Arc<str>), u32> {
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

/// UserNameIdentityToken: the password is encrypted for the server.
fn user_name_login(ctx: &Ctx, s: &Session, body: &mut Reader, nonce: &[u8]) -> Result<(Access, Arc<str>), u32> {
    let invalid = |_| status::BAD_IDENTITY_TOKEN_INVALID;
    let policy_id = body.str().map_err(invalid)?;
    let user = body.str().map_err(invalid)?.unwrap_or("").to_string();
    let password = body.bytes().map_err(invalid)?.unwrap_or(&[]).to_vec();
    let alg = body.str().map_err(invalid)?.map(str::to_string);
    if policy_id != Some(USERNAME_POLICY_ID) || ctx.server.users.is_empty() {
        return Err(status::BAD_IDENTITY_TOKEN_INVALID);
    }
    let password = if ctx.security.policy.is_ecc() {
        // Always an EccEncryptedSecret (the algorithm field is empty).
        decrypt_ecc_secret(ctx, s, &password, nonce)?
    } else {
        decrypt_secret(ctx, &password, alg.as_deref(), nonce)?
    };
    match ctx.server.users.authenticate(&user, &password) {
        Some(a) => Ok((a, Arc::from(format!("user:{user}")))),
        None => {
            crate::log!("login failed for user '{user}'");
            Err(status::BAD_USER_ACCESS_DENIED)
        }
    }
}

/// X509IdentityToken: a trusted user certificate, and a signature with its
/// private key over the server certificate and nonce.
fn x509_login(
    ctx: &Ctx,
    pki: &Pki,
    s: &Session,
    req: &ActivateSessionRequest,
    body: &mut Reader,
    nonce: &[u8],
) -> Result<(Access, Arc<str>), u32> {
    let invalid = |_| status::BAD_IDENTITY_TOKEN_INVALID;
    let policy_id = body.str().map_err(invalid)?;
    let cert = body.bytes().map_err(invalid)?.unwrap_or(&[]).to_vec();
    if policy_id != Some(CERTIFICATE_POLICY_ID) {
        return Err(status::BAD_IDENTITY_TOKEN_INVALID);
    }
    let info = pki.validate_user(&cert).map_err(|code| {
        crate::log!("user certificate rejected (0x{code:08X})");
        status::BAD_IDENTITY_TOKEN_REJECTED
    })?;
    let ok = match token_policy(ctx) {
        // Channel-bound, signed with a user key on the same curve.
        Policy::Ecc(suite) => {
            let own = &pki.ecc_own(suite.curve).ok_or(status::BAD_INTERNAL_ERROR)?.cert_der;
            let client = &ctx.security.client_cert.as_ref().ok_or(status::BAD_SECURITY_CHECKS_FAILED)?.der;
            let data = if suite.is_aead() {
                ecc_signature_data(ctx.security, nonce, &[own, own, client, client], &s.client_nonce)?
            } else {
                [&own[..], nonce].concat()
            };
            info.curve == Some(suite.curve) && suite.verify(&info.rsa_public_key, &data, &req.user_sig).is_ok()
        }
        policy => {
            let mut data = pki.cert_der.clone();
            data.extend_from_slice(nonce);
            req.user_alg.as_deref() == Some(policy.asym_signature_uri())
                && policy.asym_verify(&info.rsa_public_key, &data, &req.user_sig).is_ok()
        }
    };
    if !ok {
        return Err(BAD_USER_SIGNATURE_INVALID);
    }
    let thumb: String = info.thumbprint.iter().map(|b| format!("{b:02x}")).collect();
    Ok((ctx.server.config.x509_users, Arc::from(format!("x509:{thumb}"))))
}

/// Activates the session for `identity` on the calling channel (Part 4 §5.6.3).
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
    if !s.subs.lock().unwrap_or_else(|e| e.into_inner()).is_idle() {
        // The subscriptions follow the session to this channel.
        ctx.conn.drive(s);
    }
}
```

How it works:

- **`session(ctx, h, false)`** finds the session by its authentication token; `false` means "not activated yet is fine", since this service is what activates it.
- **Skipping without allocating.** The software certificates are read as two ByteStrings each and dropped; the locales with `skip_string_array`. The token body is copied out (`to_vec`) because it is decoded later by a second reader.
- **The nonce under its lock.** `server_nonce` changes at every activation, so it lives in a `Mutex`; the code clones it and drops the lock at the end of the statement, instead of holding the lock through the cryptography.
- **Same security, same certificate.** A session can be activated on a new channel (after a reconnection), but only one with the same policy, mode and client certificate: otherwise an attacker on a weaker channel could take over a session created on a stronger one.
- **The client signature** proves that the client holds the private key of the certificate it gave in CreateSession, by signing the **server's** nonce, which it could not predict. Over HTTPS the TLS handshake already proved it, hence the `filter(|_| !ctx.security.https)`.
- **Matching on the token type.** `token_type.as_ns0()` gives `Option<u32>`, so the arms are numeric ids; `Some(0)` is an ExtensionObject with no type, which Part 4 treats as anonymous. Each arm returns the access rights and an identity string (`Arc<str>`, shared cheaply by the session and its diagnostics).
- **Errors that do not reveal too much.** A malformed token is `BAD_IDENTITY_TOKEN_INVALID`; a wrong password is `BAD_USER_ACCESS_DENIED` whether the user exists or not, so a client cannot discover user names.
- **Passwords.** On ECC channels the password is always an EccEncryptedSecret (exercise 8.7); otherwise `decrypt_secret` handles the RSA-encrypted secret and, on a None channel with the policy allowing it, plain text (exercise 5.6). Both check that the secret contains the current server nonce, which prevents replaying an old login.
- **X.509 users.** The user certificate is validated against the user trust list, then the user must prove possession of its key by signing the server nonce (or the channel-bound data); for ECC the key must also be on the channel's curve, which `info.curve == Some(suite.curve)` checks.
- **Activation with atomics.** `channel_id`, `can_write` and `activated` are atomics written with `Release`: another thread that reads `activated` with `Acquire` and sees `true` also sees the channel and rights written before it. The identity is a `Mutex<Arc<str>>`, replaced in one assignment.
- **Subscriptions follow.** If the session already had subscriptions (a client reconnecting), the connection now serving it starts sending their notifications (`drive`).
- **A new nonce each time.** The response carries a fresh server nonce, stored in the session: the next ActivateSession (to change user, for example) must sign that one, so a captured activation cannot be replayed.
- **The tests.** `session_read_write_browse` activates anonymously; `secure_channels_end_to_end` checks the RSA client signature; `ecc_user_name_login` the EccEncryptedSecret path, with a wrong password rejected. The RSA user name and X.509 branches are exercised by the interop suites against other stacks.

**Common mistakes:**

- Reusing the old server nonce in the response: the next activation could then be a replay.
