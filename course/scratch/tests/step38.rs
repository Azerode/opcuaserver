//! Step 38: running as a service. What a supervisor (systemd, Docker, the
//! Windows service manager) relies on: defaults that resolve in the working
//! directory, a restart that keeps the server's identity and its history;
//! then, on Windows, the `service` commands and a service installed,
//! started, reached, stopped and removed.

use fastua::client::Client;
use fastua::types::*;
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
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

const OVEN: &str = r#"{ "Name": "Oven", "Namespace": "urn:oven",
  "Subscriptions": [ { "Name": "DATA", "Items": [
    { "Name": "Temp", "NodeId": "i=1", "Type": "Double", "Writable": true, "Historizing": true } ] } ] }"#;

const TEMP: NodeId = NodeId::Numeric(2, 1);

fn temp_dir(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("miniua-step38-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

/// A server process, killed when dropped (as a supervisor stops it).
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

fn start(cwd: &Path, args: &[&str]) -> Server {
    Server(Command::new(BIN).current_dir(cwd).args(args).stderr(Stdio::null()).spawn().unwrap())
}

fn connect(addr: &str) -> Client {
    let t = Instant::now();
    loop {
        if TcpStream::connect(addr).is_ok() {
            if let Ok(mut c) = Client::connect(addr, &format!("opc.tcp://{addr}")) {
                c.create_session("step38").unwrap();
                return c;
            }
        }
        assert!(t.elapsed() < Duration::from_secs(20), "no server on {addr}");
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// Docker's WORKDIR and systemd's WorkingDirectory: with no path option,
/// everything resolves in the working directory.
#[test]
fn defaults_resolve_in_the_working_directory() {
    let dir = temp_dir("defaults");
    std::fs::create_dir_all(dir.join("config/machines")).unwrap();
    std::fs::write(dir.join("config/machines/oven.json"), OVEN).unwrap();
    let addr = format!("127.0.0.1:{}", free_port());
    let server = start(&dir, &["--listen", &addr, "--anonymous", "write"]);
    let mut c = connect(&addr);
    assert_eq!(c.write(&[(TEMP, Variant::Double(180.0))]).unwrap(), vec![status::GOOD]);
    // config/machines was found, pki/ was created there.
    assert!(dir.join("pki/own/certs/fastua.der").exists());
    assert!(dir.join("pki/own/private/fastua.pk8").exists());
    drop(server);
    let _ = std::fs::remove_dir_all(&dir);
}

/// A supervisor restarts the server (an update, a crash): clients find the
/// same certificate, and the history kept with --history-dir.
#[test]
fn a_restart_keeps_identity_and_history() {
    let dir = temp_dir("restart");
    std::fs::create_dir_all(dir.join("config")).unwrap();
    std::fs::write(dir.join("config/oven.json"), OVEN).unwrap();
    let addr = format!("127.0.0.1:{}", free_port());
    let args =
        ["--config", "config", "--pki", "pki", "--history-dir", "history", "--listen", &addr, "--anonymous", "write"];

    let server = start(&dir, &args);
    let mut c = connect(&addr);
    for v in [20.0, 21.5, 23.0] {
        assert_eq!(c.write(&[(TEMP, Variant::Double(v))]).unwrap(), vec![status::GOOD]);
        std::thread::sleep(Duration::from_millis(5));
    }
    let cert = std::fs::read(dir.join("pki/own/certs/fastua.der")).unwrap();
    // The history is written every second: wait for one pass, then kill
    // the process without warning (SIGKILL, TerminateProcess).
    std::thread::sleep(Duration::from_millis(1500));
    drop(server);

    let server = start(&dir, &args);
    let mut c = connect(&addr);
    assert_eq!(std::fs::read(dir.join("pki/own/certs/fastua.der")).unwrap(), cert, "the same certificate");
    let mut details = Vec::new();
    {
        let mut w = fastua::codec::Writer::new(&mut details);
        w.bool(false);
        w.i64(1);
        w.i64(i64::MAX / 2);
        w.u32(0);
        w.bool(false);
    }
    let r =
        c.history_read(ids::READ_RAW_MODIFIED_DETAILS_ENCODING, &details, 0, false, &[(TEMP, None)]).unwrap().unwrap();
    let values: Vec<_> = r[0].values.iter().map(|d| d.value.clone()).collect();
    assert_eq!(
        values,
        vec![Some(Variant::Double(20.0)), Some(Variant::Double(21.5)), Some(Variant::Double(23.0))],
        "the history survived the restart"
    );
    // The last value is not restored as the current value: after a restart
    // the variable waits for its source.
    let now = c.read(&[(TEMP, 13)]).unwrap();
    assert_eq!(now[0].status, Some(status::UNCERTAIN_INITIAL_VALUE));
    drop(server);
    let _ = std::fs::remove_dir_all(&dir);
}

#[cfg(windows)]
mod windows {
    use super::*;

    fn service(args: &[&str]) -> std::process::Output {
        Command::new(BIN).arg("service").args(args).output().unwrap()
    }

    fn text(b: &[u8]) -> String {
        String::from_utf8_lossy(b).into_owned()
    }

    /// The commands that do not change the system.
    #[test]
    fn service_commands() {
        let help = service(&["--help"]);
        assert!(help.status.success());
        assert!(text(&help.stdout).contains("install"));
        let unknown = service(&["dance"]);
        assert_eq!(unknown.status.code(), Some(2));
        assert!(text(&unknown.stderr).contains("unknown service command 'dance'"));
        let extra = service(&["status", "--listen", "0.0.0.0:4840"]);
        assert_eq!(extra.status.code(), Some(2));
        assert!(text(&extra.stderr).contains("takes no server options"));
        let name = format!("miniua-step38-none-{}", std::process::id());
        let missing = service(&["status", "--service-name", &name]);
        assert_eq!(missing.status.code(), Some(2));
        assert!(text(&missing.stderr).contains("not installed"), "{}", text(&missing.stderr));
        // install checks the server options before touching the service manager.
        let bad = service(&["install", "--service-name", &name, "--no-such-option"]);
        assert_eq!(bad.status.code(), Some(2));
        assert!(text(&bad.stderr).contains("unknown argument '--no-such-option'"));
    }

    /// Install, start, reach, stop, remove. Needs an elevated prompt (CI
    /// runners have one); skipped otherwise.
    #[test]
    fn service_lifecycle() {
        let name = format!("miniua-step38-{}", std::process::id());
        let dir = temp_dir("service");
        std::fs::create_dir_all(dir.join("config")).unwrap();
        std::fs::write(dir.join("config/oven.json"), OVEN).unwrap();
        let addr = format!("127.0.0.1:{}", free_port());
        let config = dir.join("config");
        let pki = dir.join("pki");
        let log = dir.join("service.log");
        let install = service(&[
            "install",
            "--service-name",
            &name,
            "--config",
            config.to_str().unwrap(),
            "--pki",
            pki.to_str().unwrap(),
            "--listen",
            &addr,
            "--log-file",
            log.to_str().unwrap(),
        ]);
        if !install.status.success() {
            let err = text(&install.stderr);
            assert!(err.contains("elevated"), "{err}");
            eprintln!("skipped: not an elevated prompt");
            return;
        }
        struct Remove(String);
        impl Drop for Remove {
            fn drop(&mut self) {
                let _ = service(&["uninstall", "--service-name", &self.0]);
            }
        }
        let _remove = Remove(name.clone());
        assert!(service(&["start", "--service-name", &name]).status.success());
        let status = service(&["status", "--service-name", &name]);
        assert!(text(&status.stdout).contains("running"), "{}", text(&status.stdout));
        let mut c = connect(&addr);
        assert_eq!(c.read(&[(TEMP, 13)]).unwrap().len(), 1);
        drop(c);
        assert!(service(&["stop", "--service-name", &name]).status.success());
        assert!(text(&service(&["status", "--service-name", &name]).stdout).contains("stopped"));
        let lines = std::fs::read_to_string(&log).unwrap();
        assert!(lines.contains(&format!("service '{name}' starting")), "{lines}");
        assert!(lines.contains("stopping (service control request)"), "{lines}");
        assert!(service(&["uninstall", "--service-name", &name]).status.success());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
