# Solutions — Module 7, security: RSA policies and certificates

[Statements](../modules/07-security-rsa-pki.md) · `cargo course solution <id>` prints the reference code.

## Solution 7.1

**P_SHA256** · [`p_sha256`](../../crates/fastua/src/crypto.rs#L253)

**Approach, step by step:**

1. Set `a = HMAC(secret, seed)` (that is A(1)).
2. While the output is shorter than `len`: append `HMAC(secret, a | seed)` (a `Context` fed with `a` then `seed`), then `a = HMAC(secret, a)`.
3. Truncate to `len`.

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
```

How it works:

- `a` starts as A(1) = HMAC(secret, seed); each round outputs HMAC(secret, A(i) | seed) and moves to A(i+1) = HMAC(secret, A(i)).
- `hmac::Context` hashes `A(i)` and `seed` one after the other, so the concatenation is never built.
- The capacity `len + 32` covers the last, partial, output block before `truncate`.
- The key is prepared once (`hmac::Key`), not once per round. This function runs once per token and direction, so it does not use the faster `HmacSha256` of exercise 7.3; aws-lc-rs is simpler here and the cost is irrelevant.
- The test vector is the TLS 1.2 PRF one: TLS's `P_SHA256(secret, label | seed)` is exactly this function with the label folded into the seed.

**Common mistakes:**

- Starting with `a = seed` and appending before updating: produces A(0)-based blocks, one block off.

## Solution 7.2

**Channel keys** · [`SymKeys::derive`](../../crates/fastua/src/crypto.rs#L434), [`ChannelKeys::derive`](../../crates/fastua/src/crypto.rs#L497)

**Approach, step by step:**

1. `SymKeys::derive`: one P_SHA256 call for 32 + key length + 16 bytes; cut it in three; build the HMAC key and the AES-CBC keys with the IV.
2. `ChannelKeys::derive`: the server's sending keys from (secret = client nonce, seed = server nonce), the client's from (secret = server nonce, seed = client nonce).

```rust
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

// ChannelKeys
pub fn derive(policy: Policy, client_nonce: &[u8], server_nonce: &[u8]) -> CResult<ChannelKeys> {
    Ok(ChannelKeys {
        remote: SymKeys::derive(policy, server_nonce, client_nonce)?,
        local: SymKeys::derive(policy, client_nonce, server_nonce)?,
    })
}
```

How it works:

- The material is cut in the order the specification gives: signing key (32 bytes for HMAC-SHA256), encryption key (16 or 32), IV (16). For Aes128_Sha256_RsaOaep that is 64 bytes, for the two others 80.
- The raw keys are not kept: `SymKeys` holds the HMAC states and the two AES key schedules, prepared here once per token rather than for every chunk. Both directions of the same key are needed because one `SymKeys` is used either to send (encrypt) or to receive (decrypt), and the type does not know which.
- `remote` uses the **server** nonce as secret: the client's keys are `P_SHA256(serverNonce, clientNonce)`. The mnemonic: a side's keys are seeded with its own nonce, and keyed with the other side's. Swapping them makes both sides compute the same keys for different directions, and the very first secured message fails its signature check.
- `symmetric_roundtrip_and_direction` derives the client's keys the way a client would, `SymKeys::derive(p, &s, &c)`, encrypts and signs with them, and checks that the server's `remote` decrypts and verifies while its `local` does **not** verify.
- `?` turns aws-lc errors into `CryptoError` through the `From` impl at the top of the file; the caller turns that into `BadSecurityChecksFailed`.

**Common mistakes:**

- Deriving both sides from the same (secret, seed): the round-trip test passes in one direction only.

## Solution 7.3

**HMAC-SHA256 with precomputed states** · [`HmacSha256::new`](../../crates/fastua/src/crypto.rs#L356), [`HmacSha256::mac`](../../crates/fastua/src/crypto.rs#L370)

**Approach, step by step:**

1. `new`: hash the key if longer than 64 bytes, pad to 64, XOR with 0x36 and 0x5c, compress each once from `SHA256_IV`.
2. `mac`: start from `inner`; feed the parts through a 64-byte buffer, compressing full blocks; count the bytes.
3. Pad: 0x80, zeros, the bit length of (64 + message bytes); one or two blocks.
4. Outer: from `outer`, one block holding the 32-byte inner digest and its padding (length (64 + 32) × 8); output the state as 32 big-endian bytes.

```rust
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
```

How it works:

- **Key preparation (RFC 2104).** A key longer than the 64-byte block is hashed first (that is RFC 4231 cases 6 and 7, with a 131-byte key); a shorter one is padded with zeros. `k.map(|b| b ^ 0x36)` is the ipad block, `0x5c` the opad block. Each is exactly one SHA-256 block, so the state after it is a fixed 32-byte value per key: computing it once per channel key saves two compressions per MAC.
- **Streaming.** `buf` holds an incomplete block (`fill` bytes). A part first tops it up; when it reaches 64 bytes it is compressed. Then the whole 64-byte blocks of the part are compressed **in place** (the pointer cast is sound: `[u8; 64]` has alignment 1 and the length is a multiple of 64), and the remainder goes to `buf`. A 1 KB chunk is hashed without being copied.
- **SHA-256 padding by hand.** The message is followed by `0x80`, zeros, and its length in **bits** as a big-endian `u64` in the last 8 bytes of a block. If the `0x80` lands at position 56 or later, there is no room for the length, so the block is compressed and the length goes in a new block of zeros. The length counts the 64 bytes of the ipad block, because `state` already contains them: that is why `total` starts at 64.
- **Outer hash.** The inner digest is the state as big-endian words (SHA-256 output encoding). The outer message is opad block (already in `self.outer`) plus 32 bytes, so its padding is fixed: `0x80` at offset 32, length (64 + 32) × 8 bits. One compression.
- **Cost.** For a typical 100-byte signed region, 3 compressions instead of 5 with a textbook HMAC, and no key-pad XOR per call.
- **Why `parts`.** The receiver saved the first 8 bytes of a chunk (`hdr`) when it read the header, and the rest is in `rx`. `verify_parts(&[&self.hdr, &rx[..end]], sig)` authenticates both without moving 1 KB of data.
- The test splits a 300-byte message at every interesting offset (0, 1, 55, 56, 63, 64, 65, 128) for every length, which exercises each branch: partial buffer, exact fill, direct blocks, and both padding cases.

**Common mistakes:**

- Off-by-one in the "one more block" condition: 9 bytes are needed after the message (1 for 0x80, 8 for the length).

## Solution 7.4

**Padding** · [`padding`](../../crates/fastua/src/crypto.rs#L531)

**Approach, step by step:**

1. Compute the length that must be aligned: `plain_len + size_bytes + signature_len`.
2. The padding is what is missing to the next multiple of `block`: `(block - total % block) % block`.
3. Return it and it plus the size bytes.

```rust
pub fn padding(plain_len: usize, signature_len: usize, block: usize, extra: bool) -> (usize, usize) {
    let header = if extra { 2 } else { 1 };
    let rem = (plain_len + header + signature_len) % block;
    let pad = if rem == 0 { 0 } else { block - rem };
    (pad, pad + header)
}
```

How it works:

- The size bytes (`PaddingSize`, and `ExtraPaddingSize` with large keys) are part of the encrypted region, so they count before the remainder is taken.
- The padding is the smallest value that completes the block. A region that already fits still has its `PaddingSize` byte, with value 0: there is always at least one padding byte, which is how the receiver knows where the body ends.
- The callers write the bytes. Symmetric (`finish_chunk`): `pad + 1` bytes of value `pad`. Asymmetric (`sign_and_encrypt_open_rsa`): `pad + 1` bytes of value `pad & 0xFF`, then, with `extra`, one byte `pad >> 8`. `strip_padding` (exercise 2.6) reads it back the same way.
- `padding_sizes`: 100 + 1 + 32 = 133, the next multiple of 16 is 144, so 11 padding bytes plus the size byte; 111 + 1 + 32 = 144 needs none.
- With a 4096-bit receiver key and SHA-256 OAEP the plain-text block is 512 − 66 = 446 bytes, so the padding can reach 445: more than a byte can hold, which is the reason for `extra`.

**Common mistakes:**

- Using `block - total % block` without the final `% block`: gives `block` instead of 0 when aligned.

## Solution 7.5

**RSA-OAEP in blocks** · [`Policy::asym_encrypt`](../../crates/fastua/src/crypto.rs#L216), [`Policy::asym_decrypt`](../../crates/fastua/src/crypto.rs#L232)

**Approach, step by step:**

1. Encrypt: build the public key from the SPKI, compute the plain block size, and for each chunk of `plain` encrypt into a buffer of key size and append; check the output length of each block.
2. Decrypt: check the input is non-empty and a whole number of key-size blocks, decrypt each block, append the plain text.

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
```

How it works:

- The public key comes from the certificate as a SubjectPublicKeyInfo (`CertInfo::spki`), which `PublicEncryptingKey::from_der` parses.
- `self.oaep()` picks `OAEP_SHA256_MGF1SHA256` for Aes256_Sha256_RsaPss and `OAEP_SHA1_MGF1SHA1` otherwise; `oaep_overhead` must agree with it (66 or 42), or the last block would be too long for the key and `encrypt` would fail.
- Encryption appends to `out`: the server writes the cipher text straight after the clear headers in its send buffer (`w.buf`), so the size it announced in the message header (computed before, from `(body + sig) / block_in × keyBytes`) must match exactly what is appended. The `written != block_out` check makes sure a block can never be shorter.
- The last plain-text block may be short; padding (7.4) makes it full in the OPN, but the function itself does not require it.
- Decryption refuses an input that is not a whole number of blocks before doing any RSA work: a truncated message costs nothing.
- `key.clone()` copies a reference-counted aws-lc key, not the key material.
- `asymmetric_roundtrip` encrypts 700 bytes (three blocks with a 2048-bit key) under every policy, and checks sign and verify, including that a one-letter change breaks the signature.

**Common mistakes:**

- Allocating a new `Vec` per block: reuse one buffer.

## Solution 7.6

**Checking an OpenSecureChannel** · [`Connection::unprotect_asymmetric`](../../crates/fastua/src/channel.rs#L527)

**Approach, step by step:**

1. Certificate present and valid; key size within range; thumbprint is ours; on renewal, same certificate as the channel.
2. Decrypt the part after `asym_end` with the server key.
3. Split off the signature (client key size) and verify it over header, asymmetric header and plain text.
4. Strip the padding (with `extra` when the server key is over 2 048 bits) and return the plain text and the certificate.

```rust
let pki = self.server.pki();
let cert = sender_cert.filter(|c| !c.is_empty()).ok_or(checks_failed("missing client certificate"))?;
let info = pki.validate_application(cert).map_err(|code| {
    crate::log!("client certificate rejected (0x{code:08X})");
    Fatal::Protocol(code, "client certificate rejected")
})?;
if info.key_bits < policy.min_key_bits() || info.key_bits > policy.max_key_bits() {
    return Err(Fatal::Protocol(status::BAD_SECURITY_POLICY_REJECTED, "client key size not allowed"));
}
if thumbprint != Some(&pki.thumbprint[..]) {
    return Err(checks_failed("receiver certificate thumbprint mismatch"));
}
if let Some(ch) = &self.channel {
    if ch.security.client_cert.as_ref().map(|c| &c.der) != Some(&info.der) {
        return Err(checks_failed("certificate changed on renew"));
    }
}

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

let extra = pki.key.size_bytes() > 256;
let body_end = strip_padding(&plain[..end], extra).ok_or(checks_failed("padding invalid"))?;
plain.truncate(body_end);
Ok((plain, Arc::new(info)))
```

How it works:

- **Order.** Certificate validation (file reads are cached, signature checks of a short chain) and the comparisons come before any RSA private-key operation, which is the expensive one (hundreds of microseconds for each 2048-bit block). A client that is not trusted, or that encrypted for another server, is turned away for the price of a hash comparison.
- **Error codes.** A certificate problem is reported with its own code (`BadCertificateUntrusted`, `BadCertificateRevoked`…): the client's operator needs to know what to fix. Everything after that is `BadSecurityChecksFailed`, with the detail only in the server log, so that an attacker learns nothing about which step failed (padding oracles feed on such differences).
- **The thumbprint** is the SHA-1 of the server certificate the client used. A client with an old copy of the server certificate would encrypt with the wrong key; the check gives a clear reason instead of a decryption failure.
- **Renewal.** A renewal must come from the same client certificate: the channel's keys are about to be replaced, and only the original peer may do it.
- **What is signed.** `rx` starts after the 8-byte message header (`self.hdr`, saved by `read_chunk`), so the signed data is that header, the clear asymmetric header (`rx[..asym_end]`) and the decrypted text up to the signature. The signature length is the **client's** key size.
- **Which key sizes the padding.** The client encrypted with the **server's** public key, so the padding was computed for the server's block size and the extra byte exists if the **server's** key exceeds 2048 bits. The comment in the code says so because it is the classic mistake.
- **Minimum length.** 8 bytes of sequence header, the signature, and at least the PaddingSize byte; otherwise the slices below would panic.
- `decode_open_request` then reads the sequence header and the request from `plain`, as in module 2. `secure_channels_end_to_end` opens a channel on every policy and mode with the test client's independent implementation of the client side, and runs reads, writes, a multi-chunk response and pipelined requests on it.

**Common mistakes:**

- Returning `BadSecurityChecksFailed` for an untrusted certificate: the client should get the certificate's own code.

## Solution 7.7

**Splitting a certificate chain** · [`split_chain`](../../crates/fastua/src/pki.rs#L33), [`der_len`](../../crates/fastua/src/pki.rs#L53)

**Approach, step by step:**

1. `der_len`: check the tag, read the short or long length, return header + content length (checked against overflow).
2. `split_chain`: loop while bytes remain: `der_len`, check it fits, cut, count (at most 16); fail on an empty input.

```rust
pub fn split_chain(mut der: &[u8]) -> Result<Vec<&[u8]>, u32> {
    let mut out = Vec::new();
    while !der.is_empty() {
        let len = der_len(der).ok_or(BAD_CERTIFICATE_INVALID)?;
        if len > der.len() {
            return Err(BAD_CERTIFICATE_INVALID);
        }
        out.push(&der[..len]);
        der = &der[len..];
        if out.len() > 16 {
            return Err(BAD_CERTIFICATE_INVALID);
        }
    }
    if out.is_empty() {
        return Err(BAD_CERTIFICATE_INVALID);
    }
    Ok(out)
}

fn der_len(d: &[u8]) -> Option<usize> {
    if d.len() < 2 || d[0] != 0x30 {
        return None;
    }
    let l = d[1] as usize;
    if l < 0x80 {
        return Some(2 + l);
    }
    let n = l & 0x7F;
    if n == 0 || n > 4 || d.len() < 2 + n {
        return None;
    }
    let mut len = 0usize;
    for b in &d[2..2 + n] {
        len = (len << 8) | *b as usize;
    }
    Some(2 + n + len)
}
```

How it works:

- A certificate is a DER `SEQUENCE`: tag `0x30`, then the length in short form (one byte below 128) or long form (`0x80 | n`, then `n` big-endian bytes). The function returns the length of the **whole** element: tag, length bytes and content. A real certificate is always in long form (`0x82` followed by two bytes, for 256 to 65 535 bytes).
- `n == 0` is the BER indefinite length, which DER forbids; `n > 4` would overflow nothing on 64 bits but no certificate is 4 GB long, and refusing it bounds the loop.
- The slices borrow the input: nothing is copied until a certificate is kept (`CertInfo::der`).
- The limit of 16 certificates bounds the work an attacker can request; `validate` also limits the chain it builds to 8 levels.
- `chain_splitting` concatenates two real certificates and splits them back, and checks that a truncated header (`30 82 FF`) is refused.

**Common mistakes:**

- Returning the content length only from `der_len` instead of the total with the header.

## Solution 7.8

**Validating a chain** · [`TrustStore::validate`](../../crates/fastua/src/pki.rs#L236), [`build_chain`](../../crates/fastua/src/pki.rs#L268), [`check_usage`](../../crates/fastua/src/pki.rs#L293), [`check_revocation`](../../crates/fastua/src/pki.rs#L317)

The chain building and trust steps:

**Approach, step by step:**

1. Parse the leaf and the pool; `build_chain` walks upwards with `signed_by`, stopping at a self-signed certificate.
2. Trust: leaf or a CA byte-equal to a trusted file, else copy to rejected and fail.
3. Validity periods, then key usages (`check_usage`), for each certificate.
4. `check_revocation` for each certificate signed by a CA: find the CA's verified CRL, look for the serial number.

```rust
pub fn validate(&self, chain_der: &[&[u8]], application: bool) -> Result<(), u32> {
    let lists = self.lists();
    let leaf_der = chain_der[0];
    let mut pool: Vec<&[u8]> = chain_der[1..].to_vec();
    pool.extend(lists.trusted.iter().map(Vec::as_slice));
    pool.extend(lists.issuers.iter().map(Vec::as_slice));
    let parsed_pool: Vec<X509Certificate> =
        pool.iter().filter_map(|d| X509Certificate::from_der(d).ok().map(|(_, c)| c)).collect();
    let (_, leaf) = X509Certificate::from_der(leaf_der).map_err(|_| BAD_CERTIFICATE_INVALID)?;

    let chain = build_chain(&leaf, &parsed_pool)?;
    // Trust: the leaf itself, or any CA of its chain, is in the trusted list.
    let trusted = lists.trusted.iter().any(|t| t.as_slice() == leaf_der)
        || chain.iter().any(|c| lists.trusted.iter().any(|t| t.as_slice() == c.as_ref()));
    if !trusted {
        self.reject(leaf_der);
        return Err(BAD_CERTIFICATE_UNTRUSTED);
    }
    // Validity periods.
    if !leaf.validity().is_valid() {
        return Err(BAD_CERTIFICATE_TIME_INVALID);
    }
    if chain.iter().any(|c| !c.validity().is_valid()) {
        return Err(BAD_CERTIFICATE_ISSUER_TIME_INVALID);
    }
    check_usage(&leaf, &chain, application)?;
    check_revocation(&leaf, &chain, &lists.crls)
}

fn build_chain<'a>(
    leaf: &'a X509Certificate<'a>,
    pool: &'a [X509Certificate<'a>],
) -> Result<Vec<&'a X509Certificate<'a>>, u32> {
    let mut chain = Vec::new();
    let mut current = leaf;
    loop {
        if current.issuer().as_raw() == current.subject().as_raw() {
            if !signed_by(current, current) {
                return Err(BAD_CERTIFICATE_INVALID);
            }
            return Ok(chain);
        }
        match pool.iter().find(|c| signed_by(current, c)) {
            Some(i) if chain.len() < 8 => {
                chain.push(i);
                current = i;
            }
            _ => return Err(BAD_CERTIFICATE_CHAIN_INCOMPLETE),
        }
    }
}

fn check_usage(leaf: &X509Certificate, chain: &[&X509Certificate], application: bool) -> Result<(), u32> {
    if application {
        let ku = leaf.key_usage().map_err(|_| BAD_CERTIFICATE_INVALID)?;
        // ECC keys sign and agree on keys: they do not encipher.
        let ecc = key_curve(leaf).is_some();
        if let Some(ku) = ku {
            let k = ku.value;
            if !k.digital_signature() || !ecc && !k.key_encipherment() && !k.data_encipherment() {
                return Err(BAD_CERTIFICATE_USE_NOT_ALLOWED);
            }
        }
    }
    for ca in chain {
        let is_ca = ca.basic_constraints().ok().flatten().is_some_and(|b| b.value.ca);
        let can_sign = ca.key_usage().ok().flatten().is_none_or(|k| k.value.key_cert_sign());
        if !is_ca || !can_sign {
            return Err(BAD_CERTIFICATE_ISSUER_USE_NOT_ALLOWED);
        }
    }
    Ok(())
}

fn check_revocation(leaf: &X509Certificate, chain: &[&X509Certificate], crls: &[Vec<u8>]) -> Result<(), u32> {
    let mut subject = leaf;
    for (depth, issuer) in chain.iter().enumerate() {
        let (unknown, revoked) = if depth == 0 {
            (BAD_CERTIFICATE_REVOCATION_UNKNOWN, BAD_CERTIFICATE_REVOKED)
        } else {
            (BAD_CERTIFICATE_ISSUER_REVOCATION_UNKNOWN, BAD_CERTIFICATE_ISSUER_REVOKED)
        };
        let crl = crls.iter().find_map(|d| {
            let (_, crl) = CertificateRevocationList::from_der(d).ok()?;
            let ok = crl.issuer().as_raw() == issuer.subject().as_raw()
                && verify_signed(
                    issuer,
                    crl.tbs_cert_list.as_ref(),
                    &crl.signature_algorithm.algorithm.to_id_string(),
                    &crl.signature_value.data,
                );
            ok.then_some(crl)
        });
        let Some(crl) = crl else { return Err(unknown) };
        if crl.iter_revoked_certificates().any(|r| r.raw_serial() == subject.raw_serial()) {
            return Err(revoked);
        }
        subject = issuer;
    }
    Ok(())
}
```

How it works:

- **Snapshot of the lists.** `lists()` returns an `Arc<Lists>`: the lock is held only to compare directory times and maybe re-read, and validation works on an immutable snapshot while another connection may refresh it.
- **Chain building by signature, not by name only.** `signed_by` requires both the issuer name to match **and** the signature to verify with the candidate's key. Two CAs with the same name (a renewed CA, for example) are told apart, and a forged certificate claiming a trusted issuer finds no issuer. A self-signed root must verify its own signature, which catches a tampered self-signed client certificate (the last case of `self_signed_client_trust_flow`).
- **The pool** includes the certificates the client sent, so a client can provide its intermediate CAs. They are **candidates**, never trusted by being sent: trust is decided only by `trusted/certs`.
- **Trust before the rest.** Validity, usage and revocation are checked only for a trusted chain. An untrusted certificate is copied to `rejected/certs` under its SHA-1 thumbprint whatever else is wrong with it, so the administrator sees every client that tried; its name is stable, so repeated attempts do not fill the directory.
- **Leaf or CA.** Trusting the leaf itself (the usual case for self-signed client certificates) or any CA of its chain both work. In the second case every certificate the CA signs is trusted, which is what a site PKI wants.
- **Usage.** A certificate without a KeyUsage extension is accepted (`if let Some`), a malformed one is not. ECC keys sign and agree on keys: they never encipher, so the encipherment bits are not required for them (module 8). A CA certificate needs the CA basic constraint; keyCertSign is required only if it has a KeyUsage extension (`is_none_or`).
- **Revocation of every CA-issued link.** The CRL must be issued **and signed** by the issuer: a CRL file dropped in the directory by mistake, or crafted, cannot revoke or un-revoke anything. Depth 0 reports leaf codes, deeper levels issuer codes. The root is not checked (nothing above it can revoke it); removing it from `trusted/certs` is how it is revoked.
- **Codes order.** The checks run in the order a human fixes problems: first get the certificate trusted, then valid, then correctly issued, then the CRLs. `ca_issued_certificate_with_crl` walks that path: issuer unknown (`BadCertificateChainIncomplete`), CA trusted without CRL (`BadCertificateRevocationUnknown`), empty CRL (Good), CRL listing the leaf's serial (`BadCertificateRevoked`), and finally a chain sent by the client with only the leaf trusted.
- The ApplicationUri is not checked here: it is compared with the client's ApplicationDescription in CreateSession, where both are known.

**Common mistakes:**

- Checking revocation of the self-signed root: nothing signs it, so there is no CRL to check.
