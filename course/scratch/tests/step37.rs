//! Step 37: the command line and logging. The binary's usage and its
//! errors, the password hashing helper, a server started from the command
//! line (configuration, PKI, endpoints, rights, log file), a configuration
//! that does not load, and the rotation of the log file.

use fastua::client::Client;
use fastua::types::*;
use std::io::Write;
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Output, Stdio};
use std::time::{Duration, Instant};

/// The binary under test: yours when `cargo course` runs these tests from
/// outside your crate (`COURSE_CRATE_BIN`), the reference's in CI.
const BIN: &str = match option_env!("COURSE_CRATE_BIN") {
    Some(b) => b,
    None => match option_env!("CARGO_BIN_EXE_miniua") {
        Some(b) => b,
        None => panic!("no binary to test: run the tests with `cargo course scratch check`"),
    },
};

fn temp_dir(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("miniua-step37-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("config")).unwrap();
    dir
}

const PRESS: &str = r#"{ "Name": "Press", "Namespace": "urn:press",
  "Subscriptions": [ { "Name": "DATA", "Items": [
    { "Name": "Force", "NodeId": "i=1", "Type": "Double", "Writable": true } ] } ] }"#;

fn run(args: &[&str]) -> Output {
    Command::new(BIN).args(args).stdin(Stdio::null()).output().unwrap()
}

fn text(b: &[u8]) -> String {
    String::from_utf8_lossy(b).into_owned()
}

/// A child process killed when the test ends, even on a failed assertion.
struct Server(Child);

impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn free_port() -> u16 {
    TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port()
}

