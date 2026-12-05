//! Step 14: the codec on the hot path: borrowed data, fast paths, bounds
//! checked before allocating, no allocation where none is needed.

use miniua::codec::{DecodeError, Reader, Writer};
use miniua::types::*;
use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;

/// Counts the allocations of the current thread (tests run in parallel).
struct Counting;

thread_local! {
    static ALLOCS: Cell<usize> = const { Cell::new(0) };
}

unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, l: Layout) -> *mut u8 {
        let _ = ALLOCS.try_with(|c| c.set(c.get() + 1));
        System.alloc(l)
    }
    unsafe fn dealloc(&self, p: *mut u8, l: Layout) {
        System.dealloc(p, l)
    }
    unsafe fn realloc(&self, p: *mut u8, l: Layout, n: usize) -> *mut u8 {
        let _ = ALLOCS.try_with(|c| c.set(c.get() + 1));
        System.realloc(p, l, n)
    }
}

#[global_allocator]
static A: Counting = Counting;

/// Allocations made by `f` on this thread.
fn allocations<T>(f: impl FnOnce() -> T) -> (T, usize) {
    let before = ALLOCS.with(Cell::get);
    let out = f();
    (out, ALLOCS.with(Cell::get) - before)
}

fn encode(f: impl FnOnce(&mut Writer)) -> Vec<u8> {
    let mut buf = Vec::new();
    f(&mut Writer::new(&mut buf));
    buf
}

fn within(inner: &[u8], outer: &[u8]) -> bool {
    let (o, i) = (outer.as_ptr() as usize, inner.as_ptr() as usize);
    i >= o && i + inner.len() <= o + outer.len()
}

#[test]
fn decode_error_is_bad_decoding_error() {
    let code: u32 = DecodeError.into();
    assert_eq!(code, status::BAD_DECODING_ERROR);
    fn decode(buf: &[u8]) -> Result<u32, u32> {
        let mut r = Reader::new(buf);
        Ok(r.u32()?) // `?` converts DecodeError into the status code
    }
    assert_eq!(decode(&[1, 0]), Err(status::BAD_DECODING_ERROR));
    assert_eq!(decode(&[1, 0, 0, 0]), Ok(1));
}

#[test]
fn reader_cursor() {
    let buf = [1u8, 2, 3, 4, 5, 6];
    let mut r = Reader::new(&buf);
    assert_eq!(r.peek::<2>(), Some(&[1, 2]));
    assert_eq!(r.position(), 0, "peek does not consume");
    r.advance(2);
    assert_eq!((r.position(), r.remaining(), r.rest()), (2, 4, &buf[2..]));
    assert_eq!(r.peek::<5>(), None);
    assert_eq!(r.take(3).unwrap(), &[3, 4, 5]);
    assert_eq!(r.take(2), Err(DecodeError));
    assert_eq!(r.position(), 5, "a failed take does not move");
    assert_eq!(r.u8(), Ok(6));
    assert_eq!(r.u8(), Err(DecodeError));
}

#[test]
fn writer_numbers_and_strings() {
    let b = encode(|w| {
        w.u16(0x0102);
        w.i32(-2);
        w.f64(1.0);
        w.bool(true);
        w.str(None);
        w.string("ab");
        w.bytes(Some(&[9]));
        w.null_array();
        w.empty_array();
    });
    let mut want = vec![0x02, 0x01, 0xFE, 0xFF, 0xFF, 0xFF];
    want.extend(1.0f64.to_le_bytes());
    want.extend([1, 0xFF, 0xFF, 0xFF, 0xFF, 2, 0, 0, 0, b'a', b'b', 1, 0, 0, 0, 9]);
    want.extend([0xFF, 0xFF, 0xFF, 0xFF, 0, 0, 0, 0]);
    assert_eq!(b, want);
    // Writing appends: the writer keeps what the buffer held.
    let mut buf = vec![7u8];
    let mut w = Writer::new(&mut buf);
    w.u32(1);
    assert_eq!((w.len(), w.is_empty()), (5, false));
    w.patch_u32(1, 0xAABBCCDD);
    assert_eq!(buf, [7, 0xDD, 0xCC, 0xBB, 0xAA]);
}

