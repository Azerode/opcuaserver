# Solution — Step 11, security

[Statement](../steps/11-security.md) · Reference code: [`crypto.rs`](../reference/src/crypto.rs), [`channel.rs`](../reference/src/channel.rs), [`services/session.rs`](../reference/src/services/session.rs), [`services/discovery.rs`](../reference/src/services/discovery.rs).

This step is the longest: read the Approach of each task, then the code. The whole of `crypto.rs` is around 300 lines, half of them comments and tests.

## Solution 11.1 — The primitives

[`thumbprint`](../../../course/scratch/reference/src/crypto.rs#L65) · [`ServerKey`](../../../course/scratch/reference/src/crypto.rs#L70) · [`PeerCert`](../../../course/scratch/reference/src/crypto.rs#L119) · [`p_sha256`](../../../course/scratch/reference/src/crypto.rs#L159) · [`SymKeys::derive`](../../../course/scratch/reference/src/crypto.rs#L185) · [`ChannelKeys::derive`](../../../course/scratch/reference/src/crypto.rs#L234) · [`padding`](../../../course/scratch/reference/src/crypto.rs#L246) · [`strip_padding`](../../../course/scratch/reference/src/crypto.rs#L267)

**Approach, step by step:** one small wrapper per operation of § 1.1 of the statement, each hiding the crypto library behind a name from the specification. Then the key schedule (P_SHA256, derive), with a unit test against a known vector. Then the padding, with a round-trip test over every length.

```rust
pub fn p_sha256(secret: &[u8], seed: &[u8], len: usize) -> Vec<u8> {
    let key = hmac::Key::new(hmac::HMAC_SHA256, secret);
    let mut out = Vec::with_capacity(len + 32);
    let mut a = hmac::sign(&key, seed); // A(1)
    while out.len() < len {
        let mut ctx = hmac::Context::with_key(&key);
        ctx.update(a.as_ref());
        ctx.update(seed);
        out.extend_from_slice(ctx.sign().as_ref());
        a = hmac::sign(&key, a.as_ref()); // A(i + 1)
    }
    out.truncate(len);
    out
}

impl SymKeys {
    pub fn derive(secret: &[u8], seed: &[u8]) -> Result<SymKeys, CryptoError> {
        let m = p_sha256(secret, seed, 32 + 32 + AES_BLOCK);
        Ok(SymKeys {
            signing: hmac::Key::new(hmac::HMAC_SHA256, &m[..32]),
            encrypt: EncryptingKey::cbc(UnboundCipherKey::new(&AES_256, &m[32..64])?)?,
            decrypt: DecryptingKey::cbc(UnboundCipherKey::new(&AES_256, &m[32..64])?)?,
            iv: m[64..].try_into().unwrap(),
        })
    }
}

impl ChannelKeys {
    pub fn derive(client_nonce: &[u8], server_nonce: &[u8]) -> Result<ChannelKeys, CryptoError> {
        Ok(ChannelKeys {
            client: SymKeys::derive(server_nonce, client_nonce)?,
            server: SymKeys::derive(client_nonce, server_nonce)?,
        })
    }
}

pub fn padding(plain: usize, signature: usize, block: usize, extra: bool) -> usize {
    let size_bytes = if extra { 2 } else { 1 };
    let rem = (plain + size_bytes + signature) % block;
    if rem == 0 { 0 } else { block - rem }
}

pub fn strip_padding(data: &[u8], extra: bool) -> Option<usize> {
    let (pad, size_bytes) = if extra {
        let hi = *data.last()? as usize;
        let lo = *data.get(data.len().checked_sub(2)?)? as usize;
        (hi << 8 | lo, 2)
    } else {
        (*data.last()? as usize, 1)
    };
    let end = data.len().checked_sub(pad + size_bytes)?;
    let low = (pad & 0xFF) as u8;
    data[end..end + pad].iter().all(|&b| b == low).then_some(end)
}
```

**How it works:**

- aws-lc-rs refuses to use SHA-1 by accident: the thumbprint must ask for `SHA1_FOR_LEGACY_USE_ONLY`. It is not a security weakness here, only a name for a certificate.
- `PeerCert::new` keeps two forms of the public key: the SubjectPublicKeyInfo for `PublicEncryptingKey::from_der` (encryption) and the bare RSAPublicKey for `UnparsedPublicKey` (signature checks). x509-parser gives both from one parse.
- `PrivateDecryptingKey` is cloned into an `OaepPrivateDecryptingKey` per call: cheap (it is reference-counted inside), and it keeps `ServerKey` free of padding-specific types.
- AES-CBC without padding is what OPC UA wants (it pads itself); aws-lc-rs calls it `less_safe_encrypt` because a fixed IV is unsafe *in general*. Basic256Sha256 does use the derived IV for every message of a token: it is a known weakness of the older policies, which the newer ones address.
- `hmac::verify` compares in constant time: a byte-by-byte `==` would leak, through timing, how many leading bytes of a forged signature are right.
- Every `checked_sub` and `get` in `strip_padding` turns a malicious length into `None` instead of a panic.

**Common mistakes:** swapping secret and seed in `ChannelKeys::derive` (the client and server keys then match each other's, and the first message fails its signature check); reading `pad` as one byte with a 4096-bit key; P_SHA256 that feeds `A(i)` alone into the HMAC instead of `A(i) ‖ seed`.

## Solution 11.2 — The secure OpenSecureChannel

[`Connection::open_channel`](../../../course/scratch/reference/src/channel.rs#L71) · [`Connection::unprotect_open`](../../../course/scratch/reference/src/channel.rs#L220) · [`Connection::protect_open`](../../../course/scratch/reference/src/channel.rs#L248)

**Approach, step by step:** draw the chunk of § 1.2 on paper with offsets: `asym_end` (end of the asymmetric header) is where encryption starts; the signature is at the end of the *decrypted* text. Receiving: decrypt, split, verify, unpad. Sending: pad, size, sign, encrypt: the reverse order.

```rust
fn unprotect_open(&self, frame: &Frame, asym_end: usize, cert: &[u8], thumbprint: Option<&[u8]>) -> Result<(Vec<u8>, PeerCert), Fatal> {
    let fail = |reason| Fatal::Protocol(status::BAD_SECURITY_CHECKS_FAILED, reason);
    let key = self.server.key.as_ref().unwrap();
    if thumbprint != Some(&key.thumbprint[..]) {
        return Err(Fatal::Protocol(status::BAD_CERTIFICATE_INVALID, "not encrypted for our certificate"));
    }
    let client = PeerCert::new(cert).map_err(|_| Fatal::Protocol(status::BAD_CERTIFICATE_INVALID, "bad certificate"))?;
    let mut plain = key.decrypt(&frame.body[asym_end..]).map_err(|_| fail("cannot decrypt"))?;
    let sig_at = plain.len().checked_sub(client.size).ok_or(fail("too short"))?;
    let mut signed = frame_header(b"OPNF", frame.body.len());
    signed.extend_from_slice(&frame.body[..asym_end]);
    signed.extend_from_slice(&plain[..sig_at]);
    client.verify(&signed, &plain[sig_at..]).map_err(|_| fail("bad signature"))?;
    // The padding is sized for our key (the one that encrypted it).
    let end = crypto::strip_padding(&plain[..sig_at], key.size() > 256).ok_or(fail("bad padding"))?;
    plain.truncate(end);
    Ok((plain, client))
}
```

And the heart of `protect_open`, after writing the header with our certificate and the client's thumbprint:

```rust
let block_in = sec.client.size - OAEP_OVERHEAD;
let extra = sec.client.size > 256;
let pad = crypto::padding(body.len(), key.size(), block_in, extra);
crypto::push_padding(&mut body, pad, extra);
let encrypted_len = (body.len() + key.size()) / block_in * sec.client.size;
let len = (w.len() + encrypted_len) as u32;
w.patch_u32(4, len);
let mut signed = out.clone();
signed.extend_from_slice(&body);
body.extend_from_slice(&key.sign(&signed));
sec.client.encrypt(&body, &mut out)?;
```

**How it works:**

- `Frame` holds the chunk without its 8-byte header (step 3), so `frame_header` rebuilds it for the signature: the client signed the chunk as it sent it.
- The encrypted size is known before encrypting: `(plain + signature) / block_in` blocks of `size` bytes each, since the padding made the division exact.
- `open_channel` reads the sequence header and request from `plain` the same way for both policies: the security is a layer around the step 4 code, not a second copy of it.
- On Renew, `ch.security = security` installs new keys at once. A real server keeps the old ones until the client uses the new token (fastua does): miniua works with clients that renew between requests, as the fastua client does.

**Common mistakes:** signing the header with the size *before* patching it; padding for the wrong key; checking the client's signature with our key size; forgetting that the signature is inside the encrypted part.

## Solution 11.3 — MSG protection

[`unprotect`](../../../course/scratch/reference/src/channel.rs#L298) · [`protect`](../../../course/scratch/reference/src/channel.rs#L323)

```rust
fn unprotect(ch: &Channel, frame: &Frame) -> Result<Vec<u8>, Fatal> {
    let Some(sec) = &ch.security else { return Ok(frame.body[8..].to_vec()) };
    let fail = |reason| Fatal::Protocol(status::BAD_SECURITY_CHECKS_FAILED, reason);
    let mut chunk = frame_header(b"MSGF", frame.body.len());
    chunk[3] = frame.chunk;
    chunk.extend_from_slice(&frame.body);
    if sec.mode == Mode::SignAndEncrypt {
        sec.keys.client.decrypt(&mut chunk[SYM_HEADER_LEN..]).map_err(|_| fail("cannot decrypt"))?;
    }
    let sig_at = chunk.len().checked_sub(SIGNATURE_LEN).filter(|&n| n >= SYM_HEADER_LEN + 8).ok_or(fail("too short"))?;
    if !sec.keys.client.verify(&chunk[..sig_at], &chunk[sig_at..]) {
        return Err(fail("bad signature"));
    }
    let end = match sec.mode {
        Mode::SignAndEncrypt => SYM_HEADER_LEN + crypto::strip_padding(&chunk[SYM_HEADER_LEN..sig_at], false).ok_or(fail("bad padding"))?,
        _ => sig_at,
    };
    Ok(chunk[SYM_HEADER_LEN..end].to_vec())
}

fn protect(ch: &Channel, chunk: &mut Vec<u8>) {
    let Some(sec) = &ch.security else {
        let len = chunk.len() as u32;
        chunk[4..8].copy_from_slice(&len.to_le_bytes());
        return;
    };
    if sec.mode == Mode::SignAndEncrypt {
        let pad = crypto::padding(chunk.len() - SYM_HEADER_LEN, SIGNATURE_LEN, AES_BLOCK, false);
        crypto::push_padding(chunk, pad, false);
    }
    let len = (chunk.len() + SIGNATURE_LEN) as u32;
    chunk[4..8].copy_from_slice(&len.to_le_bytes());
    let sig = sec.keys.server.sign(chunk);
    chunk.extend_from_slice(&sig);
    if sec.mode == Mode::SignAndEncrypt {
        sec.keys.server.encrypt(&mut chunk[SYM_HEADER_LEN..]).expect("whole blocks");
    }
}
```

**How it works:**

- `message` checks the channel id and token id (clear, at the start of the body) before calling `unprotect`, then the sequence number after: the sequence number is inside the protected part, so only a genuine message can move it.
- The padding of a symmetric message never needs the extra byte: AES blocks are 16 bytes.
- `expect("whole blocks")`: `protect` padded the chunk itself, so a failure would be a bug in miniua, not in the input.

**Common mistakes:** verifying before decrypting (the signature is encrypted too); signing with the client keys; computing the padding over the whole chunk instead of from the sequence header on (the header is not encrypted).

## Solution 11.4 — Session signatures

[`create_session`](../../../course/scratch/reference/src/services/session.rs#L24) · [`check_client_signature`](../../../course/scratch/reference/src/services/session.rs#L133)

```rust
// In create_session, at the end of the response:
match key {
    Some(key) => {
        let data = [client_cert.as_deref().unwrap_or(&[]), &client_nonce].concat();
        w.string(crypto::RSA_SHA256);
        w.bytes(Some(&key.sign(&data)));
    }
    None => {
        w.str(None);
        w.bytes(None);
    }
}

fn check_client_signature(conn: &Connection, s: usize, signature: &[u8]) -> Result<(), u32> {
    let Some(sec) = conn.channel.as_ref().and_then(|c| c.security.as_ref()) else { return Ok(()) };
    let key = conn.server.key.as_ref().unwrap();
    let session = &conn.sessions[s];
    if session.client_cert.as_deref() != Some(&sec.client.der[..]) {
        return Err(status::BAD_SECURITY_CHECKS_FAILED);
    }
    let data = [&key.cert[..], &session.nonce].concat();
    sec.client.verify(&data, signature).map_err(|_| status::BAD_APPLICATION_SIGNATURE_INVALID)
}
```

**How it works:** `key` is `Some` only on a secured channel (`conn.server.key.as_ref().filter(|_| secure)`): on a None channel of a server that has a certificate, CreateSession sends no certificate and no signature, as the specification asks. The session nonce checked is the one of CreateSession, or of the previous ActivateSession: each activation returns a new one (step 6), which the next activation must sign.

**Common mistakes:** signing our own nonce; checking the signature against the certificate sent in CreateSession without checking that it is the channel's (a client could then use someone else's channel).

## Solution 11.5 — Endpoints

[`endpoints`](../../../course/scratch/reference/src/services/discovery.rs#L32) · [`write_endpoints`](../../../course/scratch/reference/src/services/discovery.rs#L42)

```rust
pub fn endpoints(server: &Shared) -> Vec<(&'static str, Mode)> {
    let mut list = vec![(crypto::POLICY_NONE, Mode::None)];
    if server.key.is_some() {
        list.push((crypto::POLICY_BASIC256SHA256, Mode::Sign));
        list.push((crypto::POLICY_BASIC256SHA256, Mode::SignAndEncrypt));
    }
    list
}
```

`write_endpoints` loops over this list, writes `server.key`'s certificate in every endpoint, and the security level from the mode (0, 1, 2).
