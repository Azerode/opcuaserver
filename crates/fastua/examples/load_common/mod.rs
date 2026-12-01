//! Shared by the `netbench` and `soak` load clients (docs/load-testing.md):
//! security modes, server certificates from GetEndpoints, connection setup.
use fastua::client::{skip_response_header, Client};
use fastua::codec::Reader;
use fastua::crypto::{Mode, Policy};
use fastua::ecc::{Curve, Suite};
use fastua::types::{ids, NodeId};
use std::io;

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Sec {
    None,
    Rsa,
    Ecc,
}

impl Sec {
    pub fn name(self) -> &'static str {
        match self {
            Sec::None => "None",
            Sec::Rsa => "Basic256Sha256 SignAndEncrypt",
            Sec::Ecc => "ECC_nistP256_AesGcm SignAndEncrypt",
        }
    }

    pub fn parse(s: &str) -> Option<Sec> {
        match s.trim() {
            "none" => Some(Sec::None),
            "rsa" => Some(Sec::Rsa),
            "ecc" => Some(Sec::Ecc),
            _ => None,
        }
    }

    fn policy(self) -> Policy {
        match self {
            Sec::None => Policy::None,
            Sec::Rsa => Policy::Basic256Sha256,
            Sec::Ecc => Policy::Ecc(Suite::ALL[0]),
        }
    }
}

/// Where the server is and how to open sessions on it.
pub struct Target {
    pub addr: String,
    pub endpoint: String,
    /// Namespace index of the variables `i=1..100`.
    pub ns: u16,
    /// Server certificate of the RSA / ECC SignAndEncrypt endpoints.
    rsa_cert: Option<Vec<u8>>,
    ecc_cert: Option<Vec<u8>>,
    rsa_client: (Vec<u8>, Vec<u8>),
    ecc_client: (Vec<u8>, Vec<u8>),
}

impl Target {
    /// Asks the server for its endpoints (GetEndpoints over SecurityPolicy
    /// None) and makes the client certificates.
    pub fn new(addr: &str, endpoint: &str, ns: u16) -> io::Result<Target> {
        let (rsa_cert, ecc_cert) = server_certs(addr, endpoint)?;
        let rsa_client = fastua::pki::generate_self_signed("urn:fastua:test-client", "localhost").unwrap();
        let ecc_client =
            fastua::pki::generate_self_signed_ecc(Curve::NistP256, "urn:fastua:test-client", "localhost").unwrap();
        Ok(Target { addr: addr.into(), endpoint: endpoint.into(), ns, rsa_cert, ecc_cert, rsa_client, ecc_client })
    }

    /// The server offers this mode.
    pub fn offers(&self, sec: Sec) -> bool {
        match sec {
            Sec::None => true,
            Sec::Rsa => self.rsa_cert.is_some(),
            Sec::Ecc => self.ecc_cert.is_some(),
        }
    }

    /// Connection + secure channel + anonymous session.
    pub fn connect(&self, sec: Sec, spin: bool) -> io::Result<Client> {
        let mut c = match sec {
            Sec::None => Client::connect(&self.addr, &self.endpoint)?,
            Sec::Rsa | Sec::Ecc => {
                let ((cert, key), server) = match sec {
                    Sec::Rsa => (&self.rsa_client, &self.rsa_cert),
                    _ => (&self.ecc_client, &self.ecc_cert),
                };
                let server = server.as_deref().ok_or_else(|| io::Error::other("mode not offered by the server"))?;
                Client::connect_secure(
                    &self.addr,
                    &self.endpoint,
                    sec.policy(),
                    Mode::SignAndEncrypt,
                    cert,
                    key,
                    server,
                )?
            }
        };
        c.spin = spin;
        c.create_session("fastua-load")?;
        Ok(c)
    }

    /// `n` Value attributes; beyond 100, the same 100 variables again.
    pub fn items(&self, n: u32) -> Vec<(NodeId, u32)> {
        (0..n).map(|i| (NodeId::Numeric(self.ns, i % 100 + 1), 13)).collect()
    }
}

/// Server certificates of the RSA and ECC SignAndEncrypt endpoints.
type Certs = (Option<Vec<u8>>, Option<Vec<u8>>);

fn server_certs(addr: &str, endpoint: &str) -> io::Result<Certs> {
    let mut c = Client::connect(addr, endpoint)?;
    let (ty, body) = c.call(ids::GET_ENDPOINTS_REQUEST, |w| {
        w.string(endpoint);
        w.null_array();
        w.null_array();
    })?;
    if ty != ids::GET_ENDPOINTS_RESPONSE {
        return Err(io::Error::other("GetEndpoints failed"));
    }
    let bad = |_| io::Error::new(io::ErrorKind::InvalidData, "bad GetEndpoints response");
    let mut r = Reader::new(body);
    skip_response_header(&mut r).map_err(bad)?;
    let endpoints = r
        .array(0, |r| {
            r.str()?; // EndpointUrl
            r.str()?; // ApplicationUri
            r.str()?; // ProductUri
            r.localized_text()?;
            r.u32()?; // ApplicationType
            r.str()?; // GatewayServerUri
            r.str()?; // DiscoveryProfileUri
            r.skip_string_array()?; // DiscoveryUrls
            let cert = r.bytes()?.map(<[u8]>::to_vec);
            let mode = r.u32()?;
            let policy = r.str()?.unwrap_or("").to_string();
            r.array(0, |r| {
                r.str()?;
                r.u32()?;
                r.str()?;
                r.str()?;
                r.str()?;
                Ok(())
            })?;
            r.str()?; // TransportProfileUri
            r.u8()?; // SecurityLevel
            Ok((policy, mode, cert))
        })
        .map_err(bad)?;
    let find = |sec: Sec| {
        endpoints
            .iter()
            .find(|(p, m, _)| p == sec.policy().uri() && *m == Mode::SignAndEncrypt as u32)
            .and_then(|(_, _, c)| c.clone())
    };
    Ok((find(Sec::Rsa), find(Sec::Ecc)))
}

/// Host name of this machine, for the report header.
pub fn host_name() -> String {
    std::env::var("HOSTNAME").or_else(|_| std::env::var("COMPUTERNAME")).unwrap_or_else(|_| "?".into())
}
