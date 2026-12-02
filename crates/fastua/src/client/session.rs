//! CreateSession and ActivateSession, with their signatures and the ECC
//! user token secret.

use super::secure::Secure;
use super::{invalid, service_result, Client};
use crate::codec::{Reader, Writer};
use crate::crypto::{Mode, Policy};
use crate::ecc;
use crate::types::{ids, now_ticks, NodeId};
use std::io;

/// EndpointDescription: (security policy URI, security mode, user token
/// policies as (policyId, token type)).
pub(super) type Endpoint = (String, i32, Vec<(String, i32)>);

/// Reads one EndpointDescription.
pub(super) fn read_endpoint(r: &mut Reader) -> crate::codec::DResult<Endpoint> {
    r.str()?;
    r.str()?;
    r.str()?;
    r.localized_text()?;
    r.i32()?;
    r.str()?;
    r.str()?;
    r.skip_string_array()?;
    r.bytes()?;
    let mode = r.u32()? as i32;
    let policy = r.str()?.unwrap_or("").to_string();
    let tokens = r.array(0, |r| {
        let id = r.str()?.unwrap_or("").to_string();
        let kind = r.i32()?;
        r.str()?;
        r.str()?;
        r.str()?;
        Ok((id, kind))
    })?;
    r.str()?;
    r.u8()?;
    Ok((policy, mode, tokens))
}

/// Skips a ResponseHeader; returns the ECDHKey (public key, signature) of its
/// AdditionalHeader, if any.
#[allow(clippy::type_complexity)]
pub(super) fn response_ecdh_key(r: &mut Reader) -> crate::codec::DResult<Option<(Vec<u8>, Vec<u8>)>> {
    r.i64()?;
    r.u32()?;
    r.u32()?;
    r.diagnostic_info()?;
    r.skip_string_array()?;
    let (ty, _, body) = r.extension_object_raw()?;
    if ty.as_ns0() != Some(ids::ADDITIONAL_PARAMETERS_ENCODING) {
        return Ok(None);
    }
    let mut p = Reader::new(body);
    let n = p.length(1)?.unwrap_or(0);
    for _ in 0..n {
        let (_, name) = p.qualified_name_ref()?;
        if name == Some("ECDHKey") {
            p.u8()?; // Variant ExtensionObject
            let (_, _, key) = p.extension_object_raw()?;
            let mut k = Reader::new(key);
            let public = k.bytes()?.unwrap_or(&[]).to_vec();
            let sig = k.bytes()?.unwrap_or(&[]).to_vec();
            return Ok(Some((public, sig)));
        }
        p.variant()?;
    }
    Ok(None)
}

/// A fresh client nonce for OpenSecureChannel (ECC: the public half of an
/// ephemeral key, returned with it).
pub(super) fn client_nonce(policy: Policy) -> io::Result<(Vec<u8>, Option<ecc::Ephemeral>)> {
    let mut nonce = vec![0u8; policy.nonce_len()];
    crate::server::random_bytes(&mut nonce);
    let eph = match policy.ecc() {
        Some(s) => {
            let e = ecc::Ephemeral::generate(s).map_err(|_| invalid("key generation"))?;
            nonce.copy_from_slice(&e.public);
            Some(e)
        }
        None => None,
    };
    Ok((nonce, eph))
}

/// Encodes the CreateSession request body (after the request header).
fn write_create_session(w: &mut Writer, name: &str, client_nonce: &[u8], cert: Option<&[u8]>) {
    w.string("urn:fastua:test-client");
    w.str(None);
    w.text("test client");
    w.i32(1);
    w.str(None);
    w.str(None);
    w.null_array();
    w.str(None);
    w.str(None);
    w.string(name);
    w.bytes(Some(client_nonce));
    w.bytes(cert);
    w.f64(60_000.0);
    w.u32(0);
}

/// PolicyId of the user token of `kind` (0 anonymous, 1 user name) the server
/// offers, preferring our own endpoint (`policy_uri`, `mode`); `default` if none.
fn token_policy(endpoints: &[Endpoint], policy_uri: &str, mode: i32, kind: i32, default: &str) -> String {
    let ours = endpoints.iter().filter(|e| e.0 == policy_uri && e.1 == mode);
    ours.chain(endpoints.iter())
        .flat_map(|e| e.2.iter())
        .find(|t| t.1 == kind)
        .map_or_else(|| default.to_string(), |t| t.0.clone())
}

/// What ActivateSession needs from the CreateSessionResponse.
pub(super) struct CreateSessionReply {
    /// The ephemeral key the server offers for the user token secret
    /// (public key, signature).
    pub(super) server_key: Option<(Vec<u8>, Vec<u8>)>,
    pub(super) token: NodeId,
    pub(super) server_nonce: Vec<u8>,
    pub(super) anonymous_policy: String,
    pub(super) username_policy: String,
    /// ECC channels only (empty otherwise).
    pub(super) server_signature: Vec<u8>,
}

