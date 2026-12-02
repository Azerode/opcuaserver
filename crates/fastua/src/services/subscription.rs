//! Subscription and MonitoredItem service handlers (Part 4 §5.12, §5.13).
//! The state machines live in [`crate::subscription`].

use super::{attr, begin, check_count, decode_err, session, session_ref, Ctx, RequestHeader, SResult};
use crate::address_space::{AddressSpace, NodeKind};
use crate::codec::{DResult, Reader, Writer};
use crate::events::{EventFilter, FilterResult};
use crate::server::Session;
use crate::subscription::{mono_ns, Filter, ItemParams, NewItem, PublishRequest, SubParams, Subscription};
use crate::types::status::{
    BAD_ARGUMENTS_MISSING, BAD_DEADBAND_FILTER_INVALID, BAD_EVENT_FILTER_INVALID, BAD_FILTER_NOT_ALLOWED,
    BAD_INVALID_ARGUMENT, BAD_MESSAGE_NOT_AVAILABLE, BAD_METHOD_INVALID, BAD_MONITORED_ITEM_FILTER_INVALID,
    BAD_MONITORED_ITEM_ID_INVALID, BAD_MONITORING_MODE_INVALID, BAD_NO_SUBSCRIPTION, BAD_SUBSCRIPTION_ID_INVALID,
    BAD_TOO_MANY_ARGUMENTS, BAD_TOO_MANY_SUBSCRIPTIONS, GOOD_SUBSCRIPTION_TRANSFERRED,
};
use crate::types::{builtin, ids, now_ticks, status, NodeId, Variant, VariantArray};
use std::sync::atomic::Ordering;
use std::sync::{Arc, MutexGuard};

fn lock(s: &Session) -> MutexGuard<'_, crate::subscription::SessionSubs> {
    s.subs.lock().unwrap_or_else(|e| e.into_inner())
}

fn timestamps(ttr: u32) -> Result<(bool, bool), u32> {
    match ttr {
        0 => Ok((true, false)),
        1 => Ok((false, true)),
        2 => Ok((true, true)),
        3 => Ok((false, false)),
        _ => Err(status::BAD_TIMESTAMPS_TO_RETURN_INVALID),
    }
}

fn read_ids(ctx: &Ctx, r: &mut Reader) -> Result<Vec<u32>, u32> {
    let ids = r.array(4, |r| r.u32()).map_err(decode_err)?;
    check_count(ctx, ids.len())?;
    Ok(ids)
}

fn write_codes(w: &mut Writer, codes: impl ExactSizeIterator<Item = u32>) {
    w.i32(codes.len() as i32);
    for c in codes {
        w.u32(c);
    }
    w.empty_array(); // diagnosticInfos
}

// ---------------------------------------------------------------- Subscription set

pub(super) fn create_subscription(ctx: &mut Ctx, h: &RequestHeader, r: &mut Reader, w: &mut Writer) -> SResult {
    let s = session(ctx, h, true)?;
    let mut parse = || -> DResult<(f64, u32, u32, u32, bool, u8)> {
        Ok((r.f64()?, r.u32()?, r.u32()?, r.u32()?, r.bool()?, r.u8()?))
    };
    let (interval, lifetime, keepalive, max_notif, enabled, priority) = parse().map_err(decode_err)?;
    let l = ctx.server.limits();
    let params = SubParams::revise(l, interval, lifetime, keepalive, max_notif, priority);
    let mut st = lock(&s);
    if st.subs.len() >= l.max_subscriptions_per_session {
        return Err(BAD_TOO_MANY_SUBSCRIPTIONS);
    }
    let id = ctx.server.next_subscription_id();
    let mut sub = Subscription::new(id, params, enabled, mono_ns());
    sub.track(&ctx.server.store.info().diagnostics);
    st.subs.push(sub);
    drop(st);
    ctx.conn.drive(&s);
    begin(w, ids::CREATE_SUBSCRIPTION_RESPONSE, h);
    w.u32(id);
    w.f64(params.interval_ms);
    w.u32(params.lifetime);
    w.u32(params.keepalive);
    Ok(())
}

