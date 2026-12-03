//! The Publish requests of a session and the responses that answer them.

use super::Subscription;
use crate::address_space::AddressSpace;
use crate::codec::Writer;
use crate::server::Limits;
use crate::types::status::{BAD_NO_SUBSCRIPTION, BAD_SUBSCRIPTION_ID_INVALID, BAD_TOO_MANY_PUBLISH_REQUESTS};
use crate::types::{coarse_now_ticks, ids, now_ticks, status};
use std::collections::VecDeque;
/// A NotificationMessage kept for Republish: `buf[start..end]`. `buf` may
/// be the whole response it was sent in (see [`SessionSubs::keep_sent`]).
pub(super) struct Sent {
    pub(super) seq: u32,
    pub(super) buf: Vec<u8>,
    pub(super) start: u32,
    pub(super) end: u32,
}

/// A message `write_next` encoded straight into the response, to be kept
/// for Republish once the response is sent.
pub(super) struct Unkept {
    pub(super) sub_id: u32,
    pub(super) seq: u32,
    pub(super) start: usize,
    pub(super) end: usize,
}

/// A Publish request waiting for a notification message.
pub struct PublishRequest {
    pub request_id: u32,
    pub channel_id: u32,
    pub handle: u32,
    /// Monotonic deadline from the timeout hint, `u64::MAX` = none.
    pub deadline: u64,
    /// Acknowledgement results, in request order.
    pub acks: Vec<u32>,
}

/// Deadline of a cancelled Publish request (monotonic deadlines are > 0).
pub(super) const CANCELLED: u64 = 0;

/// A StatusChangeNotification waiting for a Publish request.
pub(super) struct StatusMsg {
    pub(super) sub_id: u32,
    pub(super) seq: u32,
    pub(super) status: u32,
}

/// Subscriptions and queued Publish requests of one session.
#[derive(Default)]
pub struct SessionSubs {
    pub subs: Vec<Subscription>,
    pub(super) requests: VecDeque<PublishRequest>,
    pub(super) status_msgs: VecDeque<StatusMsg>,
    pub(super) ack_pool: Vec<Vec<u32>>,
    pub(super) unkept: Option<Unkept>,
}

/// What [`SessionSubs::write_next`] produced.
pub struct Ready {
    pub request_id: u32,
    pub handle: u32,
}

impl SessionSubs {
    /// Publish requests waiting for a notification.
    pub fn queued_requests(&self) -> usize {
        self.requests.len()
    }

    /// Subscription `id` of the session.
    pub fn find(&mut self, id: u32) -> Option<&mut Subscription> {
        self.subs.iter_mut().find(|s| s.id == id)
    }

    /// Takes subscription `id` out of the session.
    pub fn remove(&mut self, id: u32) -> Option<Subscription> {
        let i = self.subs.iter().position(|s| s.id == id)?;
        Some(self.subs.swap_remove(i))
    }

    /// Nothing left for a connection thread to drive.
    pub fn is_idle(&self) -> bool {
        self.subs.is_empty() && self.requests.is_empty() && self.status_msgs.is_empty()
    }

    /// True when StatusChangeNotifications wait for a Publish request.
    pub fn has_status_changes(&self) -> bool {
        !self.status_msgs.is_empty()
    }

    /// An empty buffer for acknowledgement results, reused across requests.
    pub fn ack_buffer(&mut self) -> Vec<u32> {
        let mut v = self.ack_pool.pop().unwrap_or_default();
        v.clear();
        v
    }

    /// Processes the acknowledgements of a Publish request (on arrival).
    pub fn acknowledge(&mut self, sub_id: u32, seq: u32) -> u32 {
        match self.find(sub_id) {
            Some(s) => s.acknowledge(seq),
            None => BAD_SUBSCRIPTION_ID_INVALID,
        }
    }

