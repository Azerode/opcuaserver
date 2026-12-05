//! UA Binary encoding (OPC UA Part 6, §5.2).
//!
//! Step 1 writes the primitive types (integers, floats, strings, byte
//! strings); step 2 adds the structured built-in types of [`crate::types`]
//! (NodeId, Variant, DataValue...).

use crate::types::{DataValue, ExtensionObject, LocalizedText, NodeId, QualifiedName, Variant};

/// A malformed or truncated message. A server answers it with
/// Bad_DecodingError.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DecodeError;

/// Result of a decoding step.
pub type DResult<T> = Result<T, DecodeError>;

/// Deepest nesting of Variants and DiagnosticInfos we accept: a Variant can
/// hold a DataValue that holds a Variant... and a hostile client could nest
/// them until the stack overflows.
const MAX_DEPTH: u32 = 16;

// ---------------------------------------------------------------------------
// Step 1: primitive types.

/// Decoder over a borrowed buffer. Every read checks the bounds and fails
/// with [`DecodeError`] instead of panicking.
pub struct Reader<'a> {
    buf: &'a [u8],
    pos: usize,
    depth: u32,
}

macro_rules! read_le {
    ($($name:ident: $t:ty),*) => {$(
        /// Reads one little-endian number.
        pub fn $name(&mut self) -> DResult<$t> {
            let b = self.take(std::mem::size_of::<$t>())?;
            Ok(<$t>::from_le_bytes(b.try_into().unwrap()))
        }
    )*};
}

impl<'a> Reader<'a> {
    /// A reader at the start of `buf`.
    pub fn new(buf: &'a [u8]) -> Self {
        Reader { buf, pos: 0, depth: 0 }
    }

    /// Bytes consumed so far.
    pub fn position(&self) -> usize {
        self.pos
    }

    /// Bytes left to read.
    pub fn remaining(&self) -> usize {
        self.buf.len() - self.pos
    }

    /// Takes the next `n` bytes.
    pub fn take(&mut self, n: usize) -> DResult<&'a [u8]> {
        if n > self.remaining() {
            return Err(DecodeError);
        }
        let s = &self.buf[self.pos..self.pos + n];
        self.pos += n;
        Ok(s)
    }

    read_le!(u16: u16, i16: i16, u32: u32, i32: i32, u64: u64, i64: i64, f32: f32, f64: f64);

    /// Byte.
    pub fn u8(&mut self) -> DResult<u8> {
        Ok(self.take(1)?[0])
    }

    /// SByte.
    pub fn i8(&mut self) -> DResult<i8> {
        Ok(self.u8()? as i8)
    }

    /// Boolean: any non-zero byte is true (Part 6 §5.2.2.1).
    pub fn bool(&mut self) -> DResult<bool> {
        Ok(self.u8()? != 0)
    }

    /// Length prefix of a string or an array: `None` for -1 (null). A length
    /// that cannot fit in the rest of the buffer is an error, so that a
    /// client cannot make us allocate memory for data it never sent.
    pub fn length(&mut self, min_elem_size: usize) -> DResult<Option<usize>> {
        let n = self.i32()?;
        if n < 0 {
            return Ok(None);
        }
        let n = n as usize;
        if n.saturating_mul(min_elem_size) > self.remaining() {
            return Err(DecodeError);
        }
        Ok(Some(n))
    }

    /// ByteString: `None` for a null one.
    pub fn bytes(&mut self) -> DResult<Option<&'a [u8]>> {
        match self.length(1)? {
            None => Ok(None),
            Some(n) => self.take(n).map(Some),
        }
    }

    /// String: `None` for a null one. Invalid UTF-8 is an error.
    pub fn str(&mut self) -> DResult<Option<&'a str>> {
        match self.bytes()? {
            None => Ok(None),
            Some(b) => std::str::from_utf8(b).map(Some).map_err(|_| DecodeError),
        }
    }

    /// String copied out of the buffer; a null string becomes "".
    pub fn string(&mut self) -> DResult<String> {
        Ok(self.str()?.unwrap_or("").to_string())
    }

    /// Guid: its 16 bytes as they are on the wire.
    pub fn guid(&mut self) -> DResult<[u8; 16]> {
        Ok(self.take(16)?.try_into().unwrap())
    }

    /// An array of `T`: the length, then each element read by `f`. A null
    /// array is returned empty. `min_size` is the smallest encoded size of
    /// one element (bounds the length before anything is allocated).
    pub fn array<T>(&mut self, min_size: usize, mut f: impl FnMut(&mut Self) -> DResult<T>) -> DResult<Vec<T>> {
        let n = self.length(min_size.max(1))?.unwrap_or(0);
        let mut out = Vec::with_capacity(n);
        for _ in 0..n {
            out.push(f(self)?);
        }
        Ok(out)
    }
}

