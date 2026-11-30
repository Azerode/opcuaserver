use fastua::address_space::ServerInfo;
use fastua::crypto::{Mode, Policy};
use fastua::pki::Pki;
use fastua::reload::Store;
use fastua::server::{Server, ServerConfig};
use fastua::users::{hash_password, Access, Users};
use std::net::TcpListener;
use std::path::PathBuf;

#[cfg(windows)]
mod winservice;

const USAGE: &str = "usage: fastua [options]
       fastua hash-password            read a password on stdin, print its hash for the users file
       fastua service install|uninstall|start|stop|status [--service-name NAME] [options]
                                       Windows service management (see docs/windows-service.md)

  --config DIR            directory of namespace files, watched for changes (default: config/machines)
  --listen ADDR:PORT      address to bind (default: 0.0.0.0:4840)
  --endpoint URL          endpoint URL advertised to clients (default: opc.tcp://<hostname>:<port>)
  --application-uri URI   ApplicationUri of this server (default: urn:<hostname>:fastua)
  --pki DIR               certificate store (default: pki); a self-signed certificate is created if missing
  --https-listen ADDR:PORT   also serve the HTTPS transport (opc.https, https-uabinary)
                          with the application certificate as TLS certificate
  --https-endpoint URL    HTTPS endpoint URL advertised (default: opc.https://<hostname>:<port>)
  --https-client-certs off|optional|required
                          TLS client certificates, checked against the trust list (default: optional)
  --endpoints LIST        comma-separated endpoints to offer (default: all but the deprecated ones):
                            none, basic256sha256-sign, basic256sha256-encrypt,
                            aes128-sign, aes128-encrypt, aes256-sign, aes256-encrypt,
                            ecc-<curve>-<cipher>-sign|encrypt with curve nistp256,
                            nistp384 or curve25519 and cipher aesgcm or chachapoly
                            (e.g. ecc-nistp256-aesgcm-encrypt), the deprecated
                            ecc-nistp256-sign|encrypt, ecc-nistp384-sign|encrypt,
                            and default (the default list)
  --users FILE            users file enabling user name / password login
  --anonymous off|read|write   rights of anonymous users (default: read)
  --x509-users read|write      rights of users with a trusted certificate (default: write)
  --trust-all-clients     accept any client certificate (development only)
  --busy-poll US          poll each connection for US microseconds before sleeping
                          (lower latency, one busy core per active connection;
                          default: off on Linux, 50 on Windows, where waking a
                          sleeping thread costs 20 to 50 us; 0 turns it off)
  --busy-poll-threads N   at most N connections busy-poll at once, the others sleep
                          (default: cores - 1); fewer when the CPUs are busy
  --min-publishing-interval MS   fastest subscription publishing interval (default: 1, minimum 0.05)
  --min-sampling-interval MS     fastest monitored item sampling interval (default: 1, minimum 0.05)
  --history-dir DIR       keep the history of historized variables in DIR across restarts
                          (written every second by a background thread)
  --event-history N       keep the last N events for HistoryRead on the Server object (default: 0, off)
  --session-diagnostics   count requests per session for SessionDiagnosticsArray (EnabledFlag true)
  --log-file FILE         append log lines to FILE instead of stderr, rotated to FILE.1 at 10 MB
                          (the Windows service defaults to logs\\fastua.log beside fastua.exe)";

fn fail(msg: String) -> ! {
    if fastua::logging::is_file() {
        fastua::log!("{msg}");
    }
    eprintln!("{msg}");
    std::process::exit(2)
}

fn parse_endpoints(list: &str) -> Vec<(Policy, Mode)> {
    list.split(',')
        .flat_map(|e| match e.trim().to_ascii_lowercase().as_str() {
            "default" => ServerConfig::all_endpoints(String::new(), String::new()).endpoints,
            other => vec![parse_endpoint(other)],
        })
        .collect()
}

fn parse_endpoint(name: &str) -> (Policy, Mode) {
    match name {
        "none" => (Policy::None, Mode::None),
        "basic256sha256-sign" => (Policy::Basic256Sha256, Mode::Sign),
        "basic256sha256-encrypt" => (Policy::Basic256Sha256, Mode::SignAndEncrypt),
        "aes128-sign" => (Policy::Aes128Sha256RsaOaep, Mode::Sign),
        "aes128-encrypt" => (Policy::Aes128Sha256RsaOaep, Mode::SignAndEncrypt),
        "aes256-sign" => (Policy::Aes256Sha256RsaPss, Mode::Sign),
        "aes256-encrypt" => (Policy::Aes256Sha256RsaPss, Mode::SignAndEncrypt),
        other => parse_ecc_endpoint(other).unwrap_or_else(|| fail(format!("unknown endpoint '{other}'\n\n{USAGE}"))),
    }
}

/// `ecc-<curve>-<cipher>-sign|encrypt`, or `ecc-<curve>-sign|encrypt` for
/// the deprecated ECC_nistP256 / ECC_nistP384.
fn parse_ecc_endpoint(name: &str) -> Option<(Policy, Mode)> {
    let rest = name.strip_prefix("ecc-")?;
    let (suite, mode) = rest.rsplit_once('-')?;
    let mode = match mode {
        "sign" => Mode::Sign,
        "encrypt" => Mode::SignAndEncrypt,
        _ => return None,
    };
    let suite = fastua::ecc::Suite::every().find(|s| {
        let uri = s.uri().rsplit_once("#ECC_").map(|(_, n)| n.to_ascii_lowercase().replace('_', "-"));
        uri.as_deref() == Some(suite)
    })?;
    Some((Policy::Ecc(suite), mode))
}

fn parse_access(v: &str, allow_off: bool) -> Option<Access> {
    match v {
        "off" if allow_off => None,
        "read" => Some(Access::ReadOnly),
        "write" => Some(Access::ReadWrite),
        _ => fail(format!("invalid access '{v}'\n\n{USAGE}")),
    }
}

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
    let mut config_dir = PathBuf::from("config/machines");
    let mut pki_dir = PathBuf::from("pki");
    let mut listen = "0.0.0.0:4840".to_string();
    let mut endpoint: Option<String> = None;
    let mut app_uri: Option<String> = None;
    let mut endpoints: Option<Vec<(Policy, Mode)>> = None;
    let mut users_file: Option<PathBuf> = None;
    let mut anonymous = Some(Access::ReadOnly);
    let mut x509_users = Access::ReadWrite;
    let mut trust_all = false;
    // Windows wakes a thread blocked in recv 20 to 50 us after the data
    // arrives (CI runners, docs/performance.md#windows): a short spin
    // catches back-to-back requests. Linux keeps the opt-in default.
    let mut busy_poll = std::time::Duration::from_micros(if cfg!(windows) { 50 } else { 0 });
    let mut busy_poll_threads = 0;
    let mut min_publishing: Option<f64> = None;
    let mut min_sampling: Option<f64> = None;
    let mut event_history = 0usize;
    let mut session_diagnostics = false;
    let mut history_dir: Option<PathBuf> = None;
    let mut https_listen: Option<String> = None;
    let mut https_endpoint: Option<String> = None;
    let mut https_clients = fastua::https::ClientAuth::Optional;

    let mut log_file: Option<PathBuf> = None;

    let mut args = args.into_iter();
    while let Some(a) = args.next() {
        let mut value =
            |name: &str| args.next().unwrap_or_else(|| fail(format!("missing value for {name}\n\n{USAGE}")));
        match a.as_str() {
            "--config" => config_dir = PathBuf::from(value("--config")),
            "--pki" => pki_dir = PathBuf::from(value("--pki")),
            "--listen" => listen = value("--listen"),
            "--endpoint" => endpoint = Some(value("--endpoint")),
            "--application-uri" => app_uri = Some(value("--application-uri")),
            "--endpoints" => endpoints = Some(parse_endpoints(&value("--endpoints"))),
            "--users" => users_file = Some(PathBuf::from(value("--users"))),
            "--anonymous" => anonymous = parse_access(&value("--anonymous"), true),
            "--x509-users" => x509_users = parse_access(&value("--x509-users"), false).unwrap(),
            "--trust-all-clients" => trust_all = true,
            "--busy-poll" => {
                let v = value("--busy-poll");
                let us: u64 = v.parse().unwrap_or_else(|_| fail(format!("invalid --busy-poll '{v}'\n\n{USAGE}")));
                busy_poll = std::time::Duration::from_micros(us);
            }
            "--busy-poll-threads" => {
                let v = value("--busy-poll-threads");
                busy_poll_threads = v
                    .parse()
                    .ok()
                    .filter(|n: &usize| *n > 0)
                    .unwrap_or_else(|| fail(format!("invalid --busy-poll-threads '{v}'\n\n{USAGE}")));
            }
            "--min-publishing-interval" | "--min-sampling-interval" => {
                let v = value(&a);
                let ms: f64 = v
                    .parse()
                    .ok()
                    .filter(|m: &f64| m.is_finite() && *m >= 0.05)
                    .unwrap_or_else(|| fail(format!("invalid {a} '{v}' (milliseconds, at least 0.05)\n\n{USAGE}")));
                if a == "--min-publishing-interval" {
                    min_publishing = Some(ms);
                } else {
                    min_sampling = Some(ms);
                }
            }
            "--https-listen" => https_listen = Some(value("--https-listen")),
            "--https-endpoint" => https_endpoint = Some(value("--https-endpoint")),
            "--https-client-certs" => {
                use fastua::https::ClientAuth;
                https_clients = match value("--https-client-certs").as_str() {
                    "off" => ClientAuth::Off,
                    "optional" => ClientAuth::Optional,
                    "required" => ClientAuth::Required,
                    v => fail(format!("invalid --https-client-certs '{v}'\n\n{USAGE}")),
                }
            }
            "--history-dir" => history_dir = Some(PathBuf::from(value("--history-dir"))),
            "--event-history" => {
                let v = value("--event-history");
                event_history = v.parse().unwrap_or_else(|_| fail(format!("invalid --event-history '{v}'\n\n{USAGE}")));
            }
            "--session-diagnostics" => session_diagnostics = true,
            "--log-file" => log_file = Some(PathBuf::from(value("--log-file"))),
            "-h" | "--help" => {
                println!("{USAGE}");
                return;
            }
            other => fail(format!("unknown argument '{other}'\n\n{USAGE}")),
        }
    }
    if check_only {
        return;
    }
    if let Some(f) = &log_file {
        fastua::logging::to_file(f).unwrap_or_else(|e| fail(format!("cannot open log file {}: {e}", f.display())));
    }

    let hostname = std::fs::read_to_string("/proc/sys/kernel/hostname")
        .map(|s| s.trim().to_string())
        .or_else(|_| std::env::var("HOSTNAME"))
        .or_else(|_| std::env::var("COMPUTERNAME"))
        .unwrap_or_else(|_| "localhost".into());
    let port = listen.rsplit(':').next().unwrap_or("4840");
    let endpoint = endpoint.unwrap_or_else(|| format!("opc.tcp://{hostname}:{port}"));
    let mut limits = fastua::server::Limits::default();
    if let Some(ms) = min_publishing {
        limits.min_publishing_interval_ms = ms;
    }
    if let Some(ms) = min_sampling {
        limits.min_sampling_interval_ms = ms;
    }
    limits.event_history = event_history;
    let info = ServerInfo {
        application_uri: app_uri.unwrap_or_else(|| format!("urn:{hostname}:fastua")),
        limits: limits.clone(),
        ..ServerInfo::default()
    };

    let pki = Pki::open(&pki_dir, &info.application_uri, &hostname, trust_all)
        .unwrap_or_else(|e| fail(format!("cannot open PKI: {e}")));
    if trust_all {
        fastua::log!("WARNING: --trust-all-clients accepts any client certificate");
    }
    let users = match &users_file {
        Some(f) => Users::load(f).unwrap_or_else(|e| fail(format!("cannot load users: {e}"))),
        None => Users::default(),
    };

    let store = Store::open(&config_dir, info).unwrap_or_else(|e| fail(format!("cannot load configuration: {e}")));
    {
        let s = store.load();
        fastua::log!("loaded {} nodes in {} namespaces from {}", s.len(), s.namespaces.len(), config_dir.display());
        for (i, ns) in s.namespaces.iter().enumerate() {
            fastua::log!("  ns={i} {ns}");
        }
    }
    if let Some(dir) = &history_dir {
        let mut p = fastua::persist::Persistence::open(dir)
            .unwrap_or_else(|e| fail(format!("cannot open history directory {}: {e}", dir.display())));
        p.pass(&store.load_full());
        fastua::log!("history persisted in {}", dir.display());
        p.spawn(store.clone(), std::time::Duration::from_secs(1));
    }
    if let Err(e) = store.watch() {
        fail(format!("cannot watch {}: {e}", config_dir.display()));
    }

    let listener = TcpListener::bind(&listen).unwrap_or_else(|e| fail(format!("cannot listen on {listen}: {e}")));
    let mut config = ServerConfig::all_endpoints(listen.clone(), endpoint.clone());
    if let Some(e) = endpoints {
        config.endpoints = e;
    }
    config.anonymous = anonymous;
    config.x509_users = x509_users;
    config.busy_poll = busy_poll;
    config.session_diagnostics = session_diagnostics;
    config.busy_poll_threads = busy_poll_threads;
    config.limits = limits;
    let https = https_listen.as_ref().map(|addr| {
        let listener =
            TcpListener::bind(addr).unwrap_or_else(|e| fail(format!("cannot listen on {addr} (HTTPS): {e}")));
        let port = addr.rsplit(':').next().unwrap_or("443");
        let url = https_endpoint.clone().unwrap_or_else(|| format!("opc.https://{hostname}:{port}"));
        let key = std::fs::read(pki_dir.join("own/private/fastua.pk8"))
            .unwrap_or_else(|e| fail(format!("cannot read the private key for HTTPS: {e}")));
        let tls = fastua::https::tls_config(pki.certificate_for(Policy::None), &key, https_clients)
            .unwrap_or_else(|e| fail(format!("cannot set up TLS: {e}")));
        config.https_url = Some(url.clone());
        (listener, tls, url, addr.clone())
    });
    if !busy_poll.is_zero() {
        fastua::log!("busy-polling connections for {} us before sleeping", busy_poll.as_micros());
    }
    for (p, m) in &config.endpoints {
        fastua::log!("endpoint {endpoint} {p:?} {m:?}");
    }
    fastua::log!("listening on {listen}");
    let server = Server::new(store, config, pki, users);
    if let Some((listener, tls, url, addr)) = https {
        fastua::log!("endpoint {url} None None (HTTPS)");
        fastua::log!("listening on {addr} (HTTPS)");
        let server = server.clone();
        std::thread::spawn(move || fastua::https::serve(server, listener, tls));
    }
    if let Err(e) = server.serve(listener) {
        fail(format!("server stopped: {e}"));
    }
}
