//! Sessions (Part 4 §5.6), step 6: what the server remembers about each
//! session, and the check every session service starts with.

use crate::connection::Connection;
use crate::server::Access;
use crate::services::view::ContinuationPoint;
use crate::subscription::{PendingPublish, Subscription};
use crate::types::{status, NodeId};
use std::collections::VecDeque;

/// Most sessions on one connection.
pub const MAX_SESSIONS: usize = 10;

/// One session.
pub struct Session {
    /// Public id of the session (diagnostics).
    pub id: NodeId,
    /// Secret the client puts in every request header.
    pub token: NodeId,
    pub name: String,
    /// False between CreateSession and ActivateSession.
    pub activated: bool,
    /// The last nonce we gave the client: it signs it (step 11) and
    /// encrypts it with a password (step 12).
    pub nonce: Vec<u8>,
    /// The client certificate sent with CreateSession (step 11).
    pub client_cert: Option<Vec<u8>>,
    /// What the user may do (step 12).
    pub access: Access,
    /// Browse results not returned yet (step 7).
    pub continuation_points: Vec<ContinuationPoint>,
    /// Subscriptions and the Publish requests waiting for them (step 10).
    pub subscriptions: Vec<Subscription>,
    pub publish_queue: VecDeque<PendingPublish>,
}

impl Connection {
    /// Index of the session of `token`, which must be activated.
    pub fn active_session(&self, token: &NodeId) -> Result<usize, u32> {
        let s = self.session(token)?;
        if !self.sessions[s].activated {
            return Err(status::BAD_SESSION_NOT_ACTIVATED);
        }
        Ok(s)
    }

    /// Index of the session of `token`, activated or not.
    pub fn session(&self, token: &NodeId) -> Result<usize, u32> {
        self.sessions.iter().position(|s| &s.token == token).ok_or(status::BAD_SESSION_ID_INVALID)
    }
}
