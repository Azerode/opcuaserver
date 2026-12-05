//! Services (Part 4 §5): the request and response headers, the
//! ServiceFault, and the dispatch of each request to its service (step 4).

pub mod attribute;
pub mod discovery;
pub mod session;
pub mod subscription;
pub mod view;

pub use discovery::write_endpoints;

use crate::codec::{DecodeError, Reader, Writer};
use crate::connection::Connection;
use crate::types::{ids, now, status, NodeId};

impl From<DecodeError> for u32 {
    /// A request that does not decode is answered with Bad_DecodingError.
    fn from(_: DecodeError) -> u32 {
        status::BAD_DECODING_ERROR
    }
}

/// The RequestHeader fields the server uses (Part 4 §7.33).
#[derive(Clone, Debug)]
pub struct RequestHeader {
    /// Which session the request belongs to (null before CreateSession).
    pub auth_token: NodeId,
    /// Echoed in the response, so that the client can match them.
    pub handle: u32,
}

/// Reads a RequestHeader.
pub fn read_request_header(r: &mut Reader) -> Result<RequestHeader, DecodeError> {
    let auth_token = r.node_id()?;
    let _timestamp = r.i64()?;
    let handle = r.u32()?;
    let _return_diagnostics = r.u32()?;
    let _audit_entry_id = r.str()?;
    let _timeout_hint = r.u32()?;
    let _additional_header = r.extension_object()?;
    Ok(RequestHeader { auth_token, handle })
}

/// Writes a ResponseHeader (Part 4 §7.34).
pub fn write_response_header(w: &mut Writer, handle: u32, result: u32) {
    w.i64(now());
    w.u32(handle);
    w.u32(result);
    w.empty_diagnostic_info();
    w.i32(0); // string table
    w.null_extension_object(); // additional header
}

/// Starts a successful response: its type id and header.
pub fn begin(w: &mut Writer, response_type: u32, hdr: &RequestHeader) {
    w.node_id(&NodeId::ns0(response_type));
    write_response_header(w, hdr.handle, status::GOOD);
}

/// Encodes a ServiceFault: a response header whose result is `code`.
pub fn service_fault(handle: u32, code: u32) -> Vec<u8> {
    let mut out = Vec::with_capacity(32);
    let mut w = Writer::new(&mut out);
    w.node_id(&NodeId::ns0(ids::SERVICE_FAULT));
    write_response_header(&mut w, handle, code);
    out
}

/// What a service did with a request.
pub enum Reply {
    /// The response is in the output buffer.
    Now,
    /// The response comes later (a Publish waiting for notifications).
    Later,
}

/// Runs one request (`body`: type id, header, fields) and returns its
/// response, if it has one now.
pub fn handle(conn: &mut Connection, request_id: u32, body: &[u8]) -> Option<Vec<u8>> {
    let mut r = Reader::new(body);
    let Ok(type_id) = r.node_id() else { return Some(service_fault(0, status::BAD_DECODING_ERROR)) };
    let Ok(hdr) = read_request_header(&mut r) else { return Some(service_fault(0, status::BAD_DECODING_ERROR)) };
    let mut out = Vec::with_capacity(256);
    let mut w = Writer::new(&mut out);
    match dispatch(conn, type_id.as_ns0().unwrap_or(0), &mut r, &hdr, request_id, &mut w) {
        Ok(Reply::Now) => Some(out),
        Ok(Reply::Later) => None,
        Err(code) => Some(service_fault(hdr.handle, code)),
    }
}

fn dispatch(
    conn: &mut Connection,
    type_id: u32,
    r: &mut Reader,
    hdr: &RequestHeader,
    request_id: u32,
    w: &mut Writer,
) -> Result<Reply, u32> {
    use ids::*;
    match type_id {
        // Without a session (step 5).
        GET_ENDPOINTS_REQUEST => discovery::get_endpoints(conn, r, hdr, w),
        FIND_SERVERS_REQUEST => discovery::find_servers(conn, r, hdr, w),
        // Session management (step 6).
        CREATE_SESSION_REQUEST => session::create_session(conn, r, hdr, w),
        ACTIVATE_SESSION_REQUEST => session::activate_session(conn, r, hdr, w),
        CLOSE_SESSION_REQUEST => session::close_session(conn, r, hdr, w),
        // Everything else needs an activated session.
        BROWSE_REQUEST
        | BROWSE_NEXT_REQUEST
        | READ_REQUEST
        | WRITE_REQUEST
        | CREATE_SUBSCRIPTION_REQUEST
        | DELETE_SUBSCRIPTIONS_REQUEST
        | CREATE_MONITORED_ITEMS_REQUEST
        | DELETE_MONITORED_ITEMS_REQUEST
        | PUBLISH_REQUEST => {
            let s = conn.active_session(&hdr.auth_token)?;
            match type_id {
                BROWSE_REQUEST => view::browse(conn, s, r, hdr, w),
                BROWSE_NEXT_REQUEST => view::browse_next(conn, s, r, hdr, w),
                READ_REQUEST => attribute::read(conn, s, r, hdr, w),
                WRITE_REQUEST => attribute::write(conn, s, r, hdr, w),
                CREATE_SUBSCRIPTION_REQUEST => subscription::create_subscription(conn, s, r, hdr, w),
                DELETE_SUBSCRIPTIONS_REQUEST => subscription::delete_subscriptions(conn, s, r, hdr, w),
                CREATE_MONITORED_ITEMS_REQUEST => subscription::create_monitored_items(conn, s, r, hdr, w),
                DELETE_MONITORED_ITEMS_REQUEST => subscription::delete_monitored_items(conn, s, r, hdr, w),
                _ => subscription::publish(conn, s, r, hdr, request_id, w),
            }
        }
        _ => Err(status::BAD_SERVICE_UNSUPPORTED),
    }
}
