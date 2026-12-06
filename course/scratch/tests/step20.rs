//! Step 20: the receive path: non-blocking receive, a wait that never
//! wakes early, one `recv` for several requests, busy polling with a
//! bounded number of spinning connections, timers while waiting.

use fastua::client::{Client, MonitorSpec};
use fastua::types::*;
use miniua::address_space::ServerInfo;
use miniua::net;
use miniua::pki::Pki;
use miniua::reload::Store;
use miniua::server::{Server, ServerConfig};
use miniua::users::{Access, Users};
use std::io::Write;
use std::net::{TcpListener, TcpStream};
use std::path::PathBuf;
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};

/// A connected pair of loopback sockets.
fn pair() -> (TcpStream, TcpStream) {
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let a = TcpStream::connect(l.local_addr().unwrap()).unwrap();
    let (b, _) = l.accept().unwrap();
    a.set_nodelay(true).unwrap();
    b.set_nodelay(true).unwrap();
    (a, b)
}

/// Polls `try_recv` until data arrives (loopback delivery is not instant).
fn recv_soon(s: &TcpStream, buf: &mut [u8]) -> usize {
    let t = Instant::now();
    loop {
        if let Some(n) = net::try_recv(s, buf).unwrap() {
            return n;
        }
        assert!(t.elapsed() < Duration::from_secs(5), "no data after 5 s");
        std::thread::yield_now();
    }
}

#[test]
fn try_recv_never_blocks() {
    let (mut a, b) = pair();
    let mut buf = [0u8; 64];
    let t = Instant::now();
    assert_eq!(net::try_recv(&b, &mut buf).unwrap(), None, "no data: None at once");
    assert!(t.elapsed() < Duration::from_millis(100));
    a.write_all(b"hello").unwrap();
    assert_eq!(recv_soon(&b, &mut buf), 5);
    assert_eq!(&buf[..5], b"hello");
    assert_eq!(net::try_recv(&b, &mut buf).unwrap(), None, "everything was taken");

    // Two writes may arrive in one receive: the caller must not assume one per message.
    a.write_all(b"ab").unwrap();
    a.write_all(b"cd").unwrap();
    std::thread::sleep(Duration::from_millis(50));
    let mut got = Vec::new();
    while got.len() < 4 {
        let n = recv_soon(&b, &mut buf);
        got.extend_from_slice(&buf[..n]);
    }
    assert_eq!(got, b"abcd");
}

#[test]
fn try_peek_leaves_the_data() {
    let (mut a, b) = pair();
    let mut buf = [0u8; 16];
    assert_eq!(net::try_peek(&b, &mut buf).unwrap(), None);
    a.write_all(b"xyz").unwrap();
    let t = Instant::now();
    let n = loop {
        if let Some(n) = net::try_peek(&b, &mut buf).unwrap() {
            break n;
        }
        assert!(t.elapsed() < Duration::from_secs(5));
    };
    assert_eq!(&buf[..n], b"xyz");
    let mut again = [0u8; 16];
    assert_eq!(recv_soon(&b, &mut again), 3, "the peeked bytes are still there");
    assert_eq!(&again[..3], b"xyz");
}

#[test]
fn wait_readable_never_wakes_early() {
    let (_a, b) = pair();
    for ms in [1u64, 5, 20] {
        let t = Instant::now();
        assert!(!net::wait_readable(&b, ms * 1_000_000).unwrap(), "no data: timeout");
        let waited = t.elapsed();
        // The deadline is a promise: a subscription timer must not fire early.
        // (Windows' own timers run on a 15.6 ms tick and may end up to a
        // tick early compared with `Instant`: only gross errors are caught there.)
        let slack_us = if cfg!(windows) { 16_000 } else { 200 };
        let floor = Duration::from_micros((ms * 1000).saturating_sub(slack_us));
        assert!(waited >= floor, "{ms} ms timeout returned after {waited:?}");
        assert!(waited < Duration::from_millis(ms + 1000), "{ms} ms timeout returned after {waited:?}");
    }
    // A zero timeout only checks.
    let t = Instant::now();
    assert!(!net::wait_readable(&b, 0).unwrap());
    assert!(t.elapsed() < Duration::from_millis(100));
}

