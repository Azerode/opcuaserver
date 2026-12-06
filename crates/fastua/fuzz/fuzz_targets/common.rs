//! One in-process fastua server on a loopback socket, shared by the targets
//! that talk to a real server.

use fastua::address_space::ServerInfo;
use fastua::pki::Pki;
use fastua::reload::Store;
use fastua::server::{Server, ServerConfig};
use fastua::users::{Access, Users};
use std::net::TcpListener;
use std::sync::OnceLock;

const NAMESPACE: &str = r#"{ "Name": "Fuzz", "Namespace": "urn:fuzz",
  "Subscriptions": [ { "Name": "DATA", "Items": [
    { "Name": "Speed", "NodeId": "ns=1;i=1", "Type": "System.Double", "Historizing": true },
    { "Name": "Count", "NodeId": "ns=1;i=2", "Type": "System.Int32" },
    { "Name": "Label", "NodeId": "ns=1;s=Label", "Type": "String" } ] } ] }"#;

/// Address of the server, started on first use (anonymous read/write,
/// no session limit).
pub fn server() -> &'static str {
    static ADDR: OnceLock<String> = OnceLock::new();
    ADDR.get_or_init(|| {
        let dir = std::env::temp_dir().join(format!("fastua-fuzz-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("fuzz.json"), NAMESPACE).unwrap();
        let store = Store::open(&dir, ServerInfo::default()).unwrap();
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap().to_string();
        let mut config = ServerConfig::all_endpoints(addr.clone(), format!("opc.tcp://{addr}"));
        config.anonymous = Some(Access::ReadWrite);
        // Sessions of dropped connections stay until their timeout, and inputs
        // may create sessions: no limit, so that the harness never runs out.
        config.limits.max_sessions = usize::MAX;
        let pki = Pki::open(&dir.join("pki"), "urn:fuzz:fastua", "localhost", false).unwrap();
        let server = Server::new(store, config, pki, Users::default());
        std::thread::spawn(move || server.serve(listener));
        addr
    })
}
