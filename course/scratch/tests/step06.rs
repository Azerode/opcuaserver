//! Step 6: sessions. CreateSession, ActivateSession (anonymous) and
//! CloseSession, and the authentication token of every request.

use fastua::client::{service_result, skip_response_header, Client};
use fastua::codec::Reader;
use fastua::types::NodeId;
use miniua::server::{Config, Server};
use std::net::TcpListener;

fn start() -> String {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap().to_string();
    let server = Server::new(Config::new(&format!("opc.tcp://{addr}")));
    std::thread::spawn(move || server.serve(listener));
    addr
}

fn connect(addr: &str) -> Client {
    Client::connect(addr, &format!("opc.tcp://{addr}")).unwrap()
}

const SERVICE_FAULT: u32 = 397;
const CREATE_SESSION: u32 = 461;
const ACTIVATE_SESSION: u32 = 467;
const CLOSE_SESSION: u32 = 473;
const BAD_SESSION_ID_INVALID: u32 = 0x8025_0000;
const BAD_IDENTITY_TOKEN_INVALID: u32 = 0x8020_0000;
const BAD_IDENTITY_TOKEN_REJECTED: u32 = 0x8021_0000;

/// CreateSession only: returns (session id, authentication token, nonce).
fn create(c: &mut Client) -> (NodeId, NodeId, Vec<u8>) {
    let (ty, body) = c
        .call(CREATE_SESSION, |w| {
            w.string("urn:test:client");
            w.str(None);
            w.text("test");
            w.u32(1); // Client
            w.str(None);
            w.str(None);
            w.null_array();
            w.str(None);
            w.str(None);
            w.string("my session");
            w.bytes(Some(&[7; 32]));
            w.bytes(None);
            w.f64(60_000.0);
            w.u32(0);
        })
        .unwrap();
    assert_eq!(ty, 464, "CreateSessionResponse, got {:08X}", service_result(body));
    let mut r = Reader::new(body);
    skip_response_header(&mut r).unwrap();
    let id = r.node_id().unwrap();
    let token = r.node_id().unwrap();
    assert!(r.f64().unwrap() > 0.0, "revised timeout");
    let nonce = r.bytes().unwrap().unwrap_or(&[]).to_vec();
    (id, token, nonce)
}

/// ActivateSession with an identity token of `token_type` whose body is
/// one string, `policy_id`. Returns the response type and result.
fn activate(c: &mut Client, token_type: u32, policy_id: &str) -> (u32, u32) {
    let (ty, body) = c
        .call(ACTIVATE_SESSION, |w| {
            w.str(None);
            w.bytes(None);
            w.empty_array();
            w.empty_array();
            let at = w.begin_extension_object(token_type);
            w.string(policy_id);
            w.end_extension_object(at);
            w.str(None);
            w.bytes(None);
        })
        .unwrap();
    (ty, service_result(body))
}

#[test]
fn fastua_client_creates_and_activates_a_session() {
    let addr = start();
    let mut c = connect(&addr);
    c.create_session("test").unwrap();
    assert_ne!(c.auth_token, NodeId::NULL);
    c.close().unwrap();
}

#[test]
fn sessions_have_distinct_ids_tokens_and_nonces() {
    let addr = start();
    let mut c = connect(&addr);
    let (id1, token1, nonce1) = create(&mut c);
    let (id2, token2, nonce2) = create(&mut c);
    assert_ne!(id1, id2);
    assert_ne!(token1, token2);
    assert!(nonce1.len() >= 32, "a nonce of at least 32 bytes");
    assert_ne!(nonce1, nonce2);
}

#[test]
fn activate_then_close() {
    let addr = start();
    let mut c = connect(&addr);
    let (_, token, _) = create(&mut c);
    c.auth_token = token;
    let (ty, result) = activate(&mut c, 321, "anonymous");
    assert_eq!((ty, result), (470, 0), "ActivateSessionResponse");
    let (ty, _) = c.call(CLOSE_SESSION, |w| w.bool(true)).unwrap();
    assert_eq!(ty, 476, "CloseSessionResponse");
    // The token no longer names a session.
    let (ty, body) = c.call(CLOSE_SESSION, |w| w.bool(true)).unwrap();
    assert_eq!((ty, service_result(body)), (SERVICE_FAULT, BAD_SESSION_ID_INVALID));
}

#[test]
fn unknown_token_is_rejected() {
    let addr = start();
    let mut c = connect(&addr);
    c.auth_token = NodeId::Numeric(1, 123_456);
    let (ty, body) = c.call(CLOSE_SESSION, |w| w.bool(true)).unwrap();
    assert_eq!((ty, service_result(body)), (SERVICE_FAULT, BAD_SESSION_ID_INVALID));
    let (ty, result) = activate(&mut c, 321, "anonymous");
    assert_eq!((ty, result), (SERVICE_FAULT, BAD_SESSION_ID_INVALID));
}

#[test]
fn bad_identity_tokens() {
    let addr = start();
    let mut c = connect(&addr);
    let (_, token, _) = create(&mut c);
    c.auth_token = token;
    // A policy id the server did not offer.
    assert_eq!(activate(&mut c, 321, "no-such-policy"), (SERVICE_FAULT, BAD_IDENTITY_TOKEN_REJECTED));
    // A token type the server does not know.
    assert_eq!(activate(&mut c, 999, "anonymous"), (SERVICE_FAULT, BAD_IDENTITY_TOKEN_INVALID));
    // The session can still be activated after a failed attempt.
    assert_eq!(activate(&mut c, 321, "anonymous"), (470, 0));
}

#[test]
fn closing_a_session_that_was_never_activated() {
    let addr = start();
    let mut c = connect(&addr);
    let (_, token, _) = create(&mut c);
    c.auth_token = token;
    let (ty, _) = c.call(CLOSE_SESSION, |w| w.bool(false)).unwrap();
    assert_eq!(ty, 476);
}

#[test]
fn activation_returns_a_new_nonce() {
    let addr = start();
    let mut c = connect(&addr);
    let (_, token, nonce) = create(&mut c);
    c.auth_token = token;
    let (ty, body) = c
        .call(ACTIVATE_SESSION, |w| {
            w.str(None);
            w.bytes(None);
            w.empty_array();
            w.empty_array();
            let at = w.begin_extension_object(321);
            w.string("anonymous");
            w.end_extension_object(at);
            w.str(None);
            w.bytes(None);
        })
        .unwrap();
    assert_eq!(ty, 470);
    let mut r = Reader::new(body);
    skip_response_header(&mut r).unwrap();
    let new_nonce = r.bytes().unwrap().unwrap().to_vec();
    assert!(new_nonce.len() >= 32);
    assert_ne!(new_nonce, nonce);
}