#[test]
fn wait_readable_wakes_on_data_and_on_close() {
    let (mut a, b) = pair();
    let writer = std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(20));
        a.write_all(b"ping").unwrap();
        std::thread::sleep(Duration::from_millis(20));
        drop(a); // end of stream
    });
    let t = Instant::now();
    assert!(net::wait_readable(&b, 5_000_000_000).unwrap(), "readable");
    assert!(t.elapsed() < Duration::from_secs(2), "woken by the data, not the timeout");
    let mut buf = [0u8; 16];
    let n = net::recv_ready(&b, &mut buf).unwrap().unwrap();
    let mut got = buf[..n].to_vec();
    while got.len() < 4 {
        assert!(net::wait_readable(&b, 5_000_000_000).unwrap());
        let n = net::recv_ready(&b, &mut buf).unwrap().unwrap();
        got.extend_from_slice(&buf[..n]);
    }
    assert_eq!(got, b"ping");
    writer.join().unwrap();
    // A closed peer is readable, and the receive returns 0 bytes: the end of stream.
    assert!(net::wait_readable(&b, 5_000_000_000).unwrap(), "end of stream is readable");
    assert_eq!(net::recv_ready(&b, &mut buf).unwrap(), Some(0));
}

#[test]
fn socket_options_are_harmless_everywhere() {
    let (a, _b) = pair();
    // Linux sets SO_BUSY_POLL (ignored without privileges); elsewhere nothing.
    net::set_kernel_busy_poll(&a, Duration::from_micros(50));
    // Linux sets the thread's timer slack; Windows raises the timer resolution once.
    net::set_timer_slack(1);
    net::set_timer_slack(1);
}

// --- Through your server ---

const PRESS: &str = r#"{ "Name": "Press", "Namespace": "urn:press",
  "Subscriptions": [ { "Name": "DATA", "Items": [
    { "Name": "Speed", "NodeId": "i=1", "Type": "Double" },
    { "Name": "Count", "NodeId": "i=2", "Type": "Int32" } ] } ] }"#;

