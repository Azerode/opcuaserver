//! UA TCP (Part 6 §7.1): the 8-byte message header, Hello / Acknowledge,
//! and the Error message.

use crate::codec::{Reader, Writer};
use crate::types::status;
use std::io::{self, Read, Write};

/// Protocol version of UA TCP. Version 0 is the only one there is.
pub const PROTOCOL_VERSION: u32 = 0;
/// Smallest buffer size a peer may announce (Part 6 §7.1.2.3).
pub const MIN_BUFFER: u32 = 8192;
/// Our receive and send buffer size: the largest chunk we accept or send.
pub const BUFFER_SIZE: u32 = 65535;
/// Longest endpoint URL a Hello may carry.
pub const MAX_URL_LEN: usize = 4096;

/// One message as read from the socket: type ("HEL", "OPN", "MSG"...),
/// chunk type ('F' final, 'C' intermediate, 'A' abort) and the bytes after
/// the 8-byte header.
pub struct Frame {
    pub kind: [u8; 3],
    pub chunk: u8,
    pub body: Vec<u8>,
}

/// Why a connection ends: an I/O error (the peer left), or a protocol
/// error we report with an Error message before closing.
#[derive(Debug)]
pub enum Fatal {
    Io(io::Error),
    Protocol(u32, &'static str),
}

impl From<io::Error> for Fatal {
    fn from(e: io::Error) -> Self {
        Fatal::Io(e)
    }
}

impl From<crate::codec::DecodeError> for Fatal {
    fn from(_: crate::codec::DecodeError) -> Self {
        Fatal::Protocol(status::BAD_DECODING_ERROR, "malformed message")
    }
}

/// Reads one message: the header, then the rest of it. A message larger
/// than `max` bytes (our receive buffer) is refused before it is read.
pub fn read_frame(stream: &mut impl Read, max: u32) -> Result<Frame, Fatal> {
    let mut hdr = [0u8; 8];
    stream.read_exact(&mut hdr)?;
    let size = u32::from_le_bytes([hdr[4], hdr[5], hdr[6], hdr[7]]);
    if size < 8 {
        return Err(Fatal::Protocol(status::BAD_TCP_MESSAGE_TYPE_INVALID, "message too small"));
    }
    if size > max {
        return Err(Fatal::Protocol(status::BAD_TCP_MESSAGE_TOO_LARGE, "message larger than the receive buffer"));
    }
    let mut body = vec![0u8; size as usize - 8];
    stream.read_exact(&mut body)?;
    Ok(Frame { kind: [hdr[0], hdr[1], hdr[2]], chunk: hdr[3], body })
}

/// The fields of a Hello message.
#[derive(Debug, PartialEq, Eq)]
pub struct Hello {
    pub version: u32,
    pub receive_buffer: u32,
    pub send_buffer: u32,
    pub max_message_size: u32,
    pub max_chunk_count: u32,
    pub endpoint_url: String,
}

impl Hello {
    /// Decodes and checks a Hello body.
    pub fn decode(body: &[u8]) -> Result<Hello, Fatal> {
        let mut r = Reader::new(body);
        let h = Hello {
            version: r.u32()?,
            receive_buffer: r.u32()?,
            send_buffer: r.u32()?,
            max_message_size: r.u32()?,
            max_chunk_count: r.u32()?,
            endpoint_url: r.string()?,
        };
        if h.endpoint_url.len() > MAX_URL_LEN {
            return Err(Fatal::Protocol(status::BAD_TCP_ENDPOINT_URL_INVALID, "endpoint URL too long"));
        }
        if h.receive_buffer < MIN_BUFFER || h.send_buffer < MIN_BUFFER {
            return Err(Fatal::Protocol(status::BAD_TCP_INTERNAL_ERROR, "buffer size below 8192"));
        }
        Ok(h)
    }
}

/// The sizes both sides agreed on: we never send a chunk larger than the
/// client can receive, nor accept one larger than we can.
#[derive(Clone, Copy, Debug)]
pub struct Limits {
    pub send_buffer: u32,
    pub receive_buffer: u32,
}

impl Limits {
    /// Our sizes, each capped by what the client announced: its receive
    /// buffer bounds what we send, its send buffer what we receive.
    pub fn negotiate(h: &Hello) -> Limits {
        Limits { send_buffer: BUFFER_SIZE.min(h.receive_buffer), receive_buffer: BUFFER_SIZE.min(h.send_buffer) }
    }
}

/// Encodes the Acknowledge answering a Hello. We accept single-chunk
/// messages only, so the largest message is one buffer and the chunk count
/// is 1.
pub fn acknowledge(limits: Limits) -> Vec<u8> {
    let mut buf = Vec::with_capacity(28);
    let mut w = Writer::new(&mut buf);
    w.raw(b"ACKF");
    w.u32(28);
    w.u32(PROTOCOL_VERSION);
    w.u32(limits.receive_buffer);
    w.u32(limits.send_buffer);
    w.u32(limits.receive_buffer);
    w.u32(1);
    buf
}

/// Encodes an Error message: the status code and a reason for humans.
pub fn error(code: u32, reason: &str) -> Vec<u8> {
    let mut buf = Vec::with_capacity(16 + reason.len());
    let mut w = Writer::new(&mut buf);
    w.raw(b"ERRF");
    w.u32(0);
    w.u32(code);
    w.string(reason);
    let len = w.len() as u32;
    w.patch_u32(4, len);
    buf
}

/// Sends an Error message (best effort: the connection closes anyway).
pub fn send_error(stream: &mut impl Write, code: u32, reason: &str) {
    let _ = stream.write_all(&error(code, reason));
}
