//! Session service set (Part 4 §5.6): CreateSession, ActivateSession,
//! CloseSession, with the user token secrets (RSA and ECC).

use super::{begin, decode_err, session, Ctx, RequestHeader, SResult};
use crate::channel::Security;
use crate::codec::{DResult, Reader, Writer};
use crate::crypto::{self, Mode, Policy};
use crate::pki::{CertInfo, Pki};
use crate::server::{random_bytes, Limits, NewSession, Session, CERTIFICATE_POLICY_ID, USERNAME_POLICY_ID};
use crate::types::status::{BAD_APPLICATION_SIGNATURE_INVALID, BAD_NONCE_INVALID, BAD_USER_SIGNATURE_INVALID};
use crate::types::{ids, status, NodeId, Variant};
use crate::users::Access;
use std::sync::atomic::Ordering;
use std::sync::Arc;

/// On an ECC channel, when the client asked for it: a new ephemeral key for
/// the session's next EccEncryptedSecret, signed with our key, in the
/// ResponseHeader's AdditionalHeader (written by `begin` as null, replaced).
fn write_ecdh_key(ctx: &Ctx, h: &RequestHeader, s: &Session, w: &mut Writer) -> Result<(), u32> {
    let Policy::Ecc(suite) = ctx.security.policy else { return Ok(()) };
    if !h.ecdh {
        return Ok(());
    }
    let own = ctx.server.pki().ecc_own(suite.curve).ok_or(status::BAD_INTERNAL_ERROR)?;
    let eph = crate::ecc::Ephemeral::generate(suite).map_err(|_| status::BAD_INTERNAL_ERROR)?;
    let sig = own.key.sign(&eph.public).map_err(|_| status::BAD_INTERNAL_ERROR)?;
    let mut tail = Vec::new();
    {
        let mut t = Writer::new(&mut tail);
        let at = t.begin_extension_object(ids::ADDITIONAL_PARAMETERS_ENCODING);
        t.i32(2);
        t.u16(0);
        t.string("ECDHPolicyUri");
        t.u8(12); // Variant String
        t.string(suite.uri());
        t.u16(0);
        t.string("ECDHKey");
        t.u8(22); // Variant ExtensionObject
        let k = t.begin_extension_object(ids::EPHEMERAL_KEY_ENCODING);
        t.bytes(Some(&eph.public));
        t.bytes(Some(&sig));
        t.end_extension_object(k);
        t.end_extension_object(at);
    }
    // The null AdditionalHeader is the last 3 bytes `begin` wrote.
    let end = w.buf.len() - 3;
    let body = w.buf.split_off(end);
    debug_assert_eq!(body, [0, 0, 0]);
    w.buf.extend_from_slice(&tail);
    *s.ecdh.lock().unwrap_or_else(|e| e.into_inner()) = Some(eph);
    Ok(())
}

/// Decrypts an EccEncryptedSecret (Part 4 §7.41.2.3) with the session's
/// ephemeral key: signed by the client's application key, AEAD-encrypted
/// (AES-CBC for the deprecated policies) `nonce | secret | padding |
/// padding size`.
fn decrypt_ecc_secret(ctx: &Ctx, s: &Session, data: &[u8], nonce: &[u8]) -> Result<Vec<u8>, u32> {
    let bad = status::BAD_IDENTITY_TOKEN_INVALID;
    let suite = ctx.security.policy.ecc().ok_or(bad)?;
    let client = ctx.security.client_cert.as_ref().ok_or(status::BAD_SECURITY_CHECKS_FAILED)?;
    // The ephemeral key is good for one secret.
    let eph = s.ecdh.lock().unwrap_or_else(|e| e.into_inner()).take().ok_or(bad)?;
    let mut r = Reader::new(data);
    let (ty, enc, end, uri, key_len) = read_ecc_secret_header(&mut r).map_err(|_| bad)?;
    if ty.as_ns0() != Some(ids::ECC_ENCRYPTED_SECRET) || enc != 1 || uri.as_deref() != Some(suite.uri()) {
        return Err(bad);
    }
    let sig_len = suite.signature_len();
    let tag_len = if suite.is_aead() { crate::ecc::TAG_LEN } else { 0 };
    if end != data.len() || end < r.position() + sig_len + tag_len {
        return Err(bad);
    }
    let signed = end - sig_len;
    suite.verify(&client.rsa_public_key, &data[..signed], &data[signed..]).map_err(|_| bad)?;
    let keys_at = r.position();
    let sender = r.bytes().map_err(|_| bad)?.unwrap_or(&[]);
    let receiver = r.bytes().map_err(|_| bad)?.unwrap_or(&[]);
    let payload_at = r.position();
    if payload_at - keys_at != key_len as usize || payload_at + tag_len > signed {
        return Err(bad);
    }
    if receiver != eph.public.as_slice() {
        return Err(bad);
    }
    let tag_at = signed - tag_len;
    let mut plain = data[payload_at..tag_at].to_vec();
    if suite.is_aead() {
        let keys = eph.secret_keys(suite, sender, sender, receiver).map_err(|_| bad)?;
        keys.open(0, 0, &data[..payload_at], &mut plain, &data[tag_at..signed]).map_err(|_| bad)?;
    } else {
        let cbc = eph.secret_cbc(suite, sender, sender, receiver).map_err(|_| bad)?;
        cbc.decrypt(&mut plain).map_err(|_| bad)?;
    }
    unpack_ecc_secret(&plain, nonce)
}