pub(super) fn modify_subscription(ctx: &mut Ctx, h: &RequestHeader, r: &mut Reader, w: &mut Writer) -> SResult {
    let s = session(ctx, h, true)?;
    let mut parse = || -> DResult<(u32, f64, u32, u32, u32, u8)> {
        Ok((r.u32()?, r.f64()?, r.u32()?, r.u32()?, r.u32()?, r.u8()?))
    };
    let (id, interval, lifetime, keepalive, max_notif, priority) = parse().map_err(decode_err)?;
    let params = SubParams::revise(ctx.server.limits(), interval, lifetime, keepalive, max_notif, priority);
    lock(&s).find(id).ok_or(BAD_SUBSCRIPTION_ID_INVALID)?.modify(params, mono_ns());
    ctx.conn.timers_dirty = true;
    begin(w, ids::MODIFY_SUBSCRIPTION_RESPONSE, h);
    w.f64(params.interval_ms);
    w.u32(params.lifetime);
    w.u32(params.keepalive);
    Ok(())
}

pub(super) fn set_publishing_mode(ctx: &mut Ctx, h: &RequestHeader, r: &mut Reader, w: &mut Writer) -> SResult {
    let s = session(ctx, h, true)?;
    let enabled = r.bool().map_err(decode_err)?;
    let ids = read_ids(ctx, r)?;
    let mut st = lock(&s);
    let codes: Vec<u32> = ids
        .iter()
        .map(|&id| match st.find(id) {
            Some(sub) => {
                sub.publishing_enabled = enabled;
                status::GOOD
            }
            None => BAD_SUBSCRIPTION_ID_INVALID,
        })
        .collect();
    drop(st);
    ctx.conn.timers_dirty = true;
    begin(w, ids::SET_PUBLISHING_MODE_RESPONSE, h);
    write_codes(w, codes.into_iter());
    Ok(())
}

pub(super) fn delete_subscriptions(ctx: &mut Ctx, h: &RequestHeader, r: &mut Reader, w: &mut Writer) -> SResult {
    let s = session(ctx, h, true)?;
    let ids = read_ids(ctx, r)?;
    let mut st = lock(&s);
    let codes: Vec<u32> = ids
        .iter()
        .map(|&id| if st.remove(id).is_some() { status::GOOD } else { BAD_SUBSCRIPTION_ID_INVALID })
        .collect();
    drop(st);
    // Queued Publish requests of a session left without subscriptions are
    // answered with Bad_NoSubscription by the connection's next tick.
    ctx.conn.timers_dirty = true;
    begin(w, ids::DELETE_SUBSCRIPTIONS_RESPONSE, h);
    write_codes(w, codes.into_iter());
    Ok(())
}

pub(super) fn transfer_subscriptions(ctx: &mut Ctx, h: &RequestHeader, r: &mut Reader, w: &mut Writer) -> SResult {
    let s = session(ctx, h, true)?;
    let ids = read_ids(ctx, r)?;
    let send_initial = r.bool().map_err(decode_err)?;
    let identity = s.identity.lock().unwrap_or_else(|e| e.into_inner()).clone();
    let now = mono_ns();
    begin(w, ids::TRANSFER_SUBSCRIPTIONS_RESPONSE, h);
    w.i32(ids.len() as i32);
    for &id in &ids {
        if let Some(sub) = lock(&s).find(id) {
            // Already ours.
            write_transferred(w, sub);
            continue;
        }
        let found = take_from_other_session(ctx, &s, id, &identity).or_else(|| ctx.server.adopt(id, &identity));
        match found {
            Some(Ok(mut sub)) => {
                if send_initial {
                    sub.resend_initial_values();
                }
                sub.reset_timers(now);
                write_transferred(w, &sub);
                lock(&s).subs.push(sub);
                crate::log!("subscription {id} transferred to session {}", s.id);
            }
            Some(Err(())) => {
                w.u32(status::BAD_USER_ACCESS_DENIED);
                w.empty_array();
            }
            None => {
                w.u32(BAD_SUBSCRIPTION_ID_INVALID);
                w.empty_array();
            }
        }
    }
    w.empty_array(); // diagnosticInfos
    ctx.conn.drive(&s);
    Ok(())
}

// ---------------------------------------------------------------- Publish

