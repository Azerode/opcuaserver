# Solution — Step 24, the PKI

[Statement](../steps/24-pki.md) · Reference code: fastua's [`pki.rs`](../../../crates/fastua/src/pki.rs). The quotes leave out the ECC certificates of the server (`EccOwn`, `load_ecc`, `generate_self_signed_ecc`: step 25).

## Solution 24.1 — Splitting a chain

[`split_chain`](../../../crates/fastua/src/pki.rs#L33) · [`der_len`](../../../crates/fastua/src/pki.rs#L53)

**Approach, step by step:**

1. Read the length of the element at the front from its DER header.
2. Refuse a length that runs past the input, cut, append, repeat.
3. Stop at 16 certificates; refuse an empty result.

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

**How it works:** the result borrows the input (`Vec<&[u8]>`): no certificate is copied. `n == 0` is BER's indefinite length, which DER forbids; `n > 4` would be a certificate over 4 GB. The limit of 16 is checked inside the loop, so a hostile blob of a million two-byte elements stops after 17.

**Common mistakes:** `2 + l` for the long form (forgetting the `n` length bytes); checking `len > der.len()` after slicing (a panic, not an error).

## Solution 24.2 — What a certificate tells

[`inspect`](../../../crates/fastua/src/pki.rs#L91) · [`key_curve`](../../../crates/fastua/src/pki.rs#L120) · [`hex`](../../../crates/fastua/src/pki.rs#L350)

```rust
pub fn inspect(der: &[u8]) -> Result<CertInfo, u32> {
    let (_, cert) = X509Certificate::from_der(der).map_err(|_| BAD_CERTIFICATE_INVALID)?;
    let pk = cert.public_key();
    let spki = pk.raw.to_vec();
    let curve = key_curve(&cert);
    let key_bits = match curve {
        Some(_) => 0,
        None => {
            aws_lc_rs::rsa::PublicEncryptingKey::from_der(&spki).map_err(|_| BAD_CERTIFICATE_INVALID)?.key_size_bits()
        }
    };
    let application_uri = cert.subject_alternative_name().ok().flatten().and_then(|san| {
        san.value.general_names.iter().find_map(|g| match g {
            GeneralName::URI(u) => Some(u.to_string()),
            _ => None,
        })
    });
    Ok(CertInfo {
        der: der.to_vec(),
        application_uri,
        rsa_public_key: pk.subject_public_key.data.to_vec(),
        spki,
        key_bits,
        curve,
        thumbprint: thumbprint(der),
    })
}

fn key_curve(cert: &X509Certificate) -> Option<crate::ecc::Curve> {
    use crate::ecc::Curve;
    let alg = &cert.public_key().algorithm;
    match alg.algorithm.to_id_string().as_str() {
        "1.3.101.112" => Some(Curve::Curve25519),
        "1.2.840.10045.2.1" => match alg.parameters.as_ref()?.as_oid().ok()?.to_id_string().as_str() {
            "1.2.840.10045.3.1.7" => Some(Curve::NistP256),
            "1.3.132.0.34" => Some(Curve::NistP384),
            _ => None,
        },
        _ => None,
    }
}

pub fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}
```

**How it works:** the SubjectPublicKeyInfo is `SEQUENCE { algorithm, BIT STRING key }`. `pk.raw` is the whole structure (what aws-lc's `PublicEncryptingKey::from_der` takes for OAEP); `pk.subject_public_key.data` is the bit string's content, which for RSA is the PKCS#1 `RSAPublicKey` (what `UnparsedPublicKey` takes for signatures). `CertInfo` owns its bytes: it outlives the parse and goes into the channel's `Security` (step 21) and the session (step 26). `find_map` returns the first URI and skips DNS names and IP addresses. The parse fails on truncated input, and the RSA key size check fails on a certificate whose key aws-lc refuses (below 1 024 bits): both give Bad_CertificateInvalid.

**Common mistakes:** passing `pk.raw` to signature verification (aws-lc expects the inner key: every signature fails); storing the `X509Certificate` instead of the facts (it borrows the request buffer).

## Solution 24.3 — The store and its cache

[`TrustStore::new`](../../../crates/fastua/src/pki.rs#L203) · [`TrustStore::lists`](../../../crates/fastua/src/pki.rs#L220) · [`read_dir_files`](../../../crates/fastua/src/pki.rs#L182) · [`pem_to_der`](../../../crates/fastua/src/pki.rs#L191)

```rust
#[derive(Default)]
struct Lists {
    stamp: Vec<Option<SystemTime>>,
    trusted: Vec<Vec<u8>>,
    issuers: Vec<Vec<u8>>,
    crls: Vec<Vec<u8>>,
}

pub struct TrustStore {
    root: PathBuf,
    lists: Mutex<Arc<Lists>>,
}

fn read_dir_files(dir: &Path) -> Vec<Vec<u8>> {
    let mut files: Vec<PathBuf> = std::fs::read_dir(dir)
        .map(|rd| rd.flatten().map(|e| e.path()).filter(|p| p.is_file()).collect())
        .unwrap_or_default();
    files.sort();
    files.iter().filter_map(|p| std::fs::read(p).ok()).map(|b| pem_to_der(&b).unwrap_or(b)).collect()
}

fn pem_to_der(b: &[u8]) -> Option<Vec<u8>> {
    let text = std::str::from_utf8(b).ok()?;
    let start = text.find("-----BEGIN ")?;
    let body_start = text[start..].find('\n')? + start + 1;
    let end = text[body_start..].find("-----END ")? + body_start;
    let b64: String = text[body_start..end].chars().filter(|c| !c.is_whitespace()).collect();
    crate::types::decode_base64(&b64)
}

impl TrustStore {
    pub fn new(root: &Path) -> std::io::Result<TrustStore> {
        for d in ["trusted/certs", "trusted/crl", "issuers/certs", "issuers/crl", "rejected/certs"] {
            std::fs::create_dir_all(root.join(d))?;
        }
        Ok(TrustStore { root: root.to_path_buf(), lists: Mutex::new(Arc::new(Lists::default())) })
    }

    fn lists(&self) -> Arc<Lists> {
        let dirs = self.dirs(); // trusted/certs, issuers/certs, trusted/crl, issuers/crl
        let stamp: Vec<_> = dirs.iter().map(|d| std::fs::metadata(d).and_then(|m| m.modified()).ok()).collect();
        let mut guard = self.lists.lock().unwrap_or_else(|e| e.into_inner());
        if guard.stamp != stamp || guard.stamp.is_empty() {
            let mut crls = read_dir_files(&dirs[2]);
            crls.extend(read_dir_files(&dirs[3]));
            *guard =
                Arc::new(Lists { stamp, trusted: read_dir_files(&dirs[0]), issuers: read_dir_files(&dirs[1]), crls });
        }
        guard.clone()
    }

    fn reject(&self, der: &[u8]) {
        let name = format!("{}.der", hex(&thumbprint(der)));
        let _ = std::fs::write(self.root.join("rejected/certs").join(name), der);
    }
}
```

**How it works:** the stamps are taken **before** the lock, so the four system calls never block another thread. Sorting the file names makes the order of the lists, and so the chain search, the same on every operating system (`read_dir` order is not specified). `pem_to_der(&b).unwrap_or(b)` treats anything that is not PEM as DER: a file the parser refuses later is simply never matched. `reject` ignores write errors: a full disk must not turn an untrusted client into a server error. The file name is the thumbprint, so a client that retries a hundred times leaves one file.

**Common mistakes:** reading the directories on every call (a few file reads per OpenSecureChannel are cheap, but a client hammering the server would turn into a disk load); holding the lock during the whole validation.

## Solution 24.4 — Building the chain

[`build_chain`](../../../crates/fastua/src/pki.rs#L272) · [`signed_by`](../../../crates/fastua/src/pki.rs#L158) · [`verify_signed`](../../../crates/fastua/src/pki.rs#L152) · [`verification_alg`](../../../crates/fastua/src/pki.rs#L134)

```rust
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

fn signed_by(cert: &X509Certificate, issuer: &X509Certificate) -> bool {
    cert.issuer().as_raw() == issuer.subject().as_raw()
        && verify_signed(
            issuer,
            cert.tbs_certificate.as_ref(),
            &cert.signature_algorithm.algorithm.to_id_string(),
            &cert.signature_value.data,
        )
}

fn verify_signed(issuer: &X509Certificate, tbs: &[u8], oid: &str, sig: &[u8]) -> bool {
    let Some(algs) = verification_alg(oid) else { return false };
    let key = &issuer.public_key().subject_public_key.data;
    algs.iter().any(|alg| UnparsedPublicKey::new(*alg, key.as_ref()).verify(tbs, sig).is_ok())
}
```

`verification_alg` is the OID table of the statement, returning a slice of `&'static dyn VerificationAlgorithm`: RSA-PSS and ECDSA name the hash in the OID but not the key's curve or the PSS hash, so the function tries each candidate.

**How it works:** the name comparison runs first and is a byte comparison: it rejects almost every pool entry before any signature work, so the cost is one verification per link, not per pool entry. The lifetimes say that the chain is made of references into the pool, which itself borrows the DER buffers: everything lives on the caller's stack for the length of one validation. A self-signed leaf returns an empty chain, which the next steps read as "no issuer, no CRL needed". The cap of 8 stops a pool with a cycle (A signed by B, B signed by A, both with matching names).

**Common mistakes:** stopping at the first CA found in the trusted list without verifying up to a root (that also works, but differs from the test's expectations on intermediates); `find` by name only, then verifying: a second CA with the same name and a different key would then end the search with an error instead of being skipped.

## Solution 24.5 — The checks

[`TrustStore::validate`](../../../crates/fastua/src/pki.rs#L240) · [`check_usage`](../../../crates/fastua/src/pki.rs#L297) · [`check_revocation`](../../../crates/fastua/src/pki.rs#L321)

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
    let trusted = lists.trusted.iter().any(|t| t.as_slice() == leaf_der)
        || chain.iter().any(|c| lists.trusted.iter().any(|t| t.as_slice() == c.as_ref()));
    if !trusted {
        self.reject(leaf_der);
        return Err(BAD_CERTIFICATE_UNTRUSTED);
    }
    if !leaf.validity().is_valid() {
        return Err(BAD_CERTIFICATE_TIME_INVALID);
    }
    if chain.iter().any(|c| !c.validity().is_valid()) {
        return Err(BAD_CERTIFICATE_ISSUER_TIME_INVALID);
    }
    check_usage(&leaf, &chain, application)?;
    check_revocation(&leaf, &chain, &lists.crls)
}

fn check_usage(leaf: &X509Certificate, chain: &[&X509Certificate], application: bool) -> Result<(), u32> {
    if application {
        let ku = leaf.key_usage().map_err(|_| BAD_CERTIFICATE_INVALID)?;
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

**How it works:**

- **Trust by bytes.** A certificate is trusted if its exact DER is in the list. Comparing names would let anyone mint a certificate with a trusted CA's name; comparing bytes cannot be fooled, and the signatures of the chain have already proved that each link was issued by the next.
- **Order.** The chain comes first because trust is decided on it (a trusted CA vouches for its leaves). Untrusted comes before validity: a stranger learns nothing about why else it would fail. The rejected copy is written only for an untrusted certificate: an expired but trusted one is the administrator's problem, not a new client to review.
- **Key usage.** ECC keys sign and agree on keys; they never encipher, so only digital signature is required of them. A user certificate (`application = false`) has no key usage requirement on the leaf here: ActivateSession's user token signature (step 26) proves possession of the key.
- **Revocation walks pairs.** At depth 0 the subject is the leaf and the issuer its CA; then the CA and its own issuer. A trusted self-signed leaf has an empty chain and needs no CRL. The serial numbers are compared as raw bytes (`raw_serial`), which is exact even for 20-byte serials.

**Common mistakes:** `basic_constraints().unwrap()` (a missing extension or a parse error would panic on a hostile certificate); the leaf codes for an intermediate's CRL; checking validity with the server's local time zone (`is_valid` uses UTC, as certificates do).

## Solution 24.6 — The server's two stores

[`Pki::open`](../../../crates/fastua/src/pki.rs#L429) · [`Pki::validate_application`](../../../crates/fastua/src/pki.rs#L471) · [`Pki::validate_user`](../../../crates/fastua/src/pki.rs#L481)

```rust
// in Pki::open, after loading the own certificate:
Ok(Arc::new(Pki {
    thumbprint: thumbprint(&cert_der),
    cert_der,
    key,
    applications: TrustStore::new(root).map_err(io)?,
    users: TrustStore::new(&root.join("users")).map_err(io)?,
    trust_all,
    ecc: Vec::new(), // step 25
}))

pub fn validate_application(&self, chain: &[u8]) -> Result<CertInfo, u32> {
    let parts = split_chain(chain)?;
    let info = inspect(parts[0])?;
    if !self.trust_all {
        self.applications.validate(&parts, true)?;
    }
    Ok(info)
}

pub fn validate_user(&self, chain: &[u8]) -> Result<CertInfo, u32> {
    let parts = split_chain(chain)?;
    let info = inspect(parts[0])?;
    self.users.validate(&parts, false)?;
    Ok(info)
}
```

**How it works:** `inspect` runs even with `trust_all`: the channel needs the key and its size, and garbage is refused either way. The application store's root is the PKI root itself (`pki/trusted`, Part 12's layout), the user store's is `pki/users`: the same `TrustStore`, two roots, so a certificate trusted as a user is not trusted as an application.

**Common mistakes:** honouring `trust_all` for users (a development server would then let any self-made certificate log in as any user).

## When you are done — the answer

Nothing happens. Overwriting a file changes the file's modification time, not its directory's: a directory's time changes when an entry is added, removed or renamed. The store keeps validating against the old CRL until something else changes in the directory: a certificate revoked by the new CRL is still accepted. (This store does not look at a CRL's `nextUpdate` either, so the stale CRL never expires.) Two fixes: stamp each file (one `stat` per file instead of per directory, a few more microseconds per validation), or tell administrators to copy the new file under a new name and delete the old one (which is how most tools publish CRLs anyway, and what the tests do). fastua documents the second; a production deployment that pushes CRLs automatically would want the first, plus a `nextUpdate` check returning Bad_CertificateRevocationUnknown for a stale CRL.

## Going further

- Main course: [module 7](../../modules/07-security-rsa-pki.md), exercises 7.7 (splitting a chain) and 7.8 (validating a chain).
- Cache the parsed pool: `X509Certificate` borrows its DER, so a cache needs the DER and the parse in one struct. Try it with the `self_cell` or `ouroboros` crate, or by re-parsing only the certificates whose subject matches the issuer being searched (keep `(subject_raw, der)` pairs). Measure the crowded line of the bench before and after.
- Add the `nextUpdate` check of the answer above, with a test that publishes a CRL whose `next_update` is in the past.