/// Checks the server signature (ECC) and signs for ActivateSession:
/// (algorithm, signature), or `None` without security.
pub(super) fn session_signature(
    sec: &Secure,
    client_nonce: &[u8],
    reply: &CreateSessionReply,
) -> io::Result<Option<(Option<&'static str>, Vec<u8>)>> {
    let server_nonce = &reply.server_nonce;
    Ok(match sec.policy.ecc() {
        Some(suite) if !suite.is_aead() => {
            // Deprecated policies: the RSA-style data, no algorithm.
            suite
                .verify(&sec.server.rsa_public_key, &[&sec.cert[..], client_nonce].concat(), &reply.server_signature)
                .map_err(|_| invalid("server signature invalid"))?;
            let data = [&sec.server.der[..], server_nonce].concat();
            Some((None, sec.ecc().sign(&data).map_err(|_| invalid("signing failed"))?))
        }
        Some(suite) => {
            // Channel-bound signatures (SecureChannelEnhancements).
            let bound = |first: &[u8], certs: &[&[u8]], last: &[u8]| {
                let mut d = sec.thumbprint.clone();
                d.extend_from_slice(first);
                for c in certs {
                    d.extend_from_slice(&suite.certificate_hash(c));
                }
                d.extend_from_slice(last);
                d
            };
            let data = bound(client_nonce, &[&sec.server.der, &sec.cert], server_nonce);
            suite
                .verify(&sec.server.rsa_public_key, &data, &reply.server_signature)
                .map_err(|_| invalid("server signature invalid"))?;
            let data = bound(server_nonce, &[&sec.server.der, &sec.server.der, &sec.cert], client_nonce);
            Some((None, sec.ecc().sign(&data).map_err(|_| invalid("signing failed"))?))
        }
        None if sec.policy != Policy::None => {
            let mut data = sec.server.der.clone();
            data.extend_from_slice(server_nonce);
            let sig = sec.policy.asym_sign(&sec.rsa().sign, &data).map_err(|_| invalid("signing failed"))?;
            Some((Some(sec.policy.asym_signature_uri()), sig))
        }
        None => None,
    })
}

/// EccEncryptedSecret of `secret` for the server's ephemeral key `receiver`
/// (Part 4 §7.41.2.3).
pub(super) fn ecc_secret(
    suite: ecc::Suite,
    sec: &Secure,
    receiver: &[u8],
    nonce: &[u8],
    secret: &[u8],
) -> io::Result<Vec<u8>> {
    let e = |_| invalid("EccEncryptedSecret");
    let eph = ecc::Ephemeral::generate(suite).map_err(e)?;
    let sender = eph.public.clone();
    let mut plain = Vec::new();
    {
        let mut w = Writer::new(&mut plain);
        w.bytes(Some(nonce));
        w.bytes(Some(secret));
    }
    let m = (plain.len() + 2) % 16;
    let mut pad = if m == 0 { 0 } else { 16 - m };
    if pad + secret.len() < 16 {
        pad += 16;
    }
    plain.extend(std::iter::repeat_n(pad as u8, pad));
    plain.extend_from_slice(&(pad as u16).to_le_bytes());
    let mut out = Vec::new();
    let mut w = Writer::new(&mut out);
    w.node_id(&NodeId::ns0(ids::ECC_ENCRYPTED_SECRET));
    w.u8(1);
    w.u32(0); // patched
    w.string(suite.uri());
    w.bytes(Some(&sec.cert));
    w.i64(now_ticks());
    w.u16((8 + sender.len() + receiver.len()) as u16);
    w.bytes(Some(&sender));
    w.bytes(Some(receiver));
    let payload_at = w.len();
    let tag_len = if suite.is_aead() { ecc::TAG_LEN } else { 0 };
    let len = (payload_at + plain.len() + tag_len + suite.signature_len() - 9) as u32;
    w.patch_u32(5, len);
    if suite.is_aead() {
        let keys = eph.secret_keys(suite, receiver, &sender, receiver).map_err(e)?;
        let tag = keys.seal(0, 0, &out, &mut plain).map_err(e)?;
        out.extend_from_slice(&plain);
        out.extend_from_slice(&tag);
    } else {
        eph.secret_cbc(suite, receiver, &sender, receiver).map_err(e)?.encrypt(&mut plain).map_err(e)?;
        out.extend_from_slice(&plain);
    }
    let sig = sec.ecc().sign(&out).map_err(e)?;
    out.extend_from_slice(&sig);
    Ok(out)
}

impl Client {
    /// CreateSession + ActivateSession (anonymous).
    pub fn create_session(&mut self, name: &str) -> io::Result<()> {
        self.create_session_as(name, None)
    }