/// The EccEncryptedSecret header: type id, encoding, end of the body,
/// security policy URI and length of the key data.
fn read_ecc_secret_header(r: &mut Reader) -> DResult<(NodeId, u8, usize, Option<String>, u16)> {
    let ty = r.node_id()?;
    let enc = r.u8()?;
    // Length counts the bytes after itself.
    let end = r.u32()? as usize + r.position();
    let uri = r.str()?.map(str::to_string);
    r.bytes()?; // certificate: the channel's, checked by the signature
    r.i64()?; // signingTime
    let key_len = r.u16()?;
    Ok((ty, enc, end, uri, key_len))
}

/// Checks the decrypted payload and returns the secret:
/// nonce | secret | padding (n bytes of n) | n (UInt16).
fn unpack_ecc_secret(plain: &[u8], nonce: &[u8]) -> Result<Vec<u8>, u32> {
    let bad = status::BAD_IDENTITY_TOKEN_INVALID;
    let mut p = Reader::new(plain);
    let got_nonce = p.bytes().map_err(|_| bad)?.unwrap_or(&[]);
    if aws_lc_rs::constant_time::verify_slices_are_equal(got_nonce, nonce).is_err() {
        return Err(status::BAD_SECURITY_CHECKS_FAILED);
    }
    let secret = p.bytes().map_err(|_| bad)?.unwrap_or(&[]).to_vec();
    let pad_at = p.position();
    let n = plain.len().checked_sub(2).filter(|&n| n >= pad_at).ok_or(bad)?;
    let size = u16::from_le_bytes([plain[n], plain[n + 1]]) as usize;
    if n - pad_at != size || plain[pad_at..n].iter().any(|&b| b != size as u8) {
        return Err(bad);
    }
    Ok(secret)
}

/// Reads an ApplicationDescription, returning its applicationUri.
fn read_application_uri(r: &mut Reader) -> DResult<Option<String>> {
    let uri = r.str()?.map(str::to_string);
    r.str()?;
    r.localized_text()?;
    r.i32()?;
    r.str()?;
    r.str()?;
    r.skip_string_array()?;
    Ok(uri)
}

/// The fields of a CreateSessionRequest the server uses (Part 4 §5.6.2.2).
struct CreateSessionRequest {
    app_uri: Option<String>,
    name: String,
    client_nonce: Vec<u8>,
    client_cert: Option<Vec<u8>>,
    requested_timeout: f64,
    diag: crate::server::SessionDiag,
}

impl CreateSessionRequest {
    fn decode(r: &mut Reader) -> DResult<CreateSessionRequest> {
        let description = r.rest();
        let at = r.position();
        let app_uri = read_application_uri(r)?;
        let description = &description[..r.position() - at];
        let server_uri = r.str()?.map(str::to_string);
        let endpoint_url = r.str()?.map(str::to_string);
        let name = r.str()?.unwrap_or("").to_string();
        let client_nonce = r.bytes()?.unwrap_or(&[]).to_vec();
        let client_cert = r.bytes()?.filter(|c| !c.is_empty()).map(<[u8]>::to_vec);
        let requested_timeout = r.f64()?;
        let max_response = r.u32()?;
        let diag = crate::server::SessionDiag::new(description, server_uri, endpoint_url, max_response);
        Ok(CreateSessionRequest { app_uri, name, client_nonce, client_cert, requested_timeout, diag })
    }
}

