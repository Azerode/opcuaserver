//! Session services (Part 4 §5.6), step 6: CreateSession, ActivateSession
//! and CloseSession. Step 11 adds the signatures, step 12 the user names.

use super::discovery::{write_endpoints, ANONYMOUS_POLICY, USERNAME_POLICY};
use super::{begin, service_fault, Reply, RequestHeader};
use crate::channel::Mode;
use crate::codec::{Reader, Writer};
use crate::connection::Connection;
use crate::crypto::{self, NONCE_LEN};
use crate::server::Access;
use crate::session::{Session, MAX_SESSIONS};
use crate::types::{ids, status, ExtensionObject, NodeId};
use std::collections::VecDeque;
use std::sync::atomic::Ordering;

/// A fresh random nonce.
fn nonce() -> Vec<u8> {
    let mut n = vec![0u8; NONCE_LEN];
    crypto::random_bytes(&mut n);
    n
}

/// CreateSession: a new, not yet activated session.
pub fn create_session(
    conn: &mut Connection,
    r: &mut Reader,
    hdr: &RequestHeader,
    w: &mut Writer,
) -> Result<Reply, u32> {
    // ApplicationDescription of the client.
    r.str()?;
    r.str()?;
    r.localized_text()?;
    r.u32()?;
    r.str()?;
    r.str()?;
    r.array(4, |r| r.str().map(|_| ()))?;
    let _server_uri = r.str()?;
    let _endpoint_url = r.str()?;
    let name = r.string()?;
    let client_nonce = r.bytes()?.unwrap_or(&[]).to_vec();
    let client_cert = r.bytes()?.map(<[u8]>::to_vec);
    let timeout = r.f64()?;
    let _max_response_size = r.u32()?;

    if conn.sessions.len() >= MAX_SESSIONS {
        return Err(status::BAD_TOO_MANY_SESSIONS);
    }
    let secure = conn.channel.as_ref().is_some_and(|c| c.security.is_some());
    if secure && client_nonce.len() < NONCE_LEN {
        return Err(status::BAD_SECURITY_CHECKS_FAILED);
    }

    let number = conn.server.next_session_id.fetch_add(1, Ordering::Relaxed);
    let mut token = [0u8; 16];
    crypto::random_bytes(&mut token);
    let session = Session {
        id: NodeId::Numeric(1, number),
        token: NodeId::Guid(1, token),
        name,
        activated: false,
        nonce: nonce(),
        client_cert: client_cert.clone(),
        access: Access::ReadOnly,
        continuation_points: Vec::new(),
        subscriptions: Vec::new(),
        publish_queue: VecDeque::new(),
    };

    begin(w, ids::CREATE_SESSION_RESPONSE, hdr);
    w.node_id(&session.id);
    w.node_id(&session.token);
    w.f64(timeout.clamp(10_000.0, 3_600_000.0));
    w.bytes(Some(&session.nonce));
    let key = conn.server.key.as_ref().filter(|_| secure);
    w.bytes(key.map(|k| k.cert.as_slice()));
    write_endpoints(w, &conn.server);
    w.i32(0); // server software certificates

    // Step 11: we prove we own our certificate by signing the client's
    // certificate and nonce.
    match key {
        Some(key) => {
            let data = [client_cert.as_deref().unwrap_or(&[]), &client_nonce].concat();
            w.string(crypto::RSA_SHA256);
            w.bytes(Some(&key.sign(&data)));
        }
        None => {
            w.str(None);
            w.bytes(None);
        }
    }
    w.u32(0); // max request message size: no limit beyond the buffer
    conn.sessions.push(session);
    Ok(Reply::Now)
}

/// ActivateSession: checks the client's signature (step 11) and the user
/// identity (step 12), then activates the session with a new nonce.
pub fn activate_session(
    conn: &mut Connection,
    r: &mut Reader,
    hdr: &RequestHeader,
    w: &mut Writer,
) -> Result<Reply, u32> {
    let s = conn.session(&hdr.auth_token)?;
    let _algorithm = r.str()?;
    let signature = r.bytes()?.unwrap_or(&[]).to_vec();
    r.array(8, |r| {
        r.bytes()?;
        r.bytes().map(|_| ())
    })?;
    r.array(4, |r| r.str().map(|_| ()))?;
    let token = r.extension_object()?;
    // userTokenSignature (only for X.509 identity tokens, which we do not accept).

    check_client_signature(conn, s, &signature)?;
    let access = check_identity(conn, s, &token)?;

    let session = &mut conn.sessions[s];
    session.activated = true;
    session.access = access;
    session.nonce = nonce();
    begin(w, ids::ACTIVATE_SESSION_RESPONSE, hdr);
    w.bytes(Some(&session.nonce));
    w.i32(0); // results (one per software certificate)
    w.i32(0); // diagnostic infos
    Ok(Reply::Now)
}

