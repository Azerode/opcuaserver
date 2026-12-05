# Step 11 — Security: Basic256Sha256

Until now anyone on the network can read and change every message. In this step the secure channel gets its security: the server has a **certificate** and a private RSA key; the client proves who it is with its own; OpenSecureChannel exchanges **nonces** under RSA, and both sides derive from them **symmetric keys** that sign (HMAC-SHA256) and, in SignAndEncrypt mode, encrypt (AES-256-CBC) every later message. The sessions are bound to the channel by **signatures** over certificates and nonces. You implement SecurityPolicy **Basic256Sha256**, the policy every OPC UA product supports.

| | |
|---|---|
| **Specification** | [Part 6 §6.7](https://reference.opcfoundation.org/Core/Part6/v105/docs/6.7) (UA Secure Conversation: §6.7.2 message structure, §6.7.4 OpenSecureChannel, §6.7.5 key derivation), [Part 7](https://reference.opcfoundation.org/Core/Part7/v105/docs/) (profile "SecurityPolicy \[B\] - Basic256Sha256"), [Part 4 §5.6.2.2 and §5.6.3.2](https://reference.opcfoundation.org/Core/Part4/v105/docs/5.6.2) (session signatures), [Part 2](https://reference.opcfoundation.org/Core/Part2/v105/docs/) (security model) |
| **You write** | the rest of `src/crypto.rs`; the protection in `src/channel.rs`; signatures in `src/services/session.rs`; the secure endpoints in discovery |
| **Tests** | [`tests/step11.rs`](../tests/step11.rs) · `cargo course scratch check 11` |
| **Solution** | [solutions/11-security.md](../solutions/11-security.md) |
| **Prerequisite** | step 10; [module 0](../../modules/00-foundations.md) §5 of the main course for the cryptography vocabulary |

## What you build

With a certificate in its `Config`, the server offers three endpoints: None, Basic256Sha256 Sign, Basic256Sha256 SignAndEncrypt. The fastua client connects in both secure modes, creates a session, reads and writes. A client that encrypts for another certificate, sends a bad session signature or asks for another policy is refused. Without a certificate, everything works as in step 10.

## Learning goals

- use RSA (signatures, OAEP encryption), HMAC and AES from a crypto library, and know what each protects;
- derive keys from two nonces with P_SHA256;
- lay out a protected message: what is signed, what is encrypted, where the padding goes;
- understand why a session signs the *other* side's nonce.

## 1. What the specification says

### 1.1 The algorithms of Basic256Sha256

| Use | Algorithm |
|---|---|
| Asymmetric signature (OPN, sessions) | RSA PKCS#1 v1.5 with SHA-256 (`http://www.w3.org/2001/04/xmldsig-more#rsa-sha256`) |
| Asymmetric encryption (OPN, passwords) | RSA-OAEP with SHA-1 (`http://www.w3.org/2001/04/xmlenc#rsa-oaep`) |
| Symmetric signature (MSG, CLO) | HMAC-SHA256, 32-byte key, 32-byte signature |
| Symmetric encryption | AES-256-CBC, 32-byte key, 16-byte IV |
| Key derivation | P_SHA256 (the TLS 1.2 PRF, [RFC 5246 §5](https://www.rfc-editor.org/rfc/rfc5246#section-5)) |
| Nonces | 32 bytes |
| Key sizes | RSA 2048 to 4096 bits |
| Certificate thumbprint | SHA-1 of the DER certificate |

### 1.2 OpenSecureChannel, secured

The asymmetric security header (step 4) now carries the policy URI, the **sender's certificate** (DER) and the **thumbprint of the receiver's certificate**: the client says "I am this certificate, and I encrypted for that one". The rest of the chunk, from the sequence header on, is:

```
[ sequence header | request | padding ] signed with the sender's private key → [ ... | signature ]
[ ... | signature ] encrypted with the receiver's public key, RSA-OAEP, block by block
```

- **Signed**: everything from the start of the chunk (`OPNF`, size, channel id, asymmetric header) to the end of the padding, *before* encryption. The signature is as long as the sender's key (256 bytes for 2048 bits).
- **Encrypted**: everything after the asymmetric header. RSA-OAEP with SHA-1 takes `key size − 42` bytes in and gives `key size` bytes out per block, so the plain text (with the signature) must be a whole number of `key size − 42` byte blocks.
- **Padding** ([§6.7.2.5](https://reference.opcfoundation.org/Core/Part6/v105/docs/6.7.2.5)): `PaddingSize` bytes each equal to `PaddingSize`, then one more byte `PaddingSize`; if the receiver's key is longer than 2048 bits, an `ExtraPaddingSize` byte (the high byte) follows. The padding makes `plain + padding + signature` a whole number of blocks.
- The **size** in the message header is the size of the chunk once encrypted: compute it before signing (the header is signed).

The OPN is always signed **and** encrypted, in both Sign and SignAndEncrypt modes; the mode applies to the later messages. The client sends a 32-byte ClientNonce; the server answers with a 32-byte ServerNonce. An OPN encrypted for a thumbprint that is not ours: Bad_CertificateInvalid (`0x80120000`). A bad signature or padding: Bad_SecurityChecksFailed (`0x80130000`).

### 1.3 Symmetric keys

Each side derives the keys it *sends* with from its peer's nonce as secret and its own as seed ([§6.7.5](https://reference.opcfoundation.org/Core/Part6/v105/docs/6.7.5)):

```
client keys = P_SHA256(secret = ServerNonce, seed = ClientNonce)
server keys = P_SHA256(secret = ClientNonce, seed = ServerNonce)
each: 32 bytes signing key | 32 bytes encryption key | 16 bytes IV
```

P_SHA256(secret, seed) = HMAC(secret, A(1) + seed) ‖ HMAC(secret, A(2) + seed) ‖ ..., with A(0) = seed and A(i) = HMAC(secret, A(i−1)), cut to the length needed (80 bytes).

The server verifies and decrypts with the client keys, signs and encrypts with the server keys. A Renew issues new nonces, new keys and a new token id.

### 1.4 MSG and CLO, secured

```
MSG header (8) | channel id | token id     clear, signed
sequence header | body | padding          encrypted (SignAndEncrypt), signed
signature (32)                            encrypted (SignAndEncrypt)
```

- **Sign**: an HMAC-SHA256 of everything before it, appended. No padding.
- **SignAndEncrypt**: padding to a multiple of 16 bytes (counting the 32-byte signature), sign, then encrypt everything after the token id with AES-256-CBC, using the IV of the keys.
- The receiver decrypts, checks the signature (in constant time), strips the padding, then checks the sequence number as before.

### 1.5 Session signatures

On a secured channel ([Part 4 §5.6.2.2](https://reference.opcfoundation.org/Core/Part4/v105/docs/5.6.2.2)):

- CreateSession carries the client's certificate (the same as the channel's) and a ClientNonce of at least 32 bytes. The server answers with its certificate and a **ServerSignature**: RSA-SHA256 over `ClientCertificate ‖ ClientNonce`, with algorithm URI rsa-sha256.
- ActivateSession carries a **ClientSignature**: RSA-SHA256 by the client over `ServerCertificate ‖ ServerNonce` (the nonce of CreateSession). A wrong one: Bad_ApplicationSignatureInvalid (`0x80580000`).

Each side signs the other's fresh nonce with its private key: this proves it owns its certificate *now*, so a recorded session cannot be replayed.

### 1.6 Endpoints

With a certificate, GetEndpoints lists three endpoints, each carrying the server certificate: None (security level 0), Basic256Sha256 Sign (1) and SignAndEncrypt (2).

## 2. The public items

`Config` gains `certificate: Option<(Vec<u8>, Vec<u8>)>`: the server certificate (DER) and its private key (PKCS#8 DER). `None` (the default in `Config::new`) keeps the server without security. The tests generate them with fastua's `pki::generate_self_signed`.

## 3. Tasks

### Task 11.1 — The primitives ★★☆

**Before you start:** `cargo add x509-parser --no-default-features` (to read the public key of a certificate). aws-lc-rs is already there (step 6).

In `src/crypto.rs`:

1. `thumbprint(der)`: SHA-1 (`digest::SHA1_FOR_LEGACY_USE_ONLY`).
2. `ServerKey { cert, thumbprint, .. }` built from the DER certificate and the PKCS#8 key (`rsa::KeyPair::from_pkcs8`, `rsa::PrivateDecryptingKey::from_pkcs8`): `size()`, `sign(data)` (RSA_PKCS1_SHA256), `decrypt(cipher)` (OAEP_SHA1_MGF1SHA1, block by block).
3. `PeerCert { der, size, .. }` from a client's DER certificate (x509-parser gives the SubjectPublicKeyInfo and the RSA public key): `verify(data, sig)` (RSA_PKCS1_2048_8192_SHA256), `encrypt(plain, out)` (OAEP, blocks of `size − 42`).
4. `p_sha256(secret, seed, len)`, `SymKeys::derive(secret, seed)` (signing key, AES key, IV), with `sign`, `verify`, `encrypt` and `decrypt` (AES-256-CBC with no padding of its own: aws-lc-rs's `less_safe_encrypt` with a fixed IV); `ChannelKeys::derive(client_nonce, server_nonce)`.
5. `padding(plain, signature, block, extra)`, `push_padding`, `strip_padding`.

**Pitfalls:**

- test `p_sha256` against a known vector before using it: the TLS 1.2 PRF test vectors work (P_SHA256 with the label folded into the seed);
- `strip_padding` must check every padding byte: a receiver that does not is a padding oracle.

### Task 11.2 — The secure OpenSecureChannel ★★★

**How to proceed:**

1. Keep the certificate in `Shared` as `key: Option<ServerKey>`, built in `Server::new`.
2. In `open_channel`, after the asymmetric header: policy None as before; Basic256Sha256 (if we have a key): `unprotect_open` checks the thumbprint, builds the `PeerCert`, decrypts the rest with our key, splits off the signature (client key size), verifies it over header + plain text, strips the padding (sized for *our* key).
3. Check the mode (2 or 3 with security, and a 32-byte nonce). Generate the ServerNonce, derive the `ChannelKeys`, and keep `Security { mode, client, keys }` in the channel (`Option`, `None` for policy None). On Renew, replace it.
4. `protect_open`: write `OPNF`, the channel id, the policy, **our** certificate and the thumbprint of **the client's**; pad the body for the client's key, compute the encrypted size and patch it, sign header + body with our key, append the signature, encrypt with the client's key.

**Pitfalls:**

- the padding of a received OPN is sized for the key that *encrypted* it (ours); the padding of a sent one for the client's key. With two 2048-bit keys the difference does not show; with a 4096-bit client key it does;
- the signature covers the header *with the final size*: patch the size before signing.

### Task 11.3 — MSG protection ★★★

`unprotect(channel, frame)` and `protect(channel, chunk)` as in § 1.4, called from `message` (before reading the sequence header) and `send_response` (after writing the body). Without security they only set the size, as before.

**Pitfalls:** in SignAndEncrypt, decrypt first, then verify, then strip the padding; refuse a chunk too short to hold a signature before slicing.

### Task 11.4 — Session signatures ★★☆

**How to proceed:**

1. Keep the client certificate and nonce of CreateSession. On a secured channel, refuse a nonce shorter than 32 bytes (Bad_SecurityChecksFailed), send our certificate and sign `client certificate ‖ client nonce`.
2. In ActivateSession, on a secured channel, check that the session's client certificate is the channel's, then verify the client signature over `our certificate ‖ session nonce` with the channel's `PeerCert`. Do it before checking the identity.

### Task 11.5 — Endpoints ★☆☆

Generalise `write_endpoints` to a list of (policy, mode) pairs: None, then the two Basic256Sha256 modes when the server has a key, each with the certificate and its security level.

### Validate

```sh
cargo course scratch check 11
```

### When you are done

Make a certificate and key and start your server with them:

```sh
openssl req -x509 -newkey rsa:2048 -nodes -keyout key.pem -out cert.pem -days 365 -subj "/CN=miniua" \
  -addext "subjectAltName=URI:urn:miniua:server,DNS:localhost" \
  -addext "keyUsage=critical,digitalSignature,nonRepudiation,keyEncipherment,dataEncipherment,keyCertSign" \
  -addext "extendedKeyUsage=serverAuth,clientAuth"
openssl x509 -in cert.pem -outform DER -out server.der
openssl pkcs8 -topk8 -nocrypt -in key.pem -outform DER -out server.key.der
cargo run -- --cert server.der --key server.key.der
```

(The `--cert` and `--key` options are in the reference [`main.rs`](../reference/src/main.rs); add them to yours.) The URI in the certificate must be the server's ApplicationUri. UaExpert lists the secure endpoints; the first connection asks you to trust the server certificate. miniua trusts every client certificate: see Toward fastua.

## 4. Toward fastua

miniua checks signatures but not *who* signed: it accepts any client certificate. A real server keeps a **PKI**: trusted and rejected certificates, issuers, revocation lists, validity dates and URIs, as [Part 4 §6.1.3](https://reference.opcfoundation.org/Core/Part4/v105/docs/6.1.3) requires ([`pki.rs`](../../../crates/fastua/src/pki.rs), main course [module 7](../../modules/07-security-rsa-pki.md)). fastua also supports the other RSA policies (Aes128_Sha256_RsaOaep, Aes256_Sha256_RsaPss) and the ECC ones ([module 8](../../modules/08-security-ecc.md)), multi-chunk messages, and protects a chunk in place in its receive buffer without copying ([`Connection::unprotect`](../../../crates/fastua/src/channel.rs#L855), [`Connection::finish_chunk`](../../../crates/fastua/src/channel.rs#L1107)); its keys are in [`crypto.rs`](../../../crates/fastua/src/crypto.rs) ([`p_sha256`](../../../crates/fastua/src/crypto.rs#L267)).