pub(super) fn create_session(ctx: &mut Ctx, h: &RequestHeader, r: &mut Reader, w: &mut Writer) -> SResult {
    let req = CreateSessionRequest::decode(r).map_err(decode_err)?;
    let security = ctx.security.clone();
    let pki = ctx.server.pki();
    let channel_cert = check_channel(ctx, &req)?;
    let limits = ctx.server.limits();
    let timeout = revised_timeout(req.requested_timeout, limits);
    let mut nonce = vec![0u8; crypto::NONCE_LEN];
    random_bytes(&mut nonce);
    let server_signature =
        channel_cert.map(|cert| sign_client_nonce(&security, pki, &cert, &req.client_nonce, &nonce)).transpose()?;
    let session = ctx.server.create_session(NewSession {
        name: req.name,
        channel_id: ctx.channel_id,
        timeout_ms: timeout,
        security: security.clone(),
        server_nonce: nonce.clone(),
        client_nonce: req.client_nonce.clone(),
        diag: req.diag,
    })?;
    audit_create_session(ctx, &session, req.client_cert.as_deref(), timeout);

    begin(w, ids::CREATE_SESSION_RESPONSE, h);
    write_ecdh_key(ctx, h, &session, w)?;
    w.node_id(&session.id);
    w.node_id(&session.token);
    w.f64(timeout);
    w.bytes(Some(&nonce));
    w.bytes(Some(pki.certificate_for(security.policy)));
    w.raw(ctx.server.endpoints_encoded());
    w.empty_array(); // serverSoftwareCertificates
    match &server_signature {
        Some(sig) => {
            // SecureChannelEnhancements: the algorithm is left empty.
            w.str((!security.policy.is_ecc()).then(|| security.policy.asym_signature_uri()));
            w.bytes(Some(sig));
        }
        None => {
            w.str(None);
            w.bytes(None);
        }
    }
    w.u32(limits.max_message_size);
    crate::log!("session '{}' ({}) created, {:?}/{:?}", session.name, session.id, security.policy, security.mode);
    *ctx.session = Some(session);
    Ok(())
}

/// The leaf of a certificate that may carry its chain.
fn leaf_certificate(cert: Option<&[u8]>) -> Option<Vec<u8>> {
    cert.and_then(|c| crate::pki::split_chain(c).ok()).map(|c| c[0].to_vec())
}

/// Part 4 §5.6.2: checks tying the session to its secure channel. Returns
/// the channel's client certificate when the server must sign for it.
fn check_channel(ctx: &Ctx, req: &CreateSessionRequest) -> Result<Option<Arc<CertInfo>>, u32> {
    let security = ctx.security;
    if security.policy == Policy::None {
        if !security.https && !ctx.server.endpoint_enabled(Policy::None, Mode::None) {
            return Err(status::BAD_SECURITY_POLICY_REJECTED);
        }
        // HTTPS with a TLS client certificate: the session's certificate
        // is that one (Part 6 §7.4.3), with its ApplicationUri.
        if let Some(tls_cert) = security.client_cert.as_ref().filter(|_| security.https) {
            if leaf_certificate(req.client_cert.as_deref()).as_deref() != Some(&tls_cert.der[..]) {
                return Err(status::BAD_SECURITY_CHECKS_FAILED);
            }
            if req.app_uri.is_none() || tls_cert.application_uri != req.app_uri {
                return Err(status::BAD_CERTIFICATE_URI_INVALID);
            }
        }
        return Ok(None);
    }
    let channel_cert = security.client_cert.as_ref().ok_or(status::BAD_SECURITY_CHECKS_FAILED)?;
    // The session certificate must be the channel's (leaf) certificate.
    if req.client_cert.as_deref() != Some(&channel_cert.der[..])
        && leaf_certificate(req.client_cert.as_deref()).as_deref() != Some(&channel_cert.der[..])
    {
        return Err(status::BAD_SECURITY_CHECKS_FAILED);
    }
    if req.app_uri.is_none() || channel_cert.application_uri != req.app_uri {
        return Err(status::BAD_CERTIFICATE_URI_INVALID);
    }
    if req.client_nonce.len() < crypto::NONCE_LEN {
        return Err(BAD_NONCE_INVALID);
    }
    Ok(Some(channel_cert.clone()))
}

