# Module 8 — Security: elliptic curve policies

OPC UA 1.05 adds SecurityPolicies based on elliptic curves. Nothing is encrypted with a long-term key any more: each OpenSecureChannel carries **ephemeral** public keys, both sides compute a shared secret, and the channel keys come from HKDF. Messages are protected by an AEAD cipher (AES-GCM or ChaCha20-Poly1305) instead of AES-CBC plus HMAC. This module builds those pieces on top of the channel of modules 2 and 7.

| | |
|---|---|
| **Specification** | [Part 6 §6.8](https://reference.opcfoundation.org/Core/Part6/v105/docs/6.8) (ECC: key agreement, key derivation, EccEncryptedSecret), [Part 7](https://reference.opcfoundation.org/Core/Part7/v105/docs/) (ECC_* SecurityPolicy profiles), [Part 4 §7.41](https://reference.opcfoundation.org/Core/Part4/v105/docs/7.41) (user identity tokens), [RFC 5869](https://www.rfc-editor.org/rfc/rfc5869) (HKDF), [RFC 7748](https://www.rfc-editor.org/rfc/rfc7748) (X25519) |
| **Code** | [`ecc.rs`](../../crates/fastua/src/ecc.rs), [`channel.rs`](../../crates/fastua/src/channel.rs), [`services/session.rs`](../../crates/fastua/src/services/session.rs) |
| **Documentation** | [Security, ECC policies](../../docs/security.md#ecc-policies) |
| **Exercises** | 8.1 to 8.11 · [solutions](../solutions/08-security-ecc.md) |
| **Prerequisite** | Module 7 (and modules 2 and 5 for exercises 8.8 to 8.11) |

## Learning goals

- run an ephemeral ECDH or X25519 exchange inside the OpenSecureChannel nonces;
- derive directional keys with HKDF, the way Part 6 lays out its salt and info;
- chain key material across token renewals;
- build a per-message AEAD nonce from the token and the sequence number, and say why it is never reused;
- check an ECC OpenSecureChannel (signed, never encrypted);
- decrypt a password sent as an EccEncryptedSecret.

## 1. What the specification says

### 1.1 Policies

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

The application certificate must have a key on the policy's curve. ECDSA signatures travel as raw `r | s` (64 bytes for P-256, 96 for P-384), not in their ASN.1 form; Ed25519 signatures are 64 bytes.

### 1.2 The OpenSecureChannel

The OPN chunk has the layout of module 7, but it is **signed only**: the body is followed by one padding byte (0, no padding) and the signature. There is nothing to hide, because the nonces are now public keys: the `ClientNonce` is the client's ephemeral public key, the `ServerNonce` the server's. For P-256 and P-384, it is the uncompressed point **without** its leading `0x04` byte (x | y, 64 or 96 bytes); for Curve25519, the 32-byte X25519 key. Both sides compute the same shared secret from their own private key and the other's public key; nobody else can.

### 1.3 Key derivation

Each direction derives its material with HKDF:

```
salt = info = L (UInt16, little endian) | label | sender nonce | receiver nonce
material = HKDF-Expand(HKDF-Extract(salt, IKM), info, L)
```

with the label `opcua-client` for what the client sends, `opcua-server` for what the server sends, and L the number of bytes wanted: key and 12-byte IV for the AEAD policies; signing key, encryption key and 16-byte IV for the deprecated ones (the signing key alone in Sign mode). The "sender nonce" is the nonce of the side that will **use** the keys to send.

With the SecureChannelEnhancements of the AEAD policies, the IKM is not the shared secret itself but an accumulator: it starts at zero, and each OpenSecureChannel (the first one and each renewal) XORs the new shared secret into it. Renewed keys depend on every earlier exchange.

### 1.4 AEAD messages

A MSG chunk is `header (clear) | sequence header | body | tag (16)`. In SignAndEncrypt, the sequence header and body are encrypted and the 16 clear bytes (message header, channel id, token id) are additional authenticated data; in Sign, nothing is encrypted and the whole chunk is authenticated. There is no padding: AEAD ciphers work on any length.

The 12-byte nonce of each message is the derived IV, with the TokenId XORed into bytes 0 to 3 and the sequence number of the **previous** message in that direction XORed into bytes 4 to 7 (both little endian). The receiver knows that number without reading the chunk, so a reordered or replayed chunk fails the tag check. Within a token, the sequence number never repeats; with a new token, the keys change.

### 1.5 Channel-bound session signatures

In the AEAD policies, the first OpenSecureChannel response signs the client's request signature too, and that response signature becomes the **ChannelThumbprint**. CreateSession and ActivateSession signatures cover `ChannelThumbprint | nonce | certificate hashes | nonce` instead of a certificate and a nonce, so a signature cannot be replayed on another channel.

### 1.6 EccEncryptedSecret

A password cannot be RSA-encrypted any more. The client asks for an ephemeral server key (by putting `ECDHPolicyUri` in the request's AdditionalHeader); the server returns one, signed with its certificate key, in the response's AdditionalHeader. The client then sends its password as an **EccEncryptedSecret**: a header (type, policy URI, its certificate, signing time, key data length), the key data (client ephemeral key, server ephemeral key), the payload `serverNonce | password | padding | paddingSize`, encrypted with keys derived from the ECDH of the two ephemeral keys (label `opcua-secret`), the AEAD tag, and a signature with the client's application key over everything before it.

## 2. How fastua does it

### 2.1 Suites

[`Suite`](../../crates/fastua/src/ecc.rs#L42) is a `{ curve, cipher }` pair; every length and algorithm is a method ([`nonce_len`](../../crates/fastua/src/ecc.rs#L109), `secret_len`, `signature_len`, `sym_key_len`, `agreement`, `hkdf`, `aead`). `Policy::Ecc(suite)` (module 7) wraps it, so the channel code asks `policy.is_aead()` or `policy.sym_signature_len()` without matching on curves.

### 2.2 Ephemeral keys

[`Ephemeral::generate`](../../crates/fastua/src/ecc.rs#L243) creates an aws-lc `EphemeralPrivateKey` and its public key, with the `0x04` stripped for the NIST curves. [`Ephemeral::agree`](../../crates/fastua/src/ecc.rs#L252) puts the `0x04` back, lets aws-lc check that the point is on the curve, and returns the shared secret. `agree` takes `self` by value: aws-lc's `agree_ephemeral` consumes the private key, so the type system guarantees that an ephemeral key is used once.

### 2.3 HKDF

[`derive`](../../crates/fastua/src/ecc.rs#L287) builds the salt once and passes it both as the HKDF-Extract salt and as the HKDF-Expand info. aws-lc's `hkdf` API wants the output length as a type implementing `KeyType`; a local `struct Len(usize)` does it.

### 2.4 Channel keys and renewal

[`EccKeys::derive`](../../crates/fastua/src/ecc.rs#L365) XORs the new secret into the channel's IKM (kept in `Channel::ikm`, zero for a new channel), then derives `local` (label `opcua-server`, server nonce first) and `remote` (label `opcua-client`, client nonce first). [`LegacyKeys::derive`](../../crates/fastua/src/ecc.rs#L488) does the same for the deprecated policies, from the secret itself (no chaining), and gets only the signing key in Sign mode. Both are called from [`Connection::open_channel_inner`](../../crates/fastua/src/channel.rs#L619).

### 2.5 Sealing and opening

[`AeadKeys`](../../crates/fastua/src/ecc.rs#L306) holds an aws-lc `LessSafeKey` (the API that takes an explicit nonce) and the base IV. `nonce(token, prev_seq)` masks the IV; `seal` encrypts in place and returns the tag, `open` checks the tag and decrypts in place. In Sign mode the data is empty and the whole chunk is the AAD. On the channel, `unprotect` and `finish_chunk` call them with the last sequence number received, or the one before the one being sent. The measured cost of a Read in SignAndEncrypt is about 135 ns with AES-GCM ([Performance](../../docs/performance.md)), less than the RSA policies' 410 ns: one AEAD pass instead of an AES-CBC pass plus an HMAC.

### 2.6 Checking the OpenSecureChannel

[`Connection::unprotect_ecc`](../../crates/fastua/src/channel.rs#L579) mirrors `unprotect_asymmetric` (exercise 7.6): certificate present and valid, its key on the suite's curve, the thumbprint of the server's certificate **for that curve** (fastua has one ECC certificate per curve, [`Pki::ecc_own`](../../crates/fastua/src/pki.rs#L372)), the same certificate on renewal, then the signature over the message header and everything before the signature. It also returns the signature: for the first exchange of an AEAD policy, the server's response signature covers it, and becomes the ChannelThumbprint.

### 2.7 Session signatures and secrets

[`ecc_signature_data`](../../crates/fastua/src/services/session.rs#L306) concatenates the ChannelThumbprint, a nonce, the hashes of the given certificates (SHA-256, or SHA-384 for P-384) and another nonce; CreateSession and ActivateSession call it with the certificates and nonces each signature needs. [`write_ecdh_key`](../../crates/fastua/src/services/session.rs#L14) answers an `ECDHPolicyUri` request with a fresh signed ephemeral key and keeps it in the session. [`decrypt_ecc_secret`](../../crates/fastua/src/services/session.rs#L53) takes that key back (one secret per key), parses the header, verifies the signature, checks that the receiver key is the one it issued, opens the payload with [`Ephemeral::secret_keys`](../../crates/fastua/src/ecc.rs#L270) and checks the nonce and the padding.

## 3. Exercises

Start one with `cargo course start <id>`, then check with `cargo course check <id>`.

### Concepts and exercises

Each concept of this module and the exercises where you write its code.

| Concept | Section | Exercises |
|---|---|---|
| Policies and suites | §1.1, §2.1 | R.3, 8.5 |
| Ephemeral keys and ECDH | §1.2, §2.2 | 8.1 |
| HKDF | §1.3, §2.3 | 8.2 |
| Channel keys, IKM chaining, renewal | §2.4 | 8.3, 8.8 |
| AEAD: nonce, seal, open | §1.4, §2.5 | 8.4, 8.9 |
| Checking an ECC OpenSecureChannel | §1.2, §2.6 | 8.5 |
| Opening and renewing a channel (all policies) | §1.2, §2.4 | 8.8 |
| Checking a MSG chunk (all policies) | §1.4, §2.5 | 8.9 |
| Channel-bound session signatures | §1.5, §2.7 | 8.6, 8.10, 8.11 |
| EccEncryptedSecret | §1.6, §2.7 | 8.7, 8.11 |
| CreateSession | §2.7 | 8.10 |
| ActivateSession and user tokens | §2.7 | 8.11 |

### Exercise 8.1

**Ephemeral key agreement** · ★★☆ · `ecc.rs`

Write `Ephemeral::generate(suite)` and `Ephemeral::agree(self, suite, peer_nonce)` with `aws_lc_rs::agreement` (`EphemeralPrivateKey::generate`, `compute_public_key`, `UnparsedPublicKey`, `agree_ephemeral`), following §1.2 and §2.2. `agree` refuses a nonce of the wrong length.

**Why it matters.** With the ECC policies, no long-term key ever encrypts anything: each channel creates a throw-away key pair, and both sides compute the same secret from their own private key and the other's public key. Recording traffic and stealing the server's certificate key later still does not reveal past sessions (forward secrecy).

**Before you start**, read:

- §1.2 and §2.2 (ephemeral keys; the nonce **is** the public key);
- `aws_lc_rs::agreement` and the `Suite` methods that give the algorithm and the nonce length.

**Pitfalls:**

- Accepting a peer nonce of the wrong length: refuse it before calling aws-lc-rs.
- Sending the public key as aws-lc-rs gives it: for the NIST curves (`suite.is_ec()`) that is an uncompressed point starting with the byte 0x04, which OPC UA leaves out of the nonce. Drop it in `generate`, and put it back in front of the peer's nonce in `agree`. Curve25519 keys have no such byte.

Validate: `cargo test -p fastua --lib ecc::tests::both_sides_agree_and_roundtrip` and `ecc::tests::rejects_bad_peer_keys`

### Exercise 8.2

**HKDF as Part 6 lays it out** · ★★☆ · `ecc.rs`

Write the free function `derive(suite, ikm, label, sender, receiver, len)`, following §1.3 and §2.3, with `hkdf::Salt::new(suite.hkdf(), …).extract(ikm)` and `expand`.

**Why it matters.** All ECC channel keys come out of this function. Part 6 fixes the exact bytes of salt and info; any difference (byte order of L, label text, nonce order) gives keys that do not match the client's, and the first message fails.

**Before you start**, read:

- §1.3 (salt = info = L | label | sender nonce | receiver nonce) and §2.3;
- `hkdf::Salt::new`, `extract`, `expand` and the `KeyType` trait of aws-lc-rs (how `expand` is told the output length).

**Pitfalls:**

- Writing L big-endian: it is a little-endian UInt16.
- Swapping sender and receiver: the sender is the side that will use the keys to send.
- Using different bytes for salt and info: in OPC UA they are the same buffer.

Validate: `cargo test -p fastua --lib ecc::tests::hkdf_rfc5869_case1`, `ecc::tests::both_sides_agree_and_roundtrip` and `ecc::tests::legacy_keys_roundtrip`

### Exercise 8.3

**Channel keys with IKM chaining** · ★★☆ · `ecc.rs`

Write `EccKeys::derive(suite, ikm, secret, client_nonce, server_nonce)` and `LegacyKeys::derive(suite, secret, client_nonce, server_nonce, encrypt)`, following §2.4. `EccKeys::derive` XORs the new secret into `ikm` in place (that IKM is kept for the next renewal), then derives from it; it returns `Err(CryptoError)` when the IKM's length differs from the secret's. `LegacyKeys::derive` derives from the secret alone and returns `Err(CryptoError)` for an AEAD suite. The key material is `sym_key_len() + IV_LEN` bytes for AEAD; for the deprecated policies it is `sym_signature_len()`, plus `sym_key_len() + CBC_BLOCK` when `encrypt`. The keys of a direction are derived with the sender's nonce first: the server's keys from (server nonce, client nonce), the client's from (client nonce, server nonce). Build the halves with `AeadKeys::new` and `CbcKeys::new`.

**Why it matters.** The AEAD policies chain their keys: each renewal mixes the new shared secret into the previous IKM, so the keys after a renewal depend on every earlier exchange. The deprecated policies do not chain. Both must produce, for each direction, exactly what the client computes.

**Before you start**, read:

- §2.4 (channel keys and renewal) and your `derive` (8.2);
- `AeadKeys::new`, `CbcKeys::new` and the `Suite` length methods.

**Pitfalls:**

- Replacing the IKM with the secret instead of XOR-ing into it: the first channel works (IKM was zero), renewals fail.
- Deriving the server's keys with the client nonce first: the sender's nonce goes first.

Validate: `cargo test -p fastua --lib ecc::tests::both_sides_agree_and_roundtrip`, `ecc::tests::legacy_keys_roundtrip` and `cargo test -p fastua --test end_to_end ecc_channels_end_to_end`

### Exercise 8.4

**Per-message nonce, seal and open** · ★★☆ · `ecc.rs`

Write `AeadKeys::nonce(token, prev_seq)`, `AeadKeys::seal(token, prev_seq, aad, data)` and `AeadKeys::open(token, prev_seq, aad, data, tag)`, following §1.4 and §2.5, with `aead::Nonce::assume_unique_for_key`, `seal_in_place_separate_tag` and `open_in_place_separate_tag`.

**Why it matters.** An AEAD cipher is only secure if a nonce is never used twice with the same key. Mixing the token id and the previous sequence number into the IV gives each message a unique nonce, and makes a replayed or reordered chunk fail its tag check without any extra code.

**Before you start**, read:

- §1.4 (nonce construction and what is authenticated) and §2.5;
- `aead::Nonce::assume_unique_for_key`, `LessSafeKey::seal_in_place_separate_tag`, `open_in_place_separate_tag`.

**Pitfalls:**

- Using the sequence number of the message itself: it is the **previous** one in that direction.
- XOR-ing big-endian: token and sequence are XOR-ed little-endian into bytes 0-3 and 4-7.
- Allocating a new buffer for the plain text: seal and open work in place.

Validate: `cargo test -p fastua --lib ecc::tests::both_sides_agree_and_roundtrip` and `cargo test -p fastua --test end_to_end ecc_channels_end_to_end`

### Exercise 8.5

**Checking an ECC OpenSecureChannel** · ★★☆ · `channel.rs`

Write `Connection::unprotect_ecc(suite, rx, asym_end, sender_cert, thumbprint)`, following §2.6. It returns the plain text from the sequence header to the signature (the padding byte can stay: the decoder stops at the end of the request), the certificate, and the signature. A key on another curve is `BadSecurityPolicyRejected`; the other failures are `checks_failed`.

**Why it matters.** This is the ECC counterpart of exercise 7.6: the only message a stranger can send. It must refuse untrusted certificates and keys on the wrong curve before doing any expensive cryptography, and keep the client's signature for the channel binding.

**Before you start**, read:

- §2.6 and your `unprotect_asymmetric` (7.6), which has the same structure;
- `Pki::ecc_own` (the server's certificate per curve) and `Suite::verify`.

**Pitfalls:**

- Comparing the thumbprint with the server's RSA certificate: it must be the certificate for the suite's curve.
- Decrypting anything: the ECC OpenSecureChannel is signed, not encrypted.

Validate: `cargo test -p fastua --test end_to_end ecc_channels_end_to_end`

### Exercise 8.6

**Channel-bound signature data** · ★☆☆ · `services/session.rs`

Write `ecc_signature_data(security, first, certs, last)`, following §2.7. A channel without a ChannelThumbprint is `BadSecurityChecksFailed`.

**Why it matters.** With the AEAD policies, session signatures include the ChannelThumbprint, which ties them to one secure channel: a signature captured on one channel cannot be replayed on another. This helper builds the exact bytes CreateSession and ActivateSession sign.

**Before you start**, read:

- §1.5 and §2.7;
- the `Security` struct (`channel_thumbprint`) and the hash function of the suite.

**Pitfalls:**

- Hashing the certificates with SHA-256 for P-384: the suite says which hash.
- Accepting a channel without a ChannelThumbprint: refuse with `BadSecurityChecksFailed`.

Validate: `cargo test -p fastua --test end_to_end ecc_channels_end_to_end` and `ecc_user_name_login`

### Exercise 8.7

**EccEncryptedSecret** · ★★★ · `services/session.rs`

Write `decrypt_ecc_secret(ctx, s, data, nonce)`, following §1.6 and §2.7. Every failure is `BadIdentityTokenInvalid`, except a wrong server nonce inside the payload (`BadSecurityChecksFailed`). Check that the type id is `ids::ECC_ENCRYPTED_SECRET` with a binary body, that the policy URI is the channel's, that the length fields are consistent with the data, and that the padding is `n` bytes of value `n` followed by `n` as a UInt16. The AEAD tag check uses token 0 and sequence 0 (the IV is used unmasked) and the bytes before the payload as AAD; the deprecated policies decrypt with AES-CBC and have no tag.

**Why it matters.** On ECC channels a password is never sent in clear nor with RSA: the client encrypts it for a one-time server key received in CreateSession or ActivateSession. Every length field and the padding are checked, because this structure is decoded from untrusted input before the user is authenticated.

**Before you start**, read:

- §1.6 (EccEncryptedSecret layout) and §2.7;
- `Ephemeral::secret_keys`, `AeadKeys::open` (8.4), the session's stored ECDH key, and `extension_object_raw`.

**Pitfalls:**

- Returning `BadSecurityChecksFailed` for a malformed structure: only a wrong server nonce gets that code; everything else is `BadIdentityTokenInvalid`.
- Reusing the server's ephemeral key for a second secret: take it out of the session (one secret per key).
- Trusting length fields without checking them against the data length.

Validate: `cargo test -p fastua --test end_to_end ecc_user_name_login`

### Exercise 8.8

**Opening and renewing a secure channel** · ★★★ · `channel.rs`

Write `Connection::open_channel_inner(rx)` and the functions of its steps (`unprotect_open` for steps 1 and 2, `decode_open_request` step 3, `check_security_mode` step 4, `derive_keys` step 5, `issue_token` step 6, `open_response_body` step 7, `send_open_response` with `sign_open_ecc` and `sign_and_encrypt_open_rsa` step 8): the handling of an OpenSecureChannel request for every policy: None, RSA (module 7) and ECC (this module). It ties together most of what modules 2, 7 and 8 built. `rx` is the chunk after the 8-byte message header (`self.hdr` holds that header).

**The request, in order:**

| Part | Content |
|---|---|
| asymmetric security header | `SecureChannelId` UInt32, `SecurityPolicyUri` String, `SenderCertificate` ByteString, `ReceiverCertificateThumbprint` ByteString |
| protected part | for None, plain; otherwise decrypted and checked by `unprotect_asymmetric` (RSA, exercise 7.6) or `unprotect_ecc` (exercise 8.5), which return the plain bytes and the client certificate |
| sequence header | `SequenceNumber` UInt32, `RequestId` UInt32 |
| body | the NodeId `OpenSecureChannelRequest` (`ids::OPEN_SECURE_CHANNEL_REQUEST`), a RequestHeader (`services::RequestHeader::decode`: keep it, its `now` and `handle` go into the response), `ClientProtocolVersion` UInt32, `RequestType` UInt32 (0 Issue, 1 Renew), `SecurityMode` UInt32, `ClientNonce` ByteString, `RequestedLifetime` UInt32 (ms) |

**Steps:**

1. **Policy.** Read the security header and remember where it ends (`r.position()`). Map the URI with `Policy::from_uri`; refuse it unless it is `Policy::None` or enabled (`self.server.policy_enabled`): `Fatal::Protocol(BAD_SECURITY_POLICY_REJECTED, …)`. When a channel already exists (a renewal), the policy must be the channel's (`checks_failed`).
2. **Protection.** Get the plain bytes and the client certificate as in the table. For ECC, `unprotect_ecc` also returns the client's request signature: keep it for step 8.
3. **Sequence and type.** Read the sequence header. On a new channel (no `self.channel` yet), reset `last_client_seq` to `None` and set `legacy_seq` to `!policy.is_ecc()`; then `check_sequence` (exercise 2.3). The body must start with the OpenSecureChannelRequest NodeId (`BAD_TCP_MESSAGE_TYPE_INVALID` otherwise).
4. **Mode and nonce.** `Mode::from_u32` (an invalid value is `checks_failed`). The mode must be None with policy None, and with any other policy not None and enabled for that policy (`self.server.endpoint_enabled(policy, mode)`): `BAD_SECURITY_POLICY_REJECTED`. With a policy other than None the client nonce must have exactly `policy.nonce_len()` bytes: `status::BAD_NONCE_INVALID`.
5. **Keys and server nonce.** Start from a server nonce of `policy.nonce_len()` zero bytes (empty for None) and an empty IKM `Vec`, which only AEAD suites fill. None: no keys. RSA: a random server nonce (`random_bytes`), then `ChannelKeys::derive(policy, client_nonce, server_nonce)` (exercise 7.2). ECC: generate an ephemeral key (`ecc::Ephemeral::generate`); its public key **is** the server nonce; `agree` with the client nonce gives the shared secret (an error there is `BAD_NONCE_INVALID`). An AEAD suite derives with `EccKeys::derive`, chaining the IKM from the current channel on a renewal (a zero IKM of `suite.secret_len()` bytes on a new channel); a deprecated suite uses `LegacyKeys::derive` with `encrypt = mode == SignAndEncrypt` (exercise 8.3). Wrap the result in the `Keys` variant that fits.
6. **Issue or renew.** Clamp the lifetime to `[min_token_lifetime_ms, max_token_lifetime_ms]` (`self.server.limits()`). Issue (0) with no channel and a `SecureChannelId` of 0 creates the `Channel` (`self.server.next_channel_id()`, token 1, the `Security` of the channel with the client certificate); an ECC channel then sends its sequence numbers from 0 (`self.next_seq = 0`). Renew (1) on the current channel, with the same id and mode, moves the token and keys to `prev_token_id` / `prev_keys`, installs the new ones and the new IKM, takes the next token id (`wrapping_add(1).max(1)`: never 0), and restarts `token_created` and `lifetime_ms`, which the 125 % expiry check uses. Anything else is `BAD_SECURE_CHANNEL_ID_INVALID`.
7. **Response body.** In a separate buffer: the sequence header (`self.next_sequence()`, the request id), the NodeId `OpenSecureChannelResponse`, the ResponseHeader (`services::write_response_header(&mut w, header.now, header.handle, status::GOOD)`), `PROTOCOL_VERSION`, then the security token (channel id, token id, creation time `now_ticks()`, revised lifetime) and the server nonce.
8. **The chunk.** Into `self.tx` (cleared): `OPNF`, a size patched at the end (`patch_u32(4, …)`), the channel id, the policy URI, then: for None, two null ByteStrings and the body; for ECC, the server's certificate for the curve (`self.server.pki().ecc_own(curve)`), the client's thumbprint, the body, one padding byte 0, and the signature of everything before it (on the **first** exchange of an AEAD suite, the signature also covers the client's request signature, and it becomes the channel's `channel_thumbprint`, module 8 §1.5: the channel was created in step 6, so set it afterwards through `self.channel.as_mut()`); for RSA, the server certificate and the client's thumbprint, then the body padded with `crypto::padding(body_len, sig_len, block_in, extra)` (exercise 7.4), where `block_in` is the client's key size in bytes (`client.key_bits / 8`) minus `policy.oaep_overhead()`, `sig_len` the server's key size (`pki.key.size_bytes()`), and `extra` is true for client keys over 256 bytes (a second padding-size byte), signed with `policy.asym_sign` and encrypted with `policy.asym_encrypt` (exercise 7.5). A response larger than the client's receive buffer (`self.send_buffer`) is `BAD_TCP_MESSAGE_TOO_LARGE`. Write it to the stream.

Hint: write steps 1 to 6 first and run `renew_channel_keeps_session` (policy None: no cryptography, but a renewal); then the RSA branch of steps 5 and 8 (`secure_channels_end_to_end`), then ECC (`ecc_channels_end_to_end`). The size of an RSA response must be known before encrypting, since the header is signed: `(body + signature) / plain block × encrypted block` (module 7 §2.4).

**Why it matters.** This function is the whole OpenSecureChannel exchange, for every policy: it is where modules 2, 7 and 8 meet. Writing it shows how the pieces you built (sequence numbers, key derivations, unprotect, padding, signatures) fit into one handshake.

Validate: `cargo test -p fastua --test end_to_end renew_channel_keeps_session`, `secure_channels_end_to_end` and `ecc_channels_end_to_end`

### Exercise 8.9

**Checking and decrypting a MSG chunk** · ★★☆ · `channel.rs`

Write `Connection::unprotect() -> Result<(u32, usize, usize), Fatal>` and its steps `Connection::check_token` (steps 1 and 2: returns the token id and `use_prev`), `open_cbc` (RSA and deprecated ECC: decryption, signature and padding, with the signature length and the key's `decrypt` / `verify_parts` passed as closures) and `open_aead` (AEAD), all `#[inline(always)]` since every chunk goes through them. `unprotect` checks every MSG and CLO chunk of a channel, in the order of module 2 §2.4, and returns, through `self.accept(use_prev, end)`, the request id and the body's bounds. `self.rx` holds the chunk after the message header, `self.hdr` the header (it is authenticated with the rest).

**The chunk:** `SecureChannelId` (4 bytes), `TokenId` (4 bytes), then the protected part: sequence header (8 bytes), body, and, depending on the policy, padding and signature (RSA and deprecated ECC) or a 16-byte tag (AEAD).

**Steps:**

1. Less than 16 bytes: `BAD_DECODING_ERROR`. No channel, or another channel id: `BAD_SECURE_CHANNEL_ID_INVALID`.
2. **Token.** The current token, or the previous one (`prev_token_id`) during a renewal (`use_prev`); any other: `BAD_SECURE_CHANNEL_ID_INVALID`. The current token expires at 125 % of its lifetime (`token_created.elapsed()` against `lifetime_ms * 5 / 4`).
3. **Mode None:** nothing to check; `accept` with the whole chunk.
4. **Keys.** Take `prev_keys` or `keys` according to `use_prev`, and match on the `Keys` variant:
   - `Keys::Rsa(k)`: with `k.remote` (the client's keys), decrypt `rx[8..]` in place in SignAndEncrypt, then the last `SYM_SIGNATURE_LEN` bytes are the HMAC: check that at least the two headers and a signature are there, and verify it over the message header and `rx[..end]` with `verify_parts`. In SignAndEncrypt, remove the padding with `strip_padding(&rx[8..end], false)` (exercise 2.6). Any failure is `checks_failed`.
   - `Keys::EccCbc(k)`: the same, with `k.remote.sig_len()` as the signature length.
   - `Keys::Ecc(k)`: the last `TAG_LEN` bytes are the tag. The IV depends on the token and on the last sequence number received (`self.last_client_seq`, 0 if none). In SignAndEncrypt, open `msg[8..]` in place with the 16 bytes `hdr ‖ msg[..8]` as additional data; in Sign, nothing is encrypted and the additional data is the whole chunk (`hdr ‖ msg`), built in `self.out` to avoid an allocation (module 8 §2.5).
5. `self.accept(use_prev, end)` then retires the previous token and checks the sequence number (exercise 2.4).

Hint: `rx.split_at_mut(end)` gives the message and the tag as two separate mutable slices, which `open` needs at the same time. Read `self.rx` through a local `let rx = &mut self.rx;`, and remember that the borrow checker will not let you call a `&mut self` method while `rx` is alive.

**Why it matters.** Every request on a secured channel passes through this function before anything else. It decides whether a chunk is authentic and in order; a mistake here either rejects every message or, worse, accepts forged ones.

Validate: `cargo test -p fastua --test end_to_end secure_channels_end_to_end` and `ecc_channels_end_to_end`

### Exercise 8.10

**CreateSession** · ★★★ · `services/session.rs`

Write `create_session(ctx, h, r, w)` and the functions of its steps (`CreateSessionRequest::decode`, `leaf_certificate`, `check_channel`, `revised_timeout`, `sign_client_nonce`, `audit_create_session`), following module 5 §1.3 and §2.4 and §1.5 of this module.

**The request:** `clientDescription` (an ApplicationDescription: read it with `read_application_uri`, which returns its ApplicationUri; keep its raw bytes for the diagnostics by taking `r.rest()` and `r.position()` before the call and slicing to the position after it), `serverUri` String, `endpointUrl` String, `sessionName` String, `clientNonce` ByteString, `clientCertificate` ByteString (the client's certificate chain; empty means none), `requestedSessionTimeout` Double (ms), `maxResponseMessageSize` UInt32. `crate::server::SessionDiag::new(description, server_uri, endpoint_url, max_response)` builds the diagnostics. Any decoding error is `decode_err`.

**Steps:**

1. **Checks tied to the channel** (`ctx.security`):
   - policy None: refuse with `BAD_SECURITY_POLICY_REJECTED` unless the request came over HTTPS (`security.https`) or the None endpoint is enabled (`ctx.server.endpoint_enabled(Policy::None, Mode::None)`). Over HTTPS with a TLS client certificate, the session's certificate (its leaf: `pki::split_chain`) must be that certificate (`BAD_SECURITY_CHECKS_FAILED`) and its ApplicationUri the client's (`status::BAD_CERTIFICATE_URI_INVALID`);
   - any other policy: the channel must have a client certificate, and the session's certificate, or the leaf of its chain, must be it (`BAD_SECURITY_CHECKS_FAILED`; an empty session certificate fails too); the client's ApplicationUri must be present and equal to the certificate's (`status::BAD_CERTIFICATE_URI_INVALID`); the client nonce must have at least `crypto::NONCE_LEN` (32) bytes (`BAD_NONCE_INVALID`).
2. **Timeout.** A finite, positive request is clamped to `[min_session_timeout_ms, max_session_timeout_ms]`; anything else gives 60 000 ms.
3. **Server nonce.** 32 random bytes.
4. **Server signature** (secure channels only): RSA signs the client certificate followed by the client nonce, with `policy.asym_sign(&pki.key.sign, …)`. An AEAD ECC suite signs the channel-bound data `ecc_signature_data(security, client nonce, [own certificate, channel's client certificate (`.der`)], server nonce)` with the server's key for the curve; a deprecated ECC suite signs the channel's client certificate ‖ client nonce; RSA also uses the channel's certificate. A signing failure is `BAD_INTERNAL_ERROR`.
5. **Register** the session with `ctx.server.create_session(…)` (exercise 5.5), and raise the audit event `AUDIT_CREATE_SESSION_EVENT_TYPE` with `ctx.server.session_event`, adding (constants of `crate::events::types`) `CREATE_SECURE_CHANNEL_ID` (the channel id as a String), `CLIENT_CERTIFICATE` (a ByteString, the certificate as received), `CLIENT_CERTIFICATE_THUMBPRINT` (a String, `pki::hex(&crypto::thumbprint(…))` of the certificate as received) and `REVISED_SESSION_TIMEOUT` (a Double).
6. **Response:** `begin(w, ids::CREATE_SESSION_RESPONSE, h)`, `write_ecdh_key` (an ephemeral key when an ECC client asks for one, module 8 §1.6), the session id and authentication token (`session.id`, `session.token`), the revised timeout, the server nonce, the server certificate for the policy (`pki.certificate_for`), the endpoints (`ctx.server.endpoints_encoded()`, already encoded), an empty array of software certificates, the SignatureData (algorithm and signature: for RSA the policy's `asym_signature_uri()`, for ECC a null algorithm; both null without a signature) and the server's `limits.max_message_size`. Then store the session in `*ctx.session`.

Hint: decode the whole request first (`CreateSessionRequest::decode` returns a `DResult`, so one `map_err(decode_err)` covers every field), then do the checks: a session must never be created half-checked.

**Why it matters.** CreateSession binds an application to a secure channel and proves the server's identity to the client. The checks prevent a client from creating a session under another application's name, and the server signature lets the client detect a man in the middle.

Validate: `cargo test -p fastua --test end_to_end session_read_write_browse`, `secure_channels_end_to_end` and `ecc_channels_end_to_end`

### Exercise 8.11

**ActivateSession and user tokens** · ★★★ · `services/session.rs`

Write `activate_session_inner(ctx, h, r, w)` and the functions of its steps (`ActivateSessionRequest::decode`, `verify_client_signature` for step 3, `authenticate`, `user_name_login` and `x509_login` for step 4, `bind` for step 5), following module 5 §2.4 (the table of tokens) and §1.5–§1.6 of this module. (`activate_session` around it raises the audit event.)

**The request:** `clientSignature` (SignatureData: algorithm String, signature ByteString), `clientSoftwareCertificates` (an array of SignedSoftwareCertificate, two ByteStrings each: read the length with `r.length(1)` and skip them), `localeIds` (skip), `userIdentityToken` (an ExtensionObject: read it with `extension_object_raw`, which gives the type id and the body), `userTokenSignature` (SignatureData).

**Steps:**

1. The session: `session(ctx, h, false)` (not yet activated is fine). Read the request. Take a copy of the session's current server nonce (`s.server_nonce`, a `Mutex`).
2. **Same channel security.** The calling channel must have the session's policy, mode and client certificate; otherwise `BAD_SECURITY_CHECKS_FAILED`. (A session can move to another channel, but not to a weaker one.)
3. **Client signature** (a channel with a client certificate, not over HTTPS, where TLS already proved the key): RSA verifies, with the client certificate's key (`rsa_public_key`), the server's RSA certificate (`pki.cert_der`) ‖ server nonce, and requires the algorithm to be the policy's `asym_signature_uri()`; an AEAD ECC suite verifies `ecc_signature_data(security, server nonce, [own, own, channel's client certificate], s.client_nonce)` (the nonce the client sent in CreateSession) with `suite.verify`; a deprecated ECC suite, own certificate for the curve ‖ server nonce. ECC clients send a null algorithm: do not check it. Failure: `BAD_APPLICATION_SIGNATURE_INVALID`.
4. **User token**, by `token_type.as_ns0()`:
   - none (0) or `ANONYMOUS_IDENTITY_TOKEN_ENCODING`: allowed only if `config.anonymous` gives rights (`BAD_IDENTITY_TOKEN_REJECTED`); identity `anonymous`;
   - `USERNAME_IDENTITY_TOKEN_ENCODING`: policy id, user name, password (ByteString), algorithm. The policy id must be `USERNAME_POLICY_ID` and users must be configured (`!ctx.server.users.is_empty()`), otherwise `BAD_IDENTITY_TOKEN_INVALID`. The password is an EccEncryptedSecret on ECC channels (`decrypt_ecc_secret`), else an RSA-encrypted secret or plain text (`decrypt_secret`, exercise 5.6). `ctx.server.users.authenticate` gives the rights, or `BAD_USER_ACCESS_DENIED`; identity `user:<name>`;
   - `X509_IDENTITY_TOKEN_ENCODING`: policy id (`CERTIFICATE_POLICY_ID`) and certificate; validate it with `pki.validate_user` (`BAD_IDENTITY_TOKEN_REJECTED`), then check the user token signature like step 3, with the user's key (`info.rsa_public_key`, which holds ECC keys too), the algorithm `user_alg` and `token_policy(ctx)` (Basic256Sha256 when the channel has no policy; the server certificate is then `pki.cert_der`); an ECC user certificate must be on the policy's curve (`info.curve`), and the channel-bound data lists [own, own, channel's client certificate, channel's client certificate] (the user certificate is not in it). Failure: `BAD_USER_SIGNATURE_INVALID`. Rights `config.x509_users`, identity `x509:<thumbprint in hex>`;
   - any other token: `BAD_IDENTITY_TOKEN_INVALID`.
5. **Activate:** store the channel id and `can_write`, push the identity to `s.diag.identities` unless it already holds 16 entries or its last entry is the same identity (nothing is dropped), set `s.identity` and `activated`; if the session has subscriptions (`!subs.is_idle()`), the calling connection now drives them (`ctx.conn.drive(&s)`).
6. **New server nonce** (32 random bytes, stored in the session: the next ActivateSession must sign it), then the response: header, `write_ecdh_key`, the nonce, and two empty arrays (results and diagnostic infos).

The tests run the anonymous token, RSA application signatures and ECC user names. The RSA user name and X.509 branches are checked by the interoperability suites (`tests/interop`), which need third-party stacks: compare them carefully with the solution.

**Why it matters.** ActivateSession is where the user logs in. It proves the client application still holds its key, checks the user's credentials, and attaches the session to the current channel. Each branch protects against a specific attack: replay, session theft, password guessing.

Validate: `cargo test -p fastua --test end_to_end session_read_write_browse`, `secure_channels_end_to_end` and `ecc_user_name_login`

## Going further

- `AeadKeys::nonce` uses `assume_unique_for_key`. What exactly must the channel guarantee for that promise to hold, and which check in module 2 enforces it on the receiving side?
- Why would chaining the IKM across renewals matter if one ephemeral private key leaked?
- The ECC OpenSecureChannel is not encrypted. What does a passive observer learn from it that it does not learn from an RSA one?
- `unprotect_ecc` returns a copy of the plain text. Could it return a range of `rx` instead? What would `open_channel_inner` need to change?