pub(super) fn publish(ctx: &mut Ctx, h: &RequestHeader, r: &mut Reader, w: &mut Writer) -> SResult {
    let s = session_ref(ctx, h, true)?.clone();
    let n = r.length(8).map_err(decode_err)?.unwrap_or(0);
    let l = ctx.server.limits();
    let mut st = lock(&s);
    if st.subs.is_empty() && !st.has_status_changes() {
        return Err(BAD_NO_SUBSCRIPTION);
    }
    // Acknowledgements are processed on arrival (Part 4 §5.13.5.2).
    let mut acks = st.ack_buffer();
    for _ in 0..n {
        let (Ok(sub), Ok(seq)) = (r.u32(), r.u32()) else {
            st.recycle_acks(acks);
            return Err(status::BAD_DECODING_ERROR);
        };
        let code = st.acknowledge(sub, seq);
        acks.push(code);
    }
    let now = mono_ns();
    let deadline = match h.timeout_hint {
        0 => u64::MAX,
        t => now + t as u64 * 1_000_000,
    };
    let req = PublishRequest {
        request_id: ctx.conn.request_id,
        channel_id: ctx.channel_id,
        handle: h.handle,
        deadline,
        acks,
    };
    if let Err((code, req)) = st.queue(l, req) {
        st.recycle_acks(req.acks);
        return Err(code);
    }
    // A late subscription is answered right away, otherwise the request
    // waits for the next publishing cycle.
    // Over HTTPS, several connections share a session's queue: a response
    // goes out on its own request's connection only.
    let ours = !ctx.security.https || st.request_position(ctx.conn.request_id, ctx.channel_id) == Some(0);
    match if ours { st.write_next(l, now, ctx.channel_id, ctx.conn.max_response, w, false) } else { None } {
        Some(ready) if ready.request_id != ctx.conn.request_id => ctx.conn.reply_to = Some(ready.request_id),
        Some(_) => {}
        None => ctx.conn.deferred = true,
    }
    drop(st);
    ctx.conn.drive(&s);
    Ok(())
}

pub(super) fn republish(ctx: &mut Ctx, h: &RequestHeader, r: &mut Reader, w: &mut Writer) -> SResult {
    let s = session(ctx, h, true)?;
    let id = r.u32().map_err(decode_err)?;
    let seq = r.u32().map_err(decode_err)?;
    let mut st = lock(&s);
    let sub = st.find(id).ok_or(BAD_SUBSCRIPTION_ID_INVALID)?;
    let msg = sub.republish(seq).ok_or(BAD_MESSAGE_NOT_AVAILABLE)?;
    begin(w, ids::REPUBLISH_RESPONSE, h);
    w.raw(msg);
    Ok(())
}

// ---------------------------------------------------------------- MonitoredItem set

/// Filters other than DataChangeFilter.
enum Special {
    None,
    /// A parsed EventFilter and its per clause results.
    Events(EventFilter, FilterResult),
    Aggregate(crate::subscription::AggSpec),
}

/// AggregateFilterResult.
fn write_aggregate_result(w: &mut Writer, (start, interval, config): crate::subscription::AggRevised) {
    let at = w.begin_extension_object(ids::AGGREGATE_FILTER_RESULT_ENCODING);
    w.i64(start);
    w.f64(interval);
    config.encode(w);
    w.end_extension_object(at);
}

/// MonitoringParameters; `Err` is a per-item status for an unusable filter.
/// Takes subscription `id` from another live session of the same user:
/// `None` if no session has it, `Some(Err(()))` if its user differs.
fn take_from_other_session(ctx: &Ctx, s: &Arc<Session>, id: u32, identity: &str) -> Option<Result<Subscription, ()>> {
    for other in ctx.server.sessions() {
        if Arc::ptr_eq(&other, s) {
            continue;
        }
        let mut os = lock(&other);
        if !os.subs.iter().any(|x| x.id == id) {
            continue;
        }
        if **other.identity.lock().unwrap_or_else(|e| e.into_inner()) != *identity {
            return Some(Err(()));
        }
        let sub = os.remove(id).unwrap();
        // The old session learns where its subscription went.
        os.status_change(id, sub.sequence(), GOOD_SUBSCRIPTION_TRANSFERRED);
        return Some(Ok(sub));
    }
    None
}

/// Writes a TransferResult: Good and the sequence numbers still available.
fn write_transferred(w: &mut Writer, sub: &Subscription) {
    w.u32(status::GOOD);
    let avail: Vec<u32> = sub.available().collect();
    w.i32(avail.len() as i32);
    avail.iter().for_each(|&q| w.u32(q));
}