/// The session timeout granted: the requested one within the limits, 60 s
/// when the client asks for none.
fn revised_timeout(requested_ms: f64, limits: &Limits) -> f64 {
    if requested_ms.is_finite() && requested_ms > 0.0 {
        requested_ms.clamp(limits.min_session_timeout_ms, limits.max_session_timeout_ms)
    } else {
        60_000.0
    }
}

/// The server's proof of possession of its private key, signed over the
/// client certificate and nonce (Part 4 §5.6.2).
fn sign_client_nonce(
    security: &Security,
    pki: &Pki,
    channel_cert: &CertInfo,
    client_nonce: &[u8],
    nonce: &[u8],
) -> Result<Vec<u8>, u32> {
    match security.policy {
        Policy::Ecc(suite) => {
            // Channel-bound (SecureChannelEnhancements): ChannelThumbprint |
            // clientNonce | H(server cert) | H(client cert) | serverNonce.
            // Deprecated policies: client certificate | clientNonce.
            let own = pki.ecc_own(suite.curve).ok_or(status::BAD_INTERNAL_ERROR)?;
            let data = if suite.is_aead() {
                ecc_signature_data(security, client_nonce, &[&own.cert_der, &channel_cert.der], nonce)?
            } else {
                [&channel_cert.der[..], client_nonce].concat()
            };
            own.key.sign(&data).map_err(|_| status::BAD_INTERNAL_ERROR)
        }
        p => {
            let mut data = channel_cert.der.clone();
            data.extend_from_slice(client_nonce);
            p.asym_sign(&pki.key.sign, &data).map_err(|_| status::BAD_INTERNAL_ERROR)
        }
    }
}

fn audit_create_session(ctx: &Ctx, session: &Arc<Session>, client_cert: Option<&[u8]>, timeout: f64) {
    let thumbprint = client_cert.map(|c| crate::pki::hex(&crypto::thumbprint(c)));
    let channel = ctx.channel_id;
    ctx.server.session_event(
        crate::events::types::AUDIT_CREATE_SESSION_EVENT_TYPE,
        session,
        "Session/CreateSession",
        true,
        |e| {
            use crate::events::types::*;
            e.with(CREATE_SECURE_CHANNEL_ID, Variant::string(&channel.to_string()))
                .with(CLIENT_CERTIFICATE, Variant::ByteString(client_cert.map(Into::into)))
                .with(CLIENT_CERTIFICATE_THUMBPRINT, Variant::String(thumbprint.map(Into::into)))
                .with(REVISED_SESSION_TIMEOUT, Variant::Double(timeout))
        },
    );
}

/// Data of a channel-bound ECC signature (SecureChannelEnhancements):
/// ChannelThumbprint | first nonce | certificate hashes | last nonce.
fn ecc_signature_data(security: &Security, first: &[u8], certs: &[&[u8]], last: &[u8]) -> Result<Vec<u8>, u32> {
    let suite = security.policy.ecc().ok_or(status::BAD_INTERNAL_ERROR)?;
    let tp = security.channel_thumbprint.as_deref().ok_or(status::BAD_SECURITY_CHECKS_FAILED)?;
    let mut data = Vec::with_capacity(tp.len() + first.len() + certs.len() * 48 + last.len());
    data.extend_from_slice(tp);
    data.extend_from_slice(first);
    for c in certs {
        data.extend_from_slice(&suite.certificate_hash(c));
    }
    data.extend_from_slice(last);
    Ok(data)
}

/// Security policy protecting a user token: the token policy's own on an
/// unsecured channel (we advertise Basic256Sha256), else the channel's.
fn token_policy(ctx: &Ctx) -> Policy {
    match ctx.security.policy {
        Policy::None => Policy::Basic256Sha256,
        p => p,
    }
}

