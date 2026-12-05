//! Step 3: UA TCP. The server accepts connections, answers Hello with
//! Acknowledge, and reports protocol errors with an Error message.

use miniua::server::{Config, Server};
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::time::Duration;

/// Starts a server on a free port; returns its address.
fn start() -> String {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap().to_string();
    let server = Server::new(Config::new(&format!("opc.tcp://{addr}")));
    std::thread::spawn(move || server.serve(listener));
    addr
}

fn connect(addr: &str) -> TcpStream {
    let s = TcpStream::connect(addr).unwrap();
    s.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
    s
}

fn hello(receive_buffer: u32, send_buffer: u32, url: &str) -> Vec<u8> {
    let mut m = b"HELF".to_vec();
    m.extend_from_slice(&(32 + url.len() as u32).to_le_bytes());
    for v in [0, receive_buffer, send_buffer, 0, 0] {
        m.extend_from_slice(&v.to_le_bytes());
    }
    m.extend_from_slice(&(url.len() as i32).to_le_bytes());
    m.extend_from_slice(url.as_bytes());
    m
}

/// Reads one message: its 4-byte type and chunk, and the rest.
fn read_message(s: &mut TcpStream) -> ([u8; 4], Vec<u8>) {
    let mut hdr = [0u8; 8];
    s.read_exact(&mut hdr).unwrap();
    let size = u32::from_le_bytes(hdr[4..8].try_into().unwrap()) as usize;
    let mut body = vec![0u8; size - 8];
    s.read_exact(&mut body).unwrap();
    (hdr[..4].try_into().unwrap(), body)
}

fn u32_at(b: &[u8], at: usize) -> u32 {
    u32::from_le_bytes(b[at..at + 4].try_into().unwrap())
}

/// Expects an Error message with `code`, then the end of the connection.
fn expect_error(s: &mut TcpStream, code: u32) {
    let (kind, body) = read_message(s);
    assert_eq!(&kind, b"ERRF");
    assert_eq!(u32_at(&body, 0), code, "status code 0x{:08X}", u32_at(&body, 0));
    let mut rest = Vec::new();
    assert_eq!(s.read_to_end(&mut rest).unwrap_or(0), 0, "the server must close the connection");
}

const BAD_TCP_MESSAGE_TYPE_INVALID: u32 = 0x807E_0000;
const BAD_TCP_MESSAGE_TOO_LARGE: u32 = 0x8080_0000;
const BAD_TCP_INTERNAL_ERROR: u32 = 0x8082_0000;
const BAD_TCP_ENDPOINT_URL_INVALID: u32 = 0x8083_0000;

#[test]
fn hello_is_acknowledged() {
    let addr = start();
    let mut s = connect(&addr);
    s.write_all(&hello(8192, 16384, &format!("opc.tcp://{addr}"))).unwrap();
    let (kind, body) = read_message(&mut s);
    assert_eq!(&kind, b"ACKF");
    assert_eq!(body.len(), 20);
    assert_eq!(u32_at(&body, 0), 0, "protocol version");
    // We receive what the client sends (its send buffer), and the reverse.
    assert_eq!(u32_at(&body, 4), 16384, "receive buffer");
    assert_eq!(u32_at(&body, 8), 8192, "send buffer");
}

#[test]
fn buffers_are_capped_by_ours() {
    let addr = start();
    let mut s = connect(&addr);
    s.write_all(&hello(1 << 20, 1 << 20, "opc.tcp://x")).unwrap();
    let (kind, body) = read_message(&mut s);
    assert_eq!(&kind, b"ACKF");
    assert_eq!(u32_at(&body, 4), 65535);
    assert_eq!(u32_at(&body, 8), 65535);
    assert_eq!(u32_at(&body, 16), 1, "max chunk count: we only take single-chunk messages");
}

#[test]
fn first_message_must_be_hello() {
    let addr = start();
    let mut s = connect(&addr);
    let mut m = b"OPNF".to_vec();
    m.extend_from_slice(&12u32.to_le_bytes());
    m.extend_from_slice(&0u32.to_le_bytes());
    s.write_all(&m).unwrap();
    expect_error(&mut s, BAD_TCP_MESSAGE_TYPE_INVALID);
}

#[test]
fn small_buffers_are_refused() {
    let addr = start();
    let mut s = connect(&addr);
    s.write_all(&hello(1024, 8192, "opc.tcp://x")).unwrap();
    expect_error(&mut s, BAD_TCP_INTERNAL_ERROR);
}

#[test]
fn long_url_is_refused() {
    let addr = start();
    let mut s = connect(&addr);
    s.write_all(&hello(8192, 8192, &"x".repeat(5000))).unwrap();
    // 5000 bytes still fit in the 8192 bytes a Hello may use.
    expect_error(&mut s, BAD_TCP_ENDPOINT_URL_INVALID);
}

#[test]
fn oversized_message_is_refused_before_it_is_read() {
    let addr = start();
    let mut s = connect(&addr);
    s.write_all(&hello(8192, 8192, "opc.tcp://x")).unwrap();
    read_message(&mut s);
    let mut m = b"MSGF".to_vec();
    m.extend_from_slice(&100_000u32.to_le_bytes());
    s.write_all(&m).unwrap();
    expect_error(&mut s, BAD_TCP_MESSAGE_TOO_LARGE);
}

#[test]
fn second_hello_is_an_error() {
    let addr = start();
    let mut s = connect(&addr);
    s.write_all(&hello(8192, 8192, "opc.tcp://x")).unwrap();
    read_message(&mut s);
    s.write_all(&hello(8192, 8192, "opc.tcp://x")).unwrap();
    expect_error(&mut s, BAD_TCP_MESSAGE_TYPE_INVALID);
}

#[test]
fn unknown_message_type_is_an_error() {
    let addr = start();
    let mut s = connect(&addr);
    s.write_all(&hello(8192, 8192, "opc.tcp://x")).unwrap();
    read_message(&mut s);
    let mut m = b"XYZF".to_vec();
    m.extend_from_slice(&8u32.to_le_bytes());
    s.write_all(&m).unwrap();
    expect_error(&mut s, BAD_TCP_MESSAGE_TYPE_INVALID);
}

#[test]
fn connections_are_served_at_the_same_time() {
    let addr = start();
    // The first connection stays open and idle: the others must not wait for it.
    let mut idle = connect(&addr);
    idle.write_all(&hello(8192, 8192, "opc.tcp://x")).unwrap();
    read_message(&mut idle);
    let clients: Vec<_> = (0..8)
        .map(|_| {
            let addr = addr.clone();
            std::thread::spawn(move || {
                let mut s = connect(&addr);
                s.write_all(&hello(8192, 8192, "opc.tcp://x")).unwrap();
                read_message(&mut s).0
            })
        })
        .collect();
    for c in clients {
        assert_eq!(&c.join().unwrap(), b"ACKF");
    }
}

#[test]
fn error_message_layout() {
    let e = miniua::transport::error(0x807E_0000, "bad");
    assert_eq!(&e[..4], b"ERRF");
    assert_eq!(u32_at(&e, 4) as usize, e.len());
    assert_eq!(u32_at(&e, 8), 0x807E_0000);
    assert_eq!(&e[12..], &[3, 0, 0, 0, b'b', b'a', b'd']);
}