    /// Queues a Publish request; the client is alive, so every lifetime
    /// counter restarts.
    pub fn queue(&mut self, l: &Limits, req: PublishRequest) -> Result<(), (u32, PublishRequest)> {
        if self.requests.len() >= l.max_publish_requests {
            return Err((BAD_TOO_MANY_PUBLISH_REQUESTS, req));
        }
        for s in &mut self.subs {
            s.lifetime_counter = 0;
        }
        self.requests.push_back(req);
        Ok(())
    }

    /// Gives back a buffer from [`ack_buffer`](Self::ack_buffer).
    pub fn recycle_acks(&mut self, v: Vec<u32>) {
        if v.capacity() > 0 {
            self.ack_pool.push(v);
        }
    }

    /// Cancel: queued Publish requests with `handle` are answered with
    /// Bad_RequestCancelledByClient on the next `write_next`.
    pub fn cancel(&mut self, handle: u32) -> u32 {
        let mut n = 0;
        for i in 0..self.requests.len() {
            if self.requests[i].handle == handle && self.requests[i].deadline != CANCELLED {
                let mut r = self.requests.remove(i).unwrap();
                r.deadline = CANCELLED;
                self.requests.push_front(r);
                n += 1;
            }
        }
        n
    }

    /// Queues a StatusChangeNotification for subscription `sub_id`.
    pub fn status_change(&mut self, sub_id: u32, seq: u32, code: u32) {
        self.status_msgs.push_back(StatusMsg { sub_id, seq, status: code });
    }

    /// Runs the sampling and publishing timers that are due.
    pub fn tick(&mut self, now: u64, space: &AddressSpace) {
        let has_requests = !self.requests.is_empty();
        let mut i = 0;
        while i < self.subs.len() {
            let s = &mut self.subs[i];
            s.sample_due(now, space);
            if s.publish_timer(now, has_requests) {
                i += 1;
            } else {
                crate::log!("subscription {} expired (lifetime)", s.id);
                let s = self.subs.swap_remove(i);
                self.status_msgs.push_back(StatusMsg { sub_id: s.id, seq: s.seq, status: status::BAD_TIMEOUT });
            }
        }
    }

    /// Position of a queued Publish request in the queue (0: answered next).
    pub fn request_position(&self, request_id: u32, channel_id: u32) -> Option<usize> {
        self.requests.iter().position(|r| r.request_id == request_id && r.channel_id == channel_id)
    }

    /// Earliest time `tick` / `write_next` have something to do (0 = now).
    pub fn next_deadline(&self) -> u64 {
        if !self.requests.is_empty()
            && (!self.status_msgs.is_empty() || self.subs.is_empty() || self.subs.iter().any(|s| s.pending))
        {
            return 0;
        }
        let mut d = u64::MAX;
        for s in &self.subs {
            d = d.min(s.next_deadline());
        }
        for r in &self.requests {
            d = d.min(r.deadline);
        }
        d
    }