fn read_parameters(r: &mut Reader) -> DResult<Result<(ItemParams, Special), u32>> {
    let client_handle = r.u32()?;
    let sampling_ms = r.f64()?;
    let (type_id, enc, body) = r.extension_object_raw()?;
    let queue_size = r.u32()?;
    let discard_oldest = r.bool()?;
    let mut p = ItemParams {
        client_handle,
        sampling_ms,
        filter: Filter::default(),
        percent_deadband: false,
        filter_present: false,
        queue_size,
        discard_oldest,
    };
    match type_id.as_ns0() {
        Some(0) if enc == 0 => {}
        Some(ids::DATA_CHANGE_FILTER_ENCODING) if enc == 1 => {
            if let Err(code) = read_data_change_filter(body, &mut p) {
                return Ok(Err(code));
            }
        }
        Some(ids::EVENT_FILTER_ENCODING) if enc == 1 => {
            let Ok(ef) = crate::events::parse_filter(body) else {
                return Ok(Err(BAD_EVENT_FILTER_INVALID));
            };
            p.filter_present = true;
            return Ok(Ok((p, Special::Events(ef.0, ef.1))));
        }
        Some(ids::AGGREGATE_FILTER_ENCODING) if enc == 1 => {
            let Ok(spec) = read_aggregate_filter(body) else { return Ok(Err(BAD_MONITORED_ITEM_FILTER_INVALID)) };
            p.filter_present = true;
            return Ok(Ok((p, Special::Aggregate(spec))));
        }
        _ => return Ok(Err(BAD_MONITORED_ITEM_FILTER_INVALID)),
    }
    Ok(Ok((p, Special::None)))
}

/// DataChangeFilter: trigger and deadband, checked (Part 4, 7.22.2).
fn read_data_change_filter(body: &[u8], p: &mut ItemParams) -> Result<(), u32> {
    let mut b = Reader::new(body);
    let (Ok(trigger), Ok(deadband_type), Ok(deadband)) = (b.u32(), b.u32(), b.f64()) else {
        return Err(BAD_MONITORED_ITEM_FILTER_INVALID);
    };
    p.filter_present = true;
    p.filter.trigger = trigger;
    match deadband_type {
        0 => {}
        1 => p.filter.deadband = if deadband == 0.0 { 0.0 } else { deadband },
        2 => {
            if !(0.0..=100.0).contains(&deadband) {
                return Err(BAD_DEADBAND_FILTER_INVALID);
            }
            p.percent_deadband = true;
            p.filter.deadband = deadband;
        }
        _ => return Err(BAD_DEADBAND_FILTER_INVALID),
    }
    if deadband_type == 1 && !(deadband >= 0.0 && deadband.is_finite()) {
        return Err(BAD_DEADBAND_FILTER_INVALID);
    }
    Ok(())
}

/// AggregateFilter: start, aggregate type, processing interval and configuration.
fn read_aggregate_filter(body: &[u8]) -> DResult<crate::subscription::AggSpec> {
    let mut b = Reader::new(body);
    Ok(crate::subscription::AggSpec {
        start: b.i64()?,
        aggregate: b.node_id()?.as_ns0().unwrap_or(0),
        interval_ms: b.f64()?,
        config: crate::aggregates::Config::decode(&mut b)?,
    })
}

pub(super) fn create_monitored_items(ctx: &mut Ctx, h: &RequestHeader, r: &mut Reader, w: &mut Writer) -> SResult {
    let s = session(ctx, h, true)?;
    let can_write = s.can_write.load(Ordering::Relaxed);
    let sub_id = r.u32().map_err(decode_err)?;
    let ts = timestamps(r.u32().map_err(decode_err)?)?;
    // ReadValueId (2+4+4+6) + mode + parameters (4+8+3+4+1).
    let n = r.length(36).map_err(decode_err)?.unwrap_or(0);
    check_count(ctx, n)?;
    let c = ItemCtx { l: ctx.server.limits(), space: ctx.server.store.cached(ctx.space), ts, now: mono_ns() };
    let mut st = lock(&s);
    let sub = st.find(sub_id).ok_or(BAD_SUBSCRIPTION_ID_INVALID)?;
    begin(w, ids::CREATE_MONITORED_ITEMS_RESPONSE, h);
    w.i32(n as i32);
    for _ in 0..n {
        let req = CreateItem::decode(r, can_write).map_err(decode_err)?;
        let mut extra = FilterOutcome::None;
        match create_one(sub, &c, req, &mut extra) {
            Ok((id, sampling, queue)) => {
                w.u32(status::GOOD);
                w.u32(id);
                w.f64(sampling);
                w.u32(queue);
            }
            Err(code) => {
                w.u32(code);
                w.u32(0);
                w.f64(0.0);
                w.u32(0);
            }
        }
        extra.write(w);
    }
    w.empty_array(); // diagnosticInfos
    drop(st);
    ctx.conn.drive(&s);
    Ok(())
}