    /// CreateSession + ActivateSession with a user name and password (ECC
    /// channels: an EccEncryptedSecret; others: clear text, SignAndEncrypt
    /// only), or anonymous.
    pub fn create_session_as(&mut self, name: &str, user: Option<(&str, &str)>) -> io::Result<()> {
        let ecc_suite = self.sec.as_ref().and_then(|s| s.policy.ecc());
        self.ecdh = if user.is_some() { ecc_suite.map(|s| s.uri()) } else { None };
        let mut client_nonce = [0u8; 32];
        crate::server::random_bytes(&mut client_nonce);
        let reply = self.send_create_session(name, &client_nonce)?;
        let signature = match &self.sec {
            Some(sec) => session_signature(sec, &client_nonce, &reply)?,
            None => None,
        };
        self.auth_token = reply.token.clone();
        let token_data = match (user, ecc_suite) {
            (None, _) => None,
            (Some((u, p)), None) => Some((u.to_string(), p.as_bytes().to_vec())),
            (Some((u, p)), Some(suite)) => {
                let (public, sig) = reply.server_key.as_ref().ok_or_else(|| invalid("no ECDHKey from the server"))?;
                let sec = self.sec.as_ref().unwrap();
                suite.verify(&sec.server.rsa_public_key, public, sig).map_err(|_| invalid("ECDHKey signature"))?;
                Some((u.to_string(), ecc_secret(suite, sec, public, &reply.server_nonce, p.as_bytes())?))
            }
        };
        let res = self.send_activate_session(&reply, signature, token_data);
        self.ecdh = None;
        res
    }

    /// Sends CreateSession and decodes its response.
    pub(super) fn send_create_session(&mut self, name: &str, client_nonce: &[u8]) -> io::Result<CreateSessionReply> {
        let cert = match &self.sec {
            Some(s) => Some(s.cert.clone()),
            None => self.https.as_ref().and_then(|h| h.cert.clone()),
        };
        let (ty, body) =
            self.call(ids::CREATE_SESSION_REQUEST, |w| write_create_session(w, name, client_nonce, cert.as_deref()))?;
        if ty != ids::CREATE_SESSION_RESPONSE {
            return Err(invalid(&format!("CreateSession failed: {:08X}", service_result(body))));
        }
        let body = body.to_vec();
        let mut r = Reader::new(&body);
        let server_key = response_ecdh_key(&mut r).map_err(|_| invalid("bad header"))?;
        let _session_id = r.node_id().map_err(|_| invalid("bad session id"))?;
        let token = r.node_id().map_err(|_| invalid("bad token"))?;
        r.f64().map_err(|_| invalid("bad timeout"))?;
        let server_nonce = r.bytes().map_err(|_| invalid("bad nonce"))?.unwrap_or(&[]).to_vec();
        r.bytes().map_err(|_| invalid("bad certificate"))?;
        // PolicyIds of the anonymous and user name tokens the server offers on
        // our endpoint (they are server-defined strings).
        let (policy_uri, mode) = match &self.sec {
            Some(s) => (s.policy.uri(), s.mode as i32),
            None => (Policy::None.uri(), Mode::None as i32),
        };
        let endpoints = r.array(0, |r| read_endpoint(r)).map_err(|_| invalid("bad endpoints"))?;
        let anonymous_policy = token_policy(&endpoints, policy_uri, mode, 0, "anonymous");
        let username_policy = token_policy(&endpoints, policy_uri, mode, 1, crate::server::USERNAME_POLICY_ID);
        // The server signature is only checked on ECC channels.
        let server_signature = if self.sec.as_ref().is_some_and(|s| s.policy.is_ecc()) {
            r.array(0, |r| r.bytes().map(|_| ())).map_err(|_| invalid("bad software certificates"))?;
            r.str().map_err(|_| invalid("bad signature"))?;
            r.bytes().map_err(|_| invalid("bad signature"))?.unwrap_or(&[]).to_vec()
        } else {
            Vec::new()
        };
        Ok(CreateSessionReply { server_key, token, server_nonce, anonymous_policy, username_policy, server_signature })
    }

    /// Sends ActivateSession with the client signature and the identity
    /// token (anonymous, or a user name and its secret).
    pub(super) fn send_activate_session(
        &mut self,
        reply: &CreateSessionReply,
        signature: Option<(Option<&'static str>, Vec<u8>)>,
        token_data: Option<(String, Vec<u8>)>,
    ) -> io::Result<()> {
        let (ty, body) = self.call(ids::ACTIVATE_SESSION_REQUEST, |w| {
            match &signature {
                Some((alg, sig)) => {
                    w.str(*alg);
                    w.bytes(Some(sig));
                }
                None => {
                    w.str(None);
                    w.bytes(None);
                }
            }
            w.empty_array();
            w.empty_array();
            match &token_data {
                None => {
                    let at = w.begin_extension_object(ids::ANONYMOUS_IDENTITY_TOKEN_ENCODING);
                    w.string(&reply.anonymous_policy);
                    w.end_extension_object(at);
                }
                Some((user, secret)) => {
                    let at = w.begin_extension_object(ids::USERNAME_IDENTITY_TOKEN_ENCODING);
                    w.string(&reply.username_policy);
                    w.string(user);
                    w.bytes(Some(secret));
                    w.str(None);
                    w.end_extension_object(at);
                }
            }
            w.str(None);
            w.bytes(None);
        })?;
        if ty != ids::ACTIVATE_SESSION_RESPONSE {
            return Err(invalid(&format!("ActivateSession failed: {:08X}", service_result(body))));
        }
        Ok(())
    }
}
