//! The secure channel (Part 6 §6.7): OpenSecureChannel, the framing of
//! every request and response, sequence numbers (step 4), and their
//! protection with Basic256Sha256 (step 11).

use crate::codec::{Reader, Writer};
use crate::connection::Connection;
use crate::crypto::{self, ChannelKeys, PeerCert, AES_BLOCK, NONCE_LEN, OAEP_OVERHEAD, SIGNATURE_LEN};
use crate::services::{self, write_response_header};
use crate::transport::{Fatal, Frame};
use crate::types::{ids, now, status, NodeId};
use std::io::Write;
use std::sync::atomic::Ordering;

/// MessageSecurityMode (Part 4 §7.20).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
    None = 1,
    Sign = 2,
    SignAndEncrypt = 3,
}

impl Mode {
    pub fn from_u32(v: u32) -> Option<Mode> {
        match v {
            1 => Some(Mode::None),
            2 => Some(Mode::Sign),
            3 => Some(Mode::SignAndEncrypt),
            _ => None,
        }
    }
}

/// Bytes of a MSG chunk before its sequence header: message header (8),
/// secure channel id, token id.
const SYM_HEADER_LEN: usize = 16;

/// Shortest and longest token lifetime we grant, in milliseconds.
const MIN_LIFETIME: u32 = 10_000;
const MAX_LIFETIME: u32 = 3_600_000;

/// What protects a secured channel (step 11).
pub struct Security {
    pub mode: Mode,
    pub client: PeerCert,
    pub keys: ChannelKeys,
}

/// One secure channel.
pub struct Channel {
    pub id: u32,
    pub token_id: u32,
    /// Sequence number of the next chunk we send.
    pub send_seq: u32,
    /// Sequence number of the last chunk received.
    pub last_recv_seq: u32,
    /// `None` for SecurityPolicy None.
    pub security: Option<Security>,
}

/// The fields of an OpenSecureChannelRequest after its request header.
struct OpenRequest {
    request_type: u32,
    mode: u32,
    client_nonce: Vec<u8>,
    lifetime: u32,
}

