//! Minimal synchronous client (anonymous; SecurityPolicy None, or a secure
//! policy with mutual certificate authentication), used by the integration
//! tests and the latency benchmark. Not a general-purpose client.

mod https;
mod secure;
mod services;
mod session;

pub use services::{parse_publish, FilterOperand, HistoryResult, Message, MonitorSpec, Publish};

use crate::codec::{Reader, Writer};
use crate::crypto::{Mode, Policy, PrivateKey};
use crate::ecc::SigningKey;
use crate::types::*;
use https::Https;
use secure::{ClientKey, Secure};
use std::io::{self, Read, Write};
use std::net::TcpStream;

/// Minimal UA TCP client for tests and benchmarks: one secure channel,
/// one session.
pub struct Client {
    stream: TcpStream,
    channel_id: u32,
    token_id: u32,
    seq: u32,
    /// Last sequence number received (ECC IV masking).
    last_rx_seq: u32,
    request_id: u32,
    handle: u32,
    pub auth_token: NodeId,
    tx: Vec<u8>,
    rx: Vec<u8>,
    /// Busy-poll for responses instead of sleeping in `recv`.
    pub spin: bool,
    /// Ask for an ephemeral ECDH key in the next requests (policy URI).
    ecdh: Option<&'static str>,
    sec: Option<Secure>,
    /// HTTPS transport (`opc.https`) instead of opc.tcp.
    https: Option<Box<Https>>,
}

/// Bytes of a MSG chunk sent in clear: header (8), channel id, token id.
const SYM_CLEAR_LEN: usize = 16;

fn invalid(msg: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, msg.to_string())
}

/// Skips a ResponseHeader and returns its ServiceResult.
pub fn skip_response_header(r: &mut Reader) -> crate::codec::DResult<u32> {
    r.i64()?;
    r.u32()?;
    let result = r.u32()?;
    r.diagnostic_info()?;
    r.skip_string_array()?;
    r.extension_object_raw()?;
    Ok(result)
}

/// ServiceResult of a (fault) response body.
pub fn service_result(body: &[u8]) -> u32 {
    let mut r = Reader::new(body);
    let _ = r.i64();
    let _ = r.u32();
    r.u32().unwrap_or(0)
}

impl Client {
    /// TCP connect + HEL/ACK + OpenSecureChannel.
    pub fn connect(addr: &str, endpoint: &str) -> io::Result<Client> {
        Self::connect_with(addr, endpoint, None)
    }

    /// Like [`Client::connect`] with a secure channel: `cert` / `key_pkcs8`
    /// are the client's certificate and private key, `server_cert` the
    /// server's certificate (its key encrypts the OpenSecureChannel request).
    pub fn connect_secure(
        addr: &str,
        endpoint: &str,
        policy: Policy,
        mode: Mode,
        cert: &[u8],
        key_pkcs8: &[u8],
        server_cert: &[u8],
    ) -> io::Result<Client> {
        let key = match policy.ecc() {
            Some(s) => {
                ClientKey::Ecc(SigningKey::from_pkcs8(s.curve, key_pkcs8).map_err(|_| invalid("bad client key"))?)
            }
            None => ClientKey::Rsa(PrivateKey::from_pkcs8(key_pkcs8).map_err(|_| invalid("bad client key"))?),
        };
        let server = crate::pki::inspect(server_cert).map_err(|_| invalid("bad server certificate"))?;
        let ikm = vec![0u8; policy.ecc().map_or(0, |s| s.secret_len())];
        let sec = Secure {
            policy,
            mode,
            cert: cert.to_vec(),
            key,
            server,
            keys: None,
            ecc_keys: None,
            legacy_keys: None,
            ikm,
            thumbprint: Vec::new(),
        };
        Self::connect_with(addr, endpoint, Some(sec))
    }

    fn connect_with(addr: &str, endpoint: &str, sec: Option<Secure>) -> io::Result<Client> {
        let stream = TcpStream::connect(addr)?;
        stream.set_nodelay(true)?;
        let mut c = Client {
            stream,
            channel_id: 0,
            token_id: 0,
            // ECC sequence numbers start at 0.
            seq: if sec.as_ref().is_some_and(|s| s.policy.is_ecc()) { 0 } else { 1 },
            last_rx_seq: 0,
            request_id: 1,
            handle: 1,
            auth_token: NodeId::NULL,
            tx: Vec::with_capacity(65536),
            rx: Vec::with_capacity(65536),
            spin: false,
            ecdh: None,
            sec,
            https: None,
        };
        let mut w = Writer::new(&mut c.tx);
        w.raw(b"HELF");
        w.u32(0);
        w.u32(0);
        w.u32(65535);
        w.u32(65535);
        w.u32(0);
        w.u32(0);
        w.string(endpoint);
        let len = w.len() as u32;
        w.patch_u32(4, len);
        c.stream.write_all(&c.tx)?;
        let (ty, _) = c.read_chunk()?;
        if &ty != b"ACK" {
            return Err(invalid("expected ACK"));
        }
        c.open(0)?;
        Ok(c)
    }

