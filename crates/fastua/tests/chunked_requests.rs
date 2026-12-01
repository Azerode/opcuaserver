//! Multi-chunk requests at the UA TCP level (Part 6 §6.7.3): reassembly,
//! abort chunks, interleaved chunks and the chunk-count limit. The test
//! client only sends single-chunk requests, so these tests speak the
//! protocol by hand on a policy None channel.

use fastua::address_space::ServerInfo;
use fastua::codec::{Reader, Writer};
use fastua::pki::Pki;
use fastua::reload::Store;
use fastua::server::{Limits, Server, ServerConfig, SECURITY_POLICY_NONE};
use fastua::types::*;
use fastua::users::Users;
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};

fn start(name: &str, limits: Limits) -> String {
    let dir = std::env::temp_dir().join(format!("fastua-chunks-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let store = Store::open(&dir, ServerInfo::default()).unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap().to_string();
    let mut config = ServerConfig::all_endpoints(addr.clone(), format!("opc.tcp://{addr}"));
    config.limits = limits;
    let pki = Pki::open(&dir.join("pki"), "urn:test:fastua", "localhost", false).unwrap();
    let server = Server::new(store, config, pki, Users::default());
    std::thread::spawn(move || server.serve(listener));
    addr
}

fn request_header(w: &mut Writer, handle: u32) {
    w.node_id(&NodeId::NULL);
    w.i64(now_ticks());
    w.u32(handle);
    w.u32(0);
    w.str(None);
    w.u32(10_000);
    w.null_extension_object();
}

struct Raw {
    s: TcpStream,
    channel: u32,
    token: u32,
    seq: u32,
}

impl Raw {
    /// HEL/ACK then OpenSecureChannel with policy None.
    fn connect(addr: &str) -> Raw {
        let mut s = TcpStream::connect(addr).unwrap();
        let mut b = Vec::new();
        let mut w = Writer::new(&mut b);
        w.raw(b"HELF");
        w.u32(0);
        for v in [0u32, 65_535, 65_535, 0, 0] {
            w.u32(v);
        }
        w.string("opc.tcp://x");
        let len = w.len() as u32;
        w.patch_u32(4, len);
        s.write_all(&b).unwrap();
        let mut raw = Raw { s, channel: 0, token: 0, seq: 1 };
        let (ty, _) = raw.chunk();
        assert_eq!(&ty, b"ACKF");

        let mut b = Vec::new();
        let mut w = Writer::new(&mut b);
        w.raw(b"OPNF");
        w.u32(0);
        w.u32(0);
        w.string(SECURITY_POLICY_NONE);
        w.bytes(None);
        w.bytes(None);
        w.u32(raw.seq);
        w.u32(1);
        w.node_id(&NodeId::ns0(ids::OPEN_SECURE_CHANNEL_REQUEST));
        request_header(&mut w, 1);
        w.u32(0); // protocol version
        w.u32(0); // issue
        w.u32(1); // mode None
        w.bytes(None);
        w.u32(60_000);
        let len = w.len() as u32;
        w.patch_u32(4, len);
        raw.s.write_all(&b).unwrap();
        raw.seq += 1;
        let (ty, body) = raw.chunk();
        assert_eq!(&ty, b"OPNF");
        let mut r = Reader::new(&body);
        r.u32().unwrap(); // channel id
        r.str().unwrap();
        r.bytes().unwrap();
        r.bytes().unwrap();
        r.u32().unwrap(); // sequence number
        r.u32().unwrap(); // request id
        assert_eq!(r.node_id().unwrap(), NodeId::ns0(ids::OPEN_SECURE_CHANNEL_RESPONSE));
        assert_eq!(fastua::client::skip_response_header(&mut r).unwrap(), status::GOOD);
        r.u32().unwrap(); // protocol version
        raw.channel = r.u32().unwrap();
        raw.token = r.u32().unwrap();
        raw
    }

    /// Reads one message: 4 bytes of type + chunk kind, and the rest.
    fn chunk(&mut self) -> ([u8; 4], Vec<u8>) {
        let mut h = [0u8; 8];
        self.s.read_exact(&mut h).unwrap();
        let size = u32::from_le_bytes(h[4..8].try_into().unwrap()) as usize;
        let mut body = vec![0; size - 8];
        self.s.read_exact(&mut body).unwrap();
        (h[..4].try_into().unwrap(), body)
    }

    /// Sends one MSG chunk of `kind` carrying `part` for `request_id`.
    fn send(&mut self, kind: u8, request_id: u32, part: &[u8]) {
        let mut b = Vec::new();
        let mut w = Writer::new(&mut b);
        w.raw(b"MSG");
        w.u8(kind);
        w.u32((24 + part.len()) as u32);
        w.u32(self.channel);
        w.u32(self.token);
        w.u32(self.seq);
        w.u32(request_id);
        w.raw(part);
        self.s.write_all(&b).unwrap();
        self.seq += 1;
    }

    /// Reads a (possibly multi-chunk) MSG response: request id and body.
    fn response(&mut self) -> (u32, Vec<u8>) {
        let mut body = Vec::new();
        loop {
            let (ty, chunk) = self.chunk();
            assert_eq!(&ty[..3], b"MSG", "{}", String::from_utf8_lossy(&chunk));
            let request_id = u32::from_le_bytes(chunk[12..16].try_into().unwrap());
            body.extend_from_slice(&chunk[16..]);
            if ty[3] == b'F' {
                return (request_id, body);
            }
        }
    }

    /// An ERR message: its status code.
    fn error(&mut self) -> u32 {
        let (ty, body) = self.chunk();
        assert_eq!(&ty, b"ERRF");
        u32::from_le_bytes(body[..4].try_into().unwrap())
    }
}

/// Body of a GetEndpoints request (type id + request).
fn get_endpoints(handle: u32) -> Vec<u8> {
    let mut b = Vec::new();
    let mut w = Writer::new(&mut b);
    w.node_id(&NodeId::ns0(ids::GET_ENDPOINTS_REQUEST));
    request_header(&mut w, handle);
    w.string("opc.tcp://x");
    w.null_array();
    w.null_array();
    b
}

fn assert_endpoints(raw: &mut Raw, request_id: u32) {
    let (id, body) = raw.response();
    assert_eq!(id, request_id);
    let mut r = Reader::new(&body);
    assert_eq!(r.node_id().unwrap(), NodeId::ns0(ids::GET_ENDPOINTS_RESPONSE));
    assert_eq!(fastua::client::skip_response_header(&mut r).unwrap(), status::GOOD);
    assert!(r.i32().unwrap() > 0, "at least one endpoint");
}

#[test]
fn request_split_in_chunks_is_reassembled() {
    let addr = start("split", Limits::default());
    let mut raw = Raw::connect(&addr);
    let body = get_endpoints(2);
    // Three chunks, cut in the middle of fields.
    raw.send(b'C', 2, &body[..5]);
    raw.send(b'C', 2, &body[5..21]);
    raw.send(b'F', 2, &body[21..]);
    assert_endpoints(&mut raw, 2);
    // A single-chunk request still works afterwards.
    raw.send(b'F', 3, &get_endpoints(3));
    assert_endpoints(&mut raw, 3);
}

#[test]
fn abort_chunk_drops_the_message_in_progress() {
    let addr = start("abort", Limits::default());
    let mut raw = Raw::connect(&addr);
    let body = get_endpoints(2);
    raw.send(b'C', 2, &body[..10]);
    raw.send(b'A', 2, &[]);
    // If the aborted part were kept, this request would not decode.
    raw.send(b'C', 3, &body[..10]);
    raw.send(b'F', 3, &body[10..]);
    assert_endpoints(&mut raw, 3);
}

#[test]
fn interleaved_chunks_close_the_connection() {
    let addr = start("interleaved", Limits::default());
    let mut raw = Raw::connect(&addr);
    let body = get_endpoints(2);
    raw.send(b'C', 2, &body[..10]);
    raw.send(b'F', 3, &body[10..]);
    assert_eq!(raw.error(), status::BAD_TCP_MESSAGE_TYPE_INVALID);
}

#[test]
fn chunk_count_limit() {
    let addr = start("limit", Limits { max_chunk_count: 2, ..Limits::default() });
    let mut raw = Raw::connect(&addr);
    let body = get_endpoints(2);
    raw.send(b'C', 2, &body[..5]);
    raw.send(b'C', 2, &body[5..10]);
    raw.send(b'F', 2, &body[10..]);
    assert_eq!(raw.error(), status::BAD_REQUEST_TOO_LARGE);
}
