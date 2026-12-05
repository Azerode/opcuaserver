//! Subscriptions (Part 4 §5.13), step 10: what a subscription holds, and
//! the publishing cycle that turns value changes into NotificationMessages.

use crate::address_space::AddressSpace;
use crate::codec::Writer;
use crate::connection::Connection;
use crate::services::attribute::apply_timestamps;
use crate::services::{service_fault, write_response_header};
use crate::types::{ids, now, status, DataValue, NodeId};
use std::time::{Duration, Instant};

/// Most Publish requests a session may leave waiting.
pub const MAX_PUBLISH_REQUESTS: usize = 10;
/// Most NotificationMessages kept until the client acknowledges them.
const MAX_RETRANSMISSION: usize = 10;

/// A Publish request waiting for something to send.
pub struct PendingPublish {
    pub request_id: u32,
    pub handle: u32,
    /// Results of the acknowledgements it carried, sent with its response.
    pub ack_results: Vec<u32>,
}

/// One monitored item: the Value attribute of a variable.
pub struct MonitoredItem {
    pub id: u32,
    pub node: NodeId,
    pub client_handle: u32,
    /// False in modes Disabled and Sampling: nothing is reported.
    pub reporting: bool,
    pub timestamps: u32,
    /// The last value sampled, to detect changes.
    pub last: Option<DataValue>,
    /// A change not reported yet (a queue of one: the newest wins).
    pub pending: Option<DataValue>,
}

impl MonitoredItem {
    /// Samples the variable: a value or status different from the last
    /// sample becomes the pending notification.
    fn sample(&mut self, space: &AddressSpace) {
        let Some(dv) = space.value(&self.node) else { return };
        let changed = match &self.last {
            None => true,
            Some(last) => last.value != dv.value || last.status != dv.status,
        };
        if changed {
            if self.reporting {
                self.pending = Some(dv.clone());
            }
            self.last = Some(dv);
        }
    }
}

/// One subscription.
pub struct Subscription {
    pub id: u32,
    pub interval: Duration,
    /// Publishing cycles without a message before a keep-alive is sent.
    pub max_keep_alive: u32,
    /// Publishing cycles without any Publish request before the
    /// subscription is deleted.
    pub lifetime: u32,
    pub items: Vec<MonitoredItem>,
    pub next_item_id: u32,
    /// When the next publishing cycle starts.
    pub next_cycle: Instant,
    /// Sequence number of the next NotificationMessage (starts at 1).
    pub seq: u32,
    /// Cycles since the last message sent.
    pub idle_cycles: u32,
    /// Cycles that had something to send but no Publish request.
    pub late_cycles: u32,
    /// Sequence numbers sent and not acknowledged yet.
    pub unacked: Vec<u32>,
}

impl Subscription {
    pub fn new(id: u32, interval: Duration, max_keep_alive: u32, lifetime: u32) -> Subscription {
        Subscription {
            id,
            interval,
            max_keep_alive,
            lifetime,
            items: Vec::new(),
            next_item_id: 1,
            next_cycle: Instant::now() + interval,
            seq: 1,
            // The first cycle always sends something: a keep-alive at least,
            // to tell the client the subscription works.
            idle_cycles: max_keep_alive,
            late_cycles: 0,
            unacked: Vec::new(),
        }
    }

    /// Removes an acknowledged sequence number: Good, or
    /// Bad_SequenceNumberUnknown.
    pub fn acknowledge(&mut self, seq: u32) -> u32 {
        match self.unacked.iter().position(|&s| s == seq) {
            Some(i) => {
                self.unacked.remove(i);
                status::GOOD
            }
            None => status::BAD_SEQUENCE_NUMBER_UNKNOWN,
        }
    }

    /// Encodes the PublishResponse body after the response header:
    /// subscription id, available sequence numbers, more notifications,
    /// NotificationMessage and acknowledgement results.
    fn write_publish(&mut self, w: &mut Writer, ack_results: &[u32]) {
        let notifications: Vec<(u32, DataValue)> = self
            .items
            .iter_mut()
            .filter_map(|it| {
                let mut dv = it.pending.take()?;
                apply_timestamps(&mut dv, it.timestamps, now());
                Some((it.client_handle, dv))
            })
            .collect();
        // A keep-alive carries the next sequence number without using it.
        let seq = self.seq;
        if !notifications.is_empty() {
            self.seq = self.seq.wrapping_add(1).max(1);
            self.unacked.push(seq);
            if self.unacked.len() > MAX_RETRANSMISSION {
                self.unacked.remove(0);
            }
        }
        w.u32(self.id);
        w.array(&self.unacked, |w, s| w.u32(*s));
        w.bool(false); // more notifications
        w.u32(seq);
        w.i64(now());
        if notifications.is_empty() {
            w.i32(0);
        } else {
            w.i32(1);
            let at = w.begin_extension_object(ids::DATA_CHANGE_NOTIFICATION_ENCODING);
            w.array(&notifications, |w, (handle, dv)| {
                w.u32(*handle);
                w.data_value(dv);
            });
            w.i32(0); // diagnostic infos
            w.end_extension_object(at);
        }
        w.array(ack_results, |w, c| w.u32(*c));
        w.i32(0); // diagnostic infos
    }
}

impl Connection {
    /// Time until the next publishing cycle of any subscription; `None`
    /// without subscriptions.
    pub fn next_publish_in(&self) -> Option<Duration> {
        let now = Instant::now();
        self.sessions
            .iter()
            .flat_map(|s| &s.subscriptions)
            .map(|sub| sub.next_cycle.saturating_duration_since(now))
            .min()
    }

    /// Runs the publishing cycle of every subscription that is due: sample,
    /// then send a notification or a keep-alive if a Publish request is
    /// waiting.
    pub fn publish_due(&mut self) -> std::io::Result<()> {
        let now = Instant::now();
        let mut out = Vec::new();
        for s in 0..self.sessions.len() {
            let mut sub_index = 0;
            while sub_index < self.sessions[s].subscriptions.len() {
                let session = &mut self.sessions[s];
                let sub = &mut session.subscriptions[sub_index];
                if sub.next_cycle > now {
                    sub_index += 1;
                    continue;
                }
                sub.next_cycle = (sub.next_cycle + sub.interval).max(now);
                {
                    let space = self.server.space.read().unwrap();
                    sub.items.iter_mut().for_each(|it| it.sample(&space));
                }
                sub.idle_cycles += 1;
                let has_data = sub.items.iter().any(|it| it.pending.is_some());
                if !has_data && sub.idle_cycles < sub.max_keep_alive {
                    sub_index += 1;
                    continue;
                }
                let Some(p) = session.publish_queue.pop_front() else {
                    sub.late_cycles += 1;
                    if sub.late_cycles >= sub.lifetime {
                        session.subscriptions.remove(sub_index);
                    } else {
                        sub_index += 1;
                    }
                    continue;
                };
                sub.idle_cycles = 0;
                sub.late_cycles = 0;
                out.clear();
                let mut w = Writer::new(&mut out);
                w.node_id(&NodeId::ns0(ids::PUBLISH_RESPONSE));
                write_response_header(&mut w, p.handle, status::GOOD);
                sub.write_publish(&mut w, &p.ack_results);
                self.send_response(p.request_id, &out)?;
                sub_index += 1;
            }
            // Publish requests of a session left without subscriptions.
            if self.sessions[s].subscriptions.is_empty() {
                while let Some(p) = self.sessions[s].publish_queue.pop_front() {
                    self.send_response(p.request_id, &service_fault(p.handle, status::BAD_NO_SUBSCRIPTION))?;
                }
            }
        }
        Ok(())
    }
}
