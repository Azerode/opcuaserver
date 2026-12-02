//! Secure channel: OpenSecureChannel, and the protection of each chunk
//! (signature, encryption, AEAD).

use super::session::client_nonce;
use super::{invalid, skip_response_header, Client, SYM_CLEAR_LEN};
use crate::codec::{Reader, Writer};
use crate::crypto::{ChannelKeys, Mode, Policy, PrivateKey, AES_BLOCK, SYM_SIGNATURE_LEN};
use crate::ecc::{EccKeys, LegacyKeys, SigningKey, TAG_LEN};
use crate::pki::CertInfo;
use crate::server::SECURITY_POLICY_NONE;
use crate::types::{ids, NodeId};
use crate::{crypto, ecc};
use std::io::{self, Read, Write};
/// Client side of a secure channel.
pub(super) struct Secure {
    pub(super) policy: Policy,
    pub(super) mode: Mode,
    pub(super) cert: Vec<u8>,
    pub(super) key: ClientKey,
    pub(super) server: CertInfo,
    pub(super) keys: Option<ChannelKeys>,
    /// ECC: channel keys (server view: we seal with `remote`, open with
    /// `local`), IKM accumulator and ChannelThumbprint.
    pub(super) ecc_keys: Option<EccKeys>,
    /// Deprecated ECC policies (server view, like `ecc_keys`).
    pub(super) legacy_keys: Option<LegacyKeys>,
    pub(super) ikm: Vec<u8>,
    pub(super) thumbprint: Vec<u8>,
}

pub(super) enum ClientKey {
    Rsa(PrivateKey),
    Ecc(SigningKey),
}

impl Secure {
    pub(super) fn rsa(&self) -> &PrivateKey {
        match &self.key {
            ClientKey::Rsa(k) => k,
            ClientKey::Ecc(_) => panic!("RSA key expected"),
        }
    }

    pub(super) fn ecc(&self) -> &SigningKey {
        match &self.key {
            ClientKey::Ecc(k) => k,
            ClientKey::Rsa(_) => panic!("ECC key expected"),
        }
    }
}

impl Client {
    /// Decrypts / verifies a MSG chunk in `rx` (in place) and trims its
    /// padding and signature.
    pub(super) fn unprotect(&mut self, hdr: &[u8; 8]) -> io::Result<()> {
        let Some(sec) = &self.sec else { return Ok(()) };
        if sec.mode == Mode::None {
            return Ok(());
        }
        let bad = || invalid("bad secured response");
        if let Some(k) = &sec.ecc_keys {
            let token = u32::from_le_bytes(self.rx[4..8].try_into().unwrap());
            let end = self.rx.len().checked_sub(TAG_LEN).filter(|&e| e >= 16).ok_or_else(bad)?;
            let (msg, tag) = self.rx.split_at_mut(end);
            if sec.mode == Mode::SignAndEncrypt {
                let mut aad = [0u8; 16];
                aad[..8].copy_from_slice(hdr);
                aad[8..].copy_from_slice(&msg[..8]);
                k.local.open(token, self.last_rx_seq, &aad, &mut msg[8..], tag).map_err(|_| bad())?;
            } else {
                let mut aad = hdr.to_vec();
                aad.extend_from_slice(msg);
                k.local.open(token, self.last_rx_seq, &aad, &mut [], tag).map_err(|_| bad())?;
            }
            self.rx.truncate(end);
            self.last_rx_seq = u32::from_le_bytes(self.rx[8..12].try_into().unwrap());
            return Ok(());
        }
        if let Some(k) = &sec.legacy_keys {
            let k = &k.local;
            if sec.mode == Mode::SignAndEncrypt {
                k.decrypt(&mut self.rx[8..]).map_err(|_| bad())?;
            }
            let end = self.rx.len().checked_sub(k.sig_len()).filter(|&e| e >= 16).ok_or_else(bad)?;
            if !k.verify_parts(&[hdr, &self.rx[..end]], &self.rx[end..]) {
                return Err(invalid("response signature invalid"));
            }
            let end = if sec.mode == Mode::SignAndEncrypt {
                8 + crate::channel::strip_padding(&self.rx[8..end], false).ok_or_else(bad)?
            } else {
                end
            };
            self.rx.truncate(end);
            return Ok(());
        }
        let keys = &sec.keys.as_ref().ok_or_else(|| invalid("no keys"))?.local;
        if sec.mode == Mode::SignAndEncrypt {
            keys.decrypt(&mut self.rx[8..]).map_err(|_| bad())?;
        }
        let end = self.rx.len().checked_sub(SYM_SIGNATURE_LEN).filter(|&e| e >= 16).ok_or_else(bad)?;
        if !keys.verify_parts(&[hdr, &self.rx[..end]], &self.rx[end..]) {
            return Err(invalid("response signature invalid"));
        }
        let end = if sec.mode == Mode::SignAndEncrypt {
            8 + crate::channel::strip_padding(&self.rx[8..end], false).ok_or_else(bad)?
        } else {
            end
        };
        self.rx.truncate(end);
        Ok(())
    }