    /// Answers one queued Publish request if anything is ready: a timeout,
    /// a status change, or a subscription with a pending message. Writes the
    /// whole response body (type id onwards) into `w`.
    ///
    /// With `keep_later`, a NotificationMessage is not copied for Republish
    /// here: the caller sends the response, then hands its buffer to
    /// [`SessionSubs::keep_sent`].
    pub fn write_next(
        &mut self,
        l: &Limits,
        now: u64,
        channel_id: u32,
        max_bytes: usize,
        w: &mut Writer,
        keep_later: bool,
    ) -> Option<Ready> {
        // A message nobody kept (the caller did not send it) is dropped.
        self.unkept = None;
        self.drop_requests_of_other_channels(channel_id);
        let front = self.requests.front()?;
        if front.deadline <= now {
            let r = self.requests.pop_front().unwrap();
            let code =
                if r.deadline == CANCELLED { status::BAD_REQUEST_CANCELLED_BY_CLIENT } else { status::BAD_TIMEOUT };
            crate::services::write_fault(w, r.handle, code);
            return Some(self.done(r));
        }
        if let Some(m) = self.status_msgs.pop_front() {
            let r = self.requests.pop_front().unwrap();
            write_status_change(w, &m, r.handle);
            write_acks(w, &r.acks);
            return Some(self.done(r));
        }
        if self.subs.is_empty() {
            let r = self.requests.pop_front().unwrap();
            crate::services::write_fault(w, r.handle, BAD_NO_SUBSCRIPTION);
            return Some(self.done(r));
        }
        let best = self.highest_priority_pending()?;
        let s = &mut self.subs[best];
        let r = self.requests.pop_front().unwrap();
        let ticks = now_ticks();
        crate::services::begin_raw(w, ids::PUBLISH_RESPONSE, ticks, r.handle);
        w.u32(s.id);
        if s.publishing_enabled && s.has_notifications() {
            let (seq, start, end) = s.write_notification_message(l, ticks, max_bytes, w);
            if keep_later {
                self.unkept = Some(Unkept { sub_id: s.id, seq, start, end });
            } else {
                s.keep(seq, w.buf, start, end, false);
            }
        } else {
            s.write_keep_alive(ticks, w);
        }
        s.keepalive_counter = 0;
        s.lifetime_counter = 0;
        s.message_sent = true;
        write_acks(w, &r.acks);
        Some(self.done(r))
    }

    /// Requests from a channel the session left can no longer be answered.
    #[inline(always)]
    pub(super) fn drop_requests_of_other_channels(&mut self, channel_id: u32) {
        while self.requests.front().is_some_and(|r| r.channel_id != channel_id) {
            let r = self.requests.pop_front().unwrap();
            self.recycle_acks(r.acks);
        }
    }

    /// The pending subscription with the highest priority.
    #[inline(always)]
    pub(super) fn highest_priority_pending(&self) -> Option<usize> {
        let mut best: Option<usize> = None;
        for (i, s) in self.subs.iter().enumerate() {
            if s.pending && best.is_none_or(|b| s.params.priority > self.subs[b].params.priority) {
                best = Some(i);
            }
        }
        best
    }

    /// Keeps the NotificationMessage of the response in `buf`, sent by the
    /// last `write_next(.., keep_later = true)`. With `take`, `buf` itself
    /// is kept and replaced by a recycled buffer; otherwise (the response was
    /// encrypted in place) the message is copied out first, before sending.
    /// Returns whether there was a message to keep.
    pub fn keep_sent(&mut self, buf: &mut Vec<u8>, take: bool) -> bool {
        let Some(u) = self.unkept.take() else { return false };
        match self.subs.iter_mut().find(|s| s.id == u.sub_id) {
            Some(s) => {
                s.keep(u.seq, buf, u.start, u.end, take);
                true
            }
            None => false,
        }
    }

    pub(super) fn done(&mut self, r: PublishRequest) -> Ready {
        let ready = Ready { request_id: r.request_id, handle: r.handle };
        self.recycle_acks(r.acks);
        ready
    }
}

/// A Publish response carrying a StatusChangeNotification (up to the
/// acknowledgement results).
#[inline(always)]
pub(super) fn write_status_change(w: &mut Writer, m: &StatusMsg, handle: u32) {
    let ticks = coarse_now_ticks();
    crate::services::begin_raw(w, ids::PUBLISH_RESPONSE, ticks, handle);
    w.u32(m.sub_id);
    w.empty_array(); // availableSequenceNumbers
    w.bool(false);
    w.u32(m.seq);
    w.i64(ticks);
    w.i32(1);
    let at = w.begin_extension_object(ids::STATUS_CHANGE_NOTIFICATION_ENCODING);
    w.u32(m.status);
    w.empty_diagnostic_info();
    w.end_extension_object(at);
}

pub(super) fn write_acks(w: &mut Writer, acks: &[u32]) {
    w.i32(acks.len() as i32);
    for &a in acks {
        w.u32(a);
    }
    w.empty_array(); // diagnosticInfos
}
