# Solutions — Module 8, security: elliptic curve policies

[Statements](../modules/08-security-ecc.md) · `python3 course/tools/exercise.py solution <id>` prints the reference code.

## Solution 8.1

**Ephemeral key agreement** · [`Ephemeral::generate`](../../crates/fastua/src/ecc.rs#L243), [`Ephemeral::agree`](../../crates/fastua/src/ecc.rs#L252)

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

## Solution 8.2

**HKDF as Part 6 lays it out** · [`derive`](../../crates/fastua/src/ecc.rs#L287)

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

## Solution 8.3

**Channel keys with IKM chaining** · [`EccKeys::derive`](../../crates/fastua/src/ecc.rs#L365), [`LegacyKeys::derive`](../../crates/fastua/src/ecc.rs#L488)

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

- **IKM chaining.** `ikm` is the channel's accumulator, passed by `&mut` so the new value is kept for the next renewal. The caller (`open_channel_inner`) starts from zeros for a new channel and from `Channel::ikm` for a renewal. After the first exchange `IKM = secret₁`; after the next one `IKM = secret₁ ⊕ secret₂`, and so on.
- The test checks the chaining with a trick: deriving twice with the **same** secret XORs it in and then out again, so the IKM returns to zero and differs from the first value. With real renewals the secrets differ and the IKM never repeats.
- **Directions.** The server's own keys (`local`) use the label `opcua-server` and its nonce as sender; the client's (`remote`) the label `opcua-client` and the client nonce first. `both_sides_agree_and_roundtrip` derives the client's sending keys independently and checks that `remote` opens what they sealed while `local` does not.
- Each AEAD half is a key (16 or 32 bytes) and a 12-byte IV. `AeadKeys::new` refuses a non-AEAD suite, so a deprecated suite cannot reach the AEAD path by mistake.
- **Deprecated policies.** No IKM: each exchange derives from its own secret. The layout is the RSA one (signing key, encryption key, IV) with HMAC-SHA256 or SHA-384 signing keys of 32 or 48 bytes. In Sign mode only the signing key is derived, and because L is in the salt, it is **not** the first bytes of the SignAndEncrypt material. `CbcKeys::new` creates the AES part only when the material is longer than the signing key.

## Solution 8.4

**Per-message nonce, seal and open** · [`AeadKeys::nonce`](../../crates/fastua/src/ecc.rs#L326), [`AeadKeys::seal`](../../crates/fastua/src/ecc.rs#L340), [`AeadKeys::open`](../../crates/fastua/src/ecc.rs#L347)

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

## Solution 8.5

**Checking an ECC OpenSecureChannel** · [`Connection::unprotect_ecc`](../../crates/fastua/src/channel.rs#L579)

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
- **The returned signature.** For the first exchange on an AEAD policy, `open_channel_inner` signs its response followed by this request signature, and stores its own signature as the channel's ChannelThumbprint (§1.5).
- The padding byte stays at the end of the plain text: `open_channel_inner` decodes the request and never looks past it.

## Solution 8.6

**Channel-bound signature data** · [`ecc_signature_data`](../../crates/fastua/src/services.rs#L591)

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
- The callers decide what is signed. CreateSession's server signature: `clientNonce` first, the server and client certificates, `serverNonce` last. ActivateSession's client signature and user-token signature use the server nonce first and the client nonce last, with their own certificate lists (see the three calls in `services.rs`). Getting the order or a certificate wrong on either side gives `BadApplicationSignatureInvalid` or `BadUserSignatureInvalid`.
- The deprecated policies do not call it: they sign `certificate | nonce` like the RSA policies.

## Solution 8.7

**EccEncryptedSecret** · [`decrypt_ecc_secret`](../../crates/fastua/src/services.rs#L181)

```rust
let bad = status::BAD_IDENTITY_TOKEN_INVALID;
let suite = ctx.security.policy.ecc().ok_or(bad)?;
let client = ctx.security.client_cert.as_ref().ok_or(status::BAD_SECURITY_CHECKS_FAILED)?;
let eph = s.ecdh.lock().unwrap_or_else(|e| e.into_inner()).take().ok_or(bad)?;
let mut r = Reader::new(data);
let mut header = || -> DResult<(NodeId, u8, usize, Option<String>, u16)> {
    let ty = r.node_id()?;
    let enc = r.u8()?;
    let end = r.u32()? as usize + r.position();
    let uri = r.str()?.map(str::to_string);
    r.bytes()?; // certificate: the channel's, checked by the signature
    r.i64()?; // signingTime
    let key_len = r.u16()?;
    Ok((ty, enc, end, uri, key_len))
};
let (ty, enc, end, uri, key_len) = header().map_err(|_| bad)?;
if ty.as_ns0() != Some(ECC_ENCRYPTED_SECRET) || enc != 1 || uri.as_deref() != Some(suite.uri()) {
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
let mut p = Reader::new(&plain);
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
