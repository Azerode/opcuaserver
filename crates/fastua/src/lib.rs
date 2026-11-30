//! fastua: an ultra-light, ultra-fast OPC UA server.

pub mod address_space;
pub mod aggregates;
pub mod alarms;
pub mod channel;
pub mod client;
pub mod codec;
pub mod config;
pub mod crypto;
pub mod diagnostics;
pub mod ecc;
pub mod events;
pub mod history;
pub mod https;
pub mod json;
pub mod logging;
pub mod net;
pub mod ns0;
pub mod persist;
pub mod pki;
pub mod reload;
pub mod server;
pub mod services;
pub mod subscription;
pub mod types;
pub mod users;
pub mod value;

/// Minimal logger: timestamped line on stderr, or in the log file set with
/// [`logging::to_file`]. Never used on the hot path.
#[macro_export]
macro_rules! log {
    ($($arg:tt)*) => {
        $crate::logging::line(format_args!($($arg)*))
    };
}
