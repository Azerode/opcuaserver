# Security

## In short

OPC UA security has two levels, and fastua implements both:

1. **Application security (SecureChannel)**: client and server authenticate each other with their X.509 **application certificates**, then exchange signed, or signed and encrypted, messages. The endpoint's SecurityPolicy and security mode decide which.
2. **User security (Session)**: inside the channel, the person or system using the client authenticates (anonymous, user name and password, or user certificate). Their **rights** (read-only or read-write) apply to the whole session.

The general model is described in [Part 2 (Security Model)](https://reference.opcfoundation.org/specs/OPC-10000-2/full). All cryptography goes through **aws-lc-rs** (and rustls for TLS); there is no OpenSSL dependency.

```mermaid
flowchart LR
    subgraph "SecureChannel (Part 4 §5.6, Part 6 §6.7)"
        A[Client application certificate] <-->|PKI validation| B[fastua application certificate]
        B --> K[Symmetric keys<br/>renewed per token]
    end
    subgraph "Session (Part 4 §5.7)"
        U[User token<br/>anonymous / password / X.509] --> D[Rights: read or read-write]
    end
    K --> U
```

## Endpoints

An **endpoint** combines a URL, a SecurityPolicy and a security mode ([Part 4 §7.14](https://reference.opcfoundation.org/Core/Part4/v105/docs/7.14)). By default fastua offers nineteen; `--endpoints` picks a subset (see [Configuration](configuration.md#security-and-users)).

| Name for `--endpoints` | SecurityPolicy | Modes | Offered by default |
|---|---|---|---|
| `none` | None | None | yes |
| `basic256sha256-sign`, `basic256sha256-encrypt` | Basic256Sha256 | Sign, SignAndEncrypt | yes |
| `aes128-sign`, `aes128-encrypt` | Aes128_Sha256_RsaOaep | Sign, SignAndEncrypt | yes |
| `aes256-sign`, `aes256-encrypt` | Aes256_Sha256_RsaPss | Sign, SignAndEncrypt | yes |
| `ecc-nistp256-aesgcm-sign`, `…-encrypt` | ECC_nistP256_AesGcm | Sign, SignAndEncrypt | yes |
| `ecc-nistp256-chachapoly-sign`, `…-encrypt` | ECC_nistP256_ChaChaPoly | Sign, SignAndEncrypt | yes |
| `ecc-nistp384-aesgcm-sign`, `…-encrypt` | ECC_nistP384_AesGcm | Sign, SignAndEncrypt | yes |
| `ecc-nistp384-chachapoly-sign`, `…-encrypt` | ECC_nistP384_ChaChaPoly | Sign, SignAndEncrypt | yes |
| `ecc-curve25519-aesgcm-sign`, `…-encrypt` | ECC_curve25519_AesGcm | Sign, SignAndEncrypt | yes |
| `ecc-curve25519-chachapoly-sign`, `…-encrypt` | ECC_curve25519_ChaChaPoly | Sign, SignAndEncrypt | yes |
| `ecc-nistp256-sign`, `ecc-nistp256-encrypt` | ECC_nistP256 (deprecated) | Sign, SignAndEncrypt | no |
| `ecc-nistp384-sign`, `ecc-nistp384-encrypt` | ECC_nistP384 (deprecated) | Sign, SignAndEncrypt | no |

Basic128Rsa15 and Basic256 (SHA-1), deprecated by the specification, are deliberately not offered.

**Which mode?** `None` protects nothing and should only be used on an isolated network or for discovery. `Sign` guarantees authenticity and integrity without hiding the data. `SignAndEncrypt` adds confidentiality and is the recommended choice. The ECC AES-GCM policies are fastua's fastest (see [Performance](performance.md)).

## RSA policies

### What the specification says

SecurityPolicies are defined as profiles in [Part 7](https://reference.opcfoundation.org/Core/Part7/v105/docs/) and their use in UA Secure Conversation in [Part 6 §6.7](https://reference.opcfoundation.org/Core/Part6/v105/docs/6.7). OpenSecureChannel is protected by asymmetric cryptography (the certificates' RSA keys); later messages by symmetric keys derived from the exchanged nonces ([Part 6 §6.7.4](https://reference.opcfoundation.org/Core/Part6/v105/docs/6.7.4)).

| Policy | Asymmetric encryption | Asymmetric signature | Symmetric encryption | Symmetric signature | Key derivation |
|---|---|---|---|---|---|
| Basic256Sha256 | RSA-OAEP (SHA-1) | RSA PKCS#1 v1.5 SHA-256 | AES-256-CBC | HMAC-SHA256 | P_SHA256 |
| Aes128_Sha256_RsaOaep | RSA-OAEP (SHA-1) | RSA PKCS#1 v1.5 SHA-256 | AES-128-CBC | HMAC-SHA256 | P_SHA256 |
| Aes256_Sha256_RsaPss | RSA-OAEP (SHA-256) | RSA-PSS SHA-256 | AES-256-CBC | HMAC-SHA256 | P_SHA256 |

### What fastua does

- Client keys of 2 048 to 4 096 bits accepted. The server certificate is RSA 2 048, created self-signed if missing.
- Token renewal, lifetime and sequence number checks (see [Transports](transport.md#what-fastua-does)).
- **How it works** ([`crypto.rs`](../crates/fastua/src/crypto.rs)): the inner HMAC-SHA256 states (after the `ipad` and `opad` blocks) are precomputed once per channel key, and hashing uses the hardware SHA instructions (SHA-NI on x86, SHA2 extensions on aarch64). Signing and encryption happen in place in the send buffer. Measured server cost per Read: about 290 ns in Sign and 410 ns in SignAndEncrypt.

## ECC policies

### What the specification says

OPC UA 1.05 adds elliptic curve policies ([Part 6 §6.8](https://reference.opcfoundation.org/Core/Part6/v105/docs/6.8)). Instead of encrypting the nonces with RSA, each side sends an **ephemeral public key** as its nonce; the shared secret comes from ECDH (or X25519) and the keys are derived with HKDF. Since 1.05.04, AEAD policies (AES-GCM, ChaCha20-Poly1305) and the **SecureChannelEnhancements** (channel-bound session signatures, key material chaining across renewals) replace the first versions, now deprecated.

### What fastua does

fastua follows OPC UA 1.05.04 and later, like open62541 ([`ecc.rs`](../crates/fastua/src/ecc.rs)):

- **OpenSecureChannel**: signed (ECDSA with raw r‖s, or Ed25519), not encrypted. The nonces are the ephemeral public keys (P-256: 64 bytes x‖y, P-384: 96, X25519: 32). The client certificate must be on the policy's curve. One certificate per curve is created in the PKI store.
- **Keys**: HKDF (SHA-256, SHA-384 for P-384) over the shared secret, with salt = info = length ‖ `opcua-server` or `opcua-client` ‖ sender nonce ‖ receiver nonce. The input keying material is chained across renewals (XOR of the successive secrets).
- **Messages**: AES-GCM (128-bit for P-256 and curve25519, 256-bit for P-384) or ChaCha20-Poly1305, 16-byte tag, no padding. The IV is the derived IV masked with the TokenId and the previous sequence number. In Sign mode the whole chunk is authenticated. Each chunk is sealed and opened in place with one AEAD call.
- **Channel binding**: the server signs its first OpenSecureChannel response together with the client's request signature; that signature is the *ChannelThumbprint*, prepended to the CreateSession and ActivateSession signatures, which cover certificate hashes instead of certificates. The SignatureData algorithm is left empty.
- **Users**: anonymous, X.509 (a user certificate on the policy's curve) and user name. When the client asks for it (`ECDHPolicyUri` in the AdditionalHeader), CreateSession and ActivateSession return a fresh ephemeral key signed by the server (`ECDHKey`). The password comes back in an **EccEncryptedSecret** ([Part 6 §6.8.3](https://reference.opcfoundation.org/Core/Part6/v105/docs/6.8.3)): signed by the client's application key, AEAD-encrypted with keys derived by ECDH with that ephemeral key and HKDF (label `opcua-secret`), and bound to the session's server nonce. Each ephemeral key decrypts one secret.
- **Cost** per Read on the server in SignAndEncrypt: about 135 ns with AES-GCM and 365 ns with ChaCha20-Poly1305 (x86_64).

### Deprecated ECC policies

ECC_nistP256 and ECC_nistP384 (OPC UA 1.05.00 to 1.05.03) are offered only when listed in `--endpoints`, for older clients. They share the OpenSecureChannel, nonces, HKDF and ephemeral keys above, without the SecureChannelEnhancements:

- **Keys**: HKDF over each exchange's secret (no chaining): signing key ‖ encrypting key ‖ IV, the signing key alone in Sign mode.
- **Messages**: like the RSA policies: AES-128-CBC + HMAC-SHA256 (P-256) or AES-256-CBC + HMAC-SHA384 (P-384, 48-byte signatures), padding when encrypting.
- **Sessions**: RSA-style signatures (certificate ‖ nonce) made with ECDSA, no ChannelThumbprint; the EccEncryptedSecret is AES-CBC encrypted, without a tag.

## Certificates

### What the specification says

An application certificate is accepted if it chains to a trusted authority, is within its validity period, has the right key usages, is not revoked, and its ApplicationUri matches the one the client announces ([Part 4 §6.1.3](https://reference.opcfoundation.org/Core/Part4/v105/docs/6.1.3)). [Part 12 Annex F](https://reference.opcfoundation.org/GDS/v105/docs/F.1) recommends a directory layout for the certificate store.

### Store layout (`--pki DIR`, default `pki`)

```
pki/own/certs/fastua.der          server certificate (RSA 2048, created self-signed if missing)
pki/own/private/fastua.pk8        private key (mode 0600)
pki/own/certs/fastua_<curve>.der, pki/own/private/fastua_<curve>.pk8
                                  ECC certificates and keys (nistP256, nistP384, curve25519), created if missing
pki/trusted/certs/   pki/trusted/crl/     trusted client certificates and CAs, and their CRLs
pki/issuers/certs/   pki/issuers/crl/     intermediate CAs (not trusted by themselves)
pki/rejected/certs/                       rejected client certificates, named by thumbprint
pki/users/trusted/certs/  pki/users/issuers/certs/   certificates for X.509 user login
```

### Trust flow

```mermaid
sequenceDiagram
    participant C as New client
    participant S as fastua
    participant A as Administrator
    C->>S: OpenSecureChannel with its certificate
    S->>S: unknown certificate
    S-->>C: BadCertificateUntrusted
    S->>S: copied to pki/rejected/certs/<thumbprint>.der
    A->>S: mv pki/rejected/certs/X.der pki/trusted/certs/
    C->>S: new attempt
    S->>S: directory changed, re-read
    S-->>C: channel open
```

- The server re-reads a directory as soon as its modification time changes: **no restart** is needed to trust a client or add a CRL.
- Validation checks the chain, trust, validity period, key usages, ApplicationUri and CRL revocation. Each failure returns its specific `BadCertificate…` code (`BadCertificateUntrusted`, `BadCertificateTimeInvalid`, `BadCertificateRevoked`, `BadCertificateUriInvalid`…). SHA-1 and MD5 signatures are refused.
- `--trust-all-clients` turns validation off: **development only**.
- Implementation: [`pki.rs`](../crates/fastua/src/pki.rs).

## Users

### What the specification says

ActivateSession carries a **UserIdentityToken** ([Part 4 §7.41](https://reference.opcfoundation.org/Core/Part4/v105/docs/7.41), [§5.7.3](https://reference.opcfoundation.org/Core/Part4/v105/docs/5.7.3)): anonymous, user name and password, or X.509 certificate with a signature proving possession of the key. On a channel that does not encrypt, the password must be encrypted with the server's key according to the token's security policy.

### What fastua does

| Token | Enabled by | Rights |
|---|---|---|
| Anonymous | `--anonymous off\|read\|write` (default `read`) | as configured |
| User name and password | `--users FILE` | per user (`"write": true`) |
| X.509 certificate | certificate in `pki/users/trusted/certs/` | `--x509-users read\|write` (default `write`) |

Users file:

```bash
echo -n 's3cret' | ./target/release/fastua hash-password   # pbkdf2-sha256$600000$...
```

```json
{ "users": [ { "name": "operator", "password": "pbkdf2-sha256$600000$...", "write": true },
             { "name": "viewer",   "password": "pbkdf2-sha256$600000$..." } ] }
```

- Passwords are stored as salted **PBKDF2-HMAC-SHA256**, 600 000 iterations ([`users.rs`](../crates/fastua/src/users.rs)).
- On a `None` or `Sign` channel the password must arrive encrypted with the server's key, as the token policy requires; a legacy format with padding after the secret (.NET stack) is accepted. On ECC it arrives in an EccEncryptedSecret (see above).
- **Effect of rights**: a read-only user sees `UserAccessLevel` without the write bit and gets `BadUserAccessDenied` on Write, HistoryUpdate and the alarm methods that change state (Enable, Disable, Suppress, RemoveFromService…).
- **Auditing**: every session creation, activation (successful or not), close and timeout raises an audit event ([Events](events.md)); failures are counted in `ServerDiagnosticsSummary` ([Address space](address-space.md#diagnostics)).

## Tests

- Unit tests of [`pki.rs`](../crates/fastua/src/pki.rs) (rejected then trusted flow), [`crypto.rs`](../crates/fastua/src/crypto.rs) and [`ecc.rs`](../crates/fastua/src/ecc.rs).
- Interoperability in CI ([Conformance](conformance.md)): every RSA policy and mode with the OPC Foundation .NET stack, node-opcua, open62541 and asyncua (including 4 096-bit keys and the trust flow); every ECC policy, AEAD and deprecated, with the open62541 client (anonymous, X.509, user name, token renewal).
