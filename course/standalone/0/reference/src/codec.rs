//! 0.2 and 0.3: reading and writing UA Binary.

/// The message is truncated or malformed.
#[derive(Debug, PartialEq, Eq)]
pub struct DecodeError;

pub type DResult<T> = Result<T, DecodeError>;

/// Reads values from a received message, front to back.
pub struct Reader<'a> {
    buf: &'a [u8],
    pos: usize,
}

impl<'a> Reader<'a> {
    pub fn new(buf: &'a [u8]) -> Reader<'a> {
        Reader { buf, pos: 0 }
    }

    /// How many bytes are left.
    pub fn remaining(&self) -> usize {
        self.buf.len() - self.pos
    }

    // 0.2
    pub fn take(&mut self, n: usize) -> DResult<&'a [u8]> {
        if n > self.remaining() {
            return Err(DecodeError);
        }
        let s = &self.buf[self.pos..self.pos + n];
        self.pos += n;
        Ok(s)
    }

    // 0.2
    pub fn u8(&mut self) -> DResult<u8> {
        if self.pos >= self.buf.len() {
            return Err(DecodeError);
        }
        let v = self.buf[self.pos];
        self.pos += 1;
        Ok(v)
    }

    // 0.2
    pub fn bool(&mut self) -> DResult<bool> {
        self.u8().map(|v| v != 0)
    }

    /// Given: a little-endian Int32, built on `take`.
    pub fn i32(&mut self) -> DResult<i32> {
        Ok(i32::from_le_bytes(self.take(4)?.try_into().unwrap()))
    }

    /// Given: a little-endian UInt32.
    pub fn u32(&mut self) -> DResult<u32> {
        Ok(u32::from_le_bytes(self.take(4)?.try_into().unwrap()))
    }
}

/// Appends values to a message being built.
#[derive(Default)]
pub struct Writer {
    buf: Vec<u8>,
}

impl Writer {
    pub fn new() -> Writer {
        Writer::default()
    }

    /// Given: bytes as they are.
    pub fn raw(&mut self, b: &[u8]) {
        self.buf.extend_from_slice(b);
    }

    /// Given: a little-endian Int32.
    pub fn i32(&mut self, v: i32) {
        self.raw(&v.to_le_bytes());
    }

    /// Given: what has been written.
    pub fn as_bytes(&self) -> &[u8] {
        &self.buf
    }

    // 0.3
    pub fn u8(&mut self, v: u8) {
        self.buf.push(v);
    }

    // 0.3
    pub fn bool(&mut self, v: bool) {
        self.buf.push(v as u8);
    }

    // 0.3
    pub fn bytes(&mut self, b: Option<&[u8]>) {
        match b {
            None => self.i32(-1),
            Some(b) => {
                self.i32(b.len() as i32);
                self.raw(b);
            }
        }
    }

    // 0.3
    pub fn string(&mut self, s: &str) {
        self.bytes(Some(s.as_bytes()))
    }
}
