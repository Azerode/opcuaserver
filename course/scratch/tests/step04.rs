//! Step 4: the secure channel with SecurityPolicy None. OpenSecureChannel,
//! MSG chunks with their sequence numbers, CloseSecureChannel, and a
//! ServiceFault for every request the server does not know.

use fastua::client::{service_result, skip_response_header, Client};
use fastua::codec::{Reader, Writer};
use fastua::types::NodeId;
use miniua::server::{Config, Server};
use std::io::{Read, Write as _};
use std::net::{TcpListener, TcpStream};
use std::time::Duration;

fn start() -> String {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap().to_string();
    let server = Server::new(Config::new(&format!("opc.tcp://{addr}")));
    std::thread::spawn(move || server.serve(listener));
    addr
}

const SERVICE_FAULT: u32 = 397;
const BAD_SERVICE_UNSUPPORTED: u32 = 0x800B_0000;
const BAD_TCP_MESSAGE_TYPE_INVALID: u32 = 0x807E_0000;
const BAD_SECURE_CHANNEL_ID_INVALID: u32 = 0x8022_0000;
const BAD_SECURITY_POLICY_REJECTED: u32 = 0x8055_0000;
const BAD_SEQUENCE_NUMBER_INVALID: u32 = 0x8088_0000;
const NONE: &str = "http://opcfoundation.org/UA/SecurityPolicy#None";

/// A service id no server knows: answered with a ServiceFault.
const NOT_A_SERVICE: u32 = 99_999;

#[test]
fn fastua_client_opens_a_channel() {
    let addr = start();
    let mut c = Client::connect(&addr, &format!("opc.tcp://{addr}")).unwrap();
    let handle = c.next_handle();
    let (ty, body) = c.call(NOT_A_SERVICE, |_| {}).unwrap();
    assert_eq!(ty, SERVICE_FAULT);
    assert_eq!(service_result(body), BAD_SERVICE_UNSUPPORTED);
    // The response header echoes the request handle.
    let mut r = Reader::new(body);
    r.i64().unwrap();
    assert_eq!(r.u32().unwrap(), handle);
}

#[test]
fn many_requests_on_one_channel() {
    let addr = start();
    let mut c = Client::connect(&addr, &format!("opc.tcp://{addr}")).unwrap();
    for _ in 0..20 {
        let (ty, body) = c.call(NOT_A_SERVICE, |w| w.u32(7)).unwrap();
        assert_eq!((ty, service_result(body)), (SERVICE_FAULT, BAD_SERVICE_UNSUPPORTED));
    }
}

#[test]
fn renewing_the_token() {
    let addr = start();
    let mut c = Client::connect(&addr, &format!("opc.tcp://{addr}")).unwrap();
    c.open(1).unwrap(); // Renew
    let (ty, _) = c.call(NOT_A_SERVICE, |_| {}).unwrap();
    assert_eq!(ty, SERVICE_FAULT);
}

#[test]
fn channels_get_different_ids() {
    let addr = start();
    let a = raw_open(&addr);
    let b = raw_open(&addr);
    assert_ne!(a.channel_id, b.channel_id);
    assert_ne!(a.channel_id, 0);
}

// ---------------------------------------------------------------------------
// The same exchanges written by hand, to test the error cases.

struct Raw {
    s: TcpStream,
    channel_id: u32,
    token_id: u32,
}

fn message(s: &mut TcpStream) -> ([u8; 4], Vec<u8>) {
    let mut hdr = [0u8; 8];
    s.read_exact(&mut hdr).unwrap();
    let size = u32::from_le_bytes(hdr[4..8].try_into().unwrap()) as usize;
    let mut body = vec![0u8; size - 8];
    s.read_exact(&mut body).unwrap();
    (hdr[..4].try_into().unwrap(), body)
}

fn expect_error(s: &mut TcpStream, code: u32) {
    let (kind, body) = message(s);
    assert_eq!(&kind, b"ERRF");
    let got = u32::from_le_bytes(body[..4].try_into().unwrap());
    assert_eq!(got, code, "status 0x{got:08X}");
}

fn hello(addr: &str) -> TcpStream {
    let mut s = TcpStream::connect(addr).unwrap();
    s.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
    let mut m = Vec::new();
    let mut w = Writer::new(&mut m);
    w.raw(b"HELF");
    w.u32(0);
    for v in [0, 65535, 65535, 0, 0] {
        w.u32(v);
    }
    w.string("opc.tcp://test");
    let len = w.len() as u32;
    w.patch_u32(4, len);
    s.write_all(&m).unwrap();
    assert_eq!(&message(&mut s).0, b"ACKF");
    s
}

fn request_header(w: &mut Writer, handle: u32) {
    w.node_id(&NodeId::NULL);
    w.i64(0);
    w.u32(handle);
    w.u32(0);
    w.str(None);
    w.u32(10_000);
    w.null_extension_object();
}

fn open_request(policy: &str, mode: u32) -> Vec<u8> {
    let mut m = Vec::new();
    let mut w = Writer::new(&mut m);
    w.raw(b"OPNF");
    w.u32(0);
    w.u32(0); // channel id: 0 to issue a new channel
    w.string(policy);
    w.bytes(None);
    w.bytes(None);
    w.u32(1); // sequence number
    w.u32(1); // request id
    w.node_id(&NodeId::ns0(446));
    request_header(&mut w, 1);
    w.u32(0); // protocol version
    w.u32(0); // Issue
    w.u32(mode);
    w.bytes(Some(&[]));
    w.u32(60_000);
    let len = w.len() as u32;
    w.patch_u32(4, len);
    m
}