    /// OpenSecureChannel: 0 = issue, 1 = renew.
    pub fn open(&mut self, request_type: u32) -> io::Result<()> {
        let (policy, mode) = self.sec.as_ref().map(|s| (s.policy, s.mode)).unwrap_or((Policy::None, Mode::None));
        let (client_nonce, eph) = client_nonce(policy)?;
        let body = self.open_request_body(request_type, mode, &client_nonce);
        let request_sig = self.write_open_chunk(policy, body)?;
        self.stream.write_all(&self.tx)?;
        let hdr = self.read_open_chunk()?;
        let plain = self.open_response_plain(policy, &hdr, &request_sig)?;
        let server_nonce = self.parse_open_response(&plain)?;
        self.derive_channel_keys(policy, mode, eph, &client_nonce, &server_nonce)
    }

    /// Sequence header + OpenSecureChannelRequest.
    pub(super) fn open_request_body(&mut self, request_type: u32, mode: Mode, client_nonce: &[u8]) -> Vec<u8> {
        let mut body = Vec::with_capacity(256);
        let mut w = Writer::new(&mut body);
        w.u32(self.seq);
        w.u32(self.request_id);
        w.node_id(&NodeId::ns0(ids::OPEN_SECURE_CHANNEL_REQUEST));
        Self::write_request_header(&mut w, &NodeId::NULL, self.handle, None);
        w.u32(0);
        w.u32(request_type);
        w.u32(mode as u32);
        w.bytes(Some(client_nonce));
        w.u32(600_000);
        self.seq += 1;
        self.request_id += 1;
        self.handle += 1;
        body
    }

    /// Writes the OPN chunk into `tx`: asymmetric header, then `body` in
    /// clear, signed (ECC) or signed and encrypted (RSA). Returns the
    /// request signature (ECC only: the first response signs over it).
    pub(super) fn write_open_chunk(&mut self, policy: Policy, mut body: Vec<u8>) -> io::Result<Vec<u8>> {
        let mut request_sig = Vec::new();
        self.tx.clear();
        let mut w = Writer::new(&mut self.tx);
        w.raw(b"OPNF");
        w.u32(0);
        w.u32(self.channel_id);
        match &self.sec {
            None => {
                w.string(SECURITY_POLICY_NONE);
                w.bytes(None);
                w.bytes(None);
                w.raw(&body);
                let len = w.len() as u32;
                w.patch_u32(4, len);
            }
            Some(sec) if policy.is_ecc() => {
                w.string(policy.uri());
                w.bytes(Some(&sec.cert));
                w.bytes(Some(&sec.server.thumbprint));
                body.push(0);
                let len = (w.len() + body.len() + policy.ecc().unwrap().signature_len()) as u32;
                w.patch_u32(4, len);
                w.raw(&body);
                let sig = sec.ecc().sign(w.buf).map_err(|_| invalid("signing failed"))?;
                w.raw(&sig);
                request_sig = sig;
            }
            Some(sec) => {
                // Mirror of the server's OPN response: pad, sign with our key,
                // encrypt with the server's.
                w.string(policy.uri());
                w.bytes(Some(&sec.cert));
                w.bytes(Some(&sec.server.thumbprint));
                let server_bytes = sec.server.key_bits / 8;
                let block_in = server_bytes - policy.oaep_overhead();
                let sig_len = sec.rsa().size_bytes();
                let extra = server_bytes > 256;
                let (pad, _) = crypto::padding(body.len(), sig_len, block_in, extra);
                body.extend(std::iter::repeat_n((pad & 0xFF) as u8, pad + 1));
                if extra {
                    body.push((pad >> 8) as u8);
                }
                let encrypted_len = (body.len() + sig_len) / block_in * server_bytes;
                let len = (w.len() + encrypted_len) as u32;
                w.patch_u32(4, len);
                let mut signed = w.buf.clone();
                signed.extend_from_slice(&body);
                let sig = policy.asym_sign(&sec.rsa().sign, &signed).map_err(|_| invalid("signing failed"))?;
                body.extend_from_slice(&sig);
                policy.asym_encrypt(&sec.server.spki, &body, w.buf).map_err(|_| invalid("encryption failed"))?;
            }
        }
        Ok(request_sig)
    }