/// What every item of a Create/ModifyMonitoredItems request shares.
struct ItemCtx<'a> {
    l: &'a crate::server::Limits,
    space: &'a crate::address_space::AddressSpace,
    ts: (bool, bool),
    now: u64,
}

/// One MonitoredItemCreateRequest.
struct CreateItem<'a> {
    node: NodeId,
    attribute: u32,
    range: Option<&'a str>,
    /// DataEncoding of the ReadValueId.
    encoding: Option<&'a str>,
    mode: u32,
    can_write: bool,
    /// The parameters, or the status of an invalid filter.
    params: Result<(ItemParams, Special), u32>,
}

impl<'a> CreateItem<'a> {
    fn decode(r: &mut Reader<'a>, can_write: bool) -> crate::codec::DResult<Self> {
        let node = r.node_id()?;
        let attribute = r.u32()?;
        let range = r.str()?;
        let (_, encoding) = r.qualified_name_ref()?;
        let mode = r.u32()?;
        let params = read_parameters(r)?;
        Ok(CreateItem { node, attribute, range, encoding, mode, can_write, params })
    }
}

/// The filter result of an item, written after its status.
enum FilterOutcome {
    None,
    Event(FilterResult),
    Aggregate(crate::subscription::AggRevised),
}

impl FilterOutcome {
    fn write(self, w: &mut Writer) {
        match self {
            FilterOutcome::Event(fr) => fr.write(w),
            FilterOutcome::Aggregate(a) => write_aggregate_result(w, a),
            FilterOutcome::None => w.null_extension_object(),
        }
    }
}

/// Creates one item (data, event or aggregate): (id, revised sampling,
/// revised queue size). `extra` gets the filter result.
fn create_one(
    sub: &mut Subscription,
    c: &ItemCtx,
    req: CreateItem,
    extra: &mut FilterOutcome,
) -> Result<(u32, f64, u32), u32> {
    let (p, special) = req.params?;
    let item = |range| NewItem {
        node: req.node.clone(),
        attribute: req.attribute,
        range,
        mode: req.mode,
        ts: c.ts,
        can_write: req.can_write,
    };
    match special {
        Special::Aggregate(spec) => {
            let (r, revised) = sub.create_aggregate_item(c.l, c.space, item(None), &p, &spec, c.now)?;
            *extra = FilterOutcome::Aggregate(revised);
            Ok(r)
        }
        Special::Events(filter, fr) => {
            if req.attribute != attr::EVENT_NOTIFIER {
                return Err(BAD_FILTER_NOT_ALLOWED);
            }
            let filter = accept_event_filter(filter, fr, extra)?;
            sub.create_event_item(c.l, c.space, req.node, req.mode, &p, filter).map(|(id, q)| (id, 0.0, q))
        }
        Special::None => {
            let range = item_range(req.range)?;
            check_encoding(req.encoding, req.attribute)?;
            sub.create_item(c.l, c.space, item(range), &p, c.now)
        }
    }
}

/// An EventFilter is usable when every clause is valid and it selects at
/// least one field. Its result goes to `extra` either way.
fn accept_event_filter(filter: EventFilter, fr: FilterResult, extra: &mut FilterOutcome) -> Result<EventFilter, u32> {
    let good = fr.is_good() && filter.select_len() > 0;
    *extra = FilterOutcome::Event(fr);
    if good {
        Ok(filter)
    } else {
        Err(BAD_EVENT_FILTER_INVALID)
    }
}

/// The NumericRange of a data item.
fn item_range(range: Option<&str>) -> Result<Option<(usize, usize)>, u32> {
    match range.filter(|x| !x.is_empty()).map(crate::services::parse_range) {
        None => Ok(None),
        Some(Ok(r)) => Ok(Some(r)),
        Some(Err(true)) => Err(status::BAD_INDEX_RANGE_INVALID),
        // More dimensions than the (one-dimensional) values have.
        Some(Err(false)) => Ok(Some((usize::MAX, usize::MAX))),
    }
}

/// Data items are reported in the default encoding only.
fn check_encoding(encoding: Option<&str>, attribute: u32) -> Result<(), u32> {
    if !encoding.is_some_and(|x| !x.is_empty()) {
        return Ok(());
    }
    Err(if attribute == attr::VALUE {
        status::BAD_DATA_ENCODING_UNSUPPORTED
    } else {
        status::BAD_DATA_ENCODING_INVALID
    })
}

