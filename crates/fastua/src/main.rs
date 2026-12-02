//! The `fastua` executable: command line, startup and the Windows service.

use cli::{fail, Options};
use fastua::address_space::ServerInfo;
use fastua::crypto::Policy;
use fastua::pki::Pki;
use fastua::reload::Store;
use fastua::server::{Limits, Server, ServerConfig};
use fastua::users::{hash_password, Users};
use std::net::TcpListener;
use std::path::Path;
use std::sync::Arc;

mod cli;
#[cfg(windows)]
mod winservice;

fn main() {
    let mut args = std::env::args().skip(1).peekable();
    match args.peek().map(String::as_str) {
        Some("hash-password") => {
            let mut line = String::new();
            std::io::stdin().read_line(&mut line).expect("cannot read stdin");
            println!("{}", hash_password(line.trim_end_matches(['\r', '\n'])));
        }
        Some("service") => {
            args.next();
            #[cfg(windows)]
            winservice::command(args.collect());
            #[cfg(not(windows))]
            fail("'fastua service' manages a Windows service; on Linux use systemd or Docker".into());
        }
        _ => run(args.collect(), false),
    }
}

/// Parses the server options and runs the server (never returns), or only
/// checks the options when `check_only` (used by `service install`).
fn run(args: Vec<String>, check_only: bool) {
    let Some(o) = Options::parse(args) else { return };
    if check_only {
        return;
    }
    if let Some(f) = &o.log_file {
        fastua::logging::to_file(f).unwrap_or_else(|e| fail(format!("cannot open log file {}: {e}", f.display())));
    }

    let hostname = hostname();
    let port = o.listen.rsplit(':').next().unwrap_or("4840");
    let endpoint = o.endpoint.clone().unwrap_or_else(|| format!("opc.tcp://{hostname}:{port}"));
    let limits = limits(&o);
    let info = ServerInfo {
        application_uri: o.app_uri.clone().unwrap_or_else(|| format!("urn:{hostname}:fastua")),
        limits: limits.clone(),
        ..ServerInfo::default()
    };

    let pki = Pki::open(&o.pki_dir, &info.application_uri, &hostname, o.trust_all)
        .unwrap_or_else(|e| fail(format!("cannot open PKI: {e}")));
    if o.trust_all {
        fastua::log!("WARNING: --trust-all-clients accepts any client certificate");
    }
    let users = match &o.users_file {
        Some(f) => Users::load(f).unwrap_or_else(|e| fail(format!("cannot load users: {e}"))),
        None => Users::default(),
    };

    let store = open_store(&o.config_dir, info);
    if let Some(dir) = &o.history_dir {
        persist_history(dir, &store);
    }
    if let Err(e) = store.watch() {
        fail(format!("cannot watch {}: {e}", o.config_dir.display()));
    }

    let listener = TcpListener::bind(&o.listen).unwrap_or_else(|e| fail(format!("cannot listen on {}: {e}", o.listen)));
    let mut config = server_config(&o, &endpoint, limits);
    let https = o.https_listen.as_ref().map(|addr| Https::bind(&o, addr, &hostname, &pki, &mut config));
    if !o.busy_poll.is_zero() {
        fastua::log!("busy-polling connections for {} us before sleeping", o.busy_poll.as_micros());
    }
    for (p, m) in &config.endpoints {
        fastua::log!("endpoint {endpoint} {p:?} {m:?}");
    }
    fastua::log!("listening on {}", o.listen);
    let server = Server::new(store, config, pki, users);
    if let Some(https) = https {
        https.spawn(&server);
    }
    if let Err(e) = server.serve(listener) {
        fail(format!("server stopped: {e}"));
    }
}

fn hostname() -> String {
    std::fs::read_to_string("/proc/sys/kernel/hostname")
        .map(|s| s.trim().to_string())
        .or_else(|_| std::env::var("HOSTNAME"))
        .or_else(|_| std::env::var("COMPUTERNAME"))
        .unwrap_or_else(|_| "localhost".into())
}

fn limits(o: &Options) -> Limits {
    let mut limits = Limits::default();
    if let Some(ms) = o.min_publishing {
        limits.min_publishing_interval_ms = ms;
    }
    if let Some(ms) = o.min_sampling {
        limits.min_sampling_interval_ms = ms;
    }
    limits.event_history = o.event_history;
    limits
}

/// Loads the namespace files and logs what was loaded.
fn open_store(config_dir: &Path, info: ServerInfo) -> Arc<Store> {
    let store = Store::open(config_dir, info).unwrap_or_else(|e| fail(format!("cannot load configuration: {e}")));
    let s = store.load();
    fastua::log!("loaded {} nodes in {} namespaces from {}", s.len(), s.namespaces.len(), config_dir.display());
    for (i, ns) in s.namespaces.iter().enumerate() {
        fastua::log!("  ns={i} {ns}");
    }
    store
}

/// Restores the history kept in `dir` and saves it every second.
fn persist_history(dir: &Path, store: &Arc<Store>) {
    let mut p = fastua::persist::Persistence::open(dir)
        .unwrap_or_else(|e| fail(format!("cannot open history directory {}: {e}", dir.display())));
    p.pass(&store.load_full());
    fastua::log!("history persisted in {}", dir.display());
    p.spawn(store.clone(), std::time::Duration::from_secs(1));
}

fn server_config(o: &Options, endpoint: &str, limits: Limits) -> ServerConfig {
    let mut config = ServerConfig::all_endpoints(o.listen.clone(), endpoint.to_string());
    if let Some(e) = &o.endpoints {
        config.endpoints = e.clone();
    }
    config.anonymous = o.anonymous;
    config.x509_users = o.x509_users;
    config.busy_poll = o.busy_poll;
    config.session_diagnostics = o.session_diagnostics;
    config.busy_poll_threads = o.busy_poll_threads;
    config.limits = limits;
    config
}

/// The HTTPS transport (`--https-listen`), bound before the server starts.
struct Https {
    listener: TcpListener,
    tls: Arc<rustls::ServerConfig>,
    url: String,
    addr: String,
}

impl Https {
    /// Binds the HTTPS listener and advertises its endpoint in `config`.
    fn bind(o: &Options, addr: &str, hostname: &str, pki: &Pki, config: &mut ServerConfig) -> Https {
        let listener =
            TcpListener::bind(addr).unwrap_or_else(|e| fail(format!("cannot listen on {addr} (HTTPS): {e}")));
        let port = addr.rsplit(':').next().unwrap_or("443");
        let url = o.https_endpoint.clone().unwrap_or_else(|| format!("opc.https://{hostname}:{port}"));
        let key = std::fs::read(o.pki_dir.join("own/private/fastua.pk8"))
            .unwrap_or_else(|e| fail(format!("cannot read the private key for HTTPS: {e}")));
        let tls = fastua::https::tls_config(pki.certificate_for(Policy::None), &key, o.https_clients)
            .unwrap_or_else(|e| fail(format!("cannot set up TLS: {e}")));
        config.https_url = Some(url.clone());
        Https { listener, tls, url, addr: addr.to_string() }
    }

    fn spawn(self, server: &Arc<Server>) {
        fastua::log!("endpoint {} None None (HTTPS)", self.url);
        fastua::log!("listening on {} (HTTPS)", self.addr);
        let server = server.clone();
        std::thread::spawn(move || fastua::https::serve(server, self.listener, self.tls));
    }
}
