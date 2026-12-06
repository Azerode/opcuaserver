# Solution — Step 23, every RSA security policy

[Statement](../steps/23-rsa-policies.md) · Reference code: fastua's [`crypto.rs`](../../../crates/fastua/src/crypto.rs) and the asymmetric functions of [`channel.rs`](../../../crates/fastua/src/channel.rs). The quotes leave out the `Ecc` arms (step 25).

## Solution 23.1 — The policy table

[`Policy::from_uri`](../../../crates/fastua/src/crypto.rs#L81) · [`Policy::security_level`](../../../crates/fastua/src/crypto.rs#L116) · [`Policy::asym_sign`](../../../crates/fastua/src/crypto.rs#L208) · [`Policy::asym_verify`](../../../crates/fastua/src/crypto.rs#L220)

```rust
impl Policy {
    pub const SECURE: [Policy; 3] = [Policy::Basic256Sha256, Policy::Aes128Sha256RsaOaep, Policy::Aes256Sha256RsaPss];

    pub fn from_uri(uri: &str) -> Option<Policy> {
        Some(match uri {
            URI_NONE => Policy::None,
            URI_BASIC256SHA256 => Policy::Basic256Sha256,
            URI_AES128_SHA256_RSAOAEP => Policy::Aes128Sha256RsaOaep,
            URI_AES256_SHA256_RSAPSS => Policy::Aes256Sha256RsaPss,
            _ => return None, // step 25: crate::ecc::Suite::from_uri(uri).map(Policy::Ecc)
        })
    }

    pub fn security_level(self, mode: Mode) -> u8 {
        let base = match self {
            Policy::None => 0,
            Policy::Basic256Sha256 => 10,
            Policy::Aes128Sha256RsaOaep => 20,
            Policy::Aes256Sha256RsaPss => 30,
        };
        match mode {
            Mode::None => 0,
            Mode::Sign => base,
            Mode::SignAndEncrypt => base + 1,
        }
    }

    pub fn asym_signature_uri(self) -> &'static str {
        match self {
            Policy::Aes256Sha256RsaPss => ALG_RSA_PSS_SHA256,
            _ => ALG_RSA_SHA256,
        }
    }

    pub fn asym_encryption_uri(self) -> &'static str {
        match self {
            Policy::Aes256Sha256RsaPss => ALG_RSA_OAEP_SHA256,
            _ => ALG_RSA_OAEP,
        }
    }

    fn oaep(self) -> &'static OaepAlgorithm {
        match self {
            Policy::Aes256Sha256RsaPss => &OAEP_SHA256_MGF1SHA256,
            _ => &OAEP_SHA1_MGF1SHA1,
        }
    }

    pub fn oaep_overhead(self) -> usize {
        match self {
            Policy::Aes256Sha256RsaPss => 66,
            _ => 42,
        }
    }

    pub fn sym_encryption_key_len(self) -> usize {
        match self {
            Policy::Aes128Sha256RsaOaep => 16,
            _ => 32,
        }
    }

    pub fn asym_sign(self, key: &RsaKeyPair, data: &[u8]) -> CResult<Vec<u8>> {
        let mut sig = vec![0u8; key.public_modulus_len()];
        let alg: &'static dyn signature::RsaEncoding = match self {
            Policy::Aes256Sha256RsaPss => &signature::RSA_PSS_SHA256,
            _ => &signature::RSA_PKCS1_SHA256,
        };
        key.sign(alg, &aws_lc_rs::rand::SystemRandom::new(), data, &mut sig)?;
        Ok(sig)
    }

    pub fn asym_verify(self, rsa_public_key: &[u8], data: &[u8], sig: &[u8]) -> CResult<()> {
        let alg: &'static signature::RsaParameters = match self {
            Policy::Aes256Sha256RsaPss => &signature::RSA_PSS_2048_8192_SHA256,
            _ => &signature::RSA_PKCS1_2048_8192_SHA256,
        };
        UnparsedPublicKey::new(alg, rsa_public_key).verify(data, sig)?;
        Ok(())
    }
}
```

`nonce_len` is 0 for None and `NONCE_LEN` (32) otherwise; `sym_signature_len` is `SYM_SIGNATURE_LEN` (32); `min_key_bits` and `max_key_bits` return 2 048 and 4 096.

**How it works:**

- `Some(match uri { ... _ => return None })`: the `return` leaves the function from inside the `match`, so the arms that succeed stay short. Matching on `&str` constants compares the strings one after another; it runs once per OpenSecureChannel.
- The overheads are those of OAEP: `2 × hash length + 2` bytes, 42 for SHA-1 (20 bytes) and 66 for SHA-256 (32 bytes).
- `?` on aws-lc's `Unspecified` works because of `impl From<Unspecified> for CryptoError`.
- PSS signatures are randomised (a salt per signature): signing the same data twice gives two different signatures, both valid. PKCS#1 v1.5 signatures are deterministic. The random source is passed to both, and only PSS uses it.

**Common mistakes:** an `asym_verify` with `RSA_PKCS1_1024_8192_SHA256`-like parameters (a 1 024-bit client would pass); `ALG_RSA_OAEP_SHA256` for Aes128_Sha256_RsaOaep.

## Solution 23.2 — HMAC with precomputed states

[`HmacSha256::new`](../../../crates/fastua/src/crypto.rs#L371) · [`HmacSha256::mac`](../../../crates/fastua/src/crypto.rs#L385) · [`compress`](../../../crates/fastua/src/crypto.rs#L296)

```rust
#[inline(always)]
fn compress(state: &mut [u32; 8], blocks: &[[u8; 64]]) {
    #[cfg(all(target_arch = "aarch64", target_env = "msvc"))]
    if std::arch::is_aarch64_feature_detected!("sha2") {
        // SAFETY: the CPU has the ARMv8 SHA-2 instructions.
        return unsafe { sha256_arm::compress(state, blocks) };
    }
    // SAFETY: GenericArray<u8, U64> has the layout of [u8; 64].
    let blocks = unsafe { std::slice::from_raw_parts(blocks.as_ptr().cast(), blocks.len()) };
    sha2::compress256(state, blocks);
}

impl HmacSha256 {
    pub fn new(key: &[u8]) -> HmacSha256 {
        let mut k = [0u8; 64];
        if key.len() > 64 {
            k[..32].copy_from_slice(aws_lc_rs::digest::digest(&aws_lc_rs::digest::SHA256, key).as_ref());
        } else {
            k[..key.len()].copy_from_slice(key);
        }
        let (mut inner, mut outer) = (SHA256_IV, SHA256_IV);
        compress(&mut inner, &[k.map(|b| b ^ 0x36)]);
        compress(&mut outer, &[k.map(|b| b ^ 0x5c)]);
        HmacSha256 { inner, outer }
    }

    pub fn mac(&self, parts: &[&[u8]]) -> [u8; 32] {
        let mut state = self.inner;
        let mut buf = [0u8; 64];
        let mut fill = 0usize;
        let mut total = 64u64; // the key block
        for part in parts {
            let mut p = *part;
            total += p.len() as u64;
            if fill > 0 {
                let n = p.len().min(64 - fill);
                buf[fill..fill + n].copy_from_slice(&p[..n]);
                fill += n;
                p = &p[n..];
                if fill < 64 {
                    continue;
                }
                compress(&mut state, &[buf]);
            }
            let full = p.len() / 64 * 64;
            if full > 0 {
                // SAFETY: `full` bytes are `full / 64` contiguous 64-byte blocks.
                let blocks = unsafe { std::slice::from_raw_parts(p.as_ptr().cast::<[u8; 64]>(), full / 64) };
                compress(&mut state, blocks);
            }
            let rest = &p[full..];
            buf[..rest.len()].copy_from_slice(rest);
            fill = rest.len();
        }
        // Padding: 0x80, zeros, 64-bit big-endian bit length.
        buf[fill] = 0x80;
        buf[fill + 1..].fill(0);
        if fill + 1 > 56 {
            compress(&mut state, &[buf]);
            buf = [0; 64];
        }
        buf[56..].copy_from_slice(&(total * 8).to_be_bytes());
        compress(&mut state, &[buf]);

        let mut block = [0u8; 64];
        for (i, w) in state.iter().enumerate() {
            block[i * 4..i * 4 + 4].copy_from_slice(&w.to_be_bytes());
        }
        block[32] = 0x80;
        block[56..].copy_from_slice(&((64u64 + 32) * 8).to_be_bytes());
        let mut outer = self.outer;
        compress(&mut outer, &[block]);
        let mut out = [0u8; 32];
        for (i, w) in outer.iter().enumerate() {
            out[i * 4..i * 4 + 4].copy_from_slice(&w.to_be_bytes());
        }
        out
    }
}
```

The ARMv8 module `sha256_arm` (Windows on ARM only) is in fastua's `crypto.rs`; copy it as it is, with its test against `sha2`'s portable code.

**How it works:**

- HMAC(K, m) = H((K ⊕ opad) ‖ H((K ⊕ ipad) ‖ m)). `K ⊕ ipad` and `K ⊕ opad` are exactly one SHA-256 block each: hashing them is one compression, whose result (the 8-word state) does not depend on the message. `new` does those two compressions; `mac` starts from their results.
- For a 150-byte message: three compressions for `m` and its padding, one for the outer block: four instead of six.
- `k.map(|b| b ^ 0x36)` builds a new `[u8; 64]` from an array without a loop or a `Vec`.
- The `buf`/`fill` logic lets a message come in several parts (the 8-byte message header and the rest of the chunk, step 21) without concatenating them. Only the bytes that straddle a part boundary are copied; whole blocks are compressed straight from the caller's slice.
- `unsafe` is sound twice over: `[u8; 64]` and `GenericArray<u8, U64>` have the same size and alignment (1), and `full / 64` blocks of 64 bytes fit in the first `full` bytes of `p`.

**Common mistakes:** `total` starting at 0; the outer length as 32 × 8 instead of (64 + 32) × 8; a test that only checks messages of one length (the boundaries at 55, 56, 63 and 64 bytes are where padding goes wrong: the test of this step tries every length up to 300 in one and two parts).

## Solution 23.3 — Key derivation and symmetric keys

[`p_sha256`](../../../crates/fastua/src/crypto.rs#L267) · [`SymKeys::derive`](../../../crates/fastua/src/crypto.rs#L449) · [`SymKeys::verify_parts`](../../../crates/fastua/src/crypto.rs#L482) · [`ChannelKeys::derive`](../../../crates/fastua/src/crypto.rs#L516)

```rust
pub fn p_sha256(secret: &[u8], seed: &[u8], len: usize) -> Vec<u8> {
    let key = hmac::Key::new(hmac::HMAC_SHA256, secret);
    let mut out = Vec::with_capacity(len + 32);
    let mut a = hmac::sign(&key, seed);
    while out.len() < len {
        let mut ctx = hmac::Context::with_key(&key);
        ctx.update(a.as_ref());
        ctx.update(seed);
        out.extend_from_slice(ctx.sign().as_ref());
        a = hmac::sign(&key, a.as_ref());
    }
    out.truncate(len);
    out
}

impl SymKeys {
    pub fn derive(policy: Policy, secret: &[u8], seed: &[u8]) -> CResult<SymKeys> {
        let ek = policy.sym_encryption_key_len();
        let material = p_sha256(secret, seed, 32 + ek + AES_BLOCK);
        let alg = if ek == 16 { &AES_128 } else { &AES_256 };
        let enc_key = &material[32..32 + ek];
        Ok(SymKeys {
            signing: HmacSha256::new(&material[..32]),
            encrypt: EncryptingKey::cbc(UnboundCipherKey::new(alg, enc_key)?)?,
            decrypt: DecryptingKey::cbc(UnboundCipherKey::new(alg, enc_key)?)?,
            iv: material[32 + ek..].try_into().unwrap(),
        })
    }

    #[inline]
    pub fn verify_parts(&self, parts: &[&[u8]], sig: &[u8]) -> bool {
        let expected = self.sign_parts(parts);
        sig.len() == SYM_SIGNATURE_LEN && aws_lc_rs::constant_time::verify_slices_are_equal(&expected, sig).is_ok()
    }

    #[inline]
    pub fn encrypt(&self, data: &mut [u8]) -> CResult<()> {
        self.encrypt.less_safe_encrypt(data, EncryptionContext::Iv128(FixedLength::from(self.iv)))?;
        Ok(())
    }

    #[inline]
    pub fn decrypt(&self, data: &mut [u8]) -> CResult<()> {
        if data.len() % AES_BLOCK != 0 {
            return Err(CryptoError);
        }
        self.decrypt.decrypt(data, DecryptionContext::Iv128(FixedLength::from(self.iv)))?;
        Ok(())
    }
}

impl ChannelKeys {
    pub fn derive(policy: Policy, client_nonce: &[u8], server_nonce: &[u8]) -> CResult<ChannelKeys> {
        Ok(ChannelKeys {
            remote: SymKeys::derive(policy, server_nonce, client_nonce)?,
            local: SymKeys::derive(policy, client_nonce, server_nonce)?,
        })
    }
}
```

`sign`, `verify` and `sign_parts` call `self.signing.mac` with one or several parts.

**How it works:**

- P_SHA256 is TLS 1.2's expansion function: each output block is an HMAC over the previous `A` and the seed. 80 bytes need three blocks (96 bytes, truncated).
- `less_safe_encrypt` is aws-lc's name for "encrypt with an IV the caller chose": OPC UA fixes the IV per token (§6.7.5) and relies on the sequence header, encrypted first, to make every message's first block different.
- `verify_slices_are_equal` takes the same time whether the first or the last byte differs.
- `remote` and `local` are named from the server's point of view: `remote` checks and decrypts what the client sent.

**Common mistakes:** the IV before the key in the derived material; one `SymKeys` for both directions.

## Solution 23.4 — RSA-OAEP in blocks

[`Policy::asym_encrypt`](../../../crates/fastua/src/crypto.rs#L230) · [`Policy::asym_decrypt`](../../../crates/fastua/src/crypto.rs#L246) · [`PrivateKey::from_pkcs8`](../../../crates/fastua/src/crypto.rs#L532)

```rust
pub fn asym_encrypt(self, spki: &[u8], plain: &[u8], out: &mut Vec<u8>) -> CResult<()> {
    let key = OaepPublicEncryptingKey::new(PublicEncryptingKey::from_der(spki).map_err(|_| CryptoError)?)?;
    let block_in = key.key_size_bytes() - self.oaep_overhead();
    let block_out = key.key_size_bytes();
    for chunk in plain.chunks(block_in) {
        let at = out.len();
        out.resize(at + block_out, 0);
        let written = key.encrypt(self.oaep(), chunk, &mut out[at..], None)?.len();
        if written != block_out {
            return Err(CryptoError);
        }
    }
    Ok(())
}

pub fn asym_decrypt(self, key: &PrivateDecryptingKey, cipher: &[u8], out: &mut Vec<u8>) -> CResult<()> {
    let key = OaepPrivateDecryptingKey::new(key.clone())?;
    let block = key.key_size_bytes();
    if cipher.is_empty() || cipher.len() % block != 0 {
        return Err(CryptoError);
    }
    let mut buf = vec![0u8; block];
    for chunk in cipher.chunks(block) {
        let plain = key.decrypt(self.oaep(), chunk, &mut buf, None)?;
        out.extend_from_slice(plain);
    }
    Ok(())
}

impl PrivateKey {
    pub fn from_pkcs8(der: &[u8]) -> CResult<PrivateKey> {
        Ok(PrivateKey {
            sign: RsaKeyPair::from_pkcs8(der).map_err(|_| CryptoError)?,
            decrypt: PrivateDecryptingKey::from_pkcs8(der).map_err(|_| CryptoError)?,
        })
    }
}
```

**How it works:** the encryption appends to `out`, which already holds the message header: the OpenSecureChannel response is built in one buffer. `None` as the last argument is the OAEP label (OPC UA uses none). `OaepPrivateDecryptingKey::new` takes the key by value, hence the `clone()`: once per OpenSecureChannel, negligible next to the RSA operation that follows.

**Common mistakes:** assuming the plain text fits one block (a 2 048-bit OpenSecureChannel response with its certificate does not).

## Solution 23.5 — Padding for every key size

[`padding`](../../../crates/fastua/src/crypto.rs#L553) · [`Connection::unprotect_asymmetric`](../../../crates/fastua/src/channel.rs#L530) · [`sign_and_encrypt_open_rsa`](../../../crates/fastua/src/channel.rs#L1267)

```rust
pub fn padding(plain_len: usize, signature_len: usize, block: usize, extra: bool) -> (usize, usize) {
    let header = if extra { 2 } else { 1 };
    let rem = (plain_len + header + signature_len) % block;
    let pad = if rem == 0 { 0 } else { block - rem };
    (pad, pad + header)
}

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

In `unprotect_asymmetric`, after the certificate checks:

```rust
if info.key_bits < policy.min_key_bits() || info.key_bits > policy.max_key_bits() {
    return Err(Fatal::Protocol(status::BAD_SECURITY_POLICY_REJECTED, "client key size not allowed"));
}
// ...
let mut plain = Vec::with_capacity(rx.len());
policy
    .asym_decrypt(&pki.key.decrypt, &rx[asym_end..], &mut plain)
    .map_err(|_| checks_failed("decryption failed"))?;
let sig_len = info.key_bits / 8;
if plain.len() < 8 + sig_len + 1 {
    return Err(checks_failed("message too short"));
}
let end = plain.len() - sig_len;
let mut signed = Vec::with_capacity(8 + asym_end + end);
signed.extend_from_slice(&self.hdr);
signed.extend_from_slice(&rx[..asym_end]);
signed.extend_from_slice(&plain[..end]);
policy
    .asym_verify(&info.rsa_public_key, &signed, &plain[end..])
    .map_err(|_| checks_failed("signature invalid"))?;
// Padding was computed against our key (the one used to encrypt).
let extra = pki.key.size_bytes() > 256;
let body_end = strip_padding(&plain[..end], extra).ok_or(checks_failed("padding invalid"))?;
plain.truncate(body_end);
```

**How it works:**

- The padding is computed **before** signing, because the signature covers it, and the size in the header is patched **before** signing too (`w.patch_u32(4, len)`), because the header is signed. The encrypted length is known in advance: whole OAEP blocks.
- Each padding byte holds the low byte of the size (`pad & 0xFF`); with `extra`, one more byte holds the high byte. `strip_padding` (step 21) reads both and checks every padding byte against the low one.
- The two directions use two keys: the server strips padding computed for **its** key, and pads for the **client's**. The signature length is the signer's key size: the client's in a request, the server's in a response.

**Common mistakes:** checking the client key size after decrypting (the decryption of a request from a 512-bit key would already have run); signing before patching the length.

## Solution 23.6 — Every endpoint

[`ServerConfig::all_endpoints`](../../../crates/fastua/src/server.rs#L128)

```rust
pub fn all_endpoints(listen: String, endpoint_url: String) -> ServerConfig {
    let mut endpoints = vec![(Policy::None, Mode::None)];
    for p in Policy::SECURE {
        endpoints.push((p, Mode::Sign));
        endpoints.push((p, Mode::SignAndEncrypt));
    }
    // ... the other fields of step 19 ...
}
```

At step 25 the loop chains `crate::ecc::Suite::ALL.into_iter().map(Policy::Ecc)` after `Policy::SECURE`.

## When you are done — the answer

Decrypt first, then verify. The client signs the plain message (header, security header, sequence header, body, padding) and **then** encrypts the signed message with the server's key: the signature is inside the encrypted part, so the server cannot see it before decrypting. That order (sign, then encrypt) means a signature never travels in clear, and it costs the server a private-key operation (~250 µs) before it knows whether the message is authentic. That is why everything checkable in clear comes first: the policy URI, the client certificate and its key size, the receiver thumbprint. A stranger who fails those costs the server nothing but a parse.

## Going further

- Main course: [module 7](../../modules/07-security-rsa-pki.md), exercises 7.1 (P_SHA256), 7.2 (channel keys), 7.3 (HMAC), 7.4 (padding), 7.5 (RSA-OAEP) and 7.6 (checking an OpenSecureChannel).
- Count the compressions: add a counter to your `compress` and send Reads of 1, 10 and 100 values over Sign. How many compressions per message, and how does it compare with `(64 + len + 9).div_ceil(64) + 1`?
- Run `bench/step23.rs` on a machine without SHA-NI (`RUSTFLAGS="-C target-cpu=x86-64"` does not remove runtime detection; an older CPU or a virtual machine without the flag does): what does the HMAC line become?