fn pki() -> Arc<Pki> {
    static PKI: OnceLock<Arc<Pki>> = OnceLock::new();
    PKI.get_or_init(|| {
        let root = std::env::temp_dir().join(format!("miniua-step20-pki-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        Pki::open(&root, "urn:test:step20", "localhost", true).unwrap()
    })
    .clone()
}

fn temp_config(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("miniua-step20-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("press.json"), PRESS).unwrap();
    dir
}

fn start(name: &str, busy_poll: Duration, busy_poll_threads: usize) -> String {
    let dir = temp_config(name);
    let store = Store::open(&dir, ServerInfo::default()).unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap().to_string();
    let mut config = ServerConfig::all_endpoints(addr.clone(), format!("opc.tcp://{addr}"));
    config.anonymous = Some(Access::ReadWrite);
    config.busy_poll = busy_poll;
    config.busy_poll_threads = busy_poll_threads;
    let server = Server::new(store, config, pki(), Users::default());
    std::thread::spawn(move || server.serve(listener));
    addr
}

fn session(addr: &str) -> Client {
    let mut c = Client::connect(addr, &format!("opc.tcp://{addr}")).unwrap();
    c.create_session("step20").unwrap();
    c
}

const SPIN: Duration = Duration::from_micros(200);

#[test]
fn pipelined_requests() {
    for (name, spin) in [("pipe", Duration::ZERO), ("pipe-spin", SPIN)] {
        let addr = start(name, spin, 0);
        let mut c = session(&addr);
        let count = NodeId::Numeric(2, 2);
        assert_eq!(c.write(&[(count.clone(), Variant::Int32(41))]).unwrap(), vec![status::GOOD]);
        // Many requests written at once: several of them arrive in one receive,
        // the last one often cut in two.
        for n in [1usize, 2, 50, 700] {
            let all = c.read_pipelined(&[(count.clone(), 13)], n).unwrap();
            assert_eq!(all.len(), n);
            assert!(all.iter().all(|dv| dv[0].value == Some(Variant::Int32(41))), "{name} x{n}");
        }
        assert_eq!(c.read(&[(count, 13)]).unwrap()[0].value, Some(Variant::Int32(41)));
    }
}

#[test]
fn large_request_in_one_chunk() {
    let addr = start("large", Duration::ZERO, 0);
    let mut c = session(&addr);
    // ~45 KB: more than one TCP segment, more than a small receive buffer.
    let items = vec![(NodeId::Numeric(2, 1), 13); 2000];
    let dvs = c.read(&items).unwrap();
    assert_eq!(dvs.len(), 2000);
    assert!(dvs.iter().all(|dv| dv.value == Some(Variant::Double(0.0))));
}

#[test]
fn more_clients_than_spinning_permits() {
    // At most one connection spins; the others must sleep in `recv` and
    // still be answered promptly.
    let addr = start("permits", SPIN, 1);
    let clients: Vec<_> = (0..6)
        .map(|i| {
            let addr = addr.clone();
            std::thread::spawn(move || {
                let mut c = session(&addr);
                let id = NodeId::Numeric(2, 2);
                for k in 0..200 {
                    if k % 50 == 0 {
                        std::thread::sleep(Duration::from_millis(5)); // idle: gives the permit back
                    }
                    let dv = c.read(&[(id.clone(), 13)]).unwrap().remove(0);
                    assert!(dv.value.is_some(), "client {i}");
                }
                c.close().unwrap();
            })
        })
        .collect();
    for c in clients {
        c.join().unwrap();
    }
    // And a client arriving after them still gets a spinning connection or a sleeping one that works.
    let mut c = session(&addr);
    assert!(c.read(&[(NodeId::Numeric(2, 2), 13)]).unwrap()[0].value.is_some());
}

#[test]
fn publishing_keeps_time_while_waiting() {
    for (name, spin) in [("timers", Duration::ZERO), ("timers-spin", SPIN)] {
        let addr = start(name, spin, 0);
        let mut c = session(&addr);
        let (sub, interval, _, _) = c.create_subscription(20.0, 300, 5).unwrap();
        assert!((20.0..=100.0).contains(&interval), "{interval}");
        let speed = NodeId::Numeric(2, 1);
        let mut item = MonitorSpec::value(speed.clone(), 7);
        item.sampling_ms = 10.0;
        c.monitor(sub, &[item]).unwrap();
        // The initial value arrives at the first publishing interval.
        let t = Instant::now();
        let p = c.publish(&[]).unwrap();
        assert_eq!(p.subscription, sub);
        assert_eq!(p.message.data.len(), 1, "{name}: the initial value");
        assert!(t.elapsed() < Duration::from_secs(2));
        let mut acks = vec![(sub, p.message.seq)];
        // A change written by another client reaches us within a few intervals,
        // although our connection receives nothing meanwhile.
        let mut other = session(&addr);
        for v in [1.5, 2.5, 3.5] {
            other.write(&[(speed.clone(), Variant::Double(v))]).unwrap();
            let t = Instant::now();
            let p = loop {
                let p = c.publish(&acks).unwrap();
                acks = vec![(sub, p.message.seq)];
                if !p.message.data.is_empty() {
                    break p;
                }
                assert!(t.elapsed() < Duration::from_secs(2), "{name}: no change after 2 s");
            };
            assert_eq!(p.message.data.last().unwrap().1.value, Some(Variant::Double(v)), "{name}");
            assert!(t.elapsed() < Duration::from_millis(1000), "{name}: {:?}", t.elapsed());
        }
        // Nothing changes: keep-alives come every keep-alive count x interval, not sooner.
        let t = Instant::now();
        let p = c.publish(&acks).unwrap();
        assert!(p.message.data.is_empty(), "{name}: a keep-alive");
        let waited = t.elapsed();
        assert!(waited >= Duration::from_millis(60), "{name}: keep-alive after {waited:?}");
        assert!(waited < Duration::from_secs(2), "{name}: keep-alive after {waited:?}");
    }
}
