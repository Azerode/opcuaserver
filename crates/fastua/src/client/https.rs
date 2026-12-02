//! HTTPS transport (opc.https, binary and JSON encodings).

use super::{invalid, Client};
use crate::types::NodeId;
use std::io::{self, Read, Write};
use std::net::TcpStream;
use std::sync::Arc;
/// An HTTPS connection: each request is a POST of its binary encoding.
pub(super) struct Https {
    pub(super) tls: std::io::BufReader<rustls::StreamOwned<rustls::ClientConnection, TcpStream>>,
    pub(super) host: String,
    pub(super) line: String,
    /// TLS client certificate, sent again in CreateSession.
    pub(super) cert: Option<Vec<u8>>,
}

/// Accepts exactly one server certificate (the tests pin the server's).
#[derive(Debug)]
pub(super) struct Pinned {
    pub(super) cert: Vec<u8>,
    pub(super) provider: Arc<rustls::crypto::CryptoProvider>,
}

impl rustls::client::danger::ServerCertVerifier for Pinned {
    fn verify_server_cert(
        &self,
        end_entity: &rustls::pki_types::CertificateDer<'_>,
        _intermediates: &[rustls::pki_types::CertificateDer<'_>],
        _server_name: &rustls::pki_types::ServerName<'_>,
        _ocsp: &[u8],
        _now: rustls::pki_types::UnixTime,
    ) -> Result<rustls::client::danger::ServerCertVerified, rustls::Error> {
        if end_entity.as_ref() == self.cert.as_slice() {
            Ok(rustls::client::danger::ServerCertVerified::assertion())
        } else {
            Err(rustls::Error::InvalidCertificate(rustls::CertificateError::UnknownIssuer))
        }
    }

    fn verify_tls12_signature(
        &self,
        message: &[u8],
        cert: &rustls::pki_types::CertificateDer<'_>,
        dss: &rustls::DigitallySignedStruct,
    ) -> Result<rustls::client::danger::HandshakeSignatureValid, rustls::Error> {
        rustls::crypto::verify_tls12_signature(message, cert, dss, &self.provider.signature_verification_algorithms)
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &rustls::pki_types::CertificateDer<'_>,
        dss: &rustls::DigitallySignedStruct,
    ) -> Result<rustls::client::danger::HandshakeSignatureValid, rustls::Error> {
        rustls::crypto::verify_tls13_signature(message, cert, dss, &self.provider.signature_verification_algorithms)
    }

    fn supported_verify_schemes(&self) -> Vec<rustls::SignatureScheme> {
        self.provider.signature_verification_algorithms.supported_schemes()
    }
}

impl Https {
    pub(super) fn post(&mut self, body: &[u8]) -> io::Result<()> {
        self.post_as("application/octet-stream", body)
    }

    pub(super) fn post_as(&mut self, content_type: &str, body: &[u8]) -> io::Result<()> {
        let head = format!(
            "POST / HTTP/1.1\r\nHost: {}\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\n\r\n",
            self.host,
            body.len()
        );
        let s = self.tls.get_mut();
        s.write_all(head.as_bytes())?;
        s.write_all(body)?;
        s.flush()
    }

    /// Reads one HTTP response into `rx`, after 16 zero bytes standing for
    /// the security and sequence headers of a MSG chunk.
    pub(super) fn read(&mut self, rx: &mut Vec<u8>) -> io::Result<()> {
        use std::io::BufRead;
        let mut length = None;
        let mut status = String::new();
        loop {
            self.line.clear();
            if self.tls.read_line(&mut self.line)? == 0 {
                return Err(io::ErrorKind::UnexpectedEof.into());
            }
            let l = self.line.trim_end();
            if status.is_empty() {
                status = l.to_string();
                continue;
            }
            if l.is_empty() {
                break;
            }
            if let Some((n, v)) = l.split_once(':') {
                if n.eq_ignore_ascii_case("content-length") {
                    length = v.trim().parse::<usize>().ok();
                }
            }
        }
        if !status.contains(" 200 ") {
            return Err(invalid(&format!("HTTP: {status}")));
        }
        let n = length.ok_or_else(|| invalid("no Content-Length"))?;
        rx.clear();
        rx.resize(16 + n, 0);
        self.tls.read_exact(&mut rx[16..])
    }
}

impl Client {
    /// Connects over HTTPS (`opc.https`) to `addr`, accepting only the
    /// server certificate `server_cert` (DER).
    pub fn connect_https(addr: &str, host: &str, server_cert: &[u8]) -> io::Result<Client> {
        Self::connect_https_as(addr, host, server_cert, None)
    }

    /// Like [`Client::connect_https`], presenting `client` (certificate DER,
    /// PKCS#8 key) as TLS client certificate; CreateSession then sends it
    /// as the client certificate.
    pub fn connect_https_as(
        addr: &str,
        host: &str,
        server_cert: &[u8],
        client: Option<(&[u8], &[u8])>,
    ) -> io::Result<Client> {
        use rustls::pki_types::{CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer};
        let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
        let verifier = Arc::new(Pinned { cert: server_cert.to_vec(), provider: provider.clone() });
        let builder = rustls::ClientConfig::builder_with_provider(provider)
            .with_safe_default_protocol_versions()
            .map_err(io::Error::other)?
            .dangerous()
            .with_custom_certificate_verifier(verifier);
        let config = match client {
            None => builder.with_no_client_auth(),
            Some((cert, key)) => builder
                .with_client_auth_cert(
                    vec![CertificateDer::from(cert.to_vec())],
                    PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(key.to_vec())),
                )
                .map_err(io::Error::other)?,
        };
        let name = rustls::pki_types::ServerName::try_from(host.to_string()).map_err(|_| invalid("bad host name"))?;
        let conn = rustls::ClientConnection::new(Arc::new(config), name).map_err(io::Error::other)?;
        let stream = TcpStream::connect(addr)?;
        stream.set_nodelay(true)?;
        let tls = rustls::StreamOwned::new(conn, stream.try_clone()?);
        Ok(Client {
            stream,
            channel_id: 0,
            token_id: 0,
            seq: 1,
            last_rx_seq: 0,
            request_id: 1,
            handle: 1,
            auth_token: NodeId::NULL,
            tx: Vec::with_capacity(65536),
            rx: Vec::with_capacity(65536),
            spin: false,
            ecdh: None,
            sec: None,
            https: Some(Box::new(Https {
                tls: std::io::BufReader::new(tls),
                host: host.to_string(),
                line: String::new(),
                cert: client.map(|(c, _)| c.to_vec()),
            })),
        })
    }

    /// HTTPS only: POSTs a message in the JSON encoding (https-uajson) and
    /// returns the JSON response body.
    pub fn call_json(&mut self, json: &str) -> io::Result<String> {
        let h = self.https.as_mut().ok_or_else(|| invalid("not an HTTPS connection"))?;
        h.post_as(crate::json::CONTENT_TYPE, json.as_bytes())?;
        let mut rx = Vec::new();
        h.read(&mut rx)?;
        String::from_utf8(rx.split_off(16)).map_err(|_| invalid("response is not UTF-8"))
    }
}