pub(super) fn modify_monitored_items(ctx: &mut Ctx, h: &RequestHeader, r: &mut Reader, w: &mut Writer) -> SResult {
    let s = session(ctx, h, true)?;
    let sub_id = r.u32().map_err(decode_err)?;
    let ts = timestamps(r.u32().map_err(decode_err)?)?;
    let n = r.length(24).map_err(decode_err)?.unwrap_or(0);
    check_count(ctx, n)?;
    let c = ItemCtx { l: ctx.server.limits(), space: ctx.server.store.cached(ctx.space), ts, now: mono_ns() };
    let mut st = lock(&s);
    let sub = st.find(sub_id).ok_or(BAD_SUBSCRIPTION_ID_INVALID)?;
    begin(w, ids::MODIFY_MONITORED_ITEMS_RESPONSE, h);
    w.i32(n as i32);
    for _ in 0..n {
        let id = r.u32().map_err(decode_err)?;
        let params = read_parameters(r).map_err(decode_err)?;
        let mut extra = FilterOutcome::None;
        match params.and_then(|params| modify_one(sub, &c, id, params, &mut extra)) {
            Ok((sampling, queue)) => {
                w.u32(status::GOOD);
                w.f64(sampling);
                w.u32(queue);
            }
            Err(code) => {
                w.u32(code);
                w.f64(0.0);
                w.u32(0);
            }
        }
        extra.write(w);
    }
    w.empty_array();
    drop(st);
    ctx.conn.timers_dirty = true;
    Ok(())
}

/// Modifies one item: (revised sampling, revised queue size). The filter
/// must keep the item's kind (data, event or aggregate).
fn modify_one(
    sub: &mut Subscription,
    c: &ItemCtx,
    id: u32,
    (p, special): (ItemParams, Special),
    extra: &mut FilterOutcome,
) -> Result<(f64, u32), u32> {
    if sub.is_aggregate_item(id) {
        let Special::Aggregate(spec) = special else { return Err(BAD_FILTER_NOT_ALLOWED) };
        let (r, revised) = sub.modify_aggregate_item(c.l, c.space, id, c.ts, &p, &spec, c.now)?;
        *extra = FilterOutcome::Aggregate(revised);
        return Ok(r);
    }
    if sub.is_event_item(id) {
        let filter = match special {
            Special::Events(f, fr) => Some(accept_event_filter(f, fr, extra)?),
            Special::None => None,
            Special::Aggregate(_) => return Err(BAD_FILTER_NOT_ALLOWED),
        };
        return sub.modify_event_item(c.l, id, &p, filter).map(|q| (0.0, q));
    }
    if !matches!(special, Special::None) {
        return Err(BAD_FILTER_NOT_ALLOWED);
    }
    sub.modify_item(c.l, c.space, id, c.ts, &p, c.now)
}

pub(super) fn set_monitoring_mode(ctx: &mut Ctx, h: &RequestHeader, r: &mut Reader, w: &mut Writer) -> SResult {
    let s = session(ctx, h, true)?;
    let sub_id = r.u32().map_err(decode_err)?;
    let mode = r.u32().map_err(decode_err)?;
    let ids = read_ids(ctx, r)?;
    if mode > crate::subscription::MODE_REPORTING {
        return Err(BAD_MONITORING_MODE_INVALID);
    }
    let space = ctx.server.store.cached(ctx.space);
    let mut st = lock(&s);
    let sub = st.find(sub_id).ok_or(BAD_SUBSCRIPTION_ID_INVALID)?;
    let codes: Vec<u32> = ids.iter().map(|&id| sub.set_mode(id, mode, space).err().unwrap_or(status::GOOD)).collect();
    drop(st);
    ctx.conn.timers_dirty = true;
    begin(w, ids::SET_MONITORING_MODE_RESPONSE, h);
    write_codes(w, codes.into_iter());
    Ok(())
}