impl Connection {
    /// OPN: opens the channel (request type 0, Issue) or renews its token
    /// (1, Renew), then answers.
    pub fn open_channel(&mut self, frame: &Frame) -> Result<(), Fatal> {
        if frame.chunk != b'F' {
            return Err(Fatal::Protocol(status::BAD_TCP_MESSAGE_TYPE_INVALID, "chunked OpenSecureChannel"));
        }
        let mut r = Reader::new(&frame.body);
        let channel_id = r.u32()?;
        let policy = r.string()?;
        let sender_cert = r.bytes()?.map(<[u8]>::to_vec);
        let receiver_thumbprint = r.bytes()?.map(<[u8]>::to_vec);
        let asym_end = r.position();

        // Step 11: a secured OPN is encrypted with our key and signed with
        // the client's.
        let (plain, client) = match policy.as_str() {
            crypto::POLICY_NONE => (frame.body[asym_end..].to_vec(), None),
            crypto::POLICY_BASIC256SHA256 if self.server.key.is_some() => {
                let cert = sender_cert.ok_or(Fatal::Protocol(status::BAD_SECURITY_CHECKS_FAILED, "no certificate"))?;
                let (plain, client) = self.unprotect_open(frame, asym_end, &cert, receiver_thumbprint.as_deref())?;
                (plain, Some(client))
            }
            _ => return Err(Fatal::Protocol(status::BAD_SECURITY_POLICY_REJECTED, "security policy not supported")),
        };

        let mut r = Reader::new(&plain);
        let seq = r.u32()?;
        let request_id = r.u32()?;
        if r.node_id()?.as_ns0() != Some(ids::OPEN_SECURE_CHANNEL_REQUEST) {
            return Err(Fatal::Protocol(status::BAD_TCP_MESSAGE_TYPE_INVALID, "OPN without OpenSecureChannelRequest"));
        }
        let hdr = services::read_request_header(&mut r)?;
        let _client_version = r.u32()?;
        let req = OpenRequest {
            request_type: r.u32()?,
            mode: r.u32()?,
            client_nonce: r.bytes()?.unwrap_or(&[]).to_vec(),
            lifetime: r.u32()?,
        };

        let mode = Mode::from_u32(req.mode);
        let mode_ok = match &client {
            None => mode == Some(Mode::None),
            Some(_) => matches!(mode, Some(Mode::Sign | Mode::SignAndEncrypt)) && req.client_nonce.len() == NONCE_LEN,
        };
        if !mode_ok {
            return Err(Fatal::Protocol(status::BAD_SECURITY_MODE_REJECTED, "security mode rejected"));
        }

        let mut server_nonce = Vec::new();
        let security = match client {
            None => None,
            Some(client) => {
                server_nonce = vec![0u8; NONCE_LEN];
                crypto::random_bytes(&mut server_nonce);
                let keys = ChannelKeys::derive(&req.client_nonce, &server_nonce)
                    .map_err(|_| Fatal::Protocol(status::BAD_SECURITY_CHECKS_FAILED, "key derivation"))?;
                Some(Security { mode: mode.unwrap(), client, keys })
            }
        };

        match (req.request_type, &mut self.channel) {
            (0, None) => {
                let id = self.server.next_channel_id.fetch_add(1, Ordering::Relaxed);
                self.channel = Some(Channel { id, token_id: 1, send_seq: 1, last_recv_seq: seq, security });
            }
            (1, Some(ch)) if ch.id == channel_id => {
                ch.token_id += 1;
                ch.last_recv_seq = seq;
                ch.security = security;
            }
            _ => return Err(Fatal::Protocol(status::BAD_SECURE_CHANNEL_ID_INVALID, "bad OpenSecureChannel request")),
        }

        let ch = self.channel.as_mut().unwrap();
        let lifetime = req.lifetime.clamp(MIN_LIFETIME, MAX_LIFETIME);
        let mut body = Vec::new();
        let mut w = Writer::new(&mut body);
        w.u32(ch.send_seq);
        w.u32(request_id);
        w.node_id(&NodeId::ns0(ids::OPEN_SECURE_CHANNEL_RESPONSE));
        write_response_header(&mut w, hdr.handle, status::GOOD);
        w.u32(0); // server protocol version
        w.u32(ch.id);
        w.u32(ch.token_id);
        w.i64(now());
        w.u32(lifetime);
        w.bytes(Some(&server_nonce));
        ch.send_seq = ch.send_seq.wrapping_add(1);

        let chunk = self.protect_open(&policy, body)?;
        self.stream.write_all(&chunk)?;
        Ok(())
    }

    /// MSG: checks the channel, token and sequence number, removes the
    /// protection, then runs the service and sends its response.
    pub fn message(&mut self, frame: &Frame) -> Result<(), Fatal> {
        let Some(ch) = &mut self.channel else {
            return Err(Fatal::Protocol(status::BAD_SECURE_CHANNEL_ID_INVALID, "no secure channel"));
        };
        match frame.chunk {
            b'F' => {}
            b'A' => return Ok(()), // the client gave up on a request
            _ => return Err(Fatal::Protocol(status::BAD_TCP_MESSAGE_TYPE_INVALID, "multi-chunk messages")),
        }
        let mut r = Reader::new(&frame.body);
        if r.u32()? != ch.id {
            return Err(Fatal::Protocol(status::BAD_SECURE_CHANNEL_ID_INVALID, "wrong secure channel id"));
        }
        if r.u32()? != ch.token_id {
            return Err(Fatal::Protocol(status::BAD_SECURE_CHANNEL_TOKEN_UNKNOWN, "wrong token id"));
        }
        let plain = unprotect(ch, frame)?;
        let mut r = Reader::new(&plain);
        let seq = r.u32()?;
        let request_id = r.u32()?;
        if seq != ch.last_recv_seq.wrapping_add(1) {
            return Err(Fatal::Protocol(status::BAD_SEQUENCE_NUMBER_INVALID, "sequence number out of order"));
        }
        ch.last_recv_seq = seq;
        if let Some(response) = services::handle(self, request_id, &plain[8..]) {
            self.send_response(request_id, &response)?;
        }
        Ok(())
    }