/// Encoder appending to a byte vector.
pub struct Writer<'a> {
    pub buf: &'a mut Vec<u8>,
}

macro_rules! write_le {
    ($($name:ident: $t:ty),*) => {$(
        /// Writes one little-endian number.
        pub fn $name(&mut self, v: $t) {
            self.buf.extend_from_slice(&v.to_le_bytes());
        }
    )*};
}

impl<'a> Writer<'a> {
    /// A writer appending to `buf`.
    pub fn new(buf: &'a mut Vec<u8>) -> Self {
        Writer { buf }
    }

    /// Bytes in the buffer (including what was there before).
    pub fn len(&self) -> usize {
        self.buf.len()
    }

    /// True when the buffer is empty.
    pub fn is_empty(&self) -> bool {
        self.buf.is_empty()
    }

    write_le!(u16: u16, i16: i16, u32: u32, i32: i32, u64: u64, i64: i64, f32: f32, f64: f64);

    /// Byte.
    pub fn u8(&mut self, v: u8) {
        self.buf.push(v);
    }

    /// SByte.
    pub fn i8(&mut self, v: i8) {
        self.buf.push(v as u8);
    }

    /// Boolean, as 0 or 1.
    pub fn bool(&mut self, v: bool) {
        self.buf.push(v as u8);
    }

    /// Bytes copied as they are, without a length.
    pub fn raw(&mut self, b: &[u8]) {
        self.buf.extend_from_slice(b);
    }

    /// Overwrites the four bytes at `at` with `v` (a length written once
    /// the rest is known).
    pub fn patch_u32(&mut self, at: usize, v: u32) {
        self.buf[at..at + 4].copy_from_slice(&v.to_le_bytes());
    }

    /// ByteString: length then bytes, -1 for `None`.
    pub fn bytes(&mut self, b: Option<&[u8]>) {
        match b {
            None => self.i32(-1),
            Some(b) => {
                self.i32(b.len() as i32);
                self.raw(b);
            }
        }
    }

    /// String: the UTF-8 bytes as a ByteString.
    pub fn str(&mut self, s: Option<&str>) {
        self.bytes(s.map(str::as_bytes));
    }

    /// Non-null String.
    pub fn string(&mut self, s: &str) {
        self.str(Some(s));
    }

    /// Guid: its 16 bytes as they are.
    pub fn guid(&mut self, g: &[u8; 16]) {
        self.raw(g);
    }

    /// An array: the length, then each element written by `f`.
    pub fn array<T>(&mut self, items: &[T], mut f: impl FnMut(&mut Self, &T)) {
        self.i32(items.len() as i32);
        for it in items {
            f(self, it);
        }
    }
}

// ---------------------------------------------------------------------------
// Step 2: the structured built-in types.

