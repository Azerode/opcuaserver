# Step 23 — Every RSA security policy

Part 1 secured the channel with Basic256Sha256, the policy every OPC UA product supports. The OPC Foundation now recommends two more: **Aes128_Sha256_RsaOaep** and **Aes256_Sha256_RsaPss**. They share Basic256Sha256's structure and differ in four parameters: the AES key length, the hash inside RSA-OAEP, the RSA signature scheme, and nothing else. This step turns your crypto module into a table of those parameters, accepts RSA keys up to 4 096 bits (whose padding needs a second size byte), and replaces the HMAC on the hot path with one that does a third less work per message.

| | |
|---|---|
| **Specification** | [Part 7](https://reference.opcfoundation.org/Core/Part7/v105/docs/) (profiles "SecurityPolicy \[B\] - Basic256Sha256", "SecurityPolicy - Aes128-Sha256-RsaOaep", "SecurityPolicy - Aes256-Sha256-RsaPss"), [Part 6 §6.7.2.5](https://reference.opcfoundation.org/Core/Part6/v105/docs/6.7.2.5) (padding, ExtraPaddingSize), [§6.7.5](https://reference.opcfoundation.org/Core/Part6/v105/docs/6.7.5) (key derivation), [§6.7.4](https://reference.opcfoundation.org/Core/Part6/v105/docs/6.7.4) (OpenSecureChannel), [RFC 2104](https://www.rfc-editor.org/rfc/rfc2104) (HMAC), [RFC 8017](https://www.rfc-editor.org/rfc/rfc8017) (RSA-OAEP, PSS) |
| **You write** | `src/crypto.rs` complete except the ECC policies (step 25); the asymmetric parts of `src/channel.rs` (`unprotect_asymmetric`, `sign_and_encrypt_open_rsa`) for every RSA policy and key size; `Pki::key` becomes `crypto::PrivateKey` |
| **Tests** | [`tests/step23.rs`](../tests/step23.rs) · `cargo course scratch check 23` |
| **Benchmark** | [`bench/step23.rs`](../bench/step23.rs) · `cargo course scratch bench 23` |
| **Solution** | [solutions/23-rsa-policies.md](../solutions/23-rsa-policies.md) · reference code: fastua's [`crypto.rs`](../../../crates/fastua/src/crypto.rs) |
| **Prerequisite** | step 22 |
| **Main course** | [module 7](../../modules/07-security-rsa-pki.md), exercises 7.1 to 7.6 |

## What you build

`crypto::Policy` with its four RSA-era variants (None and the three RSA policies; the ECC variant comes at step 25) and one method per parameter; `HmacSha256` with precomputed inner and outer states; `SymKeys` and `ChannelKeys` derived for any of the three policies; `PrivateKey` holding the RSA key ready for signing and for decryption; `padding` with the extra size byte. The server's default configuration (`ServerConfig::all_endpoints`) now offers six secure endpoints, two modes for each policy, and the fastua client connects to each of them with 2 048- and 4 096-bit keys on either side.

## Learning goals

- **OPC UA:** what a security policy fixes (the algorithms and key lengths of both the asymmetric and the symmetric phase), how the three RSA policies differ, why Basic128Rsa15 and Basic256 are gone (SHA-1 signatures, PKCS#1 v1.5 encryption), what the security level of an endpoint is for, and how padding works when an RSA block holds more than 256 bytes.
- **Rust:** a `Copy` enum as a table (`match` per parameter, `const` arrays of variants); `&'static dyn Trait` to pick an algorithm at run time; reinterpreting `&[u8]` as `&[[u8; 64]]` with `unsafe` and why it is sound; `#[cfg(all(target_arch, target_env))]` and runtime CPU feature detection; array `map`.
- **Performance:** where the time of a signed message goes (one HMAC, ~170 ns); how precomputing the HMAC key states saves two of the five SHA-256 compressions of a short message; that AES key schedules are built once per token, not per message; what an RSA operation costs (~250 µs to sign with 2 048 bits, ~1.5 ms with 4 096) and why it only happens at OpenSecureChannel and CreateSession.

## Before you start

`cargo course scratch check 22` passes. Your part 1 Basic256Sha256 code works: keep its structure. Read the Part 7 profile pages of the two new policies side by side with Basic256Sha256's.

## 1. OPC UA: the rules

### 1.1 Three policies, four parameters

| | Basic256Sha256 | Aes128_Sha256_RsaOaep | Aes256_Sha256_RsaPss |
|---|---|---|---|
| Symmetric encryption | AES-256-CBC | **AES-128-CBC** | AES-256-CBC |
| Symmetric signature | HMAC-SHA256 | HMAC-SHA256 | HMAC-SHA256 |
| Key derivation | P_SHA256 | P_SHA256 | P_SHA256 |
| Asymmetric encryption | RSA-OAEP, SHA-1 | RSA-OAEP, SHA-1 | RSA-OAEP, **SHA-256** |
| Asymmetric signature | RSA PKCS#1 v1.5, SHA-256 | RSA PKCS#1 v1.5, SHA-256 | **RSA-PSS**, SHA-256 |
| RSA key size | 2 048-4 096 | 2 048-4 096 | 2 048-4 096 |
| Nonce | 32 bytes | 32 bytes | 32 bytes |

The algorithm URIs that go into messages (`SignatureData.algorithm` of CreateSession and ActivateSession, the user token's encryption algorithm) follow the table: `http://www.w3.org/2001/04/xmldsig-more#rsa-sha256` or `http://opcfoundation.org/UA/security/rsa-pss-sha2-256`, and `http://www.w3.org/2001/04/xmlenc#rsa-oaep` or `http://opcfoundation.org/UA/security/rsa-oaep-sha2-256`.

OAEP with SHA-1 is still sound for encryption (SHA-1's weakness is collisions, which OAEP does not rely on); what made Basic256 obsolete was SHA-1 **signatures**. Basic128Rsa15 also used PKCS#1 v1.5 **encryption**, open to padding-oracle attacks. A server that offers neither has nothing to configure about them: their URIs are simply unknown (Bad_SecurityPolicyRejected).

### 1.2 Key derivation

Each side derives its keys from the other side's nonce (Part 6 §6.7.5): the keys that protect what the **client** sends are `P_SHA256(secret = server nonce, seed = client nonce)`, those for what the **server** sends `P_SHA256(client nonce, server nonce)`. From each stream, in order: the 32-byte signing key, the encryption key (16 or 32 bytes), the 16-byte IV. Only the encryption key length depends on the policy.

### 1.3 Padding and key sizes

An encrypted message is padded so that its plain text plus signature fills whole blocks: 16-byte AES blocks for symmetric messages, and for OpenSecureChannel, RSA-OAEP blocks of `key bytes − overhead` (42 bytes for SHA-1, 66 for SHA-256). The last padding byte gives the padding size. With a 2 048-bit key a block holds 214 bytes: the padding is always below 256 and one byte suffices. With a larger key, the padding can exceed 255 bytes: the message then carries an **ExtraPaddingSize** byte, the high byte of the size, after the padding (§6.7.2.5). Which key decides? The key of the **receiver**, the one the message is encrypted for: a 4 096-bit server receives requests with two size bytes and sends a 2 048-bit client responses with one.

A certificate whose key is outside the policy's range (below 2 048 or above 4 096 bits) is refused with Bad_SecurityPolicyRejected (Part 7 gives each of the three policies an asymmetric key length of 2 048 to 4 096 bits).

### 1.4 Security level

Each endpoint advertises a `securityLevel` byte; a client that does not know which endpoint to pick takes the highest. The specification leaves the values to the server. fastua gives None 0, then Basic256Sha256 10, Aes128_Sha256_RsaOaep 20, Aes256_Sha256_RsaPss 30, plus one for SignAndEncrypt over Sign.

## 2. The Rust you need

### 2.1 A `Copy` enum as a table

```rust
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Policy { None, Basic256Sha256, Aes128Sha256RsaOaep, Aes256Sha256RsaPss /* Ecc(Suite) at step 25 */ }

impl Policy {
    pub const SECURE: [Policy; 3] = [Policy::Basic256Sha256, Policy::Aes128Sha256RsaOaep, Policy::Aes256Sha256RsaPss];
    pub fn sym_encryption_key_len(self) -> usize {
        match self { Policy::Aes128Sha256RsaOaep => 16, _ => 32 }
    }
}
```

One method per parameter, taking `self` by value (the enum is one byte). The compiler turns each `match` into a comparison or a small lookup table; adding a policy is adding an arm to each.

### 2.2 Choosing an algorithm at run time

aws-lc-rs gives each algorithm as a `static`: `signature::RSA_PKCS1_SHA256`, `signature::RSA_PSS_SHA256`, `rsa::OAEP_SHA1_MGF1SHA1`, `rsa::OAEP_SHA256_MGF1SHA256`. `let alg: &'static dyn signature::RsaEncoding = match self { ... }` stores a reference to one of them: a pointer and a vtable, nothing allocated.

### 2.3 Reinterpreting bytes as blocks

`sha2::compress256` takes `&[GenericArray<u8, U64>]`; your HMAC holds `&[u8]` and `[u8; 64]`. Both are 64 contiguous bytes with alignment 1, so `std::slice::from_raw_parts(p.as_ptr().cast::<[u8; 64]>(), len / 64)` is sound **if** `len / 64 * 64 <= p.len()`. That condition is the whole `// SAFETY:` comment to write.

### 2.4 Code per target

The `sha2` crate uses the CPU's SHA-256 instructions (SHA-NI on x86-64, the ARMv8 SHA-2 extension) through its `asm` feature on ARM, which does not build with the MSVC toolchain. fastua carries its own 50-line ARMv8 compression for `#[cfg(all(target_arch = "aarch64", target_env = "msvc"))]`, used when `is_aarch64_feature_detected!("sha2")` says the CPU has the instructions. On every other target, the `cfg` removes it entirely.

## 3. Performance: what costs here

`bench/step23.rs` (4-core x86-64 VM; the RSA lines are aws-lc in both columns):

| | fastua |
|---|---|
| HMAC-SHA256 of 150 bytes, precomputed states | ~170 ns |
| the same with aws-lc's `hmac::sign` and a prepared `hmac::Key` | ~245 ns |
| AES-128-CBC, 1 KB | ~575 ns |
| AES-256-CBC, 1 KB | ~720 ns |
| `ChannelKeys::derive` (both directions) | ~4 µs |
| RSA-2 048 sign (PKCS#1 v1.5 or PSS) | ~250 µs |
| RSA-2 048 verify | ~15 µs |
| RSA-2 048 OAEP decrypt, one block | ~250 µs |
| RSA-4 096 sign | ~1.5 ms |

**The HMAC is the cost of a signed message.** A Read request over Sign is ~150 bytes: HMAC-SHA256 hashes the key's inner pad (one 64-byte block), the message (three blocks with its padding), then the outer pad (one block) and the inner result (one block). The two pad blocks depend only on the key: hash them once when the token is issued, keep the two 32-byte states, and each MAC starts from them. fastua measured 270 → 160 ns per message on the CI runners when it made this change. aws-lc's `hmac::Key` keeps the key, not the states, and its `sign` goes through a context set up on each call.

**AES-128 vs AES-256: 10 against 14 rounds.** The difference shows on large messages only; for a 150-byte Read it is a few nanoseconds. CBC encryption cannot be parallelised (each block depends on the previous one); decryption can, which is why decrypting a request is faster than encrypting a response of the same size.

**Key schedules once per token.** `SymKeys` keeps the AES `EncryptingKey` and `DecryptingKey` (expanded keys) and the two HMAC states: a message never derives anything.

**RSA happens twice per session.** OpenSecureChannel (one decryption and one signature verification of the request, one signature and one encryption of the response) and CreateSession/ActivateSession (signatures). At ~250 µs per private-key operation, a 2 048-bit server does ~2 000 channel openings a second per core; a 4 096-bit one, six times fewer. That is the reason for long token lifetimes, not a per-message concern.

## 4. The public items

```rust
pub const URI_NONE: &str; pub const URI_BASIC256SHA256: &str;
pub const URI_AES128_SHA256_RSAOAEP: &str; pub const URI_AES256_SHA256_RSAPSS: &str;
pub const ALG_RSA_SHA256: &str; pub const ALG_RSA_PSS_SHA256: &str;
pub const ALG_RSA_OAEP: &str; pub const ALG_RSA_OAEP_SHA256: &str;
pub const NONCE_LEN: usize = 32; pub const SYM_SIGNATURE_LEN: usize = 32; pub const AES_BLOCK: usize = 16;
pub enum Policy { None, Basic256Sha256, Aes128Sha256RsaOaep, Aes256Sha256RsaPss }
pub enum Mode { None = 1, Sign = 2, SignAndEncrypt = 3 }   // Mode::from_u32
pub struct CryptoError;  pub type CResult<T> = Result<T, CryptoError>;
impl Policy {
    pub const SECURE: [Policy; 3];
    pub fn from_uri(uri: &str) -> Option<Policy>;  pub fn uri(self) -> &'static str;
    pub fn security_level(self, mode: Mode) -> u8;
    pub fn asym_signature_uri(self) -> &'static str;  pub fn asym_encryption_uri(self) -> &'static str;
    pub fn oaep_overhead(self) -> usize;  pub fn sym_encryption_key_len(self) -> usize;
    pub fn sym_signature_len(self) -> usize;  pub fn nonce_len(self) -> usize;
    pub fn min_key_bits(self) -> usize;  pub fn max_key_bits(self) -> usize;
    pub fn asym_sign(self, key: &RsaKeyPair, data: &[u8]) -> CResult<Vec<u8>>;
    pub fn asym_verify(self, rsa_public_key: &[u8], data: &[u8], sig: &[u8]) -> CResult<()>;
    pub fn asym_encrypt(self, spki: &[u8], plain: &[u8], out: &mut Vec<u8>) -> CResult<()>;
    pub fn asym_decrypt(self, key: &PrivateDecryptingKey, cipher: &[u8], out: &mut Vec<u8>) -> CResult<()>;
}
pub fn thumbprint(cert_der: &[u8]) -> [u8; 20];
pub fn p_sha256(secret: &[u8], seed: &[u8], len: usize) -> Vec<u8>;
pub struct HmacSha256;  // new(key), mac(&[&[u8]]) -> [u8; 32]
pub struct SymKeys;     // derive(policy, secret, seed), sign, verify, sign_parts, verify_parts, encrypt, decrypt
pub struct ChannelKeys { pub remote: SymKeys, pub local: SymKeys }   // derive(policy, client_nonce, server_nonce)
pub struct PrivateKey { pub sign: RsaKeyPair, pub decrypt: PrivateDecryptingKey }  // from_pkcs8, size_bytes, public_key_der
pub fn padding(plain_len: usize, signature_len: usize, block: usize, extra: bool) -> (usize, usize);
```

`is_ecc`, `ecc`, `is_aead` and the `Ecc` variant come at step 25; `ServerConfig::all_endpoints` chains the ECC endpoints there too.

## 5. Tasks

### Task 23.1 — The policy table ★☆☆

**How to proceed:** the constants, `Policy`, `Mode`, `CryptoError` with `From<aws_lc_rs::error::Unspecified>`, then one method per row of §1.1 and §1.4. `from_uri` matches the four URIs and returns `None` for anything else. `asym_sign` picks `RSA_PKCS1_SHA256` or `RSA_PSS_SHA256` and signs into a buffer of `public_modulus_len()` bytes; `asym_verify` uses `RSA_PKCS1_2048_8192_SHA256` or `RSA_PSS_2048_8192_SHA256` on the PKCS#1 public key of the certificate.

**Pitfalls:** OAEP SHA-256 for Aes128_Sha256_RsaOaep (its name says "RsaOaep", but its OAEP hash is SHA-1; only RsaPss switches to SHA-256); verifying with a parameter set that accepts 1 024-bit keys.

### Task 23.2 — HMAC with precomputed states ★★★

**Why it matters:** it is the only cryptographic operation on every signed message, and two of its five block compressions can be done once per token.

**How to proceed:** `HmacSha256::new(key)`: a 64-byte block holding the key (its SHA-256 if longer than 64 bytes, zero-padded); compress `key ^ 0x36` into the SHA-256 initial state (`inner`) and `key ^ 0x5c` into another (`outer`). `mac(parts)`: start from `inner`; feed the parts through a 64-byte buffer, compressing each full block (full blocks of a part go straight from the part, without copying); then SHA-256's padding (`0x80`, zeros, the bit length of **64 + message** as a big-endian `u64`, in one or two blocks); serialise the state big-endian into a block, pad it (`0x80` at byte 32, length (64 + 32) × 8), and compress it into `outer`. The result is `outer` big-endian. `compress(state, blocks)` calls `sha2::compress256`.

**Pitfalls:** counting only the message in the bit length (the key block was hashed too: 64 bytes more); the padding needing a second block when 56 bytes or more of the last block are used; a `mac` that copies every part into the buffer (correct, and slower on large messages).

### Task 23.3 — Key derivation and symmetric keys ★★☆

**How to proceed:** `p_sha256(secret, seed, len)`: `A(0) = seed`, `A(i) = HMAC(secret, A(i−1))`, output `HMAC(secret, A(i) + seed)` for i = 1, 2... truncated to `len` (aws-lc's `hmac` is fine here: it runs at derivation time). `SymKeys::derive(policy, secret, seed)`: `32 + ek + 16` bytes, then `HmacSha256::new`, the AES-128 or AES-256 CBC `EncryptingKey` and `DecryptingKey`, the IV. `encrypt` / `decrypt` in place (`less_safe_encrypt` with a fixed IV context: OPC UA's IV is fixed per token); `decrypt` refuses a length that is not a multiple of 16. `verify_parts` compares in constant time (`aws_lc_rs::constant_time::verify_slices_are_equal`). `ChannelKeys::derive(policy, client_nonce, server_nonce)`: `remote` from (server nonce, client nonce), `local` from (client nonce, server nonce).

**Pitfalls:** swapping secret and seed (the channel opens, and the first message fails its signature); comparing signatures with `==` (stops at the first difference: its timing tells an attacker how many bytes of a forged MAC were right).

### Task 23.4 — RSA-OAEP in blocks ★★☆

**How to proceed:** `asym_encrypt(spki, plain, out)`: the public key from its SubjectPublicKeyInfo DER; blocks of `key bytes − oaep_overhead()` plain bytes, each encrypted into `key bytes` appended to `out`. `asym_decrypt(key, cipher, out)`: refuse an empty or non-multiple length, decrypt block by block into `out`. `PrivateKey::from_pkcs8` builds both the `RsaKeyPair` (signing) and the `PrivateDecryptingKey` from the same DER.

### Task 23.5 — Padding for every key size ★★☆

**How to proceed:** `padding(plain_len, signature_len, block, extra)`: the size bytes (1, or 2 with `extra`) count towards the total; return the padding byte value and the total padding length. In `channel.rs`: `unprotect_asymmetric` checks the client key size against the policy, decrypts with the server key, verifies the signature (whose length is the **client** key size), and strips the padding with `extra` when the **server** key is above 2 048 bits; `sign_and_encrypt_open_rsa` pads for the **client** key (`extra` when it is above 2 048 bits, the high byte appended after the padding), signs with the server key, encrypts for the client.

**Pitfalls:** deciding `extra` from your own key on both directions; writing the ExtraPaddingSize byte before the padding instead of after it.

### Task 23.6 — Every endpoint ★☆☆

**How to proceed:** `ServerConfig::all_endpoints` offers None and, for each policy of `Policy::SECURE`, Sign and SignAndEncrypt. `Server::policy_enabled` and `endpoint_enabled` (step 21) and `write_endpoints` (step 19) already read that list. In your step 19 `Pki`, the key becomes a `crypto::PrivateKey`.

### Validate

```sh
cargo course scratch check 23
```

### Measure

`cargo course scratch bench 23`; then `cargo course scratch bench net` with your server: the secure Read line of step 21's bench (`cargo course scratch bench 21`) should drop by the HMAC difference.

### When you are done

The server decrypts an OpenSecureChannel request with its own key and checks the client's signature with the client's key. In which order, and why not the other way round? (Answer in the solution.)

## 6. Next

Step 24: the PKI. Until now the server trusts every client certificate (`trust_all`); it gets trusted, issuer and rejected stores, chains, revocation lists and the checks of Part 4 §6.1.3.