#[test]
fn raw_prefix_copies_n_of_n_bytes() {
    let b = encode(|w| {
        w.raw_prefix(&[1, 2, 3, 4, 5, 6, 7, 8], 3);
        w.raw_prefix(&[9; 8], 8);
        w.raw_prefix(&[0; 8], 0);
    });
    assert_eq!(b, [1, 2, 3, 9, 9, 9, 9, 9, 9, 9, 9]);
}

#[test]
fn strings_are_borrowed_from_the_buffer() {
    let buf = encode(|w| {
        w.string("Pump.Speed");
        w.str(None);
        w.bytes(Some(&[1, 2, 3]));
        w.u16(2);
        w.string("Name");
    });
    let mut r = Reader::new(&buf);
    let ((s, null, b, qn), n) =
        allocations(|| (r.str().unwrap(), r.str().unwrap(), r.bytes().unwrap(), r.qualified_name_ref().unwrap()));
    assert_eq!(n, 0, "decoding borrowed strings allocated");
    assert_eq!((s, null, b), (Some("Pump.Speed"), None, Some(&[1u8, 2, 3][..])));
    assert!(within(s.unwrap().as_bytes(), &buf));
    assert_eq!(qn, (2, Some("Name")));
    assert!(within(qn.1.unwrap().as_bytes(), &buf));
    // Invalid UTF-8 is a decoding error, not a panic.
    assert_eq!(Reader::new(&[2, 0, 0, 0, 0xC3, 0x28]).str(), Err(DecodeError));
}

#[test]
fn lengths_are_checked_before_allocating() {
    // 2^31 - 1 elements announced, 4 bytes sent.
    let buf = [0xFF, 0xFF, 0xFF, 0x7F, 0, 0, 0, 0];
    let (res, n) = allocations(|| Reader::new(&buf).array(4, |r| r.u32()));
    assert_eq!(res, Err(DecodeError));
    assert_eq!(n, 0, "a hostile length must fail before any allocation");
    assert_eq!(Reader::new(&buf).length(4), Err(DecodeError));
    assert_eq!(Reader::new(&[0xFF; 4]).length(4), Ok(None));
    assert_eq!(Reader::new(&[1, 0, 0, 0, 0, 0, 0, 0]).length(4), Ok(Some(1)));
    // A String of 100 bytes announced, 3 sent.
    assert_eq!(Reader::new(&[100, 0, 0, 0, b'a', b'b', b'c']).str(), Err(DecodeError));
    let mut r = Reader::new(&[2, 0, 0, 0, 1, 0, 0, 0, b'x', 0xFF, 0xFF, 0xFF, 0xFF, 7]);
    r.skip_string_array().unwrap();
    assert_eq!(r.u8(), Ok(7));
}