/// Decrypts a legacy-format secret: `len(u32) | secret | serverNonce` (Part 4 §7.41.2.2).
fn decrypt_secret(ctx: &Ctx, data: &[u8], algorithm: Option<&str>, nonce: &[u8]) -> Result<Vec<u8>, u32> {
    let policy = token_policy(ctx);
    let plain = match algorithm.filter(|a| !a.is_empty()) {
        None => {
            // Clear-text passwords only travel inside an encrypted channel.
            if ctx.security.mode != Mode::SignAndEncrypt {
                return Err(status::BAD_IDENTITY_TOKEN_INVALID);
            }
            return Ok(data.to_vec());
        }
        Some(a) if a == policy.asym_encryption_uri() => {
            let mut out = Vec::new();
            policy
                .asym_decrypt(&ctx.server.pki().key.decrypt, data, &mut out)
                .map_err(|_| status::BAD_IDENTITY_TOKEN_INVALID)?;
            out
        }
        Some(_) => return Err(status::BAD_IDENTITY_TOKEN_INVALID),
    };
    if plain.len() < 4 {
        return Err(status::BAD_IDENTITY_TOKEN_INVALID);
    }
    let len = u32::from_le_bytes(plain[..4].try_into().unwrap()) as usize;
    // The OPC Foundation stack pads the plain text (hiding the password
    // length): bytes after `len` are ignored.
    if len > plain.len() - 4 || len < nonce.len() {
        return Err(status::BAD_IDENTITY_TOKEN_INVALID);
    }
    let (secret, tail) = plain[4..4 + len].split_at(len - nonce.len());
    if aws_lc_rs::constant_time::verify_slices_are_equal(tail, nonce).is_err() {
        return Err(status::BAD_IDENTITY_TOKEN_INVALID);
    }
    Ok(secret.to_vec())
}

/// ActivateSession, audited (AuditActivateSessionEventType).
pub(super) fn activate_session(ctx: &mut Ctx, h: &RequestHeader, r: &mut Reader, w: &mut Writer) -> SResult {
    let result = activate_session_inner(ctx, h, r, w);
    if let Ok(s) = session(ctx, h, false) {
        let channel = ctx.channel_id.to_string();
        ctx.server.session_event(
            crate::events::types::AUDIT_ACTIVATE_SESSION_EVENT_TYPE,
            &s,
            "Session/ActivateSession",
            result.is_ok(),
            |e| e.with(crate::events::types::ACTIVATE_SECURE_CHANNEL_ID, Variant::string(&channel)),
        );
    }
    result
}

/// The fields of an ActivateSessionRequest the server uses (Part 4 §5.6.3.2).
struct ActivateSessionRequest {
    client_alg: Option<String>,
    client_sig: Vec<u8>,
    token_type: NodeId,
    token_body: Vec<u8>,
    user_alg: Option<String>,
    user_sig: Vec<u8>,
}

impl ActivateSessionRequest {
    fn decode(r: &mut Reader) -> DResult<ActivateSessionRequest> {
        let client_alg = r.str()?.map(str::to_string);
        let client_sig = r.bytes()?.unwrap_or(&[]).to_vec();
        let software_certificates = r.length(1)?.unwrap_or(0);
        for _ in 0..software_certificates {
            r.bytes()?;
            r.bytes()?;
        }
        r.skip_string_array()?; // localeIds
        let (token_type, _enc, body) = r.extension_object_raw()?;
        let token_body = body.to_vec();
        let user_alg = r.str()?.map(str::to_string);
        let user_sig = r.bytes()?.unwrap_or(&[]).to_vec();
        Ok(ActivateSessionRequest { client_alg, client_sig, token_type, token_body, user_alg, user_sig })
    }
}

fn activate_session_inner(ctx: &mut Ctx, h: &RequestHeader, r: &mut Reader, w: &mut Writer) -> SResult {
    let s = session(ctx, h, false)?;
    let req = ActivateSessionRequest::decode(r).map_err(decode_err)?;
    let pki = ctx.server.pki();
    let nonce = s.server_nonce.lock().unwrap_or_else(|e| e.into_inner()).clone();

    // The session may only move to a channel with the same security and certificate.
    let same_cert =
        s.security.client_cert.as_ref().map(|c| &c.der) == ctx.security.client_cert.as_ref().map(|c| &c.der);
    if s.security.policy != ctx.security.policy || s.security.mode != ctx.security.mode || !same_cert {
        return Err(status::BAD_SECURITY_CHECKS_FAILED);
    }
    verify_client_signature(ctx, pki, &s, &req, &nonce)?;
    let (access, identity) = authenticate(ctx, pki, &s, &req, &nonce)?;
    bind(ctx, &s, access, identity);

    let mut nonce = vec![0u8; crypto::NONCE_LEN];
    random_bytes(&mut nonce);
    *s.server_nonce.lock().unwrap_or_else(|e| e.into_inner()) = nonce.clone();
    begin(w, ids::ACTIVATE_SESSION_RESPONSE, h);
    write_ecdh_key(ctx, h, &s, w)?;
    w.bytes(Some(&nonce));
    w.empty_array(); // results
    w.empty_array(); // diagnosticInfos
    Ok(())
}