    /// Reads the OPN response chunk into `rx` (after its 8-byte header,
    /// which is returned).
    pub(super) fn read_open_chunk(&mut self) -> io::Result<[u8; 8]> {
        let mut hdr = [0u8; 8];
        self.stream.read_exact(&mut hdr)?;
        let size = u32::from_le_bytes(hdr[4..8].try_into().unwrap()) as usize;
        self.rx.resize(size.checked_sub(8).ok_or_else(|| invalid("bad chunk size"))?, 0);
        self.stream.read_exact(&mut self.rx)?;
        if &hdr[0..3] != b"OPN" {
            let code = Reader::new(&self.rx).u32().unwrap_or(0);
            return Err(invalid(&format!("expected OPN, got {:?} 0x{code:08X}", &hdr[0..3])));
        }
        Ok(hdr)
    }

    /// Reads the asymmetric header of the OPN response in `rx`, checks its
    /// signature (and decrypts it, RSA) and returns the plain body.
    pub(super) fn open_response_plain(
        &mut self,
        policy: Policy,
        hdr: &[u8; 8],
        request_sig: &[u8],
    ) -> io::Result<Vec<u8>> {
        let p = || invalid("bad OPN response");
        let mut r = Reader::new(&self.rx);
        self.channel_id = r.u32().map_err(|_| p())?;
        r.str().map_err(|_| p())?;
        r.bytes().map_err(|_| p())?;
        r.bytes().map_err(|_| p())?;
        let asym_end = r.position();
        Ok(match &mut self.sec {
            None => self.rx[asym_end..].to_vec(),
            Some(sec) if policy.is_ecc() => {
                let suite = policy.ecc().unwrap();
                let end = self.rx.len().checked_sub(suite.signature_len()).ok_or_else(p)?;
                let mut signed = hdr.to_vec();
                signed.extend_from_slice(&self.rx[..end]);
                let first = sec.thumbprint.is_empty() && suite.is_aead();
                if first {
                    signed.extend_from_slice(request_sig);
                }
                suite
                    .verify(&sec.server.rsa_public_key, &signed, &self.rx[end..])
                    .map_err(|_| invalid("OPN response signature invalid"))?;
                if first {
                    sec.thumbprint = self.rx[end..].to_vec();
                }
                self.rx[asym_end..end].to_vec()
            }
            Some(sec) => {
                let mut plain = Vec::new();
                policy.asym_decrypt(&sec.rsa().decrypt, &self.rx[asym_end..], &mut plain).map_err(|_| p())?;
                let sig_len = sec.server.key_bits / 8;
                let end = plain.len().checked_sub(sig_len).ok_or_else(p)?;
                let mut signed = hdr.to_vec();
                signed.extend_from_slice(&self.rx[..asym_end]);
                signed.extend_from_slice(&plain[..end]);
                policy
                    .asym_verify(&sec.server.rsa_public_key, &signed, &plain[end..])
                    .map_err(|_| invalid("OPN response signature invalid"))?;
                let body_end =
                    crate::channel::strip_padding(&plain[..end], sec.rsa().size_bytes() > 256).ok_or_else(p)?;
                plain.truncate(body_end);
                plain
            }
        })
    }

    /// Decodes the OpenSecureChannelResponse: keeps the sequence number and
    /// token id, returns the server nonce.
    pub(super) fn parse_open_response(&mut self, plain: &[u8]) -> io::Result<Vec<u8>> {
        let p = || invalid("bad OPN response");
        let mut r = Reader::new(plain);
        self.last_rx_seq = r.u32().map_err(|_| p())?;
        r.u32().map_err(|_| p())?;
        r.node_id().map_err(|_| p())?;
        skip_response_header(&mut r).map_err(|_| p())?;
        r.u32().map_err(|_| p())?;
        let _ch = r.u32().map_err(|_| p())?;
        self.token_id = r.u32().map_err(|_| p())?;
        r.i64().map_err(|_| p())?;
        r.u32().map_err(|_| p())?;
        Ok(r.bytes().map_err(|_| p())?.unwrap_or(&[]).to_vec())
    }