#[test]
fn node_ids_all_forms() {
    let ids = [
        (NodeId::ns0(72), vec![0x00, 0x48]),
        (NodeId::Numeric(5, 1025), vec![0x01, 0x05, 0x01, 0x04]),
        (NodeId::Numeric(256, 1), vec![0x02, 0x00, 0x01, 0x01, 0x00, 0x00, 0x00]),
        (NodeId::Numeric(1, 65536), vec![0x02, 0x01, 0x00, 0x00, 0x00, 0x01, 0x00]),
        (NodeId::String(1, "ab".into()), vec![0x03, 0x01, 0x00, 0x02, 0x00, 0x00, 0x00, b'a', b'b']),
        (NodeId::Opaque(2, vec![7].into()), vec![0x05, 0x02, 0x00, 0x01, 0x00, 0x00, 0x00, 7]),
    ];
    for (id, wire) in ids {
        assert_eq!(encode(|w| w.node_id(&id)), wire, "{id}");
        let mut r = Reader::new(&wire);
        assert_eq!(r.node_id().unwrap(), id);
        assert_eq!(r.remaining(), 0);
    }
    let g = NodeId::Guid(3, [9; 16]);
    let wire = encode(|w| w.node_id(&g));
    assert_eq!(&wire[..3], &[0x04, 0x03, 0x00]);
    assert_eq!(Reader::new(&wire).node_id().unwrap(), g);
    // Numeric and GUID ids (session tokens) never allocate.
    let (_, n) = allocations(|| Reader::new(&wire).node_id().unwrap());
    assert_eq!(n, 0);
    let (_, n) = allocations(|| Reader::new(&[0x02, 0, 1, 1, 0, 0, 0]).node_id().unwrap());
    assert_eq!(n, 0);
    // Truncated or unknown forms fail.
    for bad in [&[0x01, 0x05, 0x01][..], &[0x02, 0, 0], &[0x04, 0, 0, 1], &[0x07, 0, 0], &[]] {
        assert_eq!(Reader::new(bad).node_id(), Err(DecodeError), "{bad:?}");
    }
}

#[test]
fn expanded_node_ids() {
    let e = ExpandedNodeId { node_id: NodeId::ns0(85), namespace_uri: Some("urn:a".into()), server_index: 2 };
    let wire = encode(|w| w.expanded_node_id(&e));
    assert_eq!(&wire[..2], &[0xC0, 85]);
    assert_eq!(Reader::new(&wire).expanded_node_id().unwrap(), e);
    let local = ExpandedNodeId { node_id: NodeId::Numeric(1, 7), namespace_uri: None, server_index: 0 };
    assert_eq!(encode(|w| w.expanded_node_id(&local)), encode(|w| w.local_expanded_node_id(&local.node_id)));
}

/// The ReadValueId prefix of nearly every client: a numeric NodeId, the
/// attribute, a null IndexRange (and a null DataEncoding).
#[test]
fn numeric_value_id_fast_path() {
    let mut item = vec![0x00, 85, 13, 0, 0, 0, 0xFF, 0xFF, 0xFF, 0xFF];
    let mut r = Reader::new(&item);
    assert_eq!(r.numeric_value_id(false), Some((NodeId::ns0(85), 13)));
    assert_eq!(r.remaining(), 0);
    // With the DataEncoding: namespace 0 and a null or empty name.
    item.extend([0, 0, 0, 0, 0, 0]);
    let mut r = Reader::new(&item);
    assert_eq!(r.numeric_value_id(true), Some((NodeId::ns0(85), 13)));
    assert_eq!(r.remaining(), 0);
    let four = [0x01, 2, 0xE8, 0x03, 13, 0, 0, 0, 0, 0, 0, 0];
    assert_eq!(Reader::new(&four).numeric_value_id(false), Some((NodeId::Numeric(2, 1000), 13)));
    // Anything else: None, and nothing consumed (the caller takes the
    // general path from the same position).
    let ranged = [0x00, 85, 13, 0, 0, 0, 3, 0, 0, 0, b'1', b':', b'2'];
    let string_id = encode(|w| {
        w.node_id(&NodeId::String(1, "a".into()));
        w.u32(13);
        w.str(None);
    });
    for buf in [&ranged[..], &string_id, &item[..9]] {
        let mut r = Reader::new(buf);
        assert_eq!(r.numeric_value_id(false), None);
        assert_eq!(r.position(), 0);
    }
}

