//! The miniua server: `cargo run -- [--port 4840] [--cert server.der --key
//! server.key.der] [--user name:password[:rw]]...`

use miniua::server::{Access, Config, Server, User};
use std::net::TcpListener;

fn main() {
    let mut port = 4840;
    let (mut cert, mut key) = (None, None);
    let mut users = Vec::new();
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        let mut value = || args.next().unwrap_or_else(|| usage(&format!("{arg} needs a value")));
        match arg.as_str() {
            "--port" => port = value().parse().unwrap_or_else(|_| usage("bad port")),
            "--cert" => cert = Some(read(&value())),
            "--key" => key = Some(read(&value())),
            "--user" => users.push(parse_user(&value())),
            _ => usage(&format!("unknown argument {arg}")),
        }
    }
    let host = std::env::var("MINIUA_HOST").unwrap_or_else(|_| "localhost".into());
    let mut config = Config::new(&format!("opc.tcp://{host}:{port}"));
    config.users = users;
    match (cert, key) {
        (Some(c), Some(k)) => config.certificate = Some((c, k)),
        (None, None) => {}
        _ => usage("--cert and --key go together"),
    }
    let listener = TcpListener::bind(("0.0.0.0", port)).unwrap_or_else(|e| usage(&format!("port {port}: {e}")));
    println!("miniua listening on {}", config.endpoint_url);
    Server::new(config).serve(listener);
}

fn read(path: &str) -> Vec<u8> {
    std::fs::read(path).unwrap_or_else(|e| usage(&format!("{path}: {e}")))
}

/// `name:password` (read-only) or `name:password:rw`.
fn parse_user(text: &str) -> User {
    let mut parts = text.splitn(3, ':');
    let (Some(name), Some(password)) = (parts.next(), parts.next()) else { usage("--user name:password[:rw]") };
    let access = if parts.next() == Some("rw") { Access::ReadWrite } else { Access::ReadOnly };
    User { name: name.into(), password: password.into(), access }
}

fn usage(msg: &str) -> ! {
    eprintln!("{msg}\nusage: miniua [--port N] [--cert cert.der --key key.der] [--user name:password[:rw]]...");
    std::process::exit(2)
}
