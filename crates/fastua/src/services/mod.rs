//! Service handlers (Part 4). Responses are encoded straight into the
//! connection's transmit buffer: no intermediate response structs.

use crate::address_space::*;
use crate::channel::Security;
use crate::codec::{DResult, Reader, Writer};
use crate::server::{Server, Session};
use crate::types::*;
use std::sync::atomic::Ordering;
use std::sync::Arc;

mod attribute;
mod discovery;
mod session;
mod subscription;
mod view;

pub use attribute::{apply_range, attr, attribute_value, parse_range, splice_range};

/// What a service handler needs: server, channel, security, the
/// connection's cached session and address space.
pub struct Ctx<'a> {
    pub server: &'a Arc<Server>,
    pub channel_id: u32,
    pub security: &'a Security,
    /// Last session used on this connection: avoids the global table lookup.
    pub session: &'a mut Option<Arc<Session>>,
    /// Address space snapshot last used on this connection (see `Store::cached`).
    pub space: &'a mut Option<Arc<AddressSpace>>,
    /// Connection-level state for services that answer later (Publish).
    pub conn: &'a mut ConnState,
}

/// What the subscription services need from the connection.
#[derive(Default)]
pub struct ConnState {
    /// Request id of the request being dispatched.
    pub request_id: u32,
    /// Set by a service that answers later (Publish): nothing to send now.
    pub deferred: bool,
    /// Set when the response written belongs to another (older) request.
    pub reply_to: Option<u32>,
    /// Sessions whose subscriptions this connection drives.
    pub sessions: Vec<Arc<Session>>,
    /// Subscription state changed: the next deadline must be recomputed.
    pub timers_dirty: bool,
    /// Largest response body the client accepts.
    pub max_response: usize,
}

impl ConnState {
    /// Connection state for a client accepting responses of up to
    /// `max_response` bytes.
    pub fn new(max_response: usize) -> ConnState {
        ConnState { max_response, ..Default::default() }
    }

    /// This connection drives `s`'s subscriptions from now on.
    pub fn drive(&mut self, s: &Arc<Session>) {
        if !self.sessions.iter().any(|x| Arc::ptr_eq(x, s)) {
            self.sessions.push(s.clone());
        }
        self.timers_dirty = true;
    }
}

/// The RequestHeader of every service request (Part 4 §7.33).
pub struct RequestHeader {
    pub auth_token: NodeId,
    pub handle: u32,
    pub return_diagnostics: u32,
    pub timeout_hint: u32,
    /// The AdditionalHeader asks for an ephemeral ECDH key ("ECDHPolicyUri",
    /// EccEncryptedSecret user tokens).
    pub ecdh: bool,
    /// Coarse server clock (1-4 ms resolution, a few ns to read) when the
    /// request was decoded: the ResponseHeader timestamp.
    pub now: i64,
}

impl RequestHeader {
    /// Decodes the header, with a fast path for the common layout.
    pub fn decode(r: &mut Reader) -> DResult<RequestHeader> {
        // Fast path, one bounds check: Guid token (what this server issues),
        // null auditEntryId, null additionalHeader.
        if let Some(b) = r.peek::<46>() {
            if b[0] == 0x04 && b[35..39] == [0xFF; 4] && b[43..46] == [0, 0, 0] {
                let u32_at = |i: usize| u32::from_le_bytes(b[i..i + 4].try_into().unwrap());
                let auth_token = NodeId::Guid(u16::from_le_bytes([b[1], b[2]]), b[3..19].try_into().unwrap());
                let h = RequestHeader {
                    auth_token,
                    handle: u32_at(27),
                    return_diagnostics: u32_at(31),
                    timeout_hint: u32_at(39),
                    ecdh: false,
                    now: coarse_now_ticks(),
                };
                r.advance(46);
                return Ok(h);
            }
        }
        let auth_token = r.node_id()?;
        let _timestamp = r.i64()?;
        let handle = r.u32()?;
        let return_diagnostics = r.u32()?;
        let _audit = r.str()?;
        let timeout_hint = r.u32()?;
        let (additional, _, body) = r.extension_object_raw()?;
        let ecdh = additional.as_ns0() == Some(ids::ADDITIONAL_PARAMETERS_ENCODING) && requests_ecdh(body);
        Ok(RequestHeader { auth_token, handle, return_diagnostics, timeout_hint, ecdh, now: coarse_now_ticks() })
    }
}