#[test]
fn extension_objects() {
    // Null: the fast path of every RequestHeader.
    let mut r = Reader::new(&[0, 0, 0, 9]);
    assert_eq!(r.extension_object_raw().unwrap(), (NodeId::NULL, 0, &[][..]));
    assert_eq!(r.u8(), Ok(9));
    assert_eq!(encode(|w| w.null_extension_object()), [0, 0, 0]);

    let buf = encode(|w| {
        let at = w.begin_extension_object(864);
        w.u32(5);
        w.string("x");
        w.end_extension_object(at);
    });
    assert_eq!(&buf[..7], &[0x01, 0x00, 0x60, 0x03, 1, 9, 0]);
    let mut r = Reader::new(&buf);
    let (id, enc, body) = r.extension_object_raw().unwrap();
    assert_eq!((id, enc, body.len()), (NodeId::ns0(864), 1, 9));
    assert!(within(body, &buf), "the body must be a slice of the message");
    let x = Reader::new(&buf).extension_object().unwrap();
    assert_eq!(&*x.body, body);
    assert_eq!(encode(|w| w.extension_object(&x)), buf);
    assert_eq!(Reader::new(&[0, 0, 3]).extension_object_raw(), Err(DecodeError));
}

#[test]
fn names_and_texts() {
    let t = LocalizedText { locale: Some("en".into()), text: Some("Pump".into()) };
    let buf = encode(|w| w.localized_text(&t));
    assert_eq!(buf[0], 3);
    assert_eq!(Reader::new(&buf).localized_text().unwrap(), t);
    assert_eq!(encode(|w| w.localized_text(&LocalizedText::default())), [0]);
    assert_eq!(encode(|w| w.text("ab")), encode(|w| w.localized_text(&LocalizedText::new("ab"))));
    let q = QualifiedName { ns: 2, name: "Speed".into() };
    assert_eq!(Reader::new(&encode(|w| w.qualified_name(&q))).qualified_name().unwrap(), q);
    assert_eq!(encode(|w| w.string_array(&["a"])), [1, 0, 0, 0, 1, 0, 0, 0, b'a']);
}

fn roundtrip(v: Variant) {
    let buf = encode(|w| w.variant(&v));
    let mut r = Reader::new(&buf);
    assert_eq!(r.variant().unwrap(), v);
    assert_eq!(r.remaining(), 0, "{v:?}");
}

#[test]
fn variants_of_every_type() {
    let e = ExpandedNodeId { node_id: NodeId::ns0(1), namespace_uri: None, server_index: 3 };
    for v in [
        Variant::Empty,
        Variant::Boolean(true),
        Variant::SByte(-1),
        Variant::Byte(200),
        Variant::Int16(-300),
        Variant::UInt16(60000),
        Variant::Int32(-5),
        Variant::UInt32(5),
        Variant::Int64(-1 << 40),
        Variant::UInt64(1 << 60),
        Variant::Float(1.5),
        Variant::Double(-2.25),
        Variant::String(None),
        Variant::string(""),
        Variant::string("é"),
        Variant::DateTime(133_000_000_000_000_000),
        Variant::Guid([1; 16]),
        Variant::ByteString(None),
        Variant::ByteString(Some(vec![1, 2].into())),
        Variant::XmlElement(Some("<a/>".into())),
        Variant::NodeId(Box::new(NodeId::String(1, "n".into()))),
        Variant::ExpandedNodeId(Box::new(e)),
        Variant::StatusCode(status::BAD_NODE_ID_UNKNOWN),
        Variant::QualifiedName(Box::new(QualifiedName { ns: 1, name: "q".into() })),
        Variant::LocalizedText(Box::new(LocalizedText::new("t"))),
        Variant::ExtensionObject(Box::new(ExtensionObject {
            type_id: NodeId::ns0(864),
            encoding: 1,
            body: vec![1, 2, 3].into(),
        })),
        Variant::string_array(&["a", "b"]),
        Variant::Array(Box::new(VariantArray { type_id: builtin::INT32, items: vec![], dims: None })),
        Variant::Array(Box::new(VariantArray {
            type_id: builtin::VARIANT,
            items: vec![Variant::Int32(1), Variant::string("x")],
            dims: None,
        })),
    ] {
        roundtrip(v);
    }
    assert_eq!(encode(|w| w.variant(&Variant::Double(1.0)))[0], 11);
    assert_eq!(encode(|w| w.variant(&Variant::string_array(&[])))[0], 0x8C);
}

