//! Step 5: discovery. GetEndpoints and FindServers work without a session.

use fastua::client::{skip_response_header, Client};
use fastua::codec::Reader;
use miniua::server::{Config, Server};
use std::net::TcpListener;

fn start_with(f: impl FnOnce(&mut Config)) -> (String, Config) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap().to_string();
    let mut config = Config::new(&format!("opc.tcp://{addr}"));
    f(&mut config);
    let server = Server::new(config.clone());
    std::thread::spawn(move || server.serve(listener));
    (addr, config)
}

const NONE: &str = "http://opcfoundation.org/UA/SecurityPolicy#None";
const UATCP: &str = "http://opcfoundation.org/UA-Profile/Transport/uatcp-uasc-uabinary";

/// An ApplicationDescription: (uri, product uri, name, type, discovery URLs).
fn application(r: &mut Reader) -> (String, String, String, u32, Vec<String>) {
    let uri = r.str().unwrap().unwrap_or("").to_string();
    let product = r.str().unwrap().unwrap_or("").to_string();
    let name = r.localized_text().unwrap().text.map(String::from).unwrap_or_default();
    let kind = r.u32().unwrap();
    r.str().unwrap();
    r.str().unwrap();
    let urls = r.array(4, |r| Ok(r.str()?.unwrap_or("").to_string())).unwrap();
    (uri, product, name, kind, urls)
}

/// One EndpointDescription.
struct Endpoint {
    url: String,
    server_uri: String,
    mode: u32,
    policy: String,
    tokens: Vec<(String, u32)>,
    transport: String,
}

fn endpoint(r: &mut Reader) -> Endpoint {
    let url = r.str().unwrap().unwrap().to_string();
    let server_uri = application(r).0;
    r.bytes().unwrap();
    let mode = r.u32().unwrap();
    let policy = r.str().unwrap().unwrap().to_string();
    let tokens = r
        .array(4, |r| {
            let id = r.str()?.unwrap_or("").to_string();
            let kind = r.u32()?;
            r.str()?;
            r.str()?;
            r.str()?;
            Ok((id, kind))
        })
        .unwrap();
    let transport = r.str().unwrap().unwrap().to_string();
    r.u8().unwrap();
    Endpoint { url, server_uri, mode, policy, tokens, transport }
}

#[test]
fn get_endpoints_lists_the_none_endpoint() {
    let (addr, config) = start_with(|_| {});
    let mut c = Client::connect(&addr, &config.endpoint_url).unwrap();
    let (ty, body) = c
        .call(428, |w| {
            w.string(&config.endpoint_url);
            w.null_array();
            w.null_array();
        })
        .unwrap();
    assert_eq!(ty, 431, "GetEndpointsResponse");
    let mut r = Reader::new(body);
    assert_eq!(skip_response_header(&mut r).unwrap(), 0);
    let endpoints = r.array(1, |r| Ok(endpoint(r))).unwrap();
    assert_eq!(r.remaining(), 0);
    let none = endpoints.iter().find(|e| e.policy == NONE).expect("a None endpoint");
    assert_eq!(none.url, config.endpoint_url);
    assert_eq!(none.server_uri, config.application_uri);
    assert_eq!(none.mode, 1, "MessageSecurityMode None");
    assert_eq!(none.transport, UATCP);
    assert!(none.tokens.iter().any(|(id, kind)| *kind == 0 && !id.is_empty()), "an anonymous token policy");
}

#[test]
fn find_servers_describes_this_server() {
    let (addr, config) = start_with(|c| {
        c.application_uri = "urn:test:my-server".into();
        c.application_name = "My server".into();
    });
    let mut c = Client::connect(&addr, &config.endpoint_url).unwrap();
    let (ty, body) = c
        .call(422, |w| {
            w.string(&config.endpoint_url);
            w.null_array();
            w.null_array();
        })
        .unwrap();
    assert_eq!(ty, 425, "FindServersResponse");
    let mut r = Reader::new(body);
    skip_response_header(&mut r).unwrap();
    let servers = r.array(1, |r| Ok(application(r))).unwrap();
    assert_eq!(servers.len(), 1);
    let (uri, _, name, kind, urls) = &servers[0];
    assert_eq!(uri, "urn:test:my-server");
    assert_eq!(name, "My server");
    assert_eq!(*kind, 0, "ApplicationType Server");
    assert_eq!(urls, &vec![config.endpoint_url.clone()]);

    // Filtered on another server's URI: nothing.
    let (_, body) = c
        .call(422, |w| {
            w.string(&config.endpoint_url);
            w.null_array();
            w.string_array(&["urn:someone:else"]);
        })
        .unwrap();
    let mut r = Reader::new(body);
    skip_response_header(&mut r).unwrap();
    assert_eq!(r.i32().unwrap(), 0);
}

#[test]
fn truncated_request_is_a_decoding_error() {
    let (addr, config) = start_with(|_| {});
    let mut c = Client::connect(&addr, &config.endpoint_url).unwrap();
    let (ty, body) = c.call(428, |w| w.u8(1)).unwrap(); // half a string length
    assert_eq!(ty, 397, "ServiceFault");
    assert_eq!(fastua::client::service_result(body), 0x8007_0000, "Bad_DecodingError");
}
