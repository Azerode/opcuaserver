//! Subscription and MonitoredItem services (Part 4 §5.12, §5.13), step 10:
//! CreateSubscription, DeleteSubscriptions, CreateMonitoredItems,
//! DeleteMonitoredItems and Publish.

use super::{begin, Reply, RequestHeader};
use crate::codec::{Reader, Writer};
use crate::connection::Connection;
use crate::subscription::{MonitoredItem, PendingPublish, Subscription, MAX_PUBLISH_REQUESTS};
use crate::types::{ids, status, NodeId};
use std::sync::atomic::Ordering;
use std::time::Duration;

/// Fastest and slowest publishing intervals we grant, in milliseconds.
const MIN_INTERVAL: f64 = 50.0;
const MAX_INTERVAL: f64 = 60_000.0;

/// CreateSubscription: revises the client's numbers, then creates it.
pub fn create_subscription(
    conn: &mut Connection,
    s: usize,
    r: &mut Reader,
    hdr: &RequestHeader,
    w: &mut Writer,
) -> Result<Reply, u32> {
    let interval = r.f64()?;
    let lifetime = r.u32()?;
    let keep_alive = r.u32()?;
    let _max_notifications = r.u32()?;
    let _publishing_enabled = r.bool()?;
    let _priority = r.u8()?;

    // NaN fails both comparisons of clamp: map it to the minimum first.
    let interval = if interval.is_nan() { MIN_INTERVAL } else { interval.clamp(MIN_INTERVAL, MAX_INTERVAL) };
    let keep_alive = if keep_alive == 0 { 10 } else { keep_alive.min(1000) };
    // Part 4 §5.13.2.2: the lifetime is at least three keep-alive periods.
    let lifetime = lifetime.max(3 * keep_alive);

    let id = conn.server.next_subscription_id.fetch_add(1, Ordering::Relaxed);
    let sub = Subscription::new(id, Duration::from_secs_f64(interval / 1000.0), keep_alive, lifetime);
    conn.sessions[s].subscriptions.push(sub);

    begin(w, ids::CREATE_SUBSCRIPTION_RESPONSE, hdr);
    w.u32(id);
    w.f64(interval);
    w.u32(lifetime);
    w.u32(keep_alive);
    Ok(Reply::Now)
}

/// DeleteSubscriptions.
pub fn delete_subscriptions(
    conn: &mut Connection,
    s: usize,
    r: &mut Reader,
    hdr: &RequestHeader,
    w: &mut Writer,
) -> Result<Reply, u32> {
    let wanted = r.array(4, |r| r.u32())?;
    if wanted.is_empty() {
        return Err(status::BAD_NOTHING_TO_DO);
    }
    let subs = &mut conn.sessions[s].subscriptions;
    begin(w, ids::DELETE_SUBSCRIPTIONS_RESPONSE, hdr);
    w.i32(wanted.len() as i32);
    for id in wanted {
        match subs.iter().position(|x| x.id == id) {
            Some(i) => {
                subs.remove(i);
                w.u32(status::GOOD);
            }
            None => w.u32(status::BAD_SUBSCRIPTION_ID_INVALID),
        }
    }
    w.i32(0); // diagnostic infos
    Ok(Reply::Now)
}