/// Proof of possession of the client certificate's private key, signed
/// over the server certificate and nonce (over HTTPS, the TLS handshake
/// proved it).
fn verify_client_signature(ctx: &Ctx, pki: &Pki, s: &Session, req: &ActivateSessionRequest, nonce: &[u8]) -> SResult {
    let Some(cert) = ctx.security.client_cert.as_ref().filter(|_| !ctx.security.https) else { return Ok(()) };
    let ok = match ctx.security.policy {
        // Channel-bound (deprecated policies: server certificate |
        // serverNonce); the algorithm field is ignored.
        Policy::Ecc(suite) => {
            let own = &pki.ecc_own(suite.curve).ok_or(status::BAD_INTERNAL_ERROR)?.cert_der;
            let data = if suite.is_aead() {
                ecc_signature_data(ctx.security, nonce, &[own, own, &cert.der], &s.client_nonce)?
            } else {
                [&own[..], nonce].concat()
            };
            suite.verify(&cert.rsa_public_key, &data, &req.client_sig).is_ok()
        }
        policy => {
            let mut data = pki.cert_der.clone();
            data.extend_from_slice(nonce);
            req.client_alg.as_deref() == Some(policy.asym_signature_uri())
                && policy.asym_verify(&cert.rsa_public_key, &data, &req.client_sig).is_ok()
        }
    };
    if ok {
        Ok(())
    } else {
        Err(BAD_APPLICATION_SIGNATURE_INVALID)
    }
}

/// Checks the user identity token: the user's rights and a name for the
/// diagnostics (`anonymous`, `user:<name>`, `x509:<thumbprint>`).
fn authenticate(
    ctx: &Ctx,
    pki: &Pki,
    s: &Session,
    req: &ActivateSessionRequest,
    nonce: &[u8],
) -> Result<(Access, Arc<str>), u32> {
    let body = &mut Reader::new(&req.token_body);
    match req.token_type.as_ns0() {
        Some(0) | Some(ids::ANONYMOUS_IDENTITY_TOKEN_ENCODING) => {
            Ok((ctx.server.config.anonymous.ok_or(status::BAD_IDENTITY_TOKEN_REJECTED)?, Arc::from("anonymous")))
        }
        Some(ids::USERNAME_IDENTITY_TOKEN_ENCODING) => user_name_login(ctx, s, body, nonce),
        Some(ids::X509_IDENTITY_TOKEN_ENCODING) => x509_login(ctx, pki, s, req, body, nonce),
        _ => Err(status::BAD_IDENTITY_TOKEN_INVALID),
    }
}

/// UserNameIdentityToken: the password is encrypted for the server.
fn user_name_login(ctx: &Ctx, s: &Session, body: &mut Reader, nonce: &[u8]) -> Result<(Access, Arc<str>), u32> {
    let invalid = |_| status::BAD_IDENTITY_TOKEN_INVALID;
    let policy_id = body.str().map_err(invalid)?;
    let user = body.str().map_err(invalid)?.unwrap_or("").to_string();
    let password = body.bytes().map_err(invalid)?.unwrap_or(&[]).to_vec();
    let alg = body.str().map_err(invalid)?.map(str::to_string);
    if policy_id != Some(USERNAME_POLICY_ID) || ctx.server.users.is_empty() {
        return Err(status::BAD_IDENTITY_TOKEN_INVALID);
    }
    let password = if ctx.security.policy.is_ecc() {
        // Always an EccEncryptedSecret (the algorithm field is empty).
        decrypt_ecc_secret(ctx, s, &password, nonce)?
    } else {
        decrypt_secret(ctx, &password, alg.as_deref(), nonce)?
    };
    match ctx.server.users.authenticate(&user, &password) {
        Some(a) => Ok((a, Arc::from(format!("user:{user}")))),
        None => {
            crate::log!("login failed for user '{user}'");
            Err(status::BAD_USER_ACCESS_DENIED)
        }
    }
}