pub(super) fn set_triggering(ctx: &mut Ctx, h: &RequestHeader, r: &mut Reader, w: &mut Writer) -> SResult {
    let s = session(ctx, h, true)?;
    let sub_id = r.u32().map_err(decode_err)?;
    let trigger = r.u32().map_err(decode_err)?;
    let add = r.array(4, |r| r.u32()).map_err(decode_err)?;
    let remove = r.array(4, |r| r.u32()).map_err(decode_err)?;
    if add.is_empty() && remove.is_empty() {
        return Err(status::BAD_NOTHING_TO_DO);
    }
    if add.len() + remove.len() > ctx.server.limits().max_operations_per_request {
        return Err(status::BAD_TOO_MANY_OPERATIONS);
    }
    let mut st = lock(&s);
    let sub = st.find(sub_id).ok_or(BAD_SUBSCRIPTION_ID_INVALID)?;
    if !sub.has_item(trigger) {
        return Err(BAD_MONITORED_ITEM_ID_INVALID);
    }
    // Removals first (Part 4 §5.12.5.2).
    let removed: Vec<u32> =
        remove.iter().map(|&id| sub.link(trigger, id, false).err().unwrap_or(status::GOOD)).collect();
    let added: Vec<u32> = add.iter().map(|&id| sub.link(trigger, id, true).err().unwrap_or(status::GOOD)).collect();
    drop(st);
    begin(w, ids::SET_TRIGGERING_RESPONSE, h);
    write_codes(w, added.into_iter());
    write_codes(w, removed.into_iter());
    Ok(())
}

pub(super) fn delete_monitored_items(ctx: &mut Ctx, h: &RequestHeader, r: &mut Reader, w: &mut Writer) -> SResult {
    let s = session(ctx, h, true)?;
    let sub_id = r.u32().map_err(decode_err)?;
    let ids = read_ids(ctx, r)?;
    let mut st = lock(&s);
    let sub = st.find(sub_id).ok_or(BAD_SUBSCRIPTION_ID_INVALID)?;
    let codes: Vec<u32> = ids.iter().map(|&id| sub.delete_item(id).err().unwrap_or(status::GOOD)).collect();
    drop(st);
    ctx.conn.timers_dirty = true;
    begin(w, ids::DELETE_MONITORED_ITEMS_RESPONSE, h);
    write_codes(w, codes.into_iter());
    Ok(())
}

// ---------------------------------------------------------------- Cancel, Call

/// Cancel (Part 4 §5.6.5): queued Publish requests with the handle are
/// answered with Bad_RequestCancelledByClient.
pub(super) fn cancel(ctx: &mut Ctx, h: &RequestHeader, r: &mut Reader, w: &mut Writer) -> SResult {
    let s = session(ctx, h, true)?;
    let handle = r.u32().map_err(decode_err)?;
    let count = lock(&s).cancel(handle);
    if count > 0 {
        ctx.conn.drive(&s);
    }
    begin(w, ids::CANCEL_RESPONSE, h);
    w.u32(count);
    Ok(())
}

/// Result of one method call: outputs, or (status, input argument results).
type CallResult = Result<Vec<Variant>, (u32, Vec<u32>)>;

/// Call (Part 4 §5.11.2) with the Server methods (Part 5 §9).
pub(super) fn call(ctx: &mut Ctx, h: &RequestHeader, r: &mut Reader, w: &mut Writer) -> SResult {
    let s = session(ctx, h, true)?;
    let n = r.length(5).map_err(decode_err)?.unwrap_or(0);
    check_count(ctx, n)?;
    let space = ctx.server.store.cached(ctx.space);
    let mut resend = false;
    begin(w, ids::CALL_RESPONSE, h);
    w.i32(n as i32);
    for _ in 0..n {
        let object = r.node_id().map_err(decode_err)?;
        let method = r.node_id().map_err(decode_err)?;
        let args = r.array(1, |r| r.variant()).map_err(decode_err)?;
        match call_method(&s, space, &object, &method, &args, &mut resend) {
            Ok(outputs) => {
                w.u32(status::GOOD);
                w.empty_array(); // inputArgumentResults
                w.empty_array(); // inputArgumentDiagnosticInfos
                w.i32(outputs.len() as i32);
                for v in &outputs {
                    w.variant(v);
                }
            }
            Err((code, arg_results)) => {
                w.u32(code);
                write_codes(w, arg_results.into_iter());
                w.empty_array(); // outputArguments
            }
        }
    }
    w.empty_array(); // diagnosticInfos
    if resend {
        ctx.conn.drive(&s);
    }
    Ok(())
}

fn call_method(
    s: &Session,
    space: &AddressSpace,
    object: &NodeId,
    method: &NodeId,
    args: &[Variant],
    resend: &mut bool,
) -> CallResult {
    if let Some(r) = call_condition_method(s, space, object, method, args) {
        if r.is_ok() {
            *resend = true;
        }
        return match r {
            Err((status::BAD_NODE_ID_UNKNOWN, _)) if space.find(object).is_some() => {
                Err((BAD_METHOD_INVALID, Vec::new()))
            }
            r => r,
        };
    }
    check_method_of(space, object, method)?;
    call_server_method(s, method, args, resend)
}

