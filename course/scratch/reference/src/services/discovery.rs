//! Discovery services (Part 4 §5.4), step 5: GetEndpoints and FindServers.

use super::{begin, Reply, RequestHeader};
use crate::channel::Mode;
use crate::codec::{Reader, Writer};
use crate::connection::Connection;
use crate::crypto;
use crate::server::Shared;
use crate::types::{ids, LocalizedText};

/// Transport profile of UA TCP with the binary encoding.
pub const TRANSPORT_PROFILE: &str = "http://opcfoundation.org/UA-Profile/Transport/uatcp-uasc-uabinary";
/// PolicyIds of the user token policies we offer (any string the server
/// chooses; the client sends it back in ActivateSession).
pub const ANONYMOUS_POLICY: &str = "anonymous";
pub const USERNAME_POLICY: &str = "username";

/// Writes an ApplicationDescription of this server (Part 4 §7.2).
pub fn write_application_description(w: &mut Writer, server: &Shared) {
    let c = &server.config;
    w.string(&c.application_uri);
    w.string("urn:miniua"); // product URI
    w.localized_text(&LocalizedText::new(&c.application_name));
    w.u32(0); // ApplicationType Server
    w.str(None); // gateway server URI
    w.str(None); // discovery profile URI
    w.array(&[c.endpoint_url.as_str()], |w, url| w.string(url));
}

/// The (policy, mode) pairs we offer: None always, and Basic256Sha256 in
/// both modes once we have a certificate (step 11).
pub fn endpoints(server: &Shared) -> Vec<(&'static str, Mode)> {
    let mut list = vec![(crypto::POLICY_NONE, Mode::None)];
    if server.key.is_some() {
        list.push((crypto::POLICY_BASIC256SHA256, Mode::Sign));
        list.push((crypto::POLICY_BASIC256SHA256, Mode::SignAndEncrypt));
    }
    list
}

/// Writes the array of EndpointDescriptions (Part 4 §7.14).
pub fn write_endpoints(w: &mut Writer, server: &Shared) {
    let list = endpoints(server);
    let cert = server.key.as_ref().map(|k| k.cert.as_slice());
    w.array(&list, |w, (policy, mode)| {
        w.string(&server.config.endpoint_url);
        write_application_description(w, server);
        w.bytes(cert);
        w.u32(*mode as u32);
        w.string(policy);
        write_user_token_policies(w, server);
        w.string(TRANSPORT_PROFILE);
        // Security level: a higher number is a more secure endpoint.
        w.u8(match mode {
            Mode::None => 0,
            Mode::Sign => 1,
            Mode::SignAndEncrypt => 2,
        });
    });
}

/// The user identity tokens we accept (Part 4 §7.42): anonymous, and a
/// user name and password when users are configured (step 12). A password
/// is encrypted with the server certificate (Basic256Sha256) unless the
/// channel itself encrypts.
fn write_user_token_policies(w: &mut Writer, server: &Shared) {
    let mut policies: Vec<(&str, u32, Option<&str>)> = Vec::new();
    if server.config.anonymous.is_some() {
        policies.push((ANONYMOUS_POLICY, 0, None));
    }
    if !server.config.users.is_empty() && server.key.is_some() {
        policies.push((USERNAME_POLICY, 1, Some(crypto::POLICY_BASIC256SHA256)));
    }
    w.array(&policies, |w, (id, kind, policy)| {
        w.string(id);
        w.u32(*kind);
        w.str(None); // issued token type
        w.str(None); // issuer endpoint URL
        w.str(*policy);
    });
}

/// GetEndpoints: every endpoint, whatever the client filters on (we have
/// one URL, one transport and one locale).
pub fn get_endpoints(conn: &mut Connection, r: &mut Reader, hdr: &RequestHeader, w: &mut Writer) -> Result<Reply, u32> {
    let _endpoint_url = r.str()?;
    let _locale_ids = r.array(4, |r| r.str().map(|_| ()))?;
    let _profile_uris = r.array(4, |r| r.str().map(|_| ()))?;
    begin(w, ids::GET_ENDPOINTS_RESPONSE, hdr);
    write_endpoints(w, &conn.server);
    Ok(Reply::Now)
}

/// FindServers: this server only (we are not a discovery server).
pub fn find_servers(conn: &mut Connection, r: &mut Reader, hdr: &RequestHeader, w: &mut Writer) -> Result<Reply, u32> {
    let _endpoint_url = r.str()?;
    let _locale_ids = r.array(4, |r| r.str().map(|_| ()))?;
    let server_uris = r.array(4, |r| r.string())?;
    begin(w, ids::FIND_SERVERS_RESPONSE, hdr);
    let ours = &conn.server.config.application_uri;
    if server_uris.is_empty() || server_uris.contains(ours) {
        w.i32(1);
        write_application_description(w, &conn.server);
    } else {
        w.i32(0);
    }
    Ok(Reply::Now)
}