impl Reader<'_> {
    /// NodeId in any of its six encodings (Part 6 §5.2.2.9). The flags of an
    /// ExpandedNodeId (0x80, 0x40) are rejected here: see
    /// [`Reader::expanded_node_id`].
    pub fn node_id(&mut self) -> DResult<NodeId> {
        let kind = self.u8()?;
        self.node_id_body(kind)
    }

    fn node_id_body(&mut self, kind: u8) -> DResult<NodeId> {
        Ok(match kind {
            0x00 => NodeId::Numeric(0, self.u8()? as u32),
            0x01 => {
                let ns = self.u8()? as u16;
                NodeId::Numeric(ns, self.u16()? as u32)
            }
            0x02 => {
                let ns = self.u16()?;
                NodeId::Numeric(ns, self.u32()?)
            }
            0x03 => {
                let ns = self.u16()?;
                NodeId::String(ns, self.string()?)
            }
            0x04 => {
                let ns = self.u16()?;
                NodeId::Guid(ns, self.guid()?)
            }
            0x05 => {
                let ns = self.u16()?;
                NodeId::Opaque(ns, self.bytes()?.unwrap_or(&[]).to_vec())
            }
            _ => return Err(DecodeError),
        })
    }

    /// ExpandedNodeId: a NodeId whose first byte may carry two flags,
    /// followed by a namespace URI (0x80) and a server index (0x40). We keep
    /// the NodeId and drop the rest.
    pub fn expanded_node_id(&mut self) -> DResult<NodeId> {
        let kind = self.u8()?;
        let id = self.node_id_body(kind & 0x3F)?;
        if kind & 0x80 != 0 {
            self.str()?;
        }
        if kind & 0x40 != 0 {
            self.u32()?;
        }
        Ok(id)
    }

    /// QualifiedName: namespace index then name.
    pub fn qualified_name(&mut self) -> DResult<QualifiedName> {
        let ns = self.u16()?;
        Ok(QualifiedName { ns, name: self.string()? })
    }

    /// LocalizedText: a mask byte (1 = locale, 2 = text), then the fields
    /// that are present.
    pub fn localized_text(&mut self) -> DResult<LocalizedText> {
        let mask = self.u8()?;
        let locale = if mask & 1 != 0 { self.string()? } else { String::new() };
        let text = if mask & 2 != 0 { self.string()? } else { String::new() };
        Ok(LocalizedText { locale, text })
    }

    /// ExtensionObject: type id, encoding byte (0 none, 1 binary, 2 XML),
    /// then the body as a ByteString. Returns the type id and the body.
    pub fn extension_object(&mut self) -> DResult<ExtensionObject> {
        let type_id = self.node_id()?;
        let body = match self.u8()? {
            0 => Vec::new(),
            1 | 2 => self.bytes()?.unwrap_or(&[]).to_vec(),
            _ => return Err(DecodeError),
        };
        Ok(ExtensionObject { type_id, body })
    }

    /// Skips a DiagnosticInfo (we never use what a client sends in one).
    pub fn diagnostic_info(&mut self) -> DResult<()> {
        self.enter()?;
        let mask = self.u8()?;
        for bit in [0x01, 0x02, 0x04, 0x08] {
            if mask & bit != 0 {
                self.i32()?;
            }
        }
        if mask & 0x10 != 0 {
            self.str()?;
        }
        if mask & 0x20 != 0 {
            self.u32()?;
        }
        if mask & 0x40 != 0 {
            self.diagnostic_info()?;
        }
        self.depth -= 1;
        Ok(())
    }

    fn enter(&mut self) -> DResult<()> {
        self.depth += 1;
        if self.depth > MAX_DEPTH {
            return Err(DecodeError);
        }
        Ok(())
    }

    /// Variant (Part 6 §5.2.2.16): an encoding byte (bits 0-5 the built-in
    /// type, 0x80 array, 0x40 array dimensions), then the value(s).
    pub fn variant(&mut self) -> DResult<Variant> {
        self.enter()?;
        let mask = self.u8()?;
        let ty = mask & 0x3F;
        if ty == 24 && mask & 0x80 == 0 {
            return Err(DecodeError); // a Variant in a Variant must be in an array
        }
        let v = if mask & 0x80 != 0 {
            if ty == 0 {
                return Err(DecodeError);
            }
            let items = self.array(1, |r| r.scalar(ty))?;
            if mask & 0x40 != 0 {
                // Matrix dimensions: read and dropped (we only serve 1-D arrays).
                self.array(4, |r| r.i32())?;
            }
            Variant::Array(ty, items)
        } else {
            self.scalar(ty)?
        };
        self.depth -= 1;
        Ok(v)
    }

    /// One value of built-in type `ty`.
    fn scalar(&mut self, ty: u8) -> DResult<Variant> {
        Ok(match ty {
            0 => Variant::Empty,
            1 => Variant::Boolean(self.bool()?),
            2 => Variant::SByte(self.i8()?),
            3 => Variant::Byte(self.u8()?),
            4 => Variant::Int16(self.i16()?),
            5 => Variant::UInt16(self.u16()?),
            6 => Variant::Int32(self.i32()?),
            7 => Variant::UInt32(self.u32()?),
            8 => Variant::Int64(self.i64()?),
            9 => Variant::UInt64(self.u64()?),
            10 => Variant::Float(self.f32()?),
            11 => Variant::Double(self.f64()?),
            12 => Variant::String(self.string()?),
            13 => Variant::DateTime(self.i64()?),
            14 => Variant::Guid(self.guid()?),
            15 => Variant::ByteString(self.bytes()?.unwrap_or(&[]).to_vec()),
            17 => Variant::NodeId(Box::new(self.node_id()?)),
            19 => Variant::StatusCode(self.u32()?),
            20 => Variant::QualifiedName(Box::new(self.qualified_name()?)),
            21 => Variant::LocalizedText(Box::new(self.localized_text()?)),
            22 => Variant::ExtensionObject(Box::new(self.extension_object()?)),
            // Only inside an array: each element is a whole Variant.
            24 => self.variant()?,
            _ => return Err(DecodeError),
        })
    }

    /// DataValue (Part 6 §5.2.2.17): a mask byte, then the fields present.
    pub fn data_value(&mut self) -> DResult<DataValue> {
        let mask = self.u8()?;
        let mut dv = DataValue::default();
        if mask & 0x01 != 0 {
            dv.value = Some(self.variant()?);
        }
        if mask & 0x02 != 0 {
            dv.status = Some(self.u32()?);
        }
        if mask & 0x04 != 0 {
            dv.source_timestamp = Some(self.i64()?);
        }
        if mask & 0x10 != 0 {
            self.u16()?; // source picoseconds
        }
        if mask & 0x08 != 0 {
            dv.server_timestamp = Some(self.i64()?);
        }
        if mask & 0x20 != 0 {
            self.u16()?; // server picoseconds
        }
        Ok(dv)
    }
}