    /// Sends one response in a final MSG chunk: header, sequence header,
    /// body, and the protection of the channel.
    pub fn send_response(&mut self, request_id: u32, body: &[u8]) -> std::io::Result<()> {
        let ch = self.channel.as_mut().expect("secure channel");
        let mut chunk = Vec::with_capacity(SYM_HEADER_LEN + 8 + body.len() + 64);
        let mut w = Writer::new(&mut chunk);
        w.raw(b"MSGF");
        w.u32(0); // size, set below
        w.u32(ch.id);
        w.u32(ch.token_id);
        w.u32(ch.send_seq);
        w.u32(request_id);
        w.raw(body);
        ch.send_seq = ch.send_seq.wrapping_add(1);
        protect(ch, &mut chunk);
        self.stream.write_all(&chunk)
    }

    // -----------------------------------------------------------------------
    // Step 11: asymmetric protection of OpenSecureChannel.

    /// Decrypts a secured OPN with our private key and checks the client's
    /// signature. Returns the plain text (sequence header and request) and
    /// the client certificate.
    fn unprotect_open(
        &self,
        frame: &Frame,
        asym_end: usize,
        cert: &[u8],
        thumbprint: Option<&[u8]>,
    ) -> Result<(Vec<u8>, PeerCert), Fatal> {
        let fail = |reason| Fatal::Protocol(status::BAD_SECURITY_CHECKS_FAILED, reason);
        let key = self.server.key.as_ref().unwrap();
        if thumbprint != Some(&key.thumbprint[..]) {
            return Err(Fatal::Protocol(status::BAD_CERTIFICATE_INVALID, "not encrypted for our certificate"));
        }
        let client =
            PeerCert::new(cert).map_err(|_| Fatal::Protocol(status::BAD_CERTIFICATE_INVALID, "bad certificate"))?;
        let mut plain = key.decrypt(&frame.body[asym_end..]).map_err(|_| fail("cannot decrypt"))?;
        let sig_at = plain.len().checked_sub(client.size).ok_or(fail("too short"))?;
        let mut signed = frame_header(b"OPNF", frame.body.len());
        signed.extend_from_slice(&frame.body[..asym_end]);
        signed.extend_from_slice(&plain[..sig_at]);
        client.verify(&signed, &plain[sig_at..]).map_err(|_| fail("bad signature"))?;
        // The padding is sized for our key (the one that encrypted it).
        let end = crypto::strip_padding(&plain[..sig_at], key.size() > 256).ok_or(fail("bad padding"))?;
        plain.truncate(end);
        Ok((plain, client))
    }

