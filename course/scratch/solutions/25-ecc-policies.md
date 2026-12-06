# Solution — Step 25, the ECC security policies

[Statement](../steps/25-ecc-policies.md) · Reference code: fastua's [`ecc.rs`](../../../crates/fastua/src/ecc.rs), the ECC parts of [`channel.rs`](../../../crates/fastua/src/channel.rs), [`pki.rs`](../../../crates/fastua/src/pki.rs) and [`crypto.rs`](../../../crates/fastua/src/crypto.rs).

## Solution 25.1 — The suite table

[`Suite`](../../../crates/fastua/src/ecc.rs#L44) · [`Suite::uri`](../../../crates/fastua/src/ecc.rs#L90) · [`Suite::sym_key_len`](../../../crates/fastua/src/ecc.rs#L138) · [`Suite::security_level`](../../../crates/fastua/src/ecc.rs#L147) · [`Policy::from_uri`](../../../crates/fastua/src/crypto.rs#L81)

**Approach, step by step:**

1. Two enums and a `Copy` struct of both: a suite is one byte pair, passed by value everywhere.
2. One method per parameter, each a `match` on the curve, the cipher or both.
3. In `crypto.rs`, wrap the suite in `Policy::Ecc` and add an arm to each method that differs.

```rust
#[derive(Clone, Copy, PartialEq, Eq, Debug, Hash)]
pub struct Suite { pub curve: Curve, pub cipher: Cipher }

impl Suite {
    pub const ALL: [Suite; 6] = [
        Suite { curve: Curve::NistP256, cipher: Cipher::AesGcm },
        Suite { curve: Curve::NistP256, cipher: Cipher::ChaChaPoly },
        Suite { curve: Curve::NistP384, cipher: Cipher::AesGcm },
        Suite { curve: Curve::NistP384, cipher: Cipher::ChaChaPoly },
        Suite { curve: Curve::Curve25519, cipher: Cipher::AesGcm },
        Suite { curve: Curve::Curve25519, cipher: Cipher::ChaChaPoly },
    ];
    pub const LEGACY: [Suite; 2] = [
        Suite { curve: Curve::NistP256, cipher: Cipher::AesCbc },
        Suite { curve: Curve::NistP384, cipher: Cipher::AesCbc },
    ];

    pub fn every() -> impl Iterator<Item = Suite> {
        Suite::ALL.into_iter().chain(Suite::LEGACY)
    }

    pub fn is_aead(self) -> bool {
        self.cipher != Cipher::AesCbc
    }

    pub fn sym_signature_len(self) -> usize {
        match (self.cipher, self.curve) {
            (Cipher::AesCbc, Curve::NistP384) => 48,
            (Cipher::AesCbc, _) => 32,
            _ => TAG_LEN,
        }
    }

    pub fn from_uri(uri: &str) -> Option<Suite> {
        Suite::every().find(|s| s.uri() == uri)
    }

    pub fn nonce_len(self) -> usize {
        match self.curve { Curve::NistP256 => 64, Curve::NistP384 => 96, Curve::Curve25519 => 32 }
    }

    pub fn secret_len(self) -> usize {
        match self.curve { Curve::NistP384 => 48, _ => 32 }
    }

    pub fn signature_len(self) -> usize {
        match self.curve { Curve::NistP384 => 96, _ => 64 }
    }

    pub fn sym_key_len(self) -> usize {
        match (self.curve, self.cipher) {
            (Curve::NistP384, _) | (_, Cipher::ChaChaPoly) => 32,
            _ => 16,
        }
    }

    pub fn security_level(self) -> u8 {
        if !self.is_aead() {
            return if self.curve == Curve::NistP384 { 4 } else { 2 };
        }
        match self.curve { Curve::NistP384 => 30, _ => 10 }
    }
    // uri(): a match on (curve, cipher) returning the eight URIs;
    // agreement(), hkdf(), aead(): aws-lc's algorithm for the suite.
}
```

In `crypto.rs`:

```rust
pub enum Policy { None, Basic256Sha256, Aes128Sha256RsaOaep, Aes256Sha256RsaPss, Ecc(crate::ecc::Suite) }

pub fn from_uri(uri: &str) -> Option<Policy> {
    Some(match uri {
        URI_NONE => Policy::None,
        URI_BASIC256SHA256 => Policy::Basic256Sha256,
        URI_AES128_SHA256_RSAOAEP => Policy::Aes128Sha256RsaOaep,
        URI_AES256_SHA256_RSAPSS => Policy::Aes256Sha256RsaPss,
        _ => return crate::ecc::Suite::from_uri(uri).map(Policy::Ecc),
    })
}
pub fn is_ecc(self) -> bool { matches!(self, Policy::Ecc(_)) }
pub fn ecc(self) -> Option<crate::ecc::Suite> { match self { Policy::Ecc(s) => Some(s), _ => None } }
pub fn is_aead(self) -> bool { matches!(self, Policy::Ecc(s) if s.is_aead()) }
// uri, security_level, asym_signature_uri, sym_signature_len, nonce_len: one `Policy::Ecc(s) => s.…()` arm each
```

**How it works:** `Policy` stays `Copy` and two bytes wide, so the channel code keeps passing it by value. `is_aead` with a guard in `matches!` is what the hot path asks (`send_response`, `finish_chunk`): it compiles to two byte comparisons. `from_uri` compares at most twelve strings, once per OpenSecureChannel.

**Common mistakes:** a `uri()` that returns an empty string for `Curve25519 + AesCbc` and a `from_uri` that searches every combination (the empty URI would then parse); AES-128 for ECC_nistP384_AesGcm.

## Solution 25.2 — Ephemeral keys and HKDF

[`Ephemeral::generate`](../../../crates/fastua/src/ecc.rs#L251) · [`Ephemeral::agree`](../../../crates/fastua/src/ecc.rs#L260) · [`derive`](../../../crates/fastua/src/ecc.rs#L295)

```rust
impl Ephemeral {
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
}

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

**How it works:** aws-lc checks that the peer's point is on the curve inside `agree_ephemeral` (an invalid-curve attack feeds a point of a weaker curve to learn bits of the private key): the server does not need its own check. The `0x04` byte means "uncompressed point"; OPC UA drops it from the wire because it is always the same. `expect` is safe: HKDF fails only for an output longer than 255 hash lengths, and the longest material here is 96 bytes.

**Common mistakes:** `bytes[1..]` for X25519 too (its key has no prefix: the nonce is then 31 bytes); a `derive` that builds the salt twice.

## Solution 25.3 — AEAD keys

[`AeadKeys`](../../../crates/fastua/src/ecc.rs#L314) · [`EccKeys::derive`](../../../crates/fastua/src/ecc.rs#L373)

```rust
impl AeadKeys {
    fn new(suite: Suite, material: &[u8]) -> CResult<AeadKeys> {
        if !suite.is_aead() {
            return Err(CryptoError);
        }
        let k = suite.sym_key_len();
        Ok(AeadKeys {
            key: aead::LessSafeKey::new(aead::UnboundKey::new(suite.aead(), &material[..k])?),
            iv: material[k..k + IV_LEN].try_into().map_err(|_| CryptoError)?,
        })
    }

    #[inline]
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

    #[inline]
    pub fn seal(&self, token: u32, prev_seq: u32, aad: &[u8], data: &mut [u8]) -> CResult<[u8; TAG_LEN]> {
        let tag = self.key.seal_in_place_separate_tag(self.nonce(token, prev_seq), aead::Aad::from(aad), data)?;
        tag.as_ref().try_into().map_err(|_| CryptoError)
    }

    #[inline]
    pub fn open(&self, token: u32, prev_seq: u32, aad: &[u8], data: &mut [u8], tag: &[u8]) -> CResult<()> {
        self.key.open_in_place_separate_tag(self.nonce(token, prev_seq), aead::Aad::from(aad), tag, data)?;
        Ok(())
    }
}

impl EccKeys {
    pub fn derive(suite: Suite, ikm: &mut [u8], secret: &[u8], client_nonce: &[u8], server_nonce: &[u8])
        -> CResult<EccKeys> {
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
}
```

**How it works:** `LessSafeKey` is aws-lc's AEAD key with a caller-chosen nonce; "less safe" because uniqueness is now the caller's job, which §1.4 of the statement guarantees. The key schedule (AES round keys, GHASH table) is built once in `new`, per token; a message costs only the nonce (eight XORs) and one pass. `seal` and `open` are `#[inline]`: they sit inside `finish_chunk` and `unprotect`, the two functions every message goes through. `ikm` is `&mut`: the caller keeps the accumulated value on the channel for the next renewal.

**Common mistakes:** the sequence number of the message being sent in the nonce (the receiver masks with the last one it received, so the first message fails); an IKM reset on renewal.

## Solution 25.4 — The deprecated policies

[`Cbc`](../../../crates/fastua/src/ecc.rs#L394) · [`CbcKeys`](../../../crates/fastua/src/ecc.rs#L433) · [`LegacyKeys::derive`](../../../crates/fastua/src/ecc.rs#L500)

```rust
impl CbcKeys {
    fn new(suite: Suite, material: &[u8]) -> CResult<CbcKeys> {
        let s = suite.sym_signature_len();
        let alg = if s == 48 { hmac::HMAC_SHA384 } else { hmac::HMAC_SHA256 };
        let cbc = match material.len() > s {
            true => Some(Cbc::new(&material[s..s + suite.sym_key_len()], &material[s + suite.sym_key_len()..])?),
            false => None,
        };
        Ok(CbcKeys { mac: hmac::Key::new(alg, &material[..s]), sig_len: s, cbc })
    }

    pub fn sign_parts(&self, parts: &[&[u8]]) -> hmac::Tag {
        let mut ctx = hmac::Context::with_key(&self.mac);
        for p in parts {
            ctx.update(p);
        }
        ctx.sign()
    }

    pub fn verify_parts(&self, parts: &[&[u8]], sig: &[u8]) -> bool {
        let expected = self.sign_parts(parts);
        aws_lc_rs::constant_time::verify_slices_are_equal(expected.as_ref(), sig).is_ok()
    }
    // encrypt / decrypt: self.cbc.as_ref().ok_or(CryptoError)?.encrypt(data)
}

impl LegacyKeys {
    pub fn derive(suite: Suite, secret: &[u8], client_nonce: &[u8], server_nonce: &[u8], encrypt: bool)
        -> CResult<LegacyKeys> {
        if suite.is_aead() {
            return Err(CryptoError);
        }
        let s = suite.sym_signature_len();
        let len = if encrypt { s + suite.sym_key_len() + CBC_BLOCK } else { s };
        let local = derive(suite, secret, b"opcua-server", server_nonce, client_nonce, len);
        let remote = derive(suite, secret, b"opcua-client", client_nonce, server_nonce, len);
        Ok(LegacyKeys { remote: CbcKeys::new(suite, &remote)?, local: CbcKeys::new(suite, &local)? })
    }
}
```

**How it works:** these policies are kept for older clients, rarely used, so they use aws-lc's `hmac::Context` instead of step 23's precomputed `HmacSha256` (which only does SHA-256). The `Option<Cbc>` makes "encrypt in Sign mode" an error instead of a silent no-op. Because L is part of the HKDF input, the Sign and SignAndEncrypt signing keys differ even for the same secret: both sides must agree on the mode before deriving.

**Common mistakes:** deriving the full material in Sign mode (the signatures then never match a conforming client).

## Solution 25.5 — Certificates per curve

[`SigningKey`](../../../crates/fastua/src/ecc.rs#L210) · [`Suite::verify`](../../../crates/fastua/src/ecc.rs#L199) · [`load_ecc`](../../../crates/fastua/src/pki.rs#L399) · [`generate_self_signed_ecc`](../../../crates/fastua/src/pki.rs#L541) · [`Pki::certificate_for`](../../../crates/fastua/src/pki.rs#L382)

```rust
fn load_ecc(root: &Path, curve: crate::ecc::Curve, application_uri: &str, hostname: &str) -> Result<EccOwn, String> {
    let name = curve_name(curve);
    let cert_path = root.join(format!("own/certs/fastua_{name}.der"));
    let key_path = root.join(format!("own/private/fastua_{name}.pk8"));
    let io = |e: std::io::Error| format!("{}: {e}", root.display());
    if !cert_path.exists() || !key_path.exists() {
        let (cert, key) = generate_self_signed_ecc(curve, application_uri, hostname).map_err(|e| format!("{e:?}"))?;
        write_private(&key_path, &key).map_err(io)?;
        std::fs::write(&cert_path, &cert).map_err(io)?;
    }
    let cert_der = std::fs::read(&cert_path).map_err(io)?;
    let key_der = std::fs::read(&key_path).map_err(io)?;
    let info = inspect(&cert_der).map_err(|c| format!("{}: invalid certificate (0x{c:08X})", cert_path.display()))?;
    if info.curve != Some(curve) {
        return Err(format!("{}: not a {name} certificate", cert_path.display()));
    }
    let key = crate::ecc::SigningKey::from_pkcs8(curve, &key_der)
        .map_err(|_| format!("{}: invalid private key", key_path.display()))?;
    let probe = key.sign(b"fastua").map_err(|_| format!("{}: unusable key", key_path.display()))?;
    let suite = crate::ecc::Suite { curve, cipher: crate::ecc::Cipher::AesGcm };
    if suite.verify(&info.rsa_public_key, b"fastua", &probe).is_err() {
        return Err(format!("{} does not match {}", cert_path.display(), key_path.display()));
    }
    Ok(EccOwn { curve, thumbprint: thumbprint(&cert_der), cert_der, key })
}

pub fn certificate_for(&self, policy: crate::crypto::Policy) -> &[u8] {
    match policy.ecc().and_then(|s| self.ecc_own(s.curve)) {
        Some(own) => &own.cert_der,
        None => &self.cert_der,
    }
}
```

`Pki::open` ends with `ecc: [NistP256, NistP384, Curve25519].into_iter().map(|c| load_ecc(root, c, uri, host)).collect::<Result<_, _>>()?`. `SigningKey::from_pkcs8` and `Suite::verify` pick the `_FIXED` ECDSA algorithms (raw `r | s`, as OPC UA sends them) or Ed25519. `generate_self_signed_ecc` is step 19's generator with `KeyPair::generate_for(&PKCS_ECDSA_P256_SHA256 | &PKCS_ECDSA_P384_SHA384 | &PKCS_ED25519)` and key usages digital signature, content commitment and key cert sign.

**How it works:** the probe signature is the only way to check that a private key belongs to a certificate without parsing the PKCS#8 structure: an ECDSA signature is randomised, so the check signs and verifies instead of comparing bytes. `collect::<Result<Vec<_>, _>>()` stops at the first failing curve, so a damaged file stops the server at start with its path in the message. `certificate_for` is used by GetEndpoints (each endpoint advertises the certificate a client must use) and by CreateSession (step 26).

**Common mistakes:** the ASN.1 ECDSA algorithms (`ECDSA_P256_SHA256_ASN1`): signatures are then 70-72 bytes of DER and no OPC UA client verifies them.

## Solution 25.6 — The channel

[`Connection::unprotect_ecc`](../../../crates/fastua/src/channel.rs#L582) · [`Connection::derive_keys`](../../../crates/fastua/src/channel.rs#L720) · [`sign_open_ecc`](../../../crates/fastua/src/channel.rs#L1234) · [`Connection::unprotect`](../../../crates/fastua/src/channel.rs#L855) · [`Connection::finish_chunk`](../../../crates/fastua/src/channel.rs#L1107)

**Approach, step by step:** follow one OpenSecureChannel through the code (check, derive, answer), then one MSG in each direction.

The ECC branch of `derive_keys`:

```rust
Policy::Ecc(suite) => {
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
        let keys = EccKeys::derive(suite, &mut ikm, &secret, client_nonce, server_nonce).map_err(|_| kd())?;
        Ok((Some(Keys::Ecc(keys)), ikm))
    } else {
        let encrypt = mode == Mode::SignAndEncrypt;
        let k = LegacyKeys::derive(suite, &secret, client_nonce, server_nonce, encrypt);
        Ok((Some(Keys::EccCbc(k.map_err(|_| kd())?)), Vec::new()))
    }
}
```

The response:

```rust
fn sign_open_ecc(w: &mut Writer, suite: ecc::Suite, own: &EccOwn, client: &CertInfo, mut body: Vec<u8>,
                 chained: Option<&[u8]>) -> Result<Vec<u8>, Fatal> {
    w.bytes(Some(&own.cert_der));
    w.bytes(Some(&client.thumbprint));
    body.push(0); // no encryption: one padding byte, no padding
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
    Ok(sig)
}
```

`send_open_response` calls it with `chained = Some(&msg.request_sig)` on the first exchange of an AEAD policy, and stores the returned signature as `channel_thumbprint`.

Receiving an AEAD chunk (inside `unprotect`):

```rust
Keys::Ecc(k) => {
    let prev = self.last_client_seq.unwrap_or(0);
    end = end.checked_sub(TAG_LEN).filter(|&e| e >= 16).ok_or(checks_failed("message too short"))?;
    let (msg, tag) = rx.split_at_mut(end);
    let ok = if encrypt {
        let mut aad = [0u8; 16];
        aad[..8].copy_from_slice(&self.hdr);
        aad[8..].copy_from_slice(&msg[..8]);
        k.remote.open(token_id, prev, &aad, &mut msg[8..], tag)
    } else {
        let aad = &mut self.out;
        aad.clear();
        aad.extend_from_slice(&self.hdr);
        aad.extend_from_slice(msg);
        k.remote.open(token_id, prev, aad, &mut [], tag)
    };
    ok.map_err(|_| checks_failed("authentication failed"))?;
    return self.accept(use_prev, end);
}
```

Sending (at the top of `finish_chunk`):

```rust
if let Some(Keys::Ecc(k)) = keys {
    let size = (buf.len() - start + TAG_LEN) as u32;
    write_msg_header(&mut buf[start..start + MSG_HEADER_LEN], kind, size, ch.id, token, seq, request_id);
    let prev = seq.wrapping_sub(1);
    let tag = if mode == Mode::SignAndEncrypt {
        let (aad, data) = buf[start..].split_at_mut(SYM_CLEAR_LEN);
        k.local.seal(token, prev, aad, data)
    } else {
        k.local.seal(token, prev, &buf[start..], &mut [])
    };
    buf.extend_from_slice(&tag.map_err(|_| checks_failed("encryption failed"))?);
    return Ok(());
}
```

**How it works:**

- **Where the header comes from.** The connection reads the 8-byte message header (`MSG` + chunk type + size) into `self.hdr` and the rest of the chunk into `rx`. The AAD is `hdr | channel id | token id`; in SignAndEncrypt the server rebuilds it in a 16-byte stack array instead of moving the buffer. In Sign mode the whole chunk is AAD: it is copied into the connection's spare buffer `self.out`, which is already allocated, so the copy costs no allocation.
- **One pass on the way out.** The header is written with the final size (body + tag) before sealing, since it is authenticated; the tag is appended after. No padding, no second pass for a signature.
- **Sequence numbers.** ECC channels number messages from 0, and the OpenSecureChannel exchange uses number 0 in each direction. The first MSG a side sends is number 1, sealed with `prev = 0`, which is exactly the last number the receiver holds (the OpenSecureChannel's). `seq.wrapping_sub(1)` on the sender and `last_client_seq` on the receiver are the same value for every message in order; a missing, repeated or reordered chunk changes it and the tag check fails. `unwrap_or(0)` only covers a stream without an OpenSecureChannel, which never reaches this code.
- **Renewal.** `issue_token` keeps the old keys as `prev_keys` until the client uses the new token, as for RSA; `ikm` is replaced by the accumulated value returned by `derive_keys`.

**Common mistakes:** sealing before writing the size into the header (the tag covers a size of 0); a Sign-mode tag over the chunk without its 8-byte message header; RSA's ExtraPaddingSize logic on the deprecated ECC policies (their padding is for AES blocks only, one size byte).

## When you are done — the answer

RSA encrypts its OpenSecureChannel because its nonces are secret: both sides derive the keys from the two nonces, so anyone who read them would have the channel keys. In ECC the nonces are **public** keys; the secret is the ECDH result, which never travels. Encryption would only hide the nonces and the request parameters (lifetime, mode), which reveal nothing useful. The signature still matters: it binds each ephemeral key to a certificate, so a man in the middle cannot substitute its own.

An attacker who records everything learns the certificates and the ephemeral public keys. Even if the server's or the client's certificate key is stolen later, the recorded traffic stays secret: the ephemeral private keys were dropped after one agreement (the `self` of `agree`). That is forward secrecy, which the RSA policies cannot offer: there, a stolen server key decrypts the recorded OpenSecureChannel request, hence the nonces, hence every key of that channel.

## Going further

- Main course: [module 8](../../modules/08-security-ecc.md), exercises 8.1 to 8.5, 8.8 and 8.9.
- Force ChaCha20 to win: run `bench/step25.rs` on a Raspberry Pi 3 or an emulated CPU without AES instructions (`qemu-aarch64 -cpu cortex-a53,aes=off`) and compare the first two lines.
- Count the bytes: send the same 100-value Read over Basic256Sha256 and ECC_nistP256_AesGcm in SignAndEncrypt with a packet capture; how much of the difference is padding, signature size and tag?