    /// Sends MSG chunks: as they are over opc.tcp, one POST of each body
    /// over HTTPS.
    fn transmit(&mut self, tx: &[u8]) -> io::Result<()> {
        let Some(h) = &mut self.https else { return self.stream.write_all(tx) };
        let mut at = 0;
        while at + 24 <= tx.len() {
            let size = u32::from_le_bytes(tx[at + 4..at + 8].try_into().unwrap()) as usize;
            h.post(&tx[at + 24..at + size])?;
            at += size;
        }
        Ok(())
    }

    fn read_chunk(&mut self) -> io::Result<([u8; 3], u8)> {
        if let Some(h) = &mut self.https {
            h.read(&mut self.rx)?;
            return Ok((*b"MSG", b'F'));
        }
        let mut hdr = [0u8; 8];
        if self.spin {
            // Wait for data without sleeping; MSG_PEEK leaves it in the socket.
            let mut b = [0u8; 1];
            while crate::net::try_peek(&self.stream, &mut b)?.is_none() {
                std::hint::spin_loop();
            }
        }
        self.stream.read_exact(&mut hdr)?;
        let size = u32::from_le_bytes(hdr[4..8].try_into().unwrap()) as usize;
        if size < 8 {
            return Err(invalid("bad chunk size"));
        }
        self.rx.resize(size - 8, 0);
        self.stream.read_exact(&mut self.rx)?;
        if &hdr[0..3] == b"ERR" {
            let mut r = Reader::new(&self.rx);
            let code = r.u32().unwrap_or(0);
            return Err(invalid(&format!("server error 0x{code:08X}")));
        }
        if &hdr[0..3] == b"MSG" {
            self.unprotect(&hdr)?;
        }
        Ok(([hdr[0], hdr[1], hdr[2]], hdr[3]))
    }

    fn write_request_header(w: &mut Writer, token: &NodeId, handle: u32, ecdh: Option<&str>) {
        w.node_id(token);
        w.i64(now_ticks());
        w.u32(handle);
        w.u32(0);
        w.str(None);
        w.u32(10_000);
        match ecdh {
            // AdditionalParametersType asking for an ephemeral ECDH key.
            Some(uri) => {
                let at = w.begin_extension_object(ids::ADDITIONAL_PARAMETERS_ENCODING);
                w.i32(1);
                w.u16(0);
                w.string("ECDHPolicyUri");
                w.u8(12);
                w.string(uri);
                w.end_extension_object(at);
            }
            None => w.null_extension_object(),
        }
    }

    /// Sends a request; `body` writes everything after the request header.
    /// Returns the response body after the response type id is checked;
    /// the response header is returned undecoded at the start of `rx`.
    pub fn call(&mut self, request_type: u32, body: impl FnOnce(&mut Writer)) -> io::Result<(u32, &[u8])> {
        let mut tx = std::mem::take(&mut self.tx);
        tx.clear();
        self.push_request(&mut tx, request_type, body);
        let r = self.transmit(&tx);
        self.tx = tx;
        r?;
        self.read_response()
    }

    /// Appends one complete MSG chunk to `tx`.
    fn push_request(&mut self, tx: &mut Vec<u8>, request_type: u32, body: impl FnOnce(&mut Writer)) {
        let start = tx.len();
        tx.resize(start + 24, 0);
        let mut w = Writer::new(tx);
        w.node_id(&NodeId::ns0(request_type));
        Self::write_request_header(&mut w, &self.auth_token, self.handle, self.ecdh);
        body(&mut w);
        if self.sec.as_ref().is_some_and(|s| s.ecc_keys.is_some()) {
            self.seal_ecc(tx, start);
        } else {
            self.sign_and_encrypt(tx, start);
        }
        self.seq = self.seq.wrapping_add(1);
        self.request_id += 1;
        self.handle += 1;
    }

    /// Reads one (possibly multi-chunk) response.
    fn read_response(&mut self) -> io::Result<(u32, &[u8])> {
        let mut body = Vec::new();
        loop {
            let (ty, chunk) = self.read_chunk()?;
            if &ty != b"MSG" {
                return Err(invalid("expected MSG"));
            }
            body.extend_from_slice(&self.rx[16..]);
            if chunk == b'F' {
                break;
            }
        }
        self.rx = body;
        let mut r = Reader::new(&self.rx);
        let ty = r.node_id().map_err(|_| invalid("bad type id"))?;
        let at = r.position();
        Ok((ty.as_ns0().unwrap_or(0), &self.rx[at..]))
    }

    /// Sends a request without waiting for its response (see [`Client::receive`]).
    pub fn send(&mut self, request_type: u32, body: impl FnOnce(&mut Writer)) -> io::Result<()> {
        let mut tx = std::mem::take(&mut self.tx);
        tx.clear();
        self.push_request(&mut tx, request_type, body);
        let r = self.transmit(&tx);
        self.tx = tx;
        r
    }

    /// Request handle of the next request sent.
    pub fn next_handle(&self) -> u32 {
        self.handle
    }

    /// Next response: (type id, body starting with the response header).
    pub fn receive(&mut self) -> io::Result<(u32, &[u8])> {
        self.read_response()
    }

    /// CloseSession (deleting subscriptions); errors are ignored.
    pub fn close(mut self) -> io::Result<()> {
        let _ = self.call(ids::CLOSE_SESSION_REQUEST, |w| w.bool(true));
        Ok(())
    }
}