    /// Wraps an OPN response: asymmetric security header, then the body,
    /// padded, signed with our key and encrypted with the client's.
    fn protect_open(&self, policy: &str, mut body: Vec<u8>) -> Result<Vec<u8>, Fatal> {
        let ch = self.channel.as_ref().unwrap();
        let mut out = Vec::with_capacity(body.len() + 2048);
        let mut w = Writer::new(&mut out);
        w.raw(b"OPNF");
        w.u32(0);
        w.u32(ch.id);
        w.string(policy);
        let Some(sec) = &ch.security else {
            w.bytes(None);
            w.bytes(None);
            w.raw(&body);
            let len = w.len() as u32;
            w.patch_u32(4, len);
            return Ok(out);
        };
        let key = self.server.key.as_ref().unwrap();
        w.bytes(Some(&key.cert));
        w.bytes(Some(&crypto::thumbprint(&sec.client.der)));
        // Encrypted with the client's key: blocks of (size - 42) bytes in,
        // `size` bytes out; the signature (our key size) is encrypted too.
        let block_in = sec.client.size - OAEP_OVERHEAD;
        let extra = sec.client.size > 256;
        let pad = crypto::padding(body.len(), key.size(), block_in, extra);
        crypto::push_padding(&mut body, pad, extra);
        let encrypted_len = (body.len() + key.size()) / block_in * sec.client.size;
        let len = (w.len() + encrypted_len) as u32;
        w.patch_u32(4, len);
        let mut signed = out.clone();
        signed.extend_from_slice(&body);
        body.extend_from_slice(&key.sign(&signed));
        sec.client
            .encrypt(&body, &mut out)
            .map_err(|_| Fatal::Protocol(status::BAD_SECURITY_CHECKS_FAILED, "encryption failed"))?;
        Ok(out)
    }
}

/// The 8-byte message header of a chunk of `body_len` bytes after it.
fn frame_header(kind: &[u8; 4], body_len: usize) -> Vec<u8> {
    let mut h = kind.to_vec();
    h.extend_from_slice(&((body_len + 8) as u32).to_le_bytes());
    h
}

// ---------------------------------------------------------------------------
// Step 11: symmetric protection of MSG chunks.

/// The sequence header and body of a received MSG chunk: decrypted
/// (SignAndEncrypt), signature checked and removed, padding removed.
fn unprotect(ch: &Channel, frame: &Frame) -> Result<Vec<u8>, Fatal> {
    let Some(sec) = &ch.security else { return Ok(frame.body[8..].to_vec()) };
    let fail = |reason| Fatal::Protocol(status::BAD_SECURITY_CHECKS_FAILED, reason);
    let mut chunk = frame_header(b"MSGF", frame.body.len());
    chunk[3] = frame.chunk;
    chunk.extend_from_slice(&frame.body);
    if sec.mode == Mode::SignAndEncrypt {
        sec.keys.client.decrypt(&mut chunk[SYM_HEADER_LEN..]).map_err(|_| fail("cannot decrypt"))?;
    }
    let sig_at =
        chunk.len().checked_sub(SIGNATURE_LEN).filter(|&n| n >= SYM_HEADER_LEN + 8).ok_or(fail("too short"))?;
    if !sec.keys.client.verify(&chunk[..sig_at], &chunk[sig_at..]) {
        return Err(fail("bad signature"));
    }
    let end = match sec.mode {
        Mode::SignAndEncrypt => {
            SYM_HEADER_LEN + crypto::strip_padding(&chunk[SYM_HEADER_LEN..sig_at], false).ok_or(fail("bad padding"))?
        }
        _ => sig_at,
    };
    Ok(chunk[SYM_HEADER_LEN..end].to_vec())
}

/// Finishes a MSG chunk built in `chunk` (header with a zero size, then the
/// sequence header and the body): padding, size, signature, encryption.
fn protect(ch: &Channel, chunk: &mut Vec<u8>) {
    let Some(sec) = &ch.security else {
        let len = chunk.len() as u32;
        chunk[4..8].copy_from_slice(&len.to_le_bytes());
        return;
    };
    if sec.mode == Mode::SignAndEncrypt {
        let pad = crypto::padding(chunk.len() - SYM_HEADER_LEN, SIGNATURE_LEN, AES_BLOCK, false);
        crypto::push_padding(chunk, pad, false);
    }
    let len = (chunk.len() + SIGNATURE_LEN) as u32;
    chunk[4..8].copy_from_slice(&len.to_le_bytes());
    let sig = sec.keys.server.sign(chunk);
    chunk.extend_from_slice(&sig);
    if sec.mode == Mode::SignAndEncrypt {
        sec.keys.server.encrypt(&mut chunk[SYM_HEADER_LEN..]).expect("whole blocks");
    }
}
