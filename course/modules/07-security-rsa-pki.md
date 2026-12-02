# Module 7 — Security: RSA policies and certificates

Module 2 built the secure channel with the policy None. This module adds the cryptography of the three RSA SecurityPolicies: the asymmetric protection of OpenSecureChannel, the symmetric keys derived from the two nonces, the HMAC and AES protection of every later chunk, and the certificate store that decides which clients are trusted.

| | |
|---|---|
| **Specification** | [Part 6 §6.7](https://reference.opcfoundation.org/Core/Part6/v105/docs/6.7) (UA Secure Conversation: security headers, padding, key derivation), [Part 7](https://reference.opcfoundation.org/Core/Part7/v105/docs/) (SecurityPolicy profiles), [Part 4 §6.1.3](https://reference.opcfoundation.org/Core/Part4/v105/docs/6.1.3) (certificate validation), [RFC 2104](https://www.rfc-editor.org/rfc/rfc2104) (HMAC), [RFC 5246 §5](https://www.rfc-editor.org/rfc/rfc5246#section-5) (P_SHA256), [RFC 8017](https://www.rfc-editor.org/rfc/rfc8017) (RSA-OAEP, PSS) |
| **Code** | [`crypto.rs`](../../crates/fastua/src/crypto.rs), [`pki.rs`](../../crates/fastua/src/pki.rs), [`channel.rs`](../../crates/fastua/src/channel.rs) |
| **Documentation** | [Security](../../docs/security.md) |
| **Exercises** | 7.1 to 7.8 · [solutions](../solutions/07-security-rsa-pki.md) |
| **Prerequisite** | Module 2 (chunks, sequence numbers, `strip_padding`) |

## Learning goals

- derive the four symmetric keys of a channel from the two nonces, and know which side uses which;
- compute an HMAC-SHA256 with precomputed key states, over a message given in pieces;
- size the padding of a symmetric chunk and of an asymmetric OPN body, including the extra padding byte of large keys;
- encrypt and decrypt with RSA-OAEP in several blocks;
- check an OpenSecureChannel request in the right order;
- validate a certificate chain: build, trust, validity, usage, revocation.

## 1. What the specification says

### 1.1 Three policies

A SecurityPolicy fixes every algorithm of a channel. fastua offers the three RSA policies the OPC Foundation still recommends:

| Policy | Asymmetric encryption | Asymmetric signature | Symmetric encryption | Symmetric signature |
|---|---|---|---|---|
| Basic256Sha256 | RSA-OAEP, SHA-1 | RSA PKCS#1 v1.5, SHA-256 | AES-256-CBC | HMAC-SHA256 |
| Aes128_Sha256_RsaOaep | RSA-OAEP, SHA-1 | RSA PKCS#1 v1.5, SHA-256 | AES-128-CBC | HMAC-SHA256 |
| Aes256_Sha256_RsaPss | RSA-OAEP, SHA-256 | RSA-PSS, SHA-256 | AES-256-CBC | HMAC-SHA256 |

All three derive keys with P_SHA256, use 32-byte nonces and accept RSA keys of 2048 to 4096 bits. Basic128Rsa15 and Basic256 (SHA-1 signatures) are deprecated and not offered. The security **mode** of the endpoint is independent: `Sign` (integrity) or `SignAndEncrypt` (integrity and confidentiality).

### 1.2 OpenSecureChannel: asymmetric protection

An `OPN` chunk is laid out as:

```
MessageHeader (8)  | "OPNF", size
SecureChannelId (4)
SecurityPolicyUri  | String
SenderCertificate  | ByteString: the sender's certificate (or chain)
ReceiverCertificateThumbprint | ByteString: SHA-1 of the receiver's certificate
---------------- encrypted with the receiver's public key ----------------
SequenceHeader (8) | sequence number, request id
Body               | OpenSecureChannelRequest / Response
Padding            | PaddingSize, PaddingSize bytes, [ExtraPaddingSize]
Signature          | with the sender's private key, over everything before it
```

The signature covers the clear headers and the plain text, so it is computed **before** encryption: sign, then encrypt. The receiver does the reverse: decrypt, then verify.

RSA-OAEP encrypts at most `keyBytes − overhead` bytes per block, where the overhead is `2 × hashLen + 2`: 42 bytes with SHA-1, 66 with SHA-256. Each block produces exactly `keyBytes` bytes of cipher text. So the padding makes `body + padding + signature` a multiple of the **plain-text** block size of the receiver's key. When that key is larger than 2048 bits, a block can need more than 255 padding bytes, and a second byte, `ExtraPaddingSize`, holds the high byte of the padding size.

The signature is as long as the **sender's** key; the encryption block depends on the **receiver's** key. Both sides can have different key sizes.

### 1.3 Symmetric keys

The request carries a 32-byte client nonce; the response a 32-byte server nonce. Each side's keys come from P_SHA256 ([Part 6 §6.7](https://reference.opcfoundation.org/Core/Part6/v105/docs/6.7)):

```
client keys = P_SHA256(secret = serverNonce, seed = clientNonce)   used by the client to send
server keys = P_SHA256(secret = clientNonce, seed = serverNonce)   used by the server to send
each = signingKey (32) | encryptingKey (16 or 32) | initializationVector (16)
```

P_SHA256 is the TLS 1.2 expansion function:

```
A(0) = seed,  A(i) = HMAC(secret, A(i−1))
P_SHA256(secret, seed) = HMAC(secret, A(1) | seed) | HMAC(secret, A(2) | seed) | …   (truncated)
```

Every renewal of the token (module 2) exchanges new nonces and derives new keys.

### 1.4 MSG chunks: symmetric protection

```
MessageHeader (8) | SecureChannelId (4) | TokenId (4)     in clear
SequenceHeader (8) | Body | Padding | Signature (32)      encrypted in SignAndEncrypt
```

The signature is an HMAC-SHA256 over everything before it, header included. In `SignAndEncrypt`, the padding (one `PaddingSize` byte and as many bytes of the same value) makes `SequenceHeader + Body + Padding + Signature` a multiple of the AES block (16), and the whole region after the token id is AES-CBC encrypted with the key and IV of the sending side. The IV is the same for every chunk of a token: the sequence header, which changes on every chunk, plays the role of a per-message salt at the start of the first block.

### 1.5 Certificates

A certificate is trusted ([Part 4 §6.1.3](https://reference.opcfoundation.org/Core/Part4/v105/docs/6.1.3)) when its chain can be built up to a self-signed root, the leaf or one of its CAs is in the trusted list, every certificate is within its validity period, the key usages allow what it is used for (application certificates: digitalSignature and keyEncipherment or dataEncipherment; CAs: the CA basic constraint and keyCertSign), and no certificate of the chain is revoked by a CRL of its issuer. A missing CRL is an error too (`BadCertificateRevocationUnknown`). Each failure has its own status code. The server also checks, at CreateSession, that the ApplicationUri in the certificate matches the client's description (module 5).

SenderCertificate may carry a chain: the DER encodings of the leaf and its CAs, concatenated with no separator. Each DER certificate starts with a SEQUENCE header (`0x30`, then a length) that tells where it ends.

## 2. How fastua does it

### 2.1 The policy object

[`Policy`](../../crates/fastua/src/crypto.rs#L34) is a small `Copy` enum whose methods answer every "which algorithm" question: [`sym_encryption_key_len`](../../crates/fastua/src/crypto.rs#L154) (16 for Aes128, 32 otherwise), [`oaep_overhead`](../../crates/fastua/src/crypto.rs#L147) (42 or 66), [`asym_signature_uri`](../../crates/fastua/src/crypto.rs#L123), [`nonce_len`](../../crates/fastua/src/crypto.rs#L177)… The code that builds and checks chunks never matches on policy names. All primitives come from aws-lc-rs, except HMAC-SHA256, which fastua computes itself (§2.3).

### 2.2 Key derivation

[`SymKeys::derive`](../../crates/fastua/src/crypto.rs#L434) runs `p_sha256(secret, seed, 32 + keyLen + 16)` once and cuts the output into the signing key, the encryption key and the IV. It prepares everything a chunk needs: the HMAC states (§2.3) and the AES key schedules of both directions (`EncryptingKey`, `DecryptingKey`). [`ChannelKeys`](../../crates/fastua/src/crypto.rs#L489) holds the two sides from the server's point of view: `remote` (the client's keys, used to verify and decrypt what arrives) and `local` (the server's keys, used to sign and encrypt what leaves).

### 2.3 HMAC with precomputed states

HMAC is `H((K ⊕ opad) | H((K ⊕ ipad) | message))`. The key blocks `K ⊕ ipad` and `K ⊕ opad` are 64 bytes, exactly one SHA-256 block, and they never change for a channel key. [`HmacSha256`](../../crates/fastua/src/crypto.rs#L273) stores the SHA-256 state **after** compressing each of them (`inner`, `outer`: eight `u32` each). A MAC then starts from `inner`, compresses the message, adds the SHA-256 padding by hand (its length counts the 64 bytes of the key block already hashed), and finishes with one compression of the 32-byte inner digest from `outer`. For a 100-byte message that is 3 compressions instead of 5. The compression function is `sha2::compress256`, which uses SHA-NI on x86 and the SHA-2 instructions on aarch64.

`mac` takes the message as a list of slices (`parts`): the receiver authenticates the saved 8-byte message header and the rest of the chunk without copying them together.

### 2.4 Padding

[`padding`](../../crates/fastua/src/crypto.rs#L531)`(plain_len, signature_len, block, extra)` returns the padding size (the value written in `PaddingSize`) and the total number of bytes it adds (the size bytes included). The same function serves the symmetric case (`block = 16`, never `extra`) and the asymmetric one (`block` = OAEP plain-text block, `extra` when the receiver's key exceeds 256 bytes). [`strip_padding`](../../crates/fastua/src/channel.rs#L1172) (exercise 2.6) is the receiving side.

### 2.5 RSA-OAEP in blocks

[`Policy::asym_encrypt`](../../crates/fastua/src/crypto.rs#L216) cuts the plain text into blocks of `keyBytes − overhead` and appends one full `keyBytes` cipher block for each. [`Policy::asym_decrypt`](../../crates/fastua/src/crypto.rs#L232) requires a whole number of cipher blocks and appends the plain text of each. The SHA-1 OAEP of Basic256Sha256 and Aes128 is the one aws-lc-rs calls `OAEP_SHA1_MGF1SHA1`; it is still safe for encryption (the SHA-1 weakness is collisions, which OAEP does not depend on).

### 2.6 Checking an OpenSecureChannel

[`Connection::unprotect_open`](../../crates/fastua/src/channel.rs#L643) reads the asymmetric header, picks the policy (it must be enabled on an endpoint, and must not change on a renewal), then calls [`Connection::unprotect_asymmetric`](../../crates/fastua/src/channel.rs#L527), which checks in this order:

1. a SenderCertificate is present, and it passes [`Pki::validate_application`](../../crates/fastua/src/pki.rs#L466) (the failure code is sent to the client in an ERR message);
2. its key size is within the policy's 2048 to 4096 bits;
3. the thumbprint is the server's own certificate thumbprint (the client encrypted for **this** server);
4. on a renewal, the certificate is the one of the channel;
5. the encrypted part decrypts;
6. the signature, made with the client's key, verifies over the 8-byte message header (saved in `self.hdr`), the asymmetric header and the plain text before the signature;
7. the padding, sized for the **server's** key (which the client encrypted with), is valid.

Cheap checks come first: an attacker without a trusted certificate costs the server no RSA operation. The server's response is built the other way round in the same function: padding for the client's key, signature with the server's key, encryption with the client's public key.

### 2.7 Symmetric chunks

On receive, [`Connection::unprotect`](../../crates/fastua/src/channel.rs#L852) decrypts in place (`SignAndEncrypt`), verifies the HMAC with `verify_parts(&[&self.hdr, &rx[..end]], sig)` in constant time, then strips the padding. On send, [`Connection::finish_chunk`](../../crates/fastua/src/channel.rs#L1104) appends the padding, writes the header (whose size field must include the signature), signs, appends the signature and encrypts in place. Nothing is allocated: the measured cost is about 290 ns per Read in Sign and 410 ns in SignAndEncrypt ([Performance](../../docs/performance.md)).

### 2.8 The certificate store

[`TrustStore`](../../crates/fastua/src/pki.rs#L175) is one directory tree (`trusted/certs`, `trusted/crl`, `issuers/certs`, `issuers/crl`, `rejected/certs`). Its `lists` method keeps the files in memory and reads them again only when the modification time of one of the directories changed: trusting a client is a file move, with no restart. [`split_chain`](../../crates/fastua/src/pki.rs#L33) cuts SenderCertificate into DER certificates using [`der_len`](../../crates/fastua/src/pki.rs#L53), at most 16. [`TrustStore::validate`](../../crates/fastua/src/pki.rs#L236) then:

1. builds the chain from the leaf: each step looks, among the certificates sent by the client, the trusted ones and the issuers, for one whose subject is the current issuer and whose key verifies the current signature ([`signed_by`](../../crates/fastua/src/pki.rs#L156)); a self-signed certificate ends the chain (its own signature must verify); no issuer found, or more than 8 levels, is `BadCertificateChainIncomplete`;
2. checks trust: the leaf or one of the CAs of the chain is, byte for byte, in `trusted/certs`; otherwise the leaf is copied to `rejected/certs/<thumbprint>.der` and the answer is `BadCertificateUntrusted`;
3. checks validity periods (`BadCertificateTimeInvalid` for the leaf, `BadCertificateIssuerTimeInvalid` for a CA);
4. checks usages: for an application certificate, digitalSignature and (except for ECC keys, which do not encipher) keyEncipherment or dataEncipherment; for each CA, the CA flag and keyCertSign;
5. checks revocation: for each certificate signed by a CA, a CRL issued **and signed** by that CA must exist (`…RevocationUnknown`) and must not list its serial number (`…Revoked`).

SHA-1 and MD5 signatures on certificates are refused ([`verification_alg`](../../crates/fastua/src/pki.rs#L132) knows only SHA-2 RSA, PSS, ECDSA and Ed25519).

## 3. Exercises

Start one with `cargo course start <id>`, read the statement below and the code around the blanked functions, then check with `cargo course check <id>`.

### Concepts and exercises

Each concept of this module and the exercises where you write its code.

| Concept | Section | Exercises |
|---|---|---|
| The three RSA policies, the policy object | §1.1, §2.1 | R.3, 7.5 |
| Asymmetric protection of OpenSecureChannel | §1.2, §2.6 | 7.6 |
| Key derivation (P_SHA256) | §1.3, §2.2 | 7.1, 7.2 |
| HMAC with precomputed states | §2.3 | 7.3 |
| Padding | §2.4 | 7.4, 2.6 |
| RSA-OAEP in blocks | §2.5 | 7.5 |
| Symmetric chunks | §1.4, §2.7 | 8.9 |
| The whole OpenSecureChannel exchange | §1.2 | 8.8 |
| Certificate chains and validation | §1.5, §2.8 | 7.7, 7.8 |

### Exercise 7.1

**P_SHA256** · ★☆☆ · `crypto.rs`

Write `p_sha256(secret, seed, len)` with the `hmac` module of aws-lc-rs (`hmac::Key::new(hmac::HMAC_SHA256, secret)`, `hmac::sign`, `hmac::Context`), following §1.3. Return exactly `len` bytes.

**Why it matters.** P_SHA256 turns two random nonces into all the key material of a channel. If it produces even one wrong byte, client and server derive different keys and the very first secured message fails with a signature error that says nothing about the cause.

**Before you start**, read:

- §1.3 (the definition of A(i) and the output blocks);
- the `hmac` module of aws-lc-rs: `Key::new`, `sign`, and `Context` for hashing several parts without concatenating them.

**Pitfalls:**

- Computing `HMAC(secret, A(i))` as the output block: the output is `HMAC(secret, A(i) | seed)`; `A(i)` only chains.
- Returning a multiple of 32 bytes: truncate to exactly `len`.

Validate: `cargo test -p fastua --lib crypto::tests::p_sha256_vector`

### Exercise 7.2

**Channel keys** · ★★☆ · `crypto.rs`

Write `SymKeys::derive(policy, secret, seed)` and `ChannelKeys::derive(policy, client_nonce, server_nonce)`. `derive` cuts the P_SHA256 output into signing key, encryption key (`policy.sym_encryption_key_len()` bytes, `AES_128` or `AES_256`) and IV, and builds `EncryptingKey::cbc` and `DecryptingKey::cbc` from `UnboundCipherKey::new`. In `ChannelKeys`, get the secret and seed of each side right: `remote` are the keys the client sends with.

**Why it matters.** Each direction of a channel has its own keys: what the client signs with, the server verifies with, and the other way round. Swapping secret and seed, or the two directions, is the most common bug when implementing OPC UA security, and it fails only when the first secured message arrives.

**Before you start**, read:

- §1.3 (which nonce is the secret and which the seed, for each side) and §2.2;
- your `p_sha256`, and `UnboundCipherKey`, `EncryptingKey::cbc`, `DecryptingKey::cbc` in aws-lc-rs.

**Pitfalls:**

- Mixing up `local` and `remote`: `remote` are the keys the **client** sends with, so the server uses them to verify and decrypt.
- Using a 32-byte encryption key for Aes128Sha256RsaOaep: ask the policy (`sym_encryption_key_len`).

Validate: `cargo test -p fastua --lib crypto::tests::symmetric_roundtrip_and_direction` and `cargo test -p fastua --test end_to_end secure_channels_end_to_end`

### Exercise 7.3

**HMAC-SHA256 with precomputed states** · ★★★ · `crypto.rs`

Write `HmacSha256::new(key)` and `HmacSha256::mac(parts)`, following §2.3. With the helper `compress(state, blocks)` and `SHA256_IV`:

- `new`: a key longer than 64 bytes is replaced by its SHA-256 (`aws_lc_rs::digest::digest(&digest::SHA256, key)`, 32 bytes); pad the key to 64 bytes with zeros; starting from `SHA256_IV`, compress the block `k ⊕ 0x36` into `inner` and `k ⊕ 0x5c` into `outer`. `compress(state, blocks)` takes a slice of 64-byte arrays, `&[[u8; 64]]`.
- `mac`: start from `inner` and stream the parts through a 64-byte buffer, compressing every full block. Compress the full blocks of a part directly, without copying them into the buffer: view `full` bytes of the part as `full / 64` arrays of 64 bytes (`slice::as_chunks::<64>()` on recent Rust, or a `from_raw_parts` cast with a `SAFETY:` comment, which is what the reference does).
- Then the SHA-256 padding: the byte `0x80` after the data, zeros, and in the last 8 bytes of the block the **bit** length as a big-endian `u64`, counting the 64 bytes of the key block already hashed. If more than 55 bytes are buffered (no room for `0x80` and the 8 length bytes), compress the padded block and put the length in a fresh zero block.
- The inner digest is the 8 state words written big-endian (32 bytes). The outer hash starts from `outer` and compresses one block: the 32 digest bytes, `0x80`, zeros, and the bit length `(64 + 32) × 8 = 768` in the last 8 bytes. The MAC is the resulting 8 words, big-endian.

The test compares with RFC 4231 vectors and with aws-lc-rs for every length up to 300 and many split points.

**Why it matters.** Every secured message is signed with HMAC-SHA256. Its first step (hashing the key XOR-ed with a constant) is the same for every message of a channel; doing it once when the keys are derived, and starting each message from the saved state, saves two of the SHA-256 block computations per message.

**Before you start**, read:

- §2.3 (precomputed states) and RFC 2104 (HMAC) if you want the general definition;
- the helpers `compress` and `SHA256_IV` in `crypto.rs`, and how SHA-256 pads a message (0x80, zeros, the bit length).

**Pitfalls:**

- Forgetting the 64 bytes of the key block in the bit length: the inner hash has already processed one block before the message.
- Copying every part into the buffer: compress full blocks of a part straight from the part.
- Writing the length little-endian: SHA-256 uses big-endian.

Validate: `cargo test -p fastua --lib crypto::tests::hmac_sha256_vectors_and_aws_lc_agreement` and `cargo test -p fastua --test end_to_end secure_channels_end_to_end`

### Exercise 7.4

**Padding** · ★☆☆ · `crypto.rs`

Write `padding(plain_len, signature_len, block, extra)`: the padding size so that `plain_len + size bytes + padding + signature_len` is a multiple of `block`, where the size bytes are 1, or 2 with `extra`. Return `(padding size, padding size + size bytes)`.

**Why it matters.** With SignAndEncrypt, plain text plus padding plus signature must fill whole encryption blocks. The receiver checks the padding (exercise 2.6), so a size off by one makes every encrypted message from this side rejected.

**Before you start**, read:

- §2.4 (padding) and Part 6 §6.7.2.5.

**Pitfalls:**

- Forgetting the size bytes themselves in the total: they are part of what must fill the blocks.
- Returning a padding of `block` when the total is already aligned: the result must be in `0..block`.

Validate: `cargo test -p fastua --lib crypto::tests::padding_sizes` and `cargo test -p fastua --test end_to_end secure_channels_end_to_end`

### Exercise 7.5

**RSA-OAEP in blocks** · ★★☆ · `crypto.rs`

Write `Policy::asym_encrypt(spki, plain, out)` and `Policy::asym_decrypt(key, cipher, out)`, following §2.5. Use `OaepPublicEncryptingKey`, `PublicEncryptingKey::from_der`, `OaepPrivateDecryptingKey` and `self.oaep()`. Both append to `out`. Decryption refuses an empty input or one that is not a whole number of blocks; encryption checks that each block produced exactly `keyBytes` bytes.

**Why it matters.** RSA can only encrypt a small block at a time (the key size minus the OAEP overhead). An OpenSecureChannel message is larger, so it is encrypted block by block; a wrong block size makes the other side fail to decrypt, with no way to tell why.

**Before you start**, read:

- §2.5 (RSA-OAEP in blocks);
- `OaepPublicEncryptingKey`, `PublicEncryptingKey::from_der`, `OaepPrivateDecryptingKey` and `self.oaep()` (which OAEP variant the policy uses).

**Pitfalls:**

- Using the key size as the plaintext block size: the plaintext block is the key size minus the OAEP overhead; the ciphertext block is the key size.
- Accepting a ciphertext whose length is not a multiple of the key size.

Validate: `cargo test -p fastua --lib crypto::tests::asymmetric_roundtrip`

### Exercise 7.6

**Checking an OpenSecureChannel** · ★★★ · `channel.rs`

Write `Connection::unprotect_asymmetric(policy, rx, asym_end, sender_cert, thumbprint)`, the seven checks of §2.6 in that order. It returns the plain text (sequence header and body, padding and signature removed) and the validated certificate. Use `checks_failed(reason)` for `BadSecurityChecksFailed`, `Fatal::Protocol(code, …)` with the certificate code on a rejected certificate, and `BadSecurityPolicyRejected` for a key size out of range.

**Why it matters.** OpenSecureChannel is the only message a stranger can send to a secured endpoint. The order of the checks is a defence: cheap checks first, so that an attacker without a trusted certificate costs the server no RSA operation.

**Before you start**, read:

- §2.6 (the seven checks, in order);
- `Pki::validate_application` (7.8), your `asym_decrypt` (7.5), `strip_padding` (2.6), and `asym_verify`.

**Pitfalls:**

- Decrypting before validating the certificate: reverses the cost order the specification intends.
- Sizing the padding for the client's key: the client encrypted with the **server's** key, so the padding follows the server's key size.
- Verifying the signature over the plain text only: it covers the message header and the asymmetric header too.

Validate: `cargo test -p fastua --test end_to_end secure_channels_end_to_end`

### Exercise 7.7

**Splitting a certificate chain** · ★☆☆ · `pki.rs`

Write `der_len(d)` (total length of the outer SEQUENCE: tag `0x30`, short length below `0x80`, or `0x80 | n` followed by `n` big-endian length bytes, 1 ≤ n ≤ 4) and `split_chain(der)` (the certificates in order; `BadCertificateInvalid` if empty, malformed, truncated or more than 16 certificates).

**Why it matters.** A client may send its certificate followed by its CA certificates in one ByteString. To validate it, the server must cut that blob into certificates using only the DER length headers, without trusting them blindly.

**Before you start**, read:

- §2.8 and the DER length encoding (short form below 0x80, long form `0x80 | n` then `n` bytes).
- the test `chain_splitting`.

**Pitfalls:**

- Accepting a length that runs past the end of the input.
- Accepting `n = 0` or `n > 4` length bytes.
- An infinite loop on a zero-length element: each certificate is at least its header.

Validate: `cargo test -p fastua --lib pki::tests::chain_splitting`

### Exercise 7.8

**Validating a chain** · ★★★ · `pki.rs`

Write `TrustStore::validate(chain_der, application)`, the five steps of §2.8, with the helpers `build_chain` (step 1), `check_usage` (step 4) and `check_revocation` (step 5). The pool of candidate issuers is the rest of `chain_der`, then `trusted`, then `issuers` (parsed with `X509Certificate::from_der`). Use `signed_by`, `verify_signed`, `key_curve`, `self.reject` and the status codes of `types::status`. For revocation, the CRL of an issuer is one of `lists.crls` whose issuer is the CA's subject and whose signature verifies with the CA's key; compare serial numbers with `raw_serial`.

**How to proceed:** write the five steps in order and run `pki::tests::self_signed_client_trust_flow` after step 2: a self-signed client is rejected, copied to `rejected/certs`, then accepted once moved to `trusted/certs`. `ca_issued_certificate_with_crl` then checks a certificate issued by a CA: without the CA (chain incomplete), with the CA trusted but no CRL (revocation unknown), with an empty CRL (accepted) and with the certificate revoked. Keep the certificates of the chain in a `Vec`, in order from the leaf up, so that the later steps can look at each certificate together with its issuer.

**Why it matters.** Certificate validation decides who may talk to the server. Each step refuses a different attack: a forged chain, a certificate nobody trusted, an expired one, one issued for another purpose, a revoked one. Skipping one of them silently opens a door.

**Before you start**, read:

- §2.8 (the five steps) and the How to proceed block above;
- `signed_by`, `verify_signed`, `key_curve`, `self.reject`, `raw_serial` in `pki.rs`, and the status codes in `types::status`.

**Pitfalls:**

- Trusting a certificate because its subject matches a trusted one: compare the bytes.
- Accepting a CRL that is not signed by the CA: anyone could then publish an empty CRL.
- Requiring keyEncipherment for ECC keys: they never encipher.

Validate: `cargo test -p fastua --lib pki::tests::self_signed_client_trust_flow` and `pki::tests::ca_issued_certificate_with_crl`

## Going further

- The test `ca_issued_certificate_with_crl` sleeps 20 ms before writing a CRL. What would go wrong without it on a file system with a coarse modification time?
- Why does `unprotect_asymmetric` check the receiver thumbprint **before** decrypting, when a wrong thumbprint would make decryption fail anyway?
- Every chunk of a token is encrypted with the same AES-CBC IV. What would leak if the sequence header did not change from one chunk to the next?
- The user name token is encrypted with the server's RSA key in a legacy format, `length | password | serverNonce` ([`decrypt_secret`](../../crates/fastua/src/services/session.rs#L329) in `services.rs`). Why does the server nonce have to be inside the encrypted secret?
- Module 8 replaces RSA with ephemeral elliptic-curve keys: compare what each side must keep secret, and for how long.
