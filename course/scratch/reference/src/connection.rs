//! One client connection: the Hello / Acknowledge handshake (step 3), then
//! the loop that reads each message and hands it to the secure channel
//! (step 4), with a timer for the subscriptions (step 10).

use crate::channel::Channel;
use crate::server::Shared;
use crate::session::Session;
use crate::transport::{self, acknowledge, read_frame, Fatal, Hello, Limits, MIN_BUFFER};
use crate::types::status;
use std::io::{self, Write};
use std::net::TcpStream;
use std::sync::Arc;
use std::time::Duration;

/// The state of one connection: its socket, the sizes agreed in the
/// handshake, its secure channel and its sessions.
pub struct Connection {
    pub stream: TcpStream,
    pub server: Arc<Shared>,
    pub limits: Limits,
    /// Opened by the first OpenSecureChannel (step 4).
    pub channel: Option<Channel>,
    /// The sessions created on this connection (step 6).
    pub sessions: Vec<Session>,
}

impl Connection {
    pub fn new(stream: TcpStream, server: Arc<Shared>) -> Connection {
        let _ = stream.set_nodelay(true);
        Connection {
            stream,
            server,
            limits: Limits { send_buffer: MIN_BUFFER, receive_buffer: MIN_BUFFER },
            channel: None,
            sessions: Vec::new(),
        }
    }

    /// Serves the connection until the client leaves or breaks the
    /// protocol; a protocol error is reported with an Error message.
    pub fn run(mut self) {
        if let Err(Fatal::Protocol(code, reason)) = self.serve() {
            transport::send_error(&mut self.stream, code, reason);
        }
    }

    fn serve(&mut self) -> Result<(), Fatal> {
        self.handshake()?;
        loop {
            if self.wait_for_data()? {
                let frame = read_frame(&mut self.stream, self.limits.receive_buffer)?;
                match &frame.kind {
                    b"OPN" => self.open_channel(&frame)?,
                    b"MSG" => self.message(&frame)?,
                    b"CLO" => return Ok(()),
                    _ => return Err(Fatal::Protocol(status::BAD_TCP_MESSAGE_TYPE_INVALID, "unexpected message type")),
                }
            }
            self.publish_due()?;
        }
    }

    /// The first message must be a Hello; we answer with an Acknowledge.
    fn handshake(&mut self) -> Result<(), Fatal> {
        let frame = read_frame(&mut self.stream, MIN_BUFFER)?;
        if &frame.kind != b"HEL" || frame.chunk != b'F' {
            return Err(Fatal::Protocol(status::BAD_TCP_MESSAGE_TYPE_INVALID, "expected a Hello"));
        }
        let hello = Hello::decode(&frame.body)?;
        self.limits = Limits::negotiate(&hello);
        self.stream.write_all(&acknowledge(self.limits))?;
        Ok(())
    }

    /// Waits until a message arrives (true) or a subscription is due
    /// (false). Without subscriptions it waits for data only. Step 10.
    fn wait_for_data(&mut self) -> io::Result<bool> {
        let Some(wait) = self.next_publish_in() else { return Ok(true) };
        if wait.is_zero() {
            return Ok(false);
        }
        self.stream.set_read_timeout(Some(wait.max(Duration::from_millis(1))))?;
        let mut b = [0u8; 1];
        let r = self.stream.peek(&mut b);
        self.stream.set_read_timeout(None)?;
        match r {
            // 0 bytes: the client closed; read_frame reports it.
            Ok(_) => Ok(true),
            Err(e) if matches!(e.kind(), io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut) => Ok(false),
            Err(e) => Err(e),
        }
    }
}
