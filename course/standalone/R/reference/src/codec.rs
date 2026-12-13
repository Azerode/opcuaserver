//! A small UA Binary reader and writer. Given, except `Reader::array`
//! (R.6).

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

    /// The next `n` bytes, borrowed from the message.
    pub fn take(&mut self, n: usize) -> DResult<&'a [u8]> {
        if n > self.remaining() {
            return Err(DecodeError);
        }
        let s = &self.buf[self.pos..self.pos + n];
        self.pos += n;
        Ok(s)
    }

    pub fn u8(&mut self) -> DResult<u8> {
        Ok(self.take(1)?[0])
    }

    /// A Boolean: one byte, any non-zero value is true.
    pub fn bool(&mut self) -> DResult<bool> {
        Ok(self.u8()? != 0)
    }

    pub fn i32(&mut self) -> DResult<i32> {
        Ok(i32::from_le_bytes(self.take(4)?.try_into().unwrap()))
    }

    pub fn u32(&mut self) -> DResult<u32> {
        Ok(u32::from_le_bytes(self.take(4)?.try_into().unwrap()))
    }

    /// The length of an array or string: `None` for null (-1). A length
    /// larger than the remaining bytes allow (each element takes at least
    /// `min_size` bytes) is an error, so a client cannot make the server
    /// allocate more than the message holds.
    pub fn length(&mut self, min_size: usize) -> DResult<Option<usize>> {
        let n = self.i32()?;
        if n == -1 {
            return Ok(None);
        }
        if n < 0 {
            return Err(DecodeError);
        }
        let n = n as usize;
        if n.saturating_mul(min_size.max(1)) > self.remaining() {
            return Err(DecodeError);
        }
        Ok(Some(n))
    }

    // R.6
    pub fn array<T>(&mut self, min_size: usize, mut f: impl FnMut(&mut Self) -> DResult<T>) -> DResult<Vec<T>> {
        let Some(n) = self.length(min_size)? else { return Ok(Vec::new()) };
        let mut out = Vec::with_capacity(n);
        for _ in 0..n {
            out.push(f(self)?);
        }
        Ok(out)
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

    pub fn u8(&mut self, v: u8) {
        self.buf.push(v);
    }

    pub fn bool(&mut self, v: bool) {
        self.buf.push(v as u8);
    }

    pub fn i32(&mut self, v: i32) {
        self.buf.extend_from_slice(&v.to_le_bytes());
    }

    pub fn u32(&mut self, v: u32) {
        self.buf.extend_from_slice(&v.to_le_bytes());
    }

    pub fn as_bytes(&self) -> &[u8] {
        &self.buf
    }
}
