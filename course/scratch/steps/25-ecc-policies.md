# Step 25 — The ECC security policies

RSA has served OPC UA for fifteen years, at a price: a 2 048-bit private-key operation takes ~250 µs, certificates are large, and encrypting a message's body takes an AES pass plus an HMAC pass. OPC UA 1.05 adds policies built on elliptic curves: the OpenSecureChannel nonces become ephemeral public keys (forward secrecy: a stolen certificate key does not decrypt recorded traffic), keys come from HKDF, and each message is protected by one authenticated-encryption pass. This step adds the eight ECC policies to your server: three curves times two AEAD ciphers, plus the two deprecated AES-CBC ones that older clients still use.

| | |
|---|---|
| **Specification** | [Part 6 §6.8](https://reference.opcfoundation.org/Core/Part6/v105/docs/6.8) (ECC: key agreement, key derivation), [Part 6 §6.7.2](https://reference.opcfoundation.org/Core/Part6/v105/docs/6.7.2) (message security, sequence numbers), [Part 7](https://reference.opcfoundation.org/Core/Part7/v105/docs/) (ECC_* SecurityPolicy profiles), [RFC 5869](https://www.rfc-editor.org/rfc/rfc5869) (HKDF), [RFC 7748](https://www.rfc-editor.org/rfc/rfc7748) (X25519), [RFC 8032](https://www.rfc-editor.org/rfc/rfc8032) (Ed25519), [RFC 5116](https://www.rfc-editor.org/rfc/rfc5116) (AEAD) |
| **You write** | `src/ecc.rs` complete; the `Ecc` variant of `crypto::Policy` and its arms; in `src/pki.rs` the ECC certificates (`EccOwn`, `load_ecc`, `generate_self_signed_ecc`, `ecc_own`, `certificate_for`); in `src/channel.rs` the ECC paths (`unprotect_ecc`, `sign_open_ecc`, the `Ecc` and `EccCbc` keys in `derive_keys`, `unprotect` and `finish_chunk`); `ServerConfig::all_endpoints` with the ECC endpoints |
| **Tests** | [`tests/step25.rs`](../tests/step25.rs) · `cargo course scratch check 25` |
| **Benchmark** | [`bench/step25.rs`](../bench/step25.rs) · `cargo course scratch bench 25` |
| **Solution** | [solutions/25-ecc-policies.md](../solutions/25-ecc-policies.md) · reference code: fastua's [`ecc.rs`](../../../crates/fastua/src/ecc.rs), the ECC parts of [`channel.rs`](../../../crates/fastua/src/channel.rs) and [`pki.rs`](../../../crates/fastua/src/pki.rs) |
| **Prerequisite** | step 24 |
| **Main course** | [module 8](../../modules/08-security-ecc.md), exercises 8.1 to 8.5, 8.8 and 8.9 |

## What you build

`ecc::Suite { curve, cipher }` with one method per parameter; `Ephemeral` (generate, agree); `derive` (HKDF as Part 6 lays it out); `EccKeys` with IKM chaining and `AeadKeys` (seal, open, masked IV); `LegacyKeys` and `CbcKeys` for ECC_nistP256 and ECC_nistP384; `SigningKey` (ECDSA, Ed25519). Your PKI creates one certificate per curve next to the RSA one, and your channel opens, renews and protects messages with any of the eight policies. The session services over ECC (channel-bound signatures, encrypted passwords) come at step 26: this step's tests talk to the server with GetEndpoints, which needs no session.

## Learning goals

- **OPC UA:** the eight ECC policies and what each fixes; why the ECC OpenSecureChannel is signed but never encrypted; the nonce as an ephemeral public key; HKDF with salt = info and the two labels; IKM chaining across renewals (SecureChannelEnhancements); the AEAD message layout, its masked IV, and why sequence numbers start at 0 and must never wrap; one server certificate per curve.
- **Rust:** methods that consume `self` to make a key single-use (`Ephemeral::agree`); a `Copy` struct of two enums as a policy table; implementing a library trait for a local type (`hkdf::KeyType`); `split_at_mut` to seal one part of a buffer with the other as AAD; `#[allow(clippy::large_enum_variant)]` and when a large variant is the right choice.
- **Performance:** one AEAD pass (~75 ns for a Read with AES-128-GCM) instead of HMAC + AES-CBC (~250 ns at step 23); AES-GCM vs ChaCha20-Poly1305 with and without AES instructions; X25519 and ECDSA P-256 vs RSA-2 048 at channel opening (tens of µs instead of hundreds); a tag of 16 bytes and no padding: smaller messages.

## Before you start

`cargo course scratch check 24` passes. Read Part 6 §6.8 and the Part 7 profile of ECC_nistP256_AesGcm. Your step 24 `ecc.rs` holds the `Curve` enum: this step fills the rest of the file.

## 1. OPC UA: the rules

### 1.1 Eight policies

| Policy | Curve | Key agreement | Signature | HKDF | Symmetric |
|---|---|---|---|---|---|
| ECC_nistP256_AesGcm | P-256 | ECDH | ECDSA SHA-256 | SHA-256 | AES-128-GCM |
| ECC_nistP256_ChaChaPoly | P-256 | ECDH | ECDSA SHA-256 | SHA-256 | ChaCha20-Poly1305 |
| ECC_nistP384_AesGcm | P-384 | ECDH | ECDSA SHA-384 | SHA-384 | AES-256-GCM |
| ECC_nistP384_ChaChaPoly | P-384 | ECDH | ECDSA SHA-384 | SHA-384 | ChaCha20-Poly1305 |
| ECC_curve25519_AesGcm | Curve25519 | X25519 | Ed25519 | SHA-256 | AES-128-GCM |
| ECC_curve25519_ChaChaPoly | Curve25519 | X25519 | Ed25519 | SHA-256 | ChaCha20-Poly1305 |
| ECC_nistP256 (deprecated) | P-256 | ECDH | ECDSA SHA-256 | SHA-256 | AES-128-CBC + HMAC-SHA256 |
| ECC_nistP384 (deprecated) | P-384 | ECDH | ECDSA SHA-384 | SHA-384 | AES-256-CBC + HMAC-SHA384 |

All share the URI prefix `http://opcfoundation.org/UA/SecurityPolicy#` followed by the name. The lengths that follow from the curve: nonce (public key) 64, 96 or 32 bytes; shared secret 32, 48 or 32; signature 64, 96 or 64 (ECDSA as raw `r | s`, not ASN.1). The AEAD tag is 16 bytes, the IV 12. fastua's security levels: 10 for the 256-bit AEAD suites, 30 for P-384 (it rates like Aes256_Sha256_RsaPss), 2 and 4 for the deprecated ones, plus one for SignAndEncrypt. The `SignatureData.algorithm` of an ECC signature is the policy URI itself.

`all_endpoints` offers the six AEAD policies in both modes; the deprecated ones are only offered when configured.

### 1.2 The OpenSecureChannel

Same chunk layout as RSA, but **signed only**: the body, one padding byte (0, meaning no padding), then the signature over everything before it, message header included. Nothing to hide: the `ClientNonce` is the client's ephemeral public key, the `ServerNonce` the server's; for P-256 and P-384 the uncompressed point **without** its leading `0x04` (x | y), for Curve25519 the 32-byte X25519 key. Each side computes the shared secret from its private key and the other's public key.

The server checks, in order: the client certificate is valid (step 24) and its key is on the policy's curve (else Bad_SecurityPolicyRejected), the receiver thumbprint is the thumbprint of the server's certificate **for that curve**, the certificate is the same as at the channel's first exchange, then the signature. Its response carries its curve certificate and the client's thumbprint, and is signed with the curve key.

**SecureChannelEnhancements** (AEAD policies): on the first exchange, the server signs its response followed by the client's request signature. That response signature is kept as the channel's ChannelThumbprint; step 26's session signatures include it, so they cannot be replayed on another channel.

### 1.3 Keys

```text
salt = info = L (UInt16, little endian) | label | sender nonce | receiver nonce
material    = HKDF-Expand(HKDF-Extract(salt, IKM), info, L)
```

Label `opcua-client` with the client nonce first for what the client sends; `opcua-server` with the server nonce first for what the server sends. AEAD policies: L = key + 12-byte IV; the IKM is an accumulator, zero on a new channel, XORed with each exchange's shared secret (first exchange and every renewal), so a renewal's keys depend on every earlier exchange. Deprecated policies: the IKM is the shared secret itself; L = signing key (32 or 48 bytes) + encryption key + 16-byte IV in SignAndEncrypt, the signing key alone in Sign.

### 1.4 AEAD messages

```text
| header 12 | token id 4 | sequence number 4 | request id 4 | body ... | tag 16 |
 '------ AAD (SignAndEncrypt) ------'  '------- encrypted (SignAndEncrypt) -------'
```

In SignAndEncrypt the 16 clear bytes (message header, channel id, token id) are the additional authenticated data and the rest is encrypted; in Sign nothing is encrypted and the whole chunk is the AAD of an empty message. No padding.

The 12-byte nonce of each message is the derived IV with the TokenId XORed into bytes 0-3 and the **previous** sequence number in that direction XORed into bytes 4-7 (little endian). An AEAD key must never see the same nonce twice: the sequence number does not repeat within a token, and each token has new keys. That is also why ECC channels number messages from **0** and do not use RSA's wrap-around below 1 024 (§6.7.2.4): a renewal must come before the counter wraps.

## 2. The Rust you need

### 2.1 A key you can use once

```rust
pub struct Ephemeral { key: agreement::EphemeralPrivateKey, pub public: Vec<u8> }
impl Ephemeral {
    pub fn agree(self, suite: Suite, peer_nonce: &[u8]) -> CResult<Vec<u8>> { /* ... */ }
}
```

aws-lc's `agree_ephemeral` takes the private key by value; so does `agree`. After one agreement the key is gone, and the compiler refuses a second use. Copy `public` out before calling `agree` if you still need it (the tests do).

### 2.2 A trait for a length

aws-lc's HKDF wants the output length as a value of a type implementing `hkdf::KeyType`:

```rust
struct Len(usize);
impl hkdf::KeyType for Len { fn len(&self) -> usize { self.0 } }
prk.expand(&[&salt], Len(len))?.fill(&mut out)?;
```

The orphan rule allows it: the trait is foreign, the type is yours.

### 2.3 Sealing one half of a buffer with the other

```rust
let (aad, data) = buf[start..].split_at_mut(16);    // header | rest
let tag = keys.local.seal(token, prev, aad, data)?;  // aad: &[u8] (reborrowed), data: &mut [u8]
buf.extend_from_slice(&tag);
```

`split_at_mut` hands out two non-overlapping borrows of one buffer, so the message is sealed in place without copying its header.

## 3. Performance: what to expect

| Measure (`bench/step25.rs`) | fastua, dev VM |
|---|---|
| AES-128-GCM seal, 150 bytes | ~75 ns |
| ChaCha20-Poly1305 seal, 150 bytes | ~185 ns |
| AES-128-GCM tag only (Sign mode) | ~55 ns |
| AES-128-GCM seal, 1 KB | ~160 ns |
| HKDF-SHA256, one direction | ~0.7 µs |
| X25519 / ECDH P-256 / ECDH P-384, key pair + agreement | ~25 / ~45 / ~160 µs |
| Ed25519 / ECDSA P-256 / ECDSA P-384 sign | ~7 / ~16 / ~65 µs |

**One pass per message.** At step 23 a signed and encrypted Read cost an AES-CBC pass and an HMAC (two passes over the data, padding, 32-byte signature). AES-GCM encrypts and authenticates in one pass with the CPU's AES and carry-less multiply instructions, and adds a 16-byte tag without padding. fastua measured ~135 ns per Read in SignAndEncrypt with AES-GCM on the CI runners, against ~410 ns for the RSA policies.

**ChaCha20 is for CPUs without AES instructions.** On x86-64 and ARMv8 with crypto extensions AES-GCM wins; on small ARM cores without them, ChaCha20-Poly1305 is several times faster than a software AES. That is why the policies come in pairs.

**Opening a channel.** The server generates an ephemeral key, agrees, derives, and signs once: ~70 µs for P-256, ~35 µs for Curve25519, against ~500 µs for RSA-2 048 (one decryption, one signature). A server that accepts many short connections feels the difference.

**Large enum variants.** `Keys::Rsa(ChannelKeys)` is larger than the ECC variants: fastua keeps it inline (`#[allow(clippy::large_enum_variant)]`) because a boxed variant would add a pointer chase to every message, and there are only two `Keys` per channel.

## 4. The public items

```rust
// src/ecc.rs
pub const IV_LEN: usize = 12;  pub const TAG_LEN: usize = 16;  pub const CBC_BLOCK: usize = 16;
pub enum Curve { NistP256, NistP384, Curve25519 }
pub enum Cipher { AesGcm, ChaChaPoly, AesCbc }
pub struct Suite { pub curve: Curve, pub cipher: Cipher }
impl Suite {
    pub const ALL: [Suite; 6];  pub const LEGACY: [Suite; 2];  pub fn every() -> impl Iterator<Item = Suite>;
    pub fn is_aead(self) -> bool;  pub fn uri(self) -> &'static str;  pub fn from_uri(uri: &str) -> Option<Suite>;
    pub fn nonce_len(self) -> usize;  pub fn secret_len(self) -> usize;  pub fn signature_len(self) -> usize;
    pub fn sym_key_len(self) -> usize;  pub fn sym_signature_len(self) -> usize;  pub fn security_level(self) -> u8;
    pub fn certificate_hash(self, der: &[u8]) -> Vec<u8>;
    pub fn verify(self, public_key: &[u8], data: &[u8], sig: &[u8]) -> CResult<()>;
}
pub enum SigningKey { Ecdsa(EcdsaKeyPair), Ed25519(Ed25519KeyPair) }  // from_pkcs8(curve, der), sign(data)
pub struct Ephemeral { pub public: Vec<u8>, .. }  // generate(suite), agree(self, suite, peer), secret_keys, secret_cbc
pub fn derive(suite: Suite, ikm: &[u8], label: &[u8], sender: &[u8], receiver: &[u8], len: usize) -> Vec<u8>;
pub struct AeadKeys;   // seal(token, prev_seq, aad, data) -> [u8; 16], open(token, prev_seq, aad, data, tag)
pub struct EccKeys { pub remote: AeadKeys, pub local: AeadKeys }   // derive(suite, &mut ikm, secret, cn, sn)
pub struct Cbc;        // encrypt, decrypt (in place, whole blocks)
pub struct CbcKeys;    // sig_len, sign_parts, verify_parts, encrypt, decrypt
pub struct LegacyKeys { pub remote: CbcKeys, pub local: CbcKeys }  // derive(suite, secret, cn, sn, encrypt)

// src/crypto.rs: Policy::Ecc(Suite), is_ecc(), ecc(), is_aead(); the other methods get their Ecc arm
// src/pki.rs
pub struct EccOwn { pub curve: Curve, pub cert_der: Vec<u8>, pub key: SigningKey, pub thumbprint: [u8; 20] }
pub fn generate_self_signed_ecc(curve: Curve, application_uri: &str, hostname: &str) -> CResult<(Vec<u8>, Vec<u8>)>;
impl Pki { pub fn ecc_own(&self, curve: Curve) -> Option<&EccOwn>; pub fn certificate_for(&self, policy: Policy) -> &[u8]; }
```

`Ephemeral::secret_keys` and `secret_cbc` (keys of an EccEncryptedSecret, label `opcua-secret`, no IKM chaining) are used at step 26; write them now with the rest of the file.

## 5. Tasks

### Task 25.1 — The suite table ★☆☆

**How to proceed:** `Curve`, `Cipher`, `Suite` (all `Clone, Copy, PartialEq, Eq, Debug, Hash`), the constants, then one method per column of §1.1 and length of §1.1's paragraph. `from_uri` searches `every()`. `sym_key_len`: 32 for P-384 or ChaCha20, else 16. `sym_signature_len`: the tag (16) for AEAD, the HMAC length (32 or 48) for the deprecated ones. Private helpers pick aws-lc's algorithms: `agreement` (ECDH_P256, ECDH_P384, X25519), `hkdf` (HKDF_SHA256 or SHA384), `aead` (AES_128_GCM, AES_256_GCM, CHACHA20_POLY1305). In `crypto.rs`, `Policy::Ecc(Suite)` and its arms: `from_uri` falls back to `Suite::from_uri`, `uri`, `security_level`, `asym_signature_uri` (the policy URI), `sym_signature_len`, `is_aead`, `nonce_len`.

**Pitfalls:** AES-256 on P-384 even for GCM; a `Curve25519 + AesCbc` suite (no such policy: keep it out of `every`).

### Task 25.2 — Ephemeral keys and HKDF ★★☆

**How to proceed:** `Ephemeral::generate`: `agreement::EphemeralPrivateKey::generate(alg, &SystemRandom::new())`, its public key without the first byte on the NIST curves. `agree`: refuse a nonce of the wrong length, put `0x04` back on the NIST curves, `agree_ephemeral` with an `UnparsedPublicKey`. `derive` per §1.3 with the `Len` of §2.2.

**Pitfalls:** forgetting `0x04` (aws-lc refuses the point); L as big endian; using the salt as info only (salt and info are the same bytes).

### Task 25.3 — AEAD keys ★★☆

**How to proceed:** `AeadKeys::new(suite, material)`: key = the first `sym_key_len` bytes, IV = the next 12; `aead::LessSafeKey` (the API with explicit nonces). `nonce(token, prev_seq)` per §1.4. `seal` with `seal_in_place_separate_tag`, `open` with `open_in_place_separate_tag`. `EccKeys::derive(suite, ikm, secret, cn, sn)`: refuse an IKM whose length is not the secret's, XOR, derive `local` (opcua-server, sn, cn) and `remote` (opcua-client, cn, sn).

**Pitfalls:** masking with the sequence number of the message itself instead of the previous one; deriving from the secret instead of the accumulated IKM.

### Task 25.4 — The deprecated policies ★★☆

**How to proceed:** `Cbc` (AES-CBC with a fixed IV, like step 23's `SymKeys`); `CbcKeys::new(suite, material)`: an HMAC key (SHA-384 if the signature length is 48) of the first bytes, and a `Cbc` if the material is longer; `sign_parts` / `verify_parts` (constant time) over concatenated parts. `LegacyKeys::derive(suite, secret, cn, sn, encrypt)`: refuse AEAD suites; L per §1.3.

### Task 25.5 — Certificates per curve ★★☆

**How to proceed:** `SigningKey::from_pkcs8(curve, der)`: `EcdsaKeyPair::from_pkcs8` with `ECDSA_P256_SHA256_FIXED_SIGNING` or `ECDSA_P384_SHA384_FIXED_SIGNING`, `Ed25519KeyPair::from_pkcs8_maybe_unchecked`. `Suite::verify` with the `_FIXED` ECDSA algorithms or `ED25519`. `generate_self_signed_ecc` like step 19's RSA certificate, with rcgen's `KeyPair::generate_for(&PKCS_ECDSA_P256_SHA256 | &PKCS_ECDSA_P384_SHA384 | &PKCS_ED25519)`, key usage without the encipherment bits, CN `fastua <curve>`. `Pki::open` loads or creates `own/certs/fastua_<curve>.der` and `own/private/fastua_<curve>.pk8` for nistP256, nistP384 and curve25519, checks that the certificate is on that curve and that the key signs something the certificate verifies. `ecc_own(curve)`, and `certificate_for(policy)`: the curve's certificate for ECC policies, the RSA one otherwise (GetEndpoints and CreateSession use it).

**Pitfalls:** comparing the ECC key to the certificate by bytes (the PKCS#8 holds the private key; sign and verify instead).

### Task 25.6 — The channel ★★★

**Why it matters:** everything above is a library until the channel uses it; this is where the nonces, the IKM, the sequence numbers and the two kinds of keys meet.

**How to proceed:**

1. `Keys` gains `Ecc(EccKeys)` and `EccCbc(LegacyKeys)`; `Channel` gains `ikm: Vec<u8>`; `Security` keeps `channel_thumbprint: Option<Arc<[u8]>>`.
2. `unprotect_open`: `Policy::Ecc(suite)` goes to `unprotect_ecc` (§1.2 checks; the signed data is the 8-byte message header followed by the chunk up to the signature; the plain text is everything between the security header and the signature) which also returns the request signature.
3. A new channel sets `legacy_seq = !policy.is_ecc()`, and `next_seq = 0` for ECC.
4. `derive_keys`: an `Ephemeral` whose public key becomes the server nonce, `agree` with the client nonce (Bad_NonceInvalid if refused), then `EccKeys::derive` with the channel's IKM (zeros for a new channel), or `LegacyKeys::derive`. Keep the IKM on the channel.
5. `send_open_response`: for ECC, `sign_open_ecc` writes the curve certificate, the client thumbprint, the body and one 0 byte, patches the size, signs (with the request signature appended on the first exchange of an AEAD policy) and stores the signature as `channel_thumbprint`.
6. `unprotect`: `Keys::Ecc` cuts the tag and opens per §1.4 with the last sequence number received (0 before the first); `Keys::EccCbc` is step 23's HMAC + CBC code with the policy's signature length.
7. `send_response`: an AEAD chunk holds `buffer − 24 − 16` bytes of body. `finish_chunk`: write the header with the size including the tag, seal with `seq − 1` (wrapping), append the tag; `EccCbc` pads, signs and encrypts like RSA with its own HMAC length.
8. `all_endpoints` chains `Suite::ALL.map(Policy::Ecc)` after `Policy::SECURE`.

**Pitfalls:** the previous sequence number on the sending side is `seq - 1`, wrapping to `u32::MAX` for message 0; checking the client's key size against RSA limits on an ECC policy (`key_bits` is 0); applying the SecureChannelEnhancements to the deprecated policies (they have none); forgetting the padding byte of the OPN body.

### Validate

```sh
cargo course scratch check 25
```

### Measure

`cargo course scratch bench 25`, then compare with `cargo course scratch bench 23`: what does a signed and encrypted 150-byte message cost under each policy family?

### When you are done

Why is the ECC OpenSecureChannel not encrypted, when the RSA one is? What would encryption protect, and what does an attacker who records the whole exchange learn? (Answer in the solution.)

## 6. Next

Step 26: the session services over every policy: CreateSession and ActivateSession with channel-bound signatures, X.509 user tokens against step 24's user store, and passwords sent as RSA-encrypted or EccEncryptedSecret tokens.