fn wait_for(addr: &str) {
    let t = Instant::now();
    while TcpStream::connect(addr).is_err() {
        assert!(t.elapsed() < Duration::from_secs(20), "the server did not listen on {addr}");
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// The SecurityPolicyUri of each endpoint GetEndpoints returns.
fn policies(c: &mut Client) -> Vec<String> {
    let (_, body) = c
        .call(ids::GET_ENDPOINTS_REQUEST, |w| {
            w.str(None);
            w.i32(0);
            w.i32(0);
        })
        .unwrap();
    let mut r = fastua::codec::Reader::new(body);
    fastua::client::skip_response_header(&mut r).unwrap();
    r.array(0, |r| {
        r.str()?;
        r.str()?;
        r.str()?;
        r.localized_text()?;
        r.i32()?;
        r.str()?;
        r.str()?;
        r.skip_string_array()?;
        r.bytes()?;
        r.u32()?;
        let policy = r.str()?.unwrap_or("").to_string();
        r.array(0, |r| {
            r.str()?;
            r.i32()?;
            r.str()?;
            r.str()?;
            r.str()?;
            Ok(())
        })?;
        r.str()?;
        r.u8()?;
        Ok(policy)
    })
    .unwrap()
}

#[test]
fn usage_and_errors() {
    let help = run(&["--help"]);
    assert!(help.status.success());
    let usage = text(&help.stdout);
    for option in ["--config", "--listen", "--endpoint", "--pki", "--endpoints", "--anonymous", "--log-file"] {
        assert!(usage.contains(option), "{option} missing from the usage");
    }
    // Errors: exit status 2, the reason then the usage on stderr.
    for (args, reason) in [
        (&["--bogus"][..], "unknown argument '--bogus'"),
        (&["--config"], "missing value for --config"),
        (&["--busy-poll", "soon"], "invalid --busy-poll 'soon'"),
        (&["--min-sampling-interval", "0.01"], "invalid --min-sampling-interval '0.01'"),
        (&["--anonymous", "admin"], "invalid access 'admin'"),
        (&["--endpoints", "none,rot13-encrypt"], "unknown endpoint 'rot13-encrypt'"),
        (&["--https-client-certs", "maybe"], "invalid --https-client-certs 'maybe'"),
    ] {
        let out = run(args);
        assert_eq!(out.status.code(), Some(2), "{args:?}");
        let err = text(&out.stderr);
        assert!(err.starts_with(reason), "{args:?}: {err}");
        assert!(err.contains("usage:"), "{args:?}");
    }
    #[cfg(not(windows))]
    {
        let out = run(&["service", "status"]);
        assert_eq!(out.status.code(), Some(2));
        assert!(text(&out.stderr).contains("Windows service"));
    }
}

#[test]
fn hash_password() {
    let mut child =
        Command::new(BIN).arg("hash-password").stdin(Stdio::piped()).stdout(Stdio::piped()).spawn().unwrap();
    child.stdin.take().unwrap().write_all(b"s3cret\r\n").unwrap();
    let out = child.wait_with_output().unwrap();
    assert!(out.status.success());
    let hash = text(&out.stdout).trim().to_string();
    assert!(!hash.contains("s3cret"));
    // The hash goes into a users file, and the line ending is not part of the password.
    let dir = temp_dir("hash");
    let users = dir.join("users.json");
    std::fs::write(&users, format!(r#"{{ "users": [ {{ "name": "op", "password": "{hash}", "write": true }} ] }}"#))
        .unwrap();
    let users = miniua::users::Users::load(&users).unwrap();
    assert_eq!(users.authenticate("op", b"s3cret"), Some(miniua::users::Access::ReadWrite));
    assert_eq!(users.authenticate("op", b"s3cret\r\n"), None);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_server_from_the_command_line() {
    let dir = temp_dir("serve");
    std::fs::write(dir.join("config/press.json"), PRESS).unwrap();
    let port = free_port();
    let addr = format!("127.0.0.1:{port}");
    let log = dir.join("logs/server.log");
    let _server = Server(
        Command::new(BIN)
            .args(["--config", dir.join("config").to_str().unwrap()])
            .args(["--pki", dir.join("pki").to_str().unwrap()])
            .args(["--listen", &addr, "--endpoint", &format!("opc.tcp://{addr}")])
            .args(["--application-uri", "urn:test:step37", "--anonymous", "write"])
            .args(["--endpoints", "none,ecc-nistp256-aesgcm-encrypt"])
            .args(["--log-file", log.to_str().unwrap()])
            .stderr(Stdio::null())
            .spawn()
            .unwrap(),
    );
    wait_for(&addr);

    let mut c = Client::connect(&addr, &format!("opc.tcp://{addr}")).unwrap();
    // The endpoints asked for, and nothing else.
    let policies = policies(&mut c);
    assert_eq!(policies.len(), 2, "{policies:?}");
    assert!(policies[0].ends_with("#None") && policies[1].ends_with("#ECC_nistP256_AesGcm"), "{policies:?}");
    // The namespace of the configuration, anonymous writers.
    c.create_session("cli").unwrap();
    let force = NodeId::Numeric(2, 1);
    assert_eq!(c.write(&[(force.clone(), Variant::Double(3.5))]).unwrap(), vec![status::GOOD]);
    assert_eq!(c.read(&[(force, 13)]).unwrap()[0].value, Some(Variant::Double(3.5)));
    let uri = c.read(&[(NodeId::ns0(2255), 13)]).unwrap();
    assert!(format!("{:?}", uri[0].value).contains("urn:press"));

    // The log file: what was loaded, where it listens, the session.
    let lines = std::fs::read_to_string(&log).unwrap();
    for expected in ["loaded ", "ns=2 urn:press", &format!("listening on {addr}"), "session 'cli'"] {
        assert!(lines.contains(expected), "{expected:?} missing from the log:\n{lines}");
    }
    // A PKI was created, with the server's own certificate.
    assert!(dir.join("pki/own/certs/fastua.der").exists());
    // A hot reload is logged too (step 36).
    std::fs::write(dir.join("config/press.json"), PRESS.replace("Force", "Torque")).unwrap();
    let t = Instant::now();
    while !std::fs::read_to_string(&log).unwrap().contains("configuration reloaded") {
        assert!(t.elapsed() < Duration::from_secs(10), "no reload in the log");
        std::thread::sleep(Duration::from_millis(50));
    }
    drop(_server);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_configuration_that_does_not_load() {
    let dir = temp_dir("broken");
    std::fs::write(dir.join("config/press.json"), "{ \"Name\": ").unwrap();
    let out = run(&[
        "--config",
        dir.join("config").to_str().unwrap(),
        "--pki",
        dir.join("pki").to_str().unwrap(),
        "--listen",
        &format!("127.0.0.1:{}", free_port()),
    ]);
    assert_eq!(out.status.code(), Some(2));
    // The PKI is opened first (and logs to stderr): the error is the last line.
    let err = text(&out.stderr);
    let last = err.lines().last().unwrap_or("");
    assert!(last.starts_with("cannot load configuration"), "{err}");
    assert!(last.contains("press.json"), "the file is named: {err}");
    // A port already taken.
    std::fs::write(dir.join("config/press.json"), PRESS).unwrap();
    let busy = TcpListener::bind("127.0.0.1:0").unwrap();
    let taken = busy.local_addr().unwrap().to_string();
    let out = run(&[
        "--config",
        dir.join("config").to_str().unwrap(),
        "--pki",
        dir.join("pki").to_str().unwrap(),
        "--listen",
        &taken,
    ]);
    assert_eq!(out.status.code(), Some(2));
    let err = text(&out.stderr);
    assert!(err.lines().last().unwrap_or("").starts_with(&format!("cannot listen on {taken}")), "{err}");
    let _ = std::fs::remove_dir_all(&dir);
}

/// The log sink of the library: one timestamped line per call, rotated to
/// `<file>.1` past ROTATE_BYTES. (One test only: the sink is per process.)
#[test]
fn the_log_file_rotates() {
    use miniua::logging;
    let dir = temp_dir("rotate");
    let path = dir.join("nested/miniua.log");
    assert!(!logging::is_file());
    logging::to_file(&path).unwrap();
    assert!(logging::is_file());
    logging::line(format_args!("first line"));
    let first = std::fs::read_to_string(&path).unwrap();
    assert!(first.starts_with('[') && first.ends_with("] first line\n"), "{first:?}");
    // [seconds.milliseconds]
    let stamp = &first[1..first.find(']').unwrap()];
    let (secs, millis) = stamp.split_once('.').unwrap();
    assert!(secs.parse::<u64>().unwrap() > 1_700_000_000 && millis.len() == 3, "{stamp}");

    let chunk = "x".repeat(1000);
    let lines = logging::ROTATE_BYTES / 1000 + 10;
    for _ in 0..lines {
        logging::line(format_args!("{chunk}"));
    }
    let old = Path::new(&format!("{}.1", path.display())).to_path_buf();
    let old_len = std::fs::metadata(&old).unwrap().len();
    let new_len = std::fs::metadata(&path).unwrap().len();
    assert!(old_len <= logging::ROTATE_BYTES && old_len > logging::ROTATE_BYTES - 2000, "{old_len}");
    assert!(new_len < logging::ROTATE_BYTES / 10, "the new file starts small: {new_len}");
    assert!(std::fs::read_to_string(&old).unwrap().starts_with(&first), "the first line went to .1");
    let _ = std::fs::remove_dir_all(&dir);
}