/// X509IdentityToken: a trusted user certificate, and a signature with its
/// private key over the server certificate and nonce.
fn x509_login(
    ctx: &Ctx,
    pki: &Pki,
    s: &Session,
    req: &ActivateSessionRequest,
    body: &mut Reader,
    nonce: &[u8],
) -> Result<(Access, Arc<str>), u32> {
    let invalid = |_| status::BAD_IDENTITY_TOKEN_INVALID;
    let policy_id = body.str().map_err(invalid)?;
    let cert = body.bytes().map_err(invalid)?.unwrap_or(&[]).to_vec();
    if policy_id != Some(CERTIFICATE_POLICY_ID) {
        return Err(status::BAD_IDENTITY_TOKEN_INVALID);
    }
    let info = pki.validate_user(&cert).map_err(|code| {
        crate::log!("user certificate rejected (0x{code:08X})");
        status::BAD_IDENTITY_TOKEN_REJECTED
    })?;
    let ok = match token_policy(ctx) {
        // Channel-bound, signed with a user key on the same curve.
        Policy::Ecc(suite) => {
            let own = &pki.ecc_own(suite.curve).ok_or(status::BAD_INTERNAL_ERROR)?.cert_der;
            let client = &ctx.security.client_cert.as_ref().ok_or(status::BAD_SECURITY_CHECKS_FAILED)?.der;
            let data = if suite.is_aead() {
                ecc_signature_data(ctx.security, nonce, &[own, own, client, client], &s.client_nonce)?
            } else {
                [&own[..], nonce].concat()
            };
            info.curve == Some(suite.curve) && suite.verify(&info.rsa_public_key, &data, &req.user_sig).is_ok()
        }
        policy => {
            let mut data = pki.cert_der.clone();
            data.extend_from_slice(nonce);
            req.user_alg.as_deref() == Some(policy.asym_signature_uri())
                && policy.asym_verify(&info.rsa_public_key, &data, &req.user_sig).is_ok()
        }
    };
    if !ok {
        return Err(BAD_USER_SIGNATURE_INVALID);
    }
    let thumb: String = info.thumbprint.iter().map(|b| format!("{b:02x}")).collect();
    Ok((ctx.server.config.x509_users, Arc::from(format!("x509:{thumb}"))))
}

/// Activates the session for `identity` on the calling channel (Part 4 §5.6.3).
fn bind(ctx: &mut Ctx, s: &Arc<Session>, access: Access, identity: Arc<str>) {
    s.channel_id.store(ctx.channel_id, Ordering::Release);
    s.can_write.store(access.can_write(), Ordering::Release);
    {
        let mut history = s.diag.identities.lock().unwrap_or_else(|e| e.into_inner());
        if history.len() < 16 && history.last() != Some(&identity) {
            history.push(identity.clone());
        }
    }
    *s.identity.lock().unwrap_or_else(|e| e.into_inner()) = identity;
    s.activated.store(true, Ordering::Release);
    if !s.subs.lock().unwrap_or_else(|e| e.into_inner()).is_idle() {
        // The subscriptions follow the session to this channel.
        ctx.conn.drive(s);
    }
}

pub(super) fn close_session(ctx: &mut Ctx, h: &RequestHeader, r: &mut Reader, w: &mut Writer) -> SResult {
    let s = session(ctx, h, false)?;
    let delete_subscriptions = r.bool().map_err(decode_err)?;
    if s.channel_id.load(Ordering::Acquire) != ctx.channel_id {
        return Err(status::BAD_SECURE_CHANNEL_ID_INVALID);
    }
    ctx.server.remove_session(&s.token);
    let subs = std::mem::take(&mut s.subs.lock().unwrap_or_else(|e| e.into_inner()).subs);
    if !delete_subscriptions && !subs.is_empty() {
        // Kept for TransferSubscriptions until their lifetime ends (Part 4 §5.6.4).
        let identity = s.identity.lock().unwrap_or_else(|e| e.into_inner()).clone();
        ctx.server.orphan(identity, subs);
    }
    *ctx.session = None;
    crate::log!("session '{}' ({}) closed", s.name, s.id);
    ctx.server.session_event(crate::events::types::AUDIT_SESSION_EVENT_TYPE, &s, "Session/CloseSession", true, |e| e);
    begin(w, ids::CLOSE_SESSION_RESPONSE, h);
    Ok(())
}
