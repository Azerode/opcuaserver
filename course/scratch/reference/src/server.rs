//! The server: its configuration, the state its connections share, and the
//! accept loop (one thread per connection).

use crate::address_space::AddressSpace;
use crate::connection::Connection;
use crate::crypto::ServerKey;
use crate::types::now;
use std::net::TcpListener;
use std::sync::atomic::AtomicU32;
use std::sync::{Arc, RwLock};

/// What a user may do (step 12).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Access {
    ReadOnly,
    ReadWrite,
}

/// A user name, its password and its rights (step 12).
#[derive(Clone, Debug)]
pub struct User {
    pub name: String,
    pub password: String,
    pub access: Access,
}

/// Server settings.
#[derive(Clone, Debug)]
pub struct Config {
    /// The URL clients connect to, as announced in the endpoints.
    pub endpoint_url: String,
    /// Globally unique name of this server instance (a URI).
    pub application_uri: String,
    /// Name shown to users.
    pub application_name: String,
    /// The application instance certificate (DER) and its RSA private key
    /// (PKCS#8 DER). Without them, only SecurityPolicy None is offered
    /// (step 11).
    pub certificate: Option<(Vec<u8>, Vec<u8>)>,
    /// Rights of anonymous sessions; `None` refuses anonymous sessions
    /// (step 12).
    pub anonymous: Option<Access>,
    /// Users who can log in with a user name and password (step 12).
    pub users: Vec<User>,
}

impl Config {
    /// Defaults: anonymous read-write access, no certificate, no users.
    pub fn new(endpoint_url: &str) -> Config {
        Config {
            endpoint_url: endpoint_url.to_string(),
            application_uri: "urn:miniua:server".to_string(),
            application_name: "miniua".to_string(),
            certificate: None,
            anonymous: Some(Access::ReadWrite),
            users: Vec::new(),
        }
    }
}

/// What every connection shares.
pub struct Shared {
    pub config: Config,
    /// The server's key and certificate, decoded once (step 11).
    pub key: Option<ServerKey>,
    /// The nodes (step 7); writes take the lock in write mode (step 9).
    pub space: RwLock<AddressSpace>,
    /// Next secure channel id (each channel gets a new one).
    pub next_channel_id: AtomicU32,
    /// Next session number (step 6).
    pub next_session_id: AtomicU32,
    /// Next subscription id (step 10).
    pub next_subscription_id: AtomicU32,
    /// When the server started (ServerStatus.StartTime).
    pub start_time: i64,
}

/// An OPC UA server.
pub struct Server {
    shared: Arc<Shared>,
}

impl Server {
    /// A server with the demo address space. Panics if the certificate or
    /// the key of `config` cannot be decoded.
    pub fn new(config: Config) -> Server {
        let key = config
            .certificate
            .as_ref()
            .map(|(cert, key)| ServerKey::new(cert, key).unwrap_or_else(|e| panic!("server certificate or key: {e}")));
        let start_time = now();
        let space = AddressSpace::demo(&config, start_time);
        Server {
            shared: Arc::new(Shared {
                config,
                key,
                space: RwLock::new(space),
                next_channel_id: AtomicU32::new(1),
                next_session_id: AtomicU32::new(1),
                next_subscription_id: AtomicU32::new(1),
                start_time,
            }),
        }
    }

    /// Accepts connections forever, each served by its own thread.
    pub fn serve(self, listener: TcpListener) {
        for stream in listener.incoming() {
            let Ok(stream) = stream else { continue };
            let shared = self.shared.clone();
            std::thread::spawn(move || Connection::new(stream, shared).run());
        }
    }
}