/// AdditionalParametersType with a ("ECDHPolicyUri", ...) parameter.
fn requests_ecdh(body: &[u8]) -> bool {
    let mut r = Reader::new(body);
    let mut scan = || -> DResult<bool> {
        let n = r.length(1)?.unwrap_or(0);
        for _ in 0..n {
            let (ns, name) = r.qualified_name_ref()?;
            if ns == 0 && name == Some("ECDHPolicyUri") {
                return Ok(true);
            }
            r.variant()?;
        }
        Ok(false)
    };
    scan().unwrap_or(false)
}

/// ResponseHeader with no diagnostics and no string table.
#[inline]
pub fn write_response_header(w: &mut Writer, now: i64, handle: u32, result: u32) {
    w.i64(now);
    w.u32(handle);
    w.u32(result);
    w.empty_diagnostic_info();
    w.null_array(); // stringTable
    w.null_extension_object();
}

#[inline]
pub(crate) fn begin(w: &mut Writer, response_type: u32, h: &RequestHeader) {
    begin_raw(w, response_type, h.now, h.handle)
}

/// Response type id and a Good ResponseHeader.
#[inline]
pub fn begin_raw(w: &mut Writer, response_type: u32, now: i64, handle: u32) {
    // Every response type id fits the 4-byte NodeId encoding: type id and
    // ResponseHeader go out as one 32-byte block.
    debug_assert!(response_type <= 0xFFFF);
    let mut b = [0u8; 32];
    b[0] = 0x01;
    b[2..4].copy_from_slice(&(response_type as u16).to_le_bytes());
    b[4..12].copy_from_slice(&now.to_le_bytes());
    b[12..16].copy_from_slice(&handle.to_le_bytes());
    // 16..20 serviceResult Good, 20 empty DiagnosticInfo
    b[21..25].copy_from_slice(&(-1i32).to_le_bytes()); // null stringTable
                                                       // 25..28 null additionalHeader
    w.raw_prefix(&b, 28);
}

/// ServiceFault with status `code`.
pub fn write_fault(w: &mut Writer, handle: u32, code: u32) {
    w.node_id(&NodeId::ns0(ids::SERVICE_FAULT));
    write_response_header(w, now_ticks(), handle, code);
}

pub(crate) type SResult = Result<(), u32>;