/// Condition methods: called on a condition instance with the method of
/// its type (Part 9 §5.5), or on ConditionType for ConditionRefresh.
/// `None` when the method is not a condition method.
fn call_condition_method(
    s: &Session,
    space: &AddressSpace,
    object: &NodeId,
    method: &NodeId,
    args: &[Variant],
) -> Option<CallResult> {
    let user = s.identity.lock().unwrap_or_else(|e| e.into_inner()).clone();
    let can_write = s.can_write.load(Ordering::Relaxed);
    // ConditionRefresh: the subscription (and event item) must be ours.
    let mut check = |sub: u32, item: Option<u32>| {
        let mut st = lock(s);
        let Some(sub) = st.find(sub) else { return Err(BAD_SUBSCRIPTION_ID_INVALID) };
        if item.is_some_and(|i| !sub.is_event_item(i)) {
            return Err(BAD_MONITORED_ITEM_ID_INVALID);
        }
        Ok(())
    };
    let mut write = |id: &NodeId, v: Variant| write_source(space, id, v);
    let caller = crate::alarms::Caller { user: &user, can_write, refresh: &mut check, write: &mut write };
    crate::alarms::call(&space.alarms, &space.events, object, method, args, caller)
}

/// A dialog's answer written into its source variable.
fn write_source(space: &AddressSpace, id: &NodeId, v: Variant) {
    let Some(node) = space.get(id) else { return };
    if let NodeKind::Variable { value: crate::address_space::ValueSource::Cell(cell), .. } = &node.kind {
        let f = crate::value::variant_as_f64(&v).unwrap_or(0.0);
        if let Some(v) = crate::value::variant_from_f64(cell.kind(), f) {
            let now = now_ticks();
            cell.write(&v, status::GOOD, now, now);
        }
    }
}

/// The object exists and has `method` as a component.
fn check_method_of(space: &AddressSpace, object: &NodeId, method: &NodeId) -> Result<(), (u32, Vec<u32>)> {
    let fail = |code| Err((code, Vec::new()));
    let Some(o) = space.find(object) else { return fail(status::BAD_NODE_ID_UNKNOWN) };
    let Some(m) = space.find(method) else { return fail(BAD_METHOD_INVALID) };
    if !matches!(space.node(m).kind, NodeKind::Method { .. })
        || !space.node(o).refs.iter().any(|r| r.forward && r.type_id == ids::HAS_COMPONENT && r.target == m)
    {
        return fail(BAD_METHOD_INVALID);
    }
    Ok(())
}

/// The Server object's methods: GetMonitoredItems and ResendData.
fn call_server_method(s: &Session, method: &NodeId, args: &[Variant], resend: &mut bool) -> CallResult {
    let fail = |code| Err((code, Vec::new()));
    match method.as_ns0() {
        Some(ids::SERVER_GET_MONITORED_ITEMS) | Some(ids::SERVER_RESEND_DATA) => {
            let id = subscription_argument(args)?;
            let mut st = lock(s);
            let Some(sub) = st.find(id) else { return fail(BAD_SUBSCRIPTION_ID_INVALID) };
            if method.as_ns0() == Some(ids::SERVER_RESEND_DATA) {
                sub.resend_initial_values();
                *resend = true;
                return Ok(Vec::new());
            }
            let (server, client) = sub.handles();
            let array = |v: Vec<u32>| {
                Variant::Array(Box::new(VariantArray {
                    type_id: builtin::UINT32,
                    items: v.into_iter().map(Variant::UInt32).collect(),
                    dims: None,
                }))
            };
            Ok(vec![array(server), array(client)])
        }
        _ => fail(BAD_METHOD_INVALID),
    }
}

/// The single UInt32 SubscriptionId argument.
fn subscription_argument(args: &[Variant]) -> Result<u32, (u32, Vec<u32>)> {
    match args {
        [] => Err((BAD_ARGUMENTS_MISSING, Vec::new())),
        [Variant::UInt32(id)] => Ok(*id),
        [_] => Err((BAD_INVALID_ARGUMENT, vec![status::BAD_TYPE_MISMATCH])),
        _ => Err((BAD_TOO_MANY_ARGUMENTS, Vec::new())),
    }
}