/// Step 11: on a secured channel the client signs our certificate and the
/// nonce we gave it, with the key of its certificate.
fn check_client_signature(conn: &Connection, s: usize, signature: &[u8]) -> Result<(), u32> {
    let Some(sec) = conn.channel.as_ref().and_then(|c| c.security.as_ref()) else { return Ok(()) };
    let key = conn.server.key.as_ref().unwrap();
    let session = &conn.sessions[s];
    if session.client_cert.as_deref() != Some(&sec.client.der[..]) {
        return Err(status::BAD_SECURITY_CHECKS_FAILED);
    }
    let data = [&key.cert[..], &session.nonce].concat();
    sec.client.verify(&data, signature).map_err(|_| status::BAD_APPLICATION_SIGNATURE_INVALID)
}

/// Checks the user identity token and returns the user's rights.
fn check_identity(conn: &Connection, s: usize, token: &ExtensionObject) -> Result<Access, u32> {
    let config = &conn.server.config;
    let mut r = Reader::new(&token.body);
    match token.type_id.as_ns0() {
        Some(ids::ANONYMOUS_IDENTITY_TOKEN_ENCODING) => {
            let policy = r.str()?;
            match config.anonymous {
                Some(access) if policy == Some(ANONYMOUS_POLICY) => Ok(access),
                _ => Err(status::BAD_IDENTITY_TOKEN_REJECTED),
            }
        }
        // Step 12.
        Some(ids::USERNAME_IDENTITY_TOKEN_ENCODING) => {
            let policy = r.str()?;
            let name = r.string()?;
            let secret = r.bytes()?.unwrap_or(&[]);
            let algorithm = r.str()?.unwrap_or("");
            if policy != Some(USERNAME_POLICY) {
                return Err(status::BAD_IDENTITY_TOKEN_REJECTED);
            }
            let password = password(conn, s, secret, algorithm)?;
            config
                .users
                .iter()
                .find(|u| u.name == name && u.password.as_bytes() == password.as_slice())
                .map(|u| u.access)
                .ok_or(status::BAD_USER_ACCESS_DENIED)
        }
        _ => Err(status::BAD_IDENTITY_TOKEN_INVALID),
    }
}

/// Step 12: the password of a UserNameIdentityToken. Encrypted with our
/// certificate (RSA-OAEP): length (4 bytes), password, then the session
/// nonce. In clear text only inside a channel that encrypts.
fn password(conn: &Connection, s: usize, secret: &[u8], algorithm: &str) -> Result<Vec<u8>, u32> {
    let mode = conn.channel.as_ref().and_then(|c| c.security.as_ref()).map(|sec| sec.mode);
    match algorithm {
        "" if mode == Some(Mode::SignAndEncrypt) => Ok(secret.to_vec()),
        "" => Err(status::BAD_IDENTITY_TOKEN_REJECTED),
        crypto::RSA_OAEP => {
            let key = conn.server.key.as_ref().ok_or(status::BAD_IDENTITY_TOKEN_REJECTED)?;
            let plain = key.decrypt(secret).map_err(|_| status::BAD_IDENTITY_TOKEN_INVALID)?;
            let mut r = Reader::new(&plain);
            let len = r.u32()? as usize;
            let rest = r.take(len)?;
            let nonce = &conn.sessions[s].nonce;
            let pw_len = len.checked_sub(nonce.len()).ok_or(status::BAD_IDENTITY_TOKEN_INVALID)?;
            if &rest[pw_len..] != nonce.as_slice() {
                return Err(status::BAD_IDENTITY_TOKEN_INVALID);
            }
            Ok(rest[..pw_len].to_vec())
        }
        _ => Err(status::BAD_IDENTITY_TOKEN_INVALID),
    }
}

/// CloseSession: forgets the session. Its waiting Publish requests are
/// answered with Bad_SessionClosed.
pub fn close_session(conn: &mut Connection, r: &mut Reader, hdr: &RequestHeader, w: &mut Writer) -> Result<Reply, u32> {
    let s = conn.session(&hdr.auth_token)?;
    let _delete_subscriptions = r.bool()?;
    let session = conn.sessions.remove(s);
    for p in session.publish_queue {
        let _ = conn.send_response(p.request_id, &service_fault(p.handle, status::BAD_SESSION_CLOSED));
    }
    begin(w, ids::CLOSE_SESSION_RESPONSE, hdr);
    Ok(Reply::Now)
}