/// Decodes the request type and header, runs the service and writes either its
/// response or a ServiceFault. Returns the request handle.
pub fn dispatch(ctx: &mut Ctx, r: &mut Reader, w: &mut Writer) -> u32 {
    let start = w.len();
    let (type_id, header) = match r.node_id().and_then(|t| Ok((t, RequestHeader::decode(r)?))) {
        Ok(v) => v,
        Err(_) => {
            write_fault(w, 0, status::BAD_DECODING_ERROR);
            return 0;
        }
    };
    let handle = header.handle;
    let result = match type_id.as_ns0() {
        Some(ids::READ_REQUEST) => attribute::read(ctx, &header, r, w),
        Some(ids::WRITE_REQUEST) => attribute::write(ctx, &header, r, w),
        Some(ids::BROWSE_REQUEST) => view::browse(ctx, &header, r, w),
        Some(ids::BROWSE_NEXT_REQUEST) => view::browse_next(ctx, &header, r, w),
        Some(ids::TRANSLATE_BROWSE_PATHS_REQUEST) => view::translate(ctx, &header, r, w),
        Some(ids::REGISTER_NODES_REQUEST) => view::register_nodes(ctx, &header, r, w),
        Some(ids::UNREGISTER_NODES_REQUEST) => view::unregister_nodes(ctx, &header, r, w),
        Some(ids::GET_ENDPOINTS_REQUEST) => discovery::get_endpoints(ctx, &header, r, w),
        Some(ids::FIND_SERVERS_REQUEST) => discovery::find_servers(ctx, &header, r, w),
        Some(ids::CREATE_SESSION_REQUEST) => session::create_session(ctx, &header, r, w),
        Some(ids::ACTIVATE_SESSION_REQUEST) => session::activate_session(ctx, &header, r, w),
        Some(ids::CLOSE_SESSION_REQUEST) => session::close_session(ctx, &header, r, w),
        Some(ids::PUBLISH_REQUEST) => subscription::publish(ctx, &header, r, w),
        Some(ids::REPUBLISH_REQUEST) => subscription::republish(ctx, &header, r, w),
        Some(ids::CREATE_SUBSCRIPTION_REQUEST) => subscription::create_subscription(ctx, &header, r, w),
        Some(ids::MODIFY_SUBSCRIPTION_REQUEST) => subscription::modify_subscription(ctx, &header, r, w),
        Some(ids::SET_PUBLISHING_MODE_REQUEST) => subscription::set_publishing_mode(ctx, &header, r, w),
        Some(ids::DELETE_SUBSCRIPTIONS_REQUEST) => subscription::delete_subscriptions(ctx, &header, r, w),
        Some(ids::TRANSFER_SUBSCRIPTIONS_REQUEST) => subscription::transfer_subscriptions(ctx, &header, r, w),
        Some(ids::CREATE_MONITORED_ITEMS_REQUEST) => subscription::create_monitored_items(ctx, &header, r, w),
        Some(ids::MODIFY_MONITORED_ITEMS_REQUEST) => subscription::modify_monitored_items(ctx, &header, r, w),
        Some(ids::SET_MONITORING_MODE_REQUEST) => subscription::set_monitoring_mode(ctx, &header, r, w),
        Some(ids::SET_TRIGGERING_REQUEST) => subscription::set_triggering(ctx, &header, r, w),
        Some(ids::DELETE_MONITORED_ITEMS_REQUEST) => subscription::delete_monitored_items(ctx, &header, r, w),
        Some(ids::CALL_REQUEST) => subscription::call(ctx, &header, r, w),
        Some(ids::CANCEL_REQUEST) => subscription::cancel(ctx, &header, r, w),
        Some(ids::HISTORY_READ_REQUEST) => crate::history::history_read(ctx, &header, r, w),
        Some(ids::HISTORY_UPDATE_REQUEST) => crate::history::history_update(ctx, &header, r, w),
        _ => Err(status::BAD_SERVICE_UNSUPPORTED),
    };
    if ctx.server.config.session_diagnostics {
        count_request(ctx, &header, &type_id, result);
    }
    if let Err(code) = result {
        let session_service =
            matches!(type_id.as_ns0(), Some(ids::CREATE_SESSION_REQUEST | ids::ACTIVATE_SESSION_REQUEST));
        ctx.server.store.info().diagnostics.rejected(session_service, code);
        w.buf.truncate(start);
        write_fault(w, handle, code);
    }
    handle
}

/// Session diagnostics service counters (`--session-diagnostics`).
#[cold]
#[inline(never)]
fn count_request(ctx: &Ctx, header: &RequestHeader, type_id: &NodeId, result: SResult) {
    let Some(s) = ctx.session.as_ref().filter(|s| s.token == header.auth_token) else { return };
    let c = &s.diag.counters;
    let bad = result.is_err();
    let total = crate::diagnostics::TOTAL_REQUESTS;
    c[total].fetch_add(1, Ordering::Relaxed);
    if bad {
        c[total + 1].fetch_add(1, Ordering::Relaxed);
    }
    if result == Err(status::BAD_USER_ACCESS_DENIED) {
        c[crate::diagnostics::UNAUTHORIZED_REQUESTS].fetch_add(1, Ordering::Relaxed);
    }
    if let Some(i) = type_id.as_ns0().and_then(crate::diagnostics::service_slot) {
        c[2 * i].fetch_add(1, Ordering::Relaxed);
        if bad {
            c[2 * i + 1].fetch_add(1, Ordering::Relaxed);
        }
    }
}