impl Writer<'_> {
    /// NodeId in its most compact encoding: two bytes for a numeric id
    /// below 256 in namespace 0, four bytes for one below 65536 in a
    /// namespace below 256, seven otherwise.
    pub fn node_id(&mut self, id: &NodeId) {
        match id {
            NodeId::Numeric(0, v) if *v <= 0xFF => {
                self.u8(0x00);
                self.u8(*v as u8);
            }
            NodeId::Numeric(ns, v) if *ns <= 0xFF && *v <= 0xFFFF => {
                self.u8(0x01);
                self.u8(*ns as u8);
                self.u16(*v as u16);
            }
            NodeId::Numeric(ns, v) => {
                self.u8(0x02);
                self.u16(*ns);
                self.u32(*v);
            }
            NodeId::String(ns, s) => {
                self.u8(0x03);
                self.u16(*ns);
                self.string(s);
            }
            NodeId::Guid(ns, g) => {
                self.u8(0x04);
                self.u16(*ns);
                self.guid(g);
            }
            NodeId::Opaque(ns, b) => {
                self.u8(0x05);
                self.u16(*ns);
                self.bytes(Some(b));
            }
        }
    }

    /// ExpandedNodeId of a local node: the NodeId with no flag set.
    pub fn expanded_node_id(&mut self, id: &NodeId) {
        self.node_id(id);
    }

    /// QualifiedName.
    pub fn qualified_name(&mut self, q: &QualifiedName) {
        self.u16(q.ns);
        self.string(&q.name);
    }

    /// LocalizedText: empty fields are left out of the mask.
    pub fn localized_text(&mut self, t: &LocalizedText) {
        let mask = (!t.locale.is_empty()) as u8 | ((!t.text.is_empty()) as u8) << 1;
        self.u8(mask);
        if !t.locale.is_empty() {
            self.string(&t.locale);
        }
        if !t.text.is_empty() {
            self.string(&t.text);
        }
    }

    /// Null ExtensionObject: null type id, no body.
    pub fn null_extension_object(&mut self) {
        self.raw(&[0, 0, 0]);
    }

    /// ExtensionObject with a binary body.
    pub fn extension_object(&mut self, e: &ExtensionObject) {
        self.node_id(&e.type_id);
        if e.body.is_empty() && e.type_id == NodeId::NULL {
            self.u8(0);
        } else {
            self.u8(1);
            self.bytes(Some(&e.body));
        }
    }

    /// Starts an ExtensionObject whose body is written next: returns where
    /// its length goes, for [`Writer::end_extension_object`].
    pub fn begin_extension_object(&mut self, encoding_id: u32) -> usize {
        self.node_id(&NodeId::Numeric(0, encoding_id));
        self.u8(1);
        let at = self.len();
        self.u32(0);
        at
    }

    /// Writes the body length of the ExtensionObject started at `at`.
    pub fn end_extension_object(&mut self, at: usize) {
        let len = (self.len() - at - 4) as u32;
        self.patch_u32(at, len);
    }

    /// Empty DiagnosticInfo: a mask byte of 0.
    pub fn empty_diagnostic_info(&mut self) {
        self.u8(0);
    }

    /// Variant: the encoding byte, then the value or the array.
    pub fn variant(&mut self, v: &Variant) {
        match v {
            Variant::Array(ty, items) => {
                self.u8(ty | 0x80);
                // An array of Variants (type 24) holds whole Variants.
                self.array(items, |w, it| if *ty == 24 { w.variant(it) } else { w.scalar(it) });
            }
            _ => {
                self.u8(v.type_id());
                self.scalar(v);
            }
        }
    }

    /// The value of a scalar Variant, without its encoding byte.
    fn scalar(&mut self, v: &Variant) {
        match v {
            Variant::Empty | Variant::Array(..) => {}
            Variant::Boolean(b) => self.bool(*b),
            Variant::SByte(x) => self.i8(*x),
            Variant::Byte(x) => self.u8(*x),
            Variant::Int16(x) => self.i16(*x),
            Variant::UInt16(x) => self.u16(*x),
            Variant::Int32(x) => self.i32(*x),
            Variant::UInt32(x) => self.u32(*x),
            Variant::Int64(x) => self.i64(*x),
            Variant::UInt64(x) => self.u64(*x),
            Variant::Float(x) => self.f32(*x),
            Variant::Double(x) => self.f64(*x),
            Variant::String(s) => self.string(s),
            Variant::DateTime(t) => self.i64(*t),
            Variant::Guid(g) => self.guid(g),
            Variant::ByteString(b) => self.bytes(Some(b)),
            Variant::NodeId(id) => self.node_id(id),
            Variant::StatusCode(c) => self.u32(*c),
            Variant::QualifiedName(q) => self.qualified_name(q),
            Variant::LocalizedText(t) => self.localized_text(t),
            Variant::ExtensionObject(e) => self.extension_object(e),
        }
    }

    /// DataValue: the mask of the fields present, then those fields.
    pub fn data_value(&mut self, dv: &DataValue) {
        let mask = dv.value.is_some() as u8
            | (dv.status.is_some() as u8) << 1
            | (dv.source_timestamp.is_some() as u8) << 2
            | (dv.server_timestamp.is_some() as u8) << 3;
        self.u8(mask);
        if let Some(v) = &dv.value {
            self.variant(v);
        }
        if let Some(s) = dv.status {
            self.u32(s);
        }
        if let Some(t) = dv.source_timestamp {
            self.i64(t);
        }
        if let Some(t) = dv.server_timestamp {
            self.i64(t);
        }
    }
}
