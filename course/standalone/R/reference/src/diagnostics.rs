//! R.10: ids and counters without a lock.

use crate::node_id::NodeId;
use std::sync::atomic::{AtomicU32, Ordering};

/// StatusCode Bad_UserAccessDenied.
pub const BAD_USER_ACCESS_DENIED: u32 = 0x801F_0000;

/// Given: the services that have their own counters, by the NodeId (in
/// namespace 0) of their request type: Read, Write, Browse, Publish.
pub const SERVICES: [u32; 4] = [631, 673, 527, 826];

/// Given: the slot of a service in the counters, if it has one.
pub fn service_slot(type_id: u32) -> Option<usize> {
    SERVICES.iter().position(|&s| s == type_id)
}

/// Index of the total request count; the total error count follows it.
pub const TOTAL_REQUESTS: usize = 2 * SERVICES.len();
/// Index of the count of requests refused with Bad_UserAccessDenied.
pub const UNAUTHORIZED_REQUESTS: usize = TOTAL_REQUESTS + 2;
/// The number of counters.
pub const COUNTERS: usize = UNAUTHORIZED_REQUESTS + 1;

/// Hands out unique ids to every thread.
pub struct Ids {
    next: AtomicU32,
}

impl Default for Ids {
    fn default() -> Ids {
        Ids::new()
    }
}

impl Ids {
    /// Given: the first id is 1.
    pub fn new() -> Ids {
        Ids { next: AtomicU32::new(1) }
    }

    /// Given: starts at `v` (to test the wrap around).
    pub fn starting_at(v: u32) -> Ids {
        Ids { next: AtomicU32::new(v) }
    }

    // R.10
    pub fn next_id(&self) -> u32 {
        loop {
            let id = self.next.fetch_add(1, Ordering::Relaxed);
            if id != 0 {
                return id;
            }
        }
    }
}

/// A session and its service counters.
pub struct Session {
    pub token: u32,
    pub counters: [AtomicU32; COUNTERS],
}

impl Session {
    /// Given.
    pub fn new(token: u32) -> Session {
        Session { token, counters: std::array::from_fn(|_| AtomicU32::new(0)) }
    }

    /// Given: the value of counter `i`.
    pub fn counter(&self, i: usize) -> u32 {
        self.counters[i].load(Ordering::Relaxed)
    }
}

// R.10
pub fn count_request(session: Option<&Session>, auth_token: u32, type_id: &NodeId, result: Result<(), u32>) {
    let Some(s) = session.filter(|s| s.token == auth_token) else { return };
    let c = &s.counters;
    c[TOTAL_REQUESTS].fetch_add(1, Ordering::Relaxed);
    if result.is_err() {
        c[TOTAL_REQUESTS + 1].fetch_add(1, Ordering::Relaxed);
    }
    if result == Err(BAD_USER_ACCESS_DENIED) {
        c[UNAUTHORIZED_REQUESTS].fetch_add(1, Ordering::Relaxed);
    }
    if let Some(i) = type_id.as_ns0().and_then(service_slot) {
        c[2 * i].fetch_add(1, Ordering::Relaxed);
        if result.is_err() {
            c[2 * i + 1].fetch_add(1, Ordering::Relaxed);
        }
    }
}