/// CreateMonitoredItems: data change items on Value attributes.
pub fn create_monitored_items(
    conn: &mut Connection,
    s: usize,
    r: &mut Reader,
    hdr: &RequestHeader,
    w: &mut Writer,
) -> Result<Reply, u32> {
    let sub_id = r.u32()?;
    let timestamps = r.u32()?;
    let requests = r.array(30, |r| {
        let node = r.node_id()?;
        let attribute = r.u32()?;
        let _index_range = r.str()?;
        let _encoding = r.qualified_name()?;
        let mode = r.u32()?;
        let client_handle = r.u32()?;
        let _sampling = r.f64()?;
        let filter = r.extension_object()?;
        let _queue_size = r.u32()?;
        let _discard_oldest = r.bool()?;
        Ok((node, attribute, mode, client_handle, filter.type_id != NodeId::NULL))
    })?;
    if timestamps > 3 {
        return Err(status::BAD_TIMESTAMPS_TO_RETURN_INVALID);
    }
    if requests.is_empty() {
        return Err(status::BAD_NOTHING_TO_DO);
    }
    let space = conn.server.space.read().unwrap();
    let sub = conn.sessions[s]
        .subscriptions
        .iter_mut()
        .find(|x| x.id == sub_id)
        .ok_or(status::BAD_SUBSCRIPTION_ID_INVALID)?;
    let interval_ms = sub.interval.as_secs_f64() * 1000.0;
    begin(w, ids::CREATE_MONITORED_ITEMS_RESPONSE, hdr);
    w.i32(requests.len() as i32);
    for (node, attribute, mode, client_handle, has_filter) in requests {
        let code = match space.get(&node) {
            None => status::BAD_NODE_ID_UNKNOWN,
            Some(n) if attribute != 13 || n.variable.is_none() => status::BAD_ATTRIBUTE_ID_INVALID,
            Some(_) if mode > 2 => status::BAD_MONITORING_MODE_INVALID,
            Some(_) if has_filter => status::BAD_MONITORED_ITEM_FILTER_UNSUPPORTED,
            Some(_) => status::GOOD,
        };
        let mut id = 0;
        if code == status::GOOD {
            id = sub.next_item_id;
            sub.next_item_id += 1;
            sub.items.push(MonitoredItem {
                id,
                node,
                client_handle,
                reporting: mode == 2,
                timestamps,
                last: None,
                pending: None,
            });
        }
        w.u32(code);
        w.u32(id);
        w.f64(interval_ms); // revised sampling interval: we sample once per cycle
        w.u32(1); // revised queue size
        w.null_extension_object(); // filter result
    }
    w.i32(0); // diagnostic infos
    Ok(Reply::Now)
}

/// DeleteMonitoredItems.
pub fn delete_monitored_items(
    conn: &mut Connection,
    s: usize,
    r: &mut Reader,
    hdr: &RequestHeader,
    w: &mut Writer,
) -> Result<Reply, u32> {
    let sub_id = r.u32()?;
    let wanted = r.array(4, |r| r.u32())?;
    if wanted.is_empty() {
        return Err(status::BAD_NOTHING_TO_DO);
    }
    let sub = conn.sessions[s]
        .subscriptions
        .iter_mut()
        .find(|x| x.id == sub_id)
        .ok_or(status::BAD_SUBSCRIPTION_ID_INVALID)?;
    begin(w, ids::DELETE_MONITORED_ITEMS_RESPONSE, hdr);
    w.i32(wanted.len() as i32);
    for id in wanted {
        match sub.items.iter().position(|it| it.id == id) {
            Some(i) => {
                sub.items.remove(i);
                w.u32(status::GOOD);
            }
            None => w.u32(status::BAD_MONITORED_ITEM_ID_INVALID),
        }
    }
    w.i32(0); // diagnostic infos
    Ok(Reply::Now)
}

/// Publish: acknowledges what the client received, then waits in the
/// queue until a subscription has something to send.
pub fn publish(
    conn: &mut Connection,
    s: usize,
    r: &mut Reader,
    hdr: &RequestHeader,
    request_id: u32,
    _w: &mut Writer,
) -> Result<Reply, u32> {
    let acks = r.array(8, |r| Ok((r.u32()?, r.u32()?)))?;
    let session = &mut conn.sessions[s];
    if session.subscriptions.is_empty() {
        return Err(status::BAD_NO_SUBSCRIPTION);
    }
    if session.publish_queue.len() >= MAX_PUBLISH_REQUESTS {
        return Err(status::BAD_TOO_MANY_PUBLISH_REQUESTS);
    }
    let ack_results = acks
        .iter()
        .map(|&(sub_id, seq)| match session.subscriptions.iter_mut().find(|x| x.id == sub_id) {
            Some(sub) => sub.acknowledge(seq),
            None => status::BAD_SUBSCRIPTION_ID_INVALID,
        })
        .collect();
    session.publish_queue.push_back(PendingPublish { request_id, handle: hdr.handle, ack_results });
    Ok(Reply::Later)
}