pub(crate) fn decode_err(_: crate::codec::DecodeError) -> u32 {
    status::BAD_DECODING_ERROR
}

/// Resolves and validates the session of a request (Part 4 §5.6).
pub(crate) fn session(ctx: &mut Ctx, header: &RequestHeader, must_be_active: bool) -> Result<Arc<Session>, u32> {
    session_ref(ctx, header, must_be_active).cloned()
}

/// Like [`session`] without the reference-count round trip on the hot path.
#[inline]
pub(crate) fn session_ref<'c>(
    ctx: &'c mut Ctx,
    header: &RequestHeader,
    must_be_active: bool,
) -> Result<&'c Arc<Session>, u32> {
    if !ctx.session.as_ref().is_some_and(|s| s.token == header.auth_token) {
        let s = ctx.server.find_session(&header.auth_token).ok_or(status::BAD_SESSION_ID_INVALID)?;
        *ctx.session = Some(s);
    }
    if ctx.session.as_ref().is_some_and(|s| s.closed.load(Ordering::Acquire)) {
        *ctx.session = None;
        return Err(status::BAD_SESSION_ID_INVALID);
    }
    let s = ctx.session.as_ref().unwrap();
    if must_be_active {
        if !s.activated.load(Ordering::Acquire) {
            return Err(status::BAD_SESSION_NOT_ACTIVATED);
        }
        if s.channel_id.load(Ordering::Acquire) != ctx.channel_id {
            return Err(status::BAD_SECURE_CHANNEL_ID_INVALID);
        }
    }
    s.touched.store(true, Ordering::Relaxed);
    Ok(s)
}

pub(crate) fn check_count(ctx: &Ctx, n: usize) -> SResult {
    if n == 0 {
        return Err(status::BAD_NOTHING_TO_DO);
    }
    if n > ctx.server.limits().max_operations_per_request {
        return Err(status::BAD_TOO_MANY_OPERATIONS);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn header(token: &NodeId, audit: Option<&str>, extra: bool) -> Vec<u8> {
        let mut b = Vec::new();
        let mut w = Writer::new(&mut b);
        w.node_id(token);
        w.i64(123);
        w.u32(0xDEAD_BEEF);
        w.u32(7);
        w.str(audit);
        w.u32(5000);
        if extra {
            w.node_id(&NodeId::ns0(1));
            w.u8(1);
            w.bytes(Some(&[1, 2, 3]));
        } else {
            w.null_extension_object();
        }
        w.u8(0xAA);
        b
    }

    /// The fixed-layout fast path and the generic decoder agree, and the
    /// fast path is not taken for other layouts.
    #[test]
    fn request_header_fast_path() {
        let guid = NodeId::Guid(1, [9; 16]);
        for (token, audit, extra) in [
            (&guid, None, false),
            (&guid, Some("audit"), false),
            (&guid, None, true),
            (&NodeId::Opaque(1, vec![1; 32].into()), None, false),
            (&NodeId::Numeric(1, 2), None, false),
        ] {
            let b = header(token, audit, extra);
            let mut r = Reader::new(&b);
            let h = RequestHeader::decode(&mut r).unwrap();
            assert_eq!(&h.auth_token, token);
            assert_eq!((h.handle, h.return_diagnostics, h.timeout_hint), (0xDEAD_BEEF, 7, 5000));
            assert_eq!(r.u8().unwrap(), 0xAA, "decoder stops at the end of the header");
        }
        let b = header(&guid, None, false);
        assert!(RequestHeader::decode(&mut Reader::new(&b[..40])).is_err());
    }
}