    /// Derives the symmetric keys from the two nonces (ECC: from the
    /// ephemeral key agreement).
    pub(super) fn derive_channel_keys(
        &mut self,
        policy: Policy,
        mode: Mode,
        eph: Option<ecc::Ephemeral>,
        client_nonce: &[u8],
        server_nonce: &[u8],
    ) -> io::Result<()> {
        let p = || invalid("bad OPN response");
        let Some(sec) = &mut self.sec else { return Ok(()) };
        match (policy.ecc(), eph) {
            (Some(suite), Some(eph)) if !suite.is_aead() => {
                let secret = eph.agree(suite, server_nonce).map_err(|_| p())?;
                let encrypt = mode == Mode::SignAndEncrypt;
                let keys = LegacyKeys::derive(suite, &secret, client_nonce, server_nonce, encrypt);
                sec.legacy_keys = Some(keys.map_err(|_| p())?);
            }
            (Some(suite), Some(eph)) => {
                let secret = eph.agree(suite, server_nonce).map_err(|_| p())?;
                let keys = EccKeys::derive(suite, &mut sec.ikm, &secret, client_nonce, server_nonce);
                sec.ecc_keys = Some(keys.map_err(|_| p())?);
            }
            _ => sec.keys = Some(ChannelKeys::derive(policy, client_nonce, server_nonce).map_err(|_| p())?),
        }
        Ok(())
    }

    /// The 24-byte header of a final MSG chunk: `chunk` is the chunk so
    /// far, `trailer` the bytes still to append (signature or tag).
    pub(super) fn fill_msg_header(&self, chunk: &mut [u8], trailer: usize) {
        let size = (chunk.len() + trailer) as u32;
        crate::channel::write_msg_header(chunk, b'F', size, self.channel_id, self.token_id, self.seq, self.request_id);
    }

    /// ECC policies: the header, then the AEAD tag over the chunk (the
    /// body encrypted in SignAndEncrypt).
    pub(super) fn seal_ecc(&self, tx: &mut Vec<u8>, start: usize) {
        let sec = self.sec.as_ref().expect("secure channel");
        let k = sec.ecc_keys.as_ref().expect("ECC keys");
        self.fill_msg_header(&mut tx[start..], TAG_LEN);
        let prev = self.seq.wrapping_sub(1);
        let tag = if sec.mode == Mode::SignAndEncrypt {
            let (aad, data) = tx[start..].split_at_mut(SYM_CLEAR_LEN);
            k.remote.seal(self.token_id, prev, aad, data)
        } else {
            k.remote.seal(self.token_id, prev, &tx[start..], &mut [])
        };
        tx.extend_from_slice(&tag.expect("seal"));
    }

    /// None and RSA policies (and the deprecated ECC ones): padding, the
    /// header, the signature, then encryption in SignAndEncrypt.
    pub(super) fn sign_and_encrypt(&self, tx: &mut Vec<u8>, start: usize) {
        let mode = self.sec.as_ref().map_or(Mode::None, |s| s.mode);
        let legacy = self.sec.as_ref().and_then(|s| s.legacy_keys.as_ref());
        let sym_sig = legacy.map_or(SYM_SIGNATURE_LEN, |k| k.remote.sig_len());
        if mode == Mode::SignAndEncrypt {
            let plain = tx.len() - start - SYM_CLEAR_LEN;
            let (pad, _) = crypto::padding(plain, sym_sig, AES_BLOCK, false);
            tx.extend(std::iter::repeat_n(pad as u8, pad + 1));
        }
        let sig_len = if mode == Mode::None { 0 } else { sym_sig };
        self.fill_msg_header(&mut tx[start..], sig_len);
        if mode == Mode::None {
            return;
        }
        if let Some(k) = legacy {
            let sig = k.remote.sign_parts(&[&tx[start..]]);
            tx.extend_from_slice(sig.as_ref());
            if mode == Mode::SignAndEncrypt {
                k.remote.encrypt(&mut tx[start + SYM_CLEAR_LEN..]).expect("encrypt");
            }
        } else {
            let keys = &self.sec.as_ref().unwrap().keys.as_ref().expect("channel keys").remote;
            let sig = keys.sign(&tx[start..]);
            tx.extend_from_slice(&sig);
            if mode == Mode::SignAndEncrypt {
                keys.encrypt(&mut tx[start + SYM_CLEAR_LEN..]).expect("encrypt");
            }
        }
    }
}
