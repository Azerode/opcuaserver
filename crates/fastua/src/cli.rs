//! Command line of the server: the options, their defaults and their parsing.

use fastua::crypto::{Mode, Policy};
use fastua::https::ClientAuth;
use fastua::server::ServerConfig;
use fastua::users::Access;
use std::path::PathBuf;
use std::time::Duration;

pub const USAGE: &str = "usage: fastua [options]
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

/// The server options, with their defaults (see [`USAGE`]).
pub struct Options {
    pub config_dir: PathBuf,
    pub pki_dir: PathBuf,
    pub listen: String,
    pub endpoint: Option<String>,
    pub app_uri: Option<String>,
    pub endpoints: Option<Vec<(Policy, Mode)>>,
    pub users_file: Option<PathBuf>,
    pub anonymous: Option<Access>,
    pub x509_users: Access,
    pub trust_all: bool,
    pub busy_poll: Duration,
    pub busy_poll_threads: usize,
    pub min_publishing: Option<f64>,
    pub min_sampling: Option<f64>,
    pub event_history: usize,
    pub session_diagnostics: bool,
    pub history_dir: Option<PathBuf>,
    pub https_listen: Option<String>,
    pub https_endpoint: Option<String>,
    pub https_clients: ClientAuth,
    pub log_file: Option<PathBuf>,
}

impl Default for Options {
    fn default() -> Self {
        Options {
            config_dir: PathBuf::from("config/machines"),
            pki_dir: PathBuf::from("pki"),
            listen: "0.0.0.0:4840".to_string(),
            endpoint: None,
            app_uri: None,
            endpoints: None,
            users_file: None,
            anonymous: Some(Access::ReadOnly),
            x509_users: Access::ReadWrite,
            trust_all: false,
            // Windows wakes a thread blocked in recv 20 to 50 us after the data
            // arrives (CI runners, docs/performance.md#windows): a short spin
            // catches back-to-back requests. Linux keeps the opt-in default.
            busy_poll: Duration::from_micros(if cfg!(windows) { 50 } else { 0 }),
            busy_poll_threads: 0,
            min_publishing: None,
            min_sampling: None,
            event_history: 0,
            session_diagnostics: false,
            history_dir: None,
            https_listen: None,
            https_endpoint: None,
            https_clients: ClientAuth::Optional,
            log_file: None,
        }
    }
}

impl Options {
    /// Parses the server options. Exits with the usage on an invalid option;
    /// returns `None` after printing the usage for `--help`.
    pub fn parse(args: Vec<String>) -> Option<Options> {
        let mut o = Options::default();
        let mut args = args.into_iter();
        while let Some(a) = args.next() {
            let mut value =
                |name: &str| args.next().unwrap_or_else(|| fail(format!("missing value for {name}\n\n{USAGE}")));
            match a.as_str() {
                "--config" => o.config_dir = PathBuf::from(value("--config")),
                "--pki" => o.pki_dir = PathBuf::from(value("--pki")),
                "--listen" => o.listen = value("--listen"),
                "--endpoint" => o.endpoint = Some(value("--endpoint")),
                "--application-uri" => o.app_uri = Some(value("--application-uri")),
                "--endpoints" => o.endpoints = Some(parse_endpoints(&value("--endpoints"))),
                "--users" => o.users_file = Some(PathBuf::from(value("--users"))),
                "--anonymous" => o.anonymous = parse_access(&value("--anonymous"), true),
                "--x509-users" => o.x509_users = parse_access(&value("--x509-users"), false).unwrap(),
                "--trust-all-clients" => o.trust_all = true,
                "--busy-poll" => {
                    let v = value("--busy-poll");
                    let us = v.parse().unwrap_or_else(|_| invalid("--busy-poll", &v));
                    o.busy_poll = Duration::from_micros(us);
                }
                "--busy-poll-threads" => {
                    let v = value("--busy-poll-threads");
                    o.busy_poll_threads =
                        v.parse().ok().filter(|n: &usize| *n > 0).unwrap_or_else(|| invalid("--busy-poll-threads", &v));
                }
                "--min-publishing-interval" => o.min_publishing = Some(parse_interval(&a, &value(&a))),
                "--min-sampling-interval" => o.min_sampling = Some(parse_interval(&a, &value(&a))),
                "--https-listen" => o.https_listen = Some(value("--https-listen")),
                "--https-endpoint" => o.https_endpoint = Some(value("--https-endpoint")),
                "--https-client-certs" => {
                    o.https_clients = match value("--https-client-certs").as_str() {
                        "off" => ClientAuth::Off,
                        "optional" => ClientAuth::Optional,
                        "required" => ClientAuth::Required,
                        v => invalid("--https-client-certs", v),
                    }
                }
                "--history-dir" => o.history_dir = Some(PathBuf::from(value("--history-dir"))),
                "--event-history" => {
                    let v = value("--event-history");
                    o.event_history = v.parse().unwrap_or_else(|_| invalid("--event-history", &v));
                }
                "--session-diagnostics" => o.session_diagnostics = true,
                "--log-file" => o.log_file = Some(PathBuf::from(value("--log-file"))),
                "-h" | "--help" => {
                    println!("{USAGE}");
                    return None;
                }
                other => fail(format!("unknown argument '{other}'\n\n{USAGE}")),
            }
        }
        Some(o)
    }
}

fn invalid(option: &str, value: &str) -> ! {
    fail(format!("invalid {option} '{value}'\n\n{USAGE}"))
}

/// A minimum interval in milliseconds, at least 0.05.
fn parse_interval(option: &str, v: &str) -> f64 {
    v.parse()
        .ok()
        .filter(|m: &f64| m.is_finite() && *m >= 0.05)
        .unwrap_or_else(|| fail(format!("invalid {option} '{v}' (milliseconds, at least 0.05)\n\n{USAGE}")))
}

pub fn fail(msg: String) -> ! {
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
