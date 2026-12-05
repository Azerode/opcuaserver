//! miniua: the OPC UA server you build step by step in the
//! build-from-scratch track of the fastua course (`course/scratch`).
//!
//! This is the reference solution after the last step. Each module says
//! which step writes it.

pub mod address_space;
pub mod channel;
pub mod codec;
pub mod connection;
pub mod crypto;
pub mod server;
pub mod services;
pub mod session;
pub mod subscription;
pub mod transport;
pub mod types;