/// Hello, then OpenSecureChannel with SecurityPolicy None, checked field by field.
fn raw_open(addr: &str) -> Raw {
    let mut s = hello(addr);
    s.write_all(&open_request(NONE, 1)).unwrap();
    let (kind, body) = message(&mut s);
    assert_eq!(&kind, b"OPNF");
    let mut r = Reader::new(&body);
    let channel_id = r.u32().unwrap();
    assert_eq!(r.str().unwrap(), Some(NONE));
    assert_eq!(r.bytes().unwrap(), None, "no certificate");
    assert_eq!(r.bytes().unwrap(), None, "no thumbprint");
    let _seq = r.u32().unwrap();
    assert_eq!(r.u32().unwrap(), 1, "request id echoed");
    assert_eq!(r.node_id().unwrap(), NodeId::ns0(449));
    assert_eq!(skip_response_header(&mut r).unwrap(), 0);
    assert_eq!(r.u32().unwrap(), 0, "protocol version");
    assert_eq!(r.u32().unwrap(), channel_id);
    let token_id = r.u32().unwrap();
    assert!(r.i64().unwrap() > 0, "created at");
    assert!(r.u32().unwrap() > 0, "revised lifetime");
    let nonce = r.bytes().unwrap();
    assert!(nonce.is_none_or(<[u8]>::is_empty));
    assert_eq!(r.remaining(), 0);
    Raw { s, channel_id, token_id }
}

/// A MSG chunk with sequence number `seq` carrying request `type_id`.
fn msg(raw: &Raw, seq: u32, request_id: u32, type_id: u32) -> Vec<u8> {
    let mut m = Vec::new();
    let mut w = Writer::new(&mut m);
    w.raw(b"MSGF");
    w.u32(0);
    w.u32(raw.channel_id);
    w.u32(raw.token_id);
    w.u32(seq);
    w.u32(request_id);
    w.node_id(&NodeId::ns0(type_id));
    request_header(&mut w, 77);
    let len = w.len() as u32;
    w.patch_u32(4, len);
    m
}

#[test]
fn response_chunks_carry_ids_and_sequence_numbers() {
    let addr = start();
    let mut raw = raw_open(&addr);
    let mut last_seq = None;
    for i in 0..3 {
        let m = msg(&raw, 2 + i, 10 + i, NOT_A_SERVICE);
        raw.s.write_all(&m).unwrap();
        let (kind, body) = message(&mut raw.s);
        assert_eq!(&kind, b"MSGF");
        let mut r = Reader::new(&body);
        assert_eq!(r.u32().unwrap(), raw.channel_id);
        assert_eq!(r.u32().unwrap(), raw.token_id);
        let seq = r.u32().unwrap();
        if let Some(last) = last_seq {
            assert_eq!(seq, last + 1, "our sequence numbers go up by one");
        }
        last_seq = Some(seq);
        assert_eq!(r.u32().unwrap(), 10 + i, "request id echoed");
        assert_eq!(r.node_id().unwrap(), NodeId::ns0(SERVICE_FAULT));
        r.i64().unwrap();
        assert_eq!(r.u32().unwrap(), 77, "request handle echoed");
        assert_eq!(r.u32().unwrap(), BAD_SERVICE_UNSUPPORTED);
    }
}

#[test]
fn unknown_policy_is_rejected() {
    let addr = start();
    let mut s = hello(&addr);
    s.write_all(&open_request("http://example.com/no-such-policy", 1)).unwrap();
    expect_error(&mut s, BAD_SECURITY_POLICY_REJECTED);
}

#[test]
fn message_before_open_is_rejected() {
    let addr = start();
    let mut s = hello(&addr);
    let raw = Raw { s: s.try_clone().unwrap(), channel_id: 1, token_id: 1 };
    s.write_all(&msg(&raw, 1, 1, NOT_A_SERVICE)).unwrap();
    expect_error(&mut s, BAD_SECURE_CHANNEL_ID_INVALID);
}

#[test]
fn wrong_channel_id_is_rejected() {
    let addr = start();
    let mut raw = raw_open(&addr);
    let other = Raw { s: raw.s.try_clone().unwrap(), channel_id: raw.channel_id + 1000, token_id: raw.token_id };
    raw.s.write_all(&msg(&other, 2, 2, NOT_A_SERVICE)).unwrap();
    expect_error(&mut raw.s, BAD_SECURE_CHANNEL_ID_INVALID);
}

#[test]
fn sequence_numbers_must_follow() {
    let addr = start();
    let mut raw = raw_open(&addr);
    raw.s.write_all(&msg(&raw, 2, 2, NOT_A_SERVICE)).unwrap();
    message(&mut raw.s);
    raw.s.write_all(&msg(&raw, 4, 3, NOT_A_SERVICE)).unwrap(); // 3 skipped
    expect_error(&mut raw.s, BAD_SEQUENCE_NUMBER_INVALID);
}

#[test]
fn intermediate_chunks_are_refused() {
    let addr = start();
    let mut raw = raw_open(&addr);
    let mut m = msg(&raw, 2, 2, NOT_A_SERVICE);
    m[3] = b'C';
    raw.s.write_all(&m).unwrap();
    expect_error(&mut raw.s, BAD_TCP_MESSAGE_TYPE_INVALID);
}

#[test]
fn close_ends_the_connection() {
    let addr = start();
    let mut raw = raw_open(&addr);
    let mut m = msg(&raw, 2, 2, 452); // CloseSecureChannelRequest
    m[..3].copy_from_slice(b"CLO");
    raw.s.write_all(&m).unwrap();
    let mut rest = Vec::new();
    assert_eq!(raw.s.read_to_end(&mut rest).unwrap(), 0, "no response, the connection closes");
}
