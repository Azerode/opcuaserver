//! Step 21: the complete channel: Hello limits, requests and responses of
//! several chunks, abort chunks, sequence numbers, token lifetime and
//! renewal, errors that close the connection. Most tests speak UA TCP by
//! hand on a policy None channel; the last ones use the test client on
//! Basic256Sha256.

use fastua::client::Client;
use fastua::codec::{Reader, Writer};
use fastua::types::*;
use miniua::address_space::ServerInfo;
use miniua::pki::Pki;
use miniua::reload::Store;
use miniua::server::{Limits, Server, ServerConfig};
use miniua::users::{Access, Users};
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};

const POLICY_NONE: &str = "http://opcfoundation.org/UA/SecurityPolicy#None";

fn pki() -> Arc<Pki> {
    static PKI: OnceLock<Arc<Pki>> = OnceLock::new();
    PKI.get_or_init(|| {
        let root = std::env::temp_dir().join(format!("miniua-step21-pki-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        Pki::open(&root, "urn:test:step21", "localhost", true).unwrap()
    })
    .clone()
}

fn start(name: &str, limits: Limits) -> String {
    let dir = std::env::temp_dir().join(format!("miniua-step21-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let info = ServerInfo { limits: limits.clone(), ..ServerInfo::default() };
    let store = Store::open(&dir, info).unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap().to_string();
    let mut config = ServerConfig::all_endpoints(addr.clone(), format!("opc.tcp://{addr}"));
    config.limits = limits;
    config.anonymous = Some(Access::ReadWrite);
    let server = Server::new(store, config, pki(), Users::default());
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

/// A hand-written UA TCP client on a policy None channel.
struct Raw {
    s: TcpStream,
    channel: u32,
    token: u32,
    seq: u32,
    /// The revised lifetime of the last token.
    lifetime: u32,
}

/// Hello fields: receive buffer, send buffer, max message size, max chunk count.
const HELLO: [u32; 4] = [65_535, 65_535, 0, 0];

impl Raw {
    fn tcp(addr: &str) -> TcpStream {
        let s = TcpStream::connect(addr).unwrap();
        s.set_read_timeout(Some(Duration::from_secs(10))).unwrap();
        s
    }

    fn hello(s: &mut TcpStream, fields: [u32; 4]) {
        let mut b = Vec::new();
        let mut w = Writer::new(&mut b);
        w.raw(b"HELF");
        w.u32(0);
        w.u32(0); // protocol version
        for v in fields {
            w.u32(v);
        }
        w.string("opc.tcp://x");
        let len = w.len() as u32;
        w.patch_u32(4, len);
        s.write_all(&b).unwrap();
    }

    /// HEL/ACK then OpenSecureChannel (Issue) with policy None.
    fn connect(addr: &str) -> Raw {
        Raw::connect_with(addr, HELLO, 60_000)
    }

    fn connect_with(addr: &str, hello: [u32; 4], lifetime: u32) -> Raw {
        let mut s = Raw::tcp(addr);
        Raw::hello(&mut s, hello);
        let mut raw = Raw { s, channel: 0, token: 0, seq: 1, lifetime: 0 };
        let (ty, _) = raw.chunk();
        assert_eq!(&ty, b"ACKF");
        raw.open(0, lifetime);
        raw
    }

    /// OpenSecureChannel: 0 = Issue, 1 = Renew.
    fn open(&mut self, request_type: u32, lifetime: u32) {
        self.send_open(request_type, self.channel, lifetime);
        let (ty, body) = self.chunk();
        assert_eq!(&ty, b"OPNF", "{}", String::from_utf8_lossy(&body));
        let mut r = Reader::new(&body);
        r.u32().unwrap(); // channel id
        assert_eq!(r.str().unwrap(), Some(POLICY_NONE));
        r.bytes().unwrap();
        r.bytes().unwrap();
        r.u32().unwrap(); // sequence number
        r.u32().unwrap(); // request id
        assert_eq!(r.node_id().unwrap(), NodeId::ns0(ids::OPEN_SECURE_CHANNEL_RESPONSE));
        assert_eq!(fastua::client::skip_response_header(&mut r).unwrap(), status::GOOD);
        r.u32().unwrap(); // protocol version
        self.channel = r.u32().unwrap();
        self.token = r.u32().unwrap();
        r.i64().unwrap(); // created at
        self.lifetime = r.u32().unwrap();
    }

    fn send_open(&mut self, request_type: u32, channel: u32, lifetime: u32) {
        let mut b = Vec::new();
        let mut w = Writer::new(&mut b);
        w.raw(b"OPNF");
        w.u32(0);
        w.u32(channel);
        w.string(POLICY_NONE);
        w.bytes(None);
        w.bytes(None);
        w.u32(self.seq);
        w.u32(1);
        w.node_id(&NodeId::ns0(ids::OPEN_SECURE_CHANNEL_REQUEST));
        request_header(&mut w, 1);
        w.u32(0); // protocol version
        w.u32(request_type);
        w.u32(1); // mode None
        w.bytes(None);
        w.u32(lifetime);
        let len = w.len() as u32;
        w.patch_u32(4, len);
        self.s.write_all(&b).unwrap();
        self.seq += 1;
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
        self.send_as(kind, self.token, request_id, part);
    }

    fn send_as(&mut self, kind: u8, token: u32, request_id: u32, part: &[u8]) {
        let mut b = Vec::new();
        let mut w = Writer::new(&mut b);
        w.raw(b"MSG");
        w.u8(kind);
        w.u32((24 + part.len()) as u32);
        w.u32(self.channel);
        w.u32(token);
        w.u32(self.seq);
        w.u32(request_id);
        w.raw(part);
        self.s.write_all(&b).unwrap();
        self.seq += 1;
    }

    /// Reads a (possibly multi-chunk) MSG response: request id, body and the
    /// sequence numbers of its chunks.
    fn response(&mut self) -> (u32, Vec<u8>, Vec<u32>) {
        let mut body = Vec::new();
        let mut seqs = Vec::new();
        loop {
            let (ty, chunk) = self.chunk();
            assert_eq!(&ty[..3], b"MSG", "{}", String::from_utf8_lossy(&chunk));
            seqs.push(u32::from_le_bytes(chunk[8..12].try_into().unwrap()));
            let request_id = u32::from_le_bytes(chunk[12..16].try_into().unwrap());
            body.extend_from_slice(&chunk[16..]);
            if ty[3] == b'F' {
                return (request_id, body, seqs);
            }
        }
    }

    /// An ERR message: its status code. The connection is closed after it.
    fn error(&mut self) -> u32 {
        let (ty, body) = self.chunk();
        assert_eq!(&ty, b"ERRF", "expected an ERR message");
        let code = u32::from_le_bytes(body[..4].try_into().unwrap());
        assert_closed(&mut self.s);
        code
    }
}

/// The server closed the connection (end of stream or reset).
fn assert_closed(s: &mut TcpStream) {
    let mut rest = [0u8; 64];
    match s.read(&mut rest) {
        Ok(0) => {}
        Ok(n) => panic!("{n} more bytes after the end"),
        Err(e) => {
            assert!(e.kind() != std::io::ErrorKind::WouldBlock && e.kind() != std::io::ErrorKind::TimedOut, "{e}")
        }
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
    let (id, body, _) = raw.response();
    assert_eq!(id, request_id);
    let mut r = Reader::new(&body);
    assert_eq!(r.node_id().unwrap(), NodeId::ns0(ids::GET_ENDPOINTS_RESPONSE));
    assert_eq!(fastua::client::skip_response_header(&mut r).unwrap(), status::GOOD);
    assert!(r.i32().unwrap() > 0, "at least one endpoint");
}

#[test]
fn acknowledge_takes_the_smaller_buffers() {
    let addr = start("ack", Limits::default());
    for (recv, send) in [(65_535u32, 65_535u32), (10_000, 9_000), (1 << 20, 8192)] {
        let mut s = Raw::tcp(&addr);
        Raw::hello(&mut s, [recv, send, 0, 0]);
        let mut raw = Raw { s, channel: 0, token: 0, seq: 1, lifetime: 0 };
        let (ty, body) = raw.chunk();
        assert_eq!(&ty, b"ACKF");
        let f = |i: usize| u32::from_le_bytes(body[i * 4..i * 4 + 4].try_into().unwrap());
        assert_eq!(f(0), 0, "protocol version");
        assert_eq!(f(1), send.min(65_535), "server receive buffer = min(ours, client send buffer)");
        assert_eq!(f(2), recv.min(65_535), "server send buffer = min(ours, client receive buffer)");
        assert_eq!(f(3), Limits::default().max_message_size);
        assert_eq!(f(4), Limits::default().max_chunk_count);
    }
}

#[test]
fn hello_errors_close_the_connection() {
    let addr = start("hello", Limits::default());
    // Buffers below 8192 bytes.
    let mut s = Raw::tcp(&addr);
    Raw::hello(&mut s, [4096, 65_535, 0, 0]);
    let mut raw = Raw { s, channel: 0, token: 0, seq: 1, lifetime: 0 };
    assert_eq!(raw.error(), status::BAD_TCP_INTERNAL_ERROR);
    // The first message is not a Hello.
    let mut raw = Raw { s: Raw::tcp(&addr), channel: 0, token: 0, seq: 1, lifetime: 0 };
    raw.send_open(0, 0, 60_000);
    assert_eq!(raw.error(), status::BAD_TCP_MESSAGE_TYPE_INVALID);
}

#[test]
fn silent_connection_is_dropped() {
    let addr = start("hello-timeout", Limits { hello_timeout: Duration::from_millis(200), ..Limits::default() });
    let mut s = Raw::tcp(&addr);
    let t = Instant::now();
    assert_closed(&mut s);
    let waited = t.elapsed();
    assert!(waited >= Duration::from_millis(150), "closed after {waited:?}");
    assert!(waited < Duration::from_secs(5), "closed after {waited:?}");
    // Once the Hello is done, an idle connection stays open.
    let mut raw = Raw::connect(&addr);
    std::thread::sleep(Duration::from_millis(400));
    raw.send(b'F', 2, &get_endpoints(2));
    assert_endpoints(&mut raw, 2);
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
fn chunk_count_and_size_limits() {
    let addr = start("limit", Limits { max_chunk_count: 2, ..Limits::default() });
    let mut raw = Raw::connect(&addr);
    let body = get_endpoints(2);
    raw.send(b'C', 2, &body[..5]);
    raw.send(b'C', 2, &body[5..10]);
    raw.send(b'F', 2, &body[10..]);
    assert_eq!(raw.error(), status::BAD_REQUEST_TOO_LARGE);

    // A whole request above the maximum message size.
    let addr = start("max-message", Limits { max_message_size: 1000, ..Limits::default() });
    let mut raw = Raw::connect(&addr);
    let filler = vec![0u8; 800];
    raw.send(b'C', 2, &filler);
    raw.send(b'F', 2, &filler);
    assert_eq!(raw.error(), status::BAD_REQUEST_TOO_LARGE);

    // A chunk larger than the receive buffer the server announced.
    let mut raw = Raw::connect(&addr);
    let mut big = Vec::new();
    let mut w = Writer::new(&mut big);
    w.raw(b"MSGF");
    w.u32(70_000);
    raw.s.write_all(&big).unwrap();
    assert_eq!(raw.error(), status::BAD_TCP_MESSAGE_TOO_LARGE);
}

#[test]
fn response_larger_than_the_client_accepts() {
    let addr = start("too-big", Limits::default());
    // The client accepts messages of at most 1000 bytes: the endpoints
    // (each with a certificate) do not fit, a ServiceFault does.
    let mut raw = Raw::connect_with(&addr, [65_535, 65_535, 1000, 0], 60_000);
    raw.send(b'F', 2, &get_endpoints(7));
    let (id, body, _) = raw.response();
    assert_eq!(id, 2);
    let mut r = Reader::new(&body);
    assert_eq!(r.node_id().unwrap(), NodeId::ns0(ids::SERVICE_FAULT));
    r.i64().unwrap();
    assert_eq!(r.u32().unwrap(), 7, "the request handle");
    assert_eq!(r.u32().unwrap(), status::BAD_RESPONSE_TOO_LARGE);
    // The channel is still usable.
    raw.send(b'F', 3, &find_servers(8));
    let (id, _, _) = raw.response();
    assert_eq!(id, 3);
}

/// Body of a FindServers request: a small response.
fn find_servers(handle: u32) -> Vec<u8> {
    let mut b = Vec::new();
    let mut w = Writer::new(&mut b);
    w.node_id(&NodeId::ns0(ids::FIND_SERVERS_REQUEST));
    request_header(&mut w, handle);
    w.string("opc.tcp://x");
    w.null_array();
    w.null_array();
    b
}

#[test]
fn responses_in_several_chunks() {
    let addr = start("chunked-response", Limits::default());
    // A receive buffer of 8192 bytes: the endpoints, ~1.3 KB each with the
    // certificate, need several chunks as soon as there are more than six.
    let mut raw = Raw::connect_with(&addr, [8192, 65_535, 0, 0], 60_000);
    let mut body = get_endpoints(2);
    // Ask for the same endpoints with a long list of locale ids to make the
    // request itself take two chunks too.
    let n = body.len();
    body.truncate(n - 8);
    let mut w = Writer::new(&mut body);
    w.i32(2000);
    for _ in 0..2000 {
        w.string("en-US");
    }
    w.null_array();
    raw.send(b'C', 2, &body[..body.len() / 2]);
    raw.send(b'F', 2, &body[body.len() / 2..]);
    let (id, body, seqs) = raw.response();
    assert_eq!(id, 2);
    let mut r = Reader::new(&body);
    assert_eq!(r.node_id().unwrap(), NodeId::ns0(ids::GET_ENDPOINTS_RESPONSE));
    assert!(seqs.windows(2).all(|w| w[1] == w[0] + 1), "one sequence number per chunk: {seqs:?}");

    // Through the test client: 3000 ServerStatus structures, ~250 KB.
    let mut c = Client::connect(&addr, &format!("opc.tcp://{addr}")).unwrap();
    c.create_session("chunks").unwrap();
    let items: Vec<_> = (0..3000).map(|_| (NodeId::ns0(ids::SERVER_SERVER_STATUS), 13)).collect();
    let dv = c.read(&items).unwrap();
    assert_eq!(dv.len(), 3000);
    assert!(dv.iter().all(|d| matches!(d.value, Some(Variant::ExtensionObject(_)))));
}

#[test]
fn sequence_numbers_must_follow() {
    let addr = start("seq", Limits::default());
    let mut raw = Raw::connect(&addr);
    raw.send(b'F', 2, &get_endpoints(2));
    let (_, _, first) = raw.response();
    raw.send(b'F', 3, &get_endpoints(3));
    let (_, _, second) = raw.response();
    assert_eq!(second[0], first[0] + 1, "the server's numbers follow each other too");
    raw.seq += 1; // skip one
    raw.send(b'F', 4, &get_endpoints(4));
    assert_eq!(raw.error(), status::BAD_SEQUENCE_NUMBER_INVALID);
}

#[test]
fn unknown_channel_or_token_is_refused() {
    let addr = start("ids", Limits::default());
    let mut raw = Raw::connect(&addr);
    let token = raw.token;
    raw.send_as(b'F', token + 5, 2, &get_endpoints(2));
    assert_eq!(raw.error(), status::BAD_SECURE_CHANNEL_ID_INVALID);
    let mut raw = Raw::connect(&addr);
    raw.channel += 1000;
    raw.send(b'F', 2, &get_endpoints(2));
    assert_eq!(raw.error(), status::BAD_SECURE_CHANNEL_ID_INVALID);
    // Renewing a channel that is not this connection's.
    let mut raw = Raw::connect(&addr);
    let other = raw.channel + 1000;
    raw.send_open(1, other, 60_000);
    assert_eq!(raw.error(), status::BAD_SECURE_CHANNEL_ID_INVALID);
}

#[test]
fn token_lifetime_and_renewal() {
    let limits = Limits { min_token_lifetime_ms: 300, max_token_lifetime_ms: 600_000, ..Limits::default() };
    let addr = start("lifetime", limits);
    let mut raw = Raw::connect_with(&addr, HELLO, 100);
    assert_eq!(raw.lifetime, 300, "revised up to the minimum");
    let first = raw.token;

    // Renew: a new token; the old one stays valid until the client uses the new one.
    raw.open(1, 300);
    let second = raw.token;
    assert_ne!(first, second);
    raw.send_as(b'F', first, 2, &get_endpoints(2));
    assert_endpoints(&mut raw, 2);
    raw.send_as(b'F', second, 3, &get_endpoints(3));
    assert_endpoints(&mut raw, 3);
    raw.send_as(b'F', first, 4, &get_endpoints(4));
    assert_eq!(raw.error(), status::BAD_SECURE_CHANNEL_ID_INVALID, "the old token is retired");

    // A token is valid for 125 % of its lifetime, then refused. Wide margins
    // (used at half its lifetime, refused after 1.5 x): sleeps overshoot by
    // 100 ms and more on loaded CI runners.
    let mut raw = Raw::connect_with(&addr, HELLO, 1_000);
    assert_eq!(raw.lifetime, 1_000);
    std::thread::sleep(Duration::from_millis(500));
    raw.send(b'F', 2, &get_endpoints(2));
    assert_endpoints(&mut raw, 2);
    std::thread::sleep(Duration::from_millis(1_000));
    raw.send(b'F', 3, &get_endpoints(3));
    assert_eq!(raw.error(), status::BAD_SECURE_CHANNEL_ID_INVALID, "expired after 1 250 ms");

    let raw = Raw::connect_with(&addr, HELLO, 10_000_000);
    assert_eq!(raw.lifetime, 600_000, "revised down to the maximum");
}

#[test]
fn close_ends_the_connection() {
    let addr = start("close", Limits::default());
    let mut raw = Raw::connect(&addr);
    let mut b = Vec::new();
    let mut w = Writer::new(&mut b);
    w.raw(b"CLOF");
    w.u32(0);
    w.u32(raw.channel);
    w.u32(raw.token);
    w.u32(raw.seq);
    w.u32(9);
    w.node_id(&NodeId::ns0(452)); // CloseSecureChannelRequest
    request_header(&mut w, 9);
    let len = w.len() as u32;
    w.patch_u32(4, len);
    raw.s.write_all(&b).unwrap();
    assert_closed(&mut raw.s);
}

#[test]
fn secure_channel_in_both_modes() {
    use fastua::crypto::{Mode, Policy};
    let addr = start("secure", Limits::default());
    let (cert, key) = fastua::pki::generate_self_signed("urn:fastua:test-client", "localhost").unwrap();
    let url = format!("opc.tcp://{addr}");
    for mode in [Mode::Sign, Mode::SignAndEncrypt] {
        let mut c =
            Client::connect_secure(&addr, &url, Policy::Basic256Sha256, mode, &cert, &key, &pki().cert_der).unwrap();
        c.create_session("secure").unwrap();
        // Responses of every size: one chunk, two, many; every padding length.
        for n in [1usize, 7, 100, 650, 3000] {
            let items = vec![(NodeId::ns0(ids::SERVER_SERVER_STATUS), 13); n];
            assert_eq!(c.read(&items).unwrap().len(), n, "{mode:?} x{n}");
        }
        c.open(1).unwrap(); // renew: new nonces, new keys
        let dv = c.read(&[(NodeId::ns0(ids::SERVER_SERVER_STATUS_STATE), 13)]).unwrap();
        assert_eq!(dv[0].value, Some(Variant::Int32(0)), "{mode:?} after renewal");
    }
}
