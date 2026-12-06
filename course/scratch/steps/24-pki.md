# Step 24 — The PKI: whom the server trusts

Since step 11 your server accepts any client certificate that parses. Encryption without authentication protects a conversation with a stranger: anyone can generate a certificate, open a channel and read the address space. This step gives the server the trust model of OPC UA: a directory tree of trusted certificates, certificate authorities and revocation lists that an administrator manages with a file manager, the chain building and checks of Part 4, and a copy of every refused certificate so that trusting a new client is moving one file.

| | |
|---|---|
| **Specification** | [Part 4 §6.1.3](https://reference.opcfoundation.org/Core/Part4/v105/docs/6.1.3) (determining if a certificate is trusted, the checks and their order), [Part 2 §8](https://reference.opcfoundation.org/Core/Part2/v105/docs/8) (certificate management), [Part 12 §7.3](https://reference.opcfoundation.org/Core/Part12/v105/docs/7.3) (directory store layout), [Part 6 §6.2](https://reference.opcfoundation.org/Core/Part6/v105/docs/6.2) (application instance certificates), [RFC 5280](https://www.rfc-editor.org/rfc/rfc5280) (X.509 v3, key usage, basic constraints, CRLs) |
| **You write** | `src/pki.rs` complete except the ECC certificates (step 25): `split_chain`, `inspect` and `CertInfo`, `TrustStore`, `Pki::validate_application` and `validate_user`, `hex`; a `Curve` enum in `src/ecc.rs` |
| **Tests** | [`tests/step24.rs`](../tests/step24.rs) · `cargo course scratch check 24` |
| **Benchmark** | [`bench/step24.rs`](../bench/step24.rs) · `cargo course scratch bench 24` |
| **Solution** | [solutions/24-pki.md](../solutions/24-pki.md) · reference code: fastua's [`pki.rs`](../../../crates/fastua/src/pki.rs) |
| **Prerequisite** | step 23 |
| **Main course** | [module 7](../../modules/07-security-rsa-pki.md), exercises 7.7 (splitting a chain) and 7.8 (validating a chain) |

## What you build

```text
pki/
  own/certs/fastua.der, own/private/fastua.pk8   your certificate and key (step 19)
  trusted/certs, trusted/crl                     trusted certificates and CAs, their CRLs
  issuers/certs, issuers/crl                     CAs used to build chains only, their CRLs
  rejected/certs                                 refused certificates, named <thumbprint>.der
  users/trusted, users/issuers, users/rejected   the same, for X.509 user tokens (step 26)
```

`Pki::open` creates the tree. `Pki::validate_application(chain)` runs at every OpenSecureChannel (your step 21 code already calls it): it splits the chain the client sent, parses the leaf, and unless `trust_all` is set, validates it against the application store. `validate_user` does the same against `users/` and ignores `trust_all`. An unknown client gets Bad_CertificateUntrusted and its certificate lands in `rejected/certs`; moving that file into `trusted/certs` lets it in on the next attempt, without a restart.

## Learning goals

- **OPC UA:** the two ways to trust a client (its own certificate, or a CA that issued it), what the issuers list is for, the checks of Part 4 §6.1.3 in their order and the status code of each, why a CA-issued certificate is refused without its CA's revocation list, and why users and applications have separate stores.
- **Rust:** parsing X.509 with `x509-parser` (borrowed views into the DER, lifetimes that tie a parsed certificate to its bytes); `&[&[u8]]` slices of slices; `Mutex<Arc<T>>` to swap a shared snapshot cheaply; `Option::is_none_or`, `Iterator::find_map`; file system metadata and `#[cfg(unix)]` file modes.
- **Performance:** what a validation costs (parsing, one signature check per link, one CRL signature check per CA), why it is cached nowhere but runs only at OpenSecureChannel, how the store avoids re-reading files on every call (a modification-time stamp per directory), and what a crowded trust list costs when every entry is parsed per call.

## Before you start

`cargo course scratch check 23` passes. Read Part 4 §6.1.3 (table "Certificate validation steps"): the checks and their order are the specification of this step.

## 1. OPC UA: the rules

### 1.1 Two ways to trust

A client presents its application instance certificate in the OpenSecureChannel request (`SenderCertificate`), optionally followed by the certificates of its CAs, all concatenated. The server trusts it if:

1. the certificate itself is in the trusted list (the usual case for self-signed certificates), **or**
2. one of the CAs on its chain is in the trusted list: the CA vouches for every certificate it signed.

The **issuers** list holds CAs that are needed to build chains but are not trusted on their own: a site trusts the leaf certificates of two machines that both come from the vendor's CA, without trusting every machine that vendor ever shipped.

### 1.2 The checks, in order

| Check | Failure |
|---|---|
| The chain parses | Bad_CertificateInvalid |
| Each certificate's issuer is found (in the sent chain, trusted or issuers), up to a self-signed root, and each signature verifies | Bad_CertificateChainIncomplete (issuer missing), Bad_CertificateInvalid (signature wrong) |
| The leaf or a CA of its chain is trusted | Bad_CertificateUntrusted, and the leaf is copied to `rejected/certs` |
| The leaf is within its validity period | Bad_CertificateTimeInvalid |
| Every CA is within its validity period | Bad_CertificateIssuerTimeInvalid |
| Application certificates: key usage digital signature, and for RSA key or data encipherment | Bad_CertificateUseNotAllowed |
| Every CA: basic constraints CA, key usage keyCertSign (if present) | Bad_CertificateIssuerUseNotAllowed |
| For each CA-issued certificate: the issuer's CRL is present and signed by it | Bad_CertificateRevocationUnknown (leaf), Bad_CertificateIssuerRevocationUnknown (an intermediate) |
| The certificate's serial number is not in that CRL | Bad_CertificateRevoked, Bad_CertificateIssuerRevoked |

A self-signed root has no issuer, hence no CRL to check. A client sees only the status code of the first failed check in the OpenSecureChannel error, so the order matters for anyone debugging a connection.

### 1.3 Revocation is mandatory for CAs

If a CA could issue certificates without the server ever checking for revocations, a stolen machine's certificate would stay valid for years. OPC UA closes that door: a CA-issued certificate is accepted only if the CA's current CRL is in `trusted/crl` or `issuers/crl`. An administrator who adds a CA adds its CRL, and replaces the CRL when it is reissued.

### 1.4 Users

An X.509 user identity token (ActivateSession, step 26) carries a user's certificate. Users are people, not applications: they have their own store (`users/`), their certificates only need digital signature, and `trust_all`, a development switch for applications, does not apply to them.

## 2. The Rust you need

### 2.1 Parsing without copying

`x509_parser::prelude::X509Certificate::from_der(&der)` returns a certificate that **borrows** `der`: names, extensions and signatures are slices into your buffer. That makes parsing cheap (no allocation per field) and ties its lifetime to the bytes: you cannot keep an `X509Certificate<'a>` in a struct after the `Vec<u8>` it came from is dropped. Keep the DER, parse when needed.

```rust
let (_, cert) = X509Certificate::from_der(der).map_err(|_| BAD_CERTIFICATE_INVALID)?;
cert.issuer().as_raw() == ca.subject().as_raw()   // compare names as DER bytes
cert.validity().is_valid()                          // now within notBefore..notAfter
cert.key_usage()                                    // Result<Option<BasicExtension<&KeyUsage>>>
cert.basic_constraints()                            // Result<Option<BasicExtension<&BasicConstraints>>>
cert.tbs_certificate.as_ref()                       // the signed bytes
```

Signatures: `aws_lc_rs::signature::UnparsedPublicKey::new(alg, issuer_key).verify(tbs, sig)`, with `alg` chosen from the certificate's signature algorithm OID.

### 2.2 A snapshot behind a mutex

```rust
struct TrustStore { root: PathBuf, lists: Mutex<Arc<Lists>> }
fn lists(&self) -> Arc<Lists> {
    let mut guard = self.lists.lock().unwrap_or_else(|e| e.into_inner());
    if changed { *guard = Arc::new(reload()); }
    guard.clone()   // one atomic increment; the lock is released at the end of the function
}
```

A validation holds the lists for a few hundred microseconds; it must not hold the lock that long. Cloning the `Arc` lets each caller keep its snapshot while another thread installs a newer one. `unwrap_or_else(|e| e.into_inner())` keeps a poisoned mutex usable: the lists are replaced whole, so a panic elsewhere cannot leave them half-written.

## 3. Performance: what to expect

| Measure (`bench/step24.rs`) | fastua, dev VM |
|---|---|
| `split_chain`, leaf + CA | ~25 ns |
| `inspect`, RSA-2 048 certificate | ~2.7 µs |
| validate a trusted self-signed client | ~20 µs |
| validate a CA-issued client + CRL | ~150 µs |
| the same with 20 more trusted certificates | ~175 µs |
| the four directory stats of each validation | ~1.5 µs |

**Validation is a connection cost.** It runs once per OpenSecureChannel and once per X.509 user activation, next to RSA operations of ~250 µs each (step 23). Nothing here is on the per-request path, so the code favours clarity: it parses the trusted and issuer certificates on every call instead of caching parsed forms (which would need self-referential structs, since a parsed certificate borrows its DER).

**Where the time goes.** A self-signed client costs one RSA signature verification (its self-signature) plus parsing. A CA-issued client costs the leaf's signature, the CA's self-signature and the CRL's signature: three verifications. The crowded line shows the price of parsing every trusted certificate per call: about 1 µs each.

**No file reading per call.** Each validation compares the modification times of the four certificate and CRL directories with the stamp of the cached lists, and re-reads the files only if one changed. That costs four `stat` system calls, ~1.5 µs. Adding, removing or renaming a file changes its directory's modification time; overwriting a file in place does not (see Pitfalls).

## 4. The public items

```rust
pub fn split_chain(der: &[u8]) -> Result<Vec<&[u8]>, u32>;
pub struct CertInfo {
    pub der: Vec<u8>, pub application_uri: Option<String>,
    pub rsa_public_key: Vec<u8>,  // SubjectPublicKey bits: PKCS#1 for RSA (signatures)
    pub spki: Vec<u8>,            // SubjectPublicKeyInfo (encryption)
    pub key_bits: usize,          // RSA modulus size, 0 for ECC
    pub curve: Option<crate::ecc::Curve>, pub thumbprint: [u8; 20],
}
pub fn inspect(der: &[u8]) -> Result<CertInfo, u32>;
pub struct TrustStore;   // new(root) -> io::Result<TrustStore>, validate(&[&[u8]], application: bool) -> Result<(), u32>
pub fn hex(b: &[u8]) -> String;
pub struct Pki { pub cert_der, pub key, pub thumbprint, pub applications: TrustStore, pub users: TrustStore,
                 pub trust_all: bool, pub ecc: Vec<EccOwn> /* empty until step 25 */ }
impl Pki {
    pub fn validate_application(&self, chain: &[u8]) -> Result<CertInfo, u32>;
    pub fn validate_user(&self, chain: &[u8]) -> Result<CertInfo, u32>;
}
// src/ecc.rs, for now:
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Curve { NistP256, NistP384, Curve25519 }
```

The status codes are those of step 18's `types::status`: add the eleven `BAD_CERTIFICATE_*` constants of §1.2 if you do not have them.

## 5. Tasks

### Task 24.1 — Splitting a chain ★☆☆

**Why it matters:** `SenderCertificate` is one ByteString holding one or more DER certificates back to back, with no separator: the only way to split them is to read each one's length.

**How to proceed:** a DER certificate is a SEQUENCE: tag `0x30`, then a length. Short form: one byte below `0x80` is the length. Long form: `0x80 | n` followed by `n` big-endian length bytes. The element's total size is 2 + n + length. Cut, repeat until the input is empty.

**Pitfalls:** an empty input is invalid, not an empty chain; `0x80` alone (indefinite length) is not DER; a length that runs past the end; accepting thousands of tiny elements (cap at 16 certificates: a chain longer than that is an attack, not a PKI).

### Task 24.2 — What a certificate tells ★☆☆

**How to proceed:** `inspect` parses with `x509-parser` and fills `CertInfo`: the first URI of the SubjectAltName extension (the ApplicationUri), the public key twice (the SubjectPublicKeyInfo as is for OAEP encryption, its inner bit string for signature verification), the RSA key size from `aws_lc_rs::rsa::PublicEncryptingKey::from_der(spki)?.key_size_bits()`, the thumbprint. `key_curve` reads the key's algorithm OID: `1.2.840.10045.2.1` (EC) with curve parameter `1.2.840.10045.3.1.7` (P-256) or `1.3.132.0.34` (P-384), or `1.3.101.112` (Ed25519); for an ECC key `key_bits` is 0. `hex` is the lowercase hex of bytes (file names of `rejected/`).

**Pitfalls:** `subject_alternative_name()` is a `Result<Option<_>>`: a certificate without the extension has no URI, which is not an error at this point.

### Task 24.3 — The store and its cache ★★☆

**How to proceed:** `TrustStore::new(root)` creates `trusted/certs`, `trusted/crl`, `issuers/certs`, `issuers/crl` and `rejected/certs`. `lists()` returns an `Arc<Lists>` (trusted, issuers, CRLs from both crl directories, and the stamp: the four directories' modification times). If the stamp differs or the lists were never read, read every file of each directory, sorted by name; a file that starts with `-----BEGIN ` is PEM: take the base64 between the first line and `-----END `, without whitespace, and decode it. `reject(der)` writes the certificate to `rejected/certs/<hex thumbprint>.der`.

**Pitfalls:** treating an unreadable directory as fatal (the lists are just empty); comparing stamps before the first load (an empty `Vec` would equal nothing and everything at once: read when `stamp.is_empty()`).

### Task 24.4 — Building the chain ★★★

**Why it matters:** the chain is the proof: each link is a signature by the next certificate's key, ending at a self-signed root.

**How to proceed:** the pool is the chain the client sent (minus the leaf), then the trusted and issuer certificates, each parsed (skip what does not parse). From the leaf: if its issuer name equals its subject name it is self-signed: verify its own signature and stop. Otherwise find, in the pool, a certificate whose subject is the leaf's issuer and whose key verifies the leaf's signature; push it and continue from it. At most 8 links. `verification_alg(oid)` maps signature OIDs to aws-lc algorithms: `1.2.840.113549.1.1.11/12/13` (RSA PKCS#1 SHA-256/384/512), `1.2.840.113549.1.1.10` (RSA-PSS, try SHA-256/384/512), `1.2.840.10045.4.3.2/3` (ECDSA SHA-256/384, try both curves), `1.3.101.112` (Ed25519); anything else (SHA-1, MD5) fails.

**Pitfalls:** matching issuers by name only (two CAs can share a name; the signature decides); a pool search that picks the leaf itself; accepting RSA keys under 2 048 bits (use the `_2048_8192_` algorithms).

### Task 24.5 — The checks ★★☆

**How to proceed:** `validate(chain, application)` follows §1.2: build the chain; trusted if the leaf's DER or any chain certificate's DER is in the trusted list, else `reject` and Bad_CertificateUntrusted; then validity (leaf, then CAs); then `check_usage`: for an application certificate with a key usage extension, digital signature is required, and for non-ECC keys key encipherment or data encipherment too; every CA needs basic constraints `ca: true` and, if it has a key usage extension, keyCertSign. Then `check_revocation`: walk the chain pairwise (subject, issuer); find a CRL whose issuer name is the CA's subject and whose signature the CA's key verifies (`crl.tbs_cert_list.as_ref()`, `crl.signature_algorithm`, `crl.signature_value.data`); none means RevocationUnknown; the subject's `raw_serial()` among `iter_revoked_certificates()` means Revoked. Depth 0 uses the leaf codes, deeper links the Issuer codes.

**Pitfalls:** checking trust before the chain is built (an untrusted leaf whose issuer is trusted would be refused); accepting a CRL by its issuer name without checking its signature (anyone could publish an empty CRL for your CA, see the test); requiring a key usage extension (it is optional: absent means no restriction).

### Task 24.6 — The server's two stores ★☆☆

**How to proceed:** `Pki` gains `applications: TrustStore::new(root)` and `users: TrustStore::new(&root.join("users"))`. `validate_application(chain)`: `split_chain`, `inspect(parts[0])`, then `applications.validate(&parts, true)` unless `trust_all`; return the `CertInfo`. `validate_user`: the same against `users` with `application = false`, always. Your step 21 `unprotect_asymmetric` already turns an error code into an OpenSecureChannel failure with that code.

### Validate

```sh
cargo course scratch check 24
```

### Measure

`cargo course scratch bench 24`. Then add 200 certificates to the crowded store of the bench: does the cost grow linearly?

### When you are done

The store re-reads its lists when a directory's modification time changes. An administrator replaces a CA's expiring CRL by copying the new one over the old file, same name. What happens, and how would you make the store notice? (Answer in the solution.)

## 6. Next

Step 25: the ECC security policies (NIST P-256 and P-384, Curve25519), with their own certificates, ephemeral key agreement and authenticated encryption.