#[test]
fn matrices_keep_their_dimensions() {
    let items = (0..6).map(Variant::Int32).collect();
    let m = Variant::Array(Box::new(VariantArray { type_id: builtin::INT32, items, dims: Some(vec![2, 3]) }));
    let buf = encode(|w| w.variant(&m));
    assert_eq!(buf[0], 0x80 | 0x40 | builtin::INT32);
    assert_eq!(&buf[buf.len() - 12..], &[2, 0, 0, 0, 2, 0, 0, 0, 3, 0, 0, 0]);
    roundtrip(m);
    // Dimensions whose product is not the number of elements are refused.
    let mut bad = buf.clone();
    let n = bad.len();
    bad[n - 4] = 4;
    assert_eq!(Reader::new(&bad).variant(), Err(DecodeError));
    // So is the dimensions bit on a scalar.
    assert_eq!(Reader::new(&[0x46, 1, 0, 0, 0]).variant(), Err(DecodeError));
}

#[test]
fn nesting_is_bounded() {
    // A Variant holding a Variant holding a Variant... 1 000 levels deep:
    // without a limit, a recursive decoder overflows the stack.
    let mut buf = Vec::new();
    for _ in 0..1000 {
        buf.extend([0x80 | builtin::VARIANT, 1, 0, 0, 0]);
    }
    buf.push(0);
    assert_eq!(Reader::new(&buf).variant(), Err(DecodeError));
    // 10 levels are fine.
    let mut ok = Vec::new();
    for _ in 0..10 {
        ok.extend([0x80 | builtin::VARIANT, 1, 0, 0, 0]);
    }
    ok.push(0);
    assert!(Reader::new(&ok).variant().is_ok());
    // DiagnosticInfo nests too.
    let deep = vec![0x40u8; 1000];
    assert_eq!(Reader::new(&deep).diagnostic_info(), Err(DecodeError));
    let mut r = Reader::new(&[0x41, 7, 0, 0, 0, 0x30, 1, 0, 0, 0, b'x', 2, 0, 0, 0, 0xAA]);
    r.diagnostic_info().unwrap();
    assert_eq!(r.u8(), Ok(0xAA));
}

#[test]
fn data_values() {
    let dv = DataValue {
        value: Some(Variant::Double(1.0)),
        status: Some(status::BAD_NODE_ID_UNKNOWN),
        source_timestamp: Some(10),
        source_picoseconds: Some(5),
        server_timestamp: Some(20),
        server_picoseconds: Some(6),
    };
    let buf = encode(|w| w.data_value(&dv));
    assert_eq!(buf[0], 0x3F);
    assert_eq!(Reader::new(&buf).data_value().unwrap(), dv);
    // Wire order: value, status, source timestamp, source picoseconds,
    // server timestamp, server picoseconds.
    let tail = &buf[buf.len() - 24..];
    assert_eq!(&tail[..4], &status::BAD_NODE_ID_UNKNOWN.to_le_bytes());
    assert_eq!(&tail[12..14], &5u16.to_le_bytes());
    // A Good status is the default: it is left out of the mask.
    let good = DataValue { value: Some(Variant::Int32(1)), status: Some(status::GOOD), ..Default::default() };
    assert_eq!(encode(|w| w.data_value(&good)), [0x01, 6, 1, 0, 0, 0]);
    assert_eq!(encode(|w| w.data_value(&DataValue::default())), [0]);
}

#[test]
fn encoding_a_number_does_not_allocate_once_the_buffer_has_room() {
    let mut buf = Vec::with_capacity(4096);
    let (_, n) = allocations(|| {
        let mut w = Writer::new(&mut buf);
        for i in 0..50 {
            w.u32(i);
            w.f64(i as f64);
            w.node_id(&NodeId::Numeric(2, i));
            w.variant(&Variant::Double(1.0));
            w.data_value(&DataValue::value(Variant::Int32(1)));
        }
    });
    assert_eq!(n, 0);
}
