//! Step 2: the structured built-in types (NodeId, QualifiedName,
//! LocalizedText, ExtensionObject, Variant, DataValue).
//!
//! Every value is encoded by miniua and by fastua: the bytes must be the
//! same, and miniua must decode what fastua encodes.

use fastua::types as real;
use miniua::codec::{Reader, Writer};
use miniua::types::{DataValue, ExtensionObject, LocalizedText, NodeId, QualifiedName, Variant};

fn ours(f: impl FnOnce(&mut Writer)) -> Vec<u8> {
    let mut buf = Vec::new();
    f(&mut Writer::new(&mut buf));
    buf
}

fn reference(f: impl FnOnce(&mut fastua::codec::Writer)) -> Vec<u8> {
    let mut buf = Vec::new();
    f(&mut fastua::codec::Writer::new(&mut buf));
    buf
}

fn real_node_id(id: &NodeId) -> real::NodeId {
    match id {
        NodeId::Numeric(ns, v) => real::NodeId::Numeric(*ns, *v),
        NodeId::String(ns, s) => real::NodeId::String(*ns, s.as_str().into()),
        NodeId::Guid(ns, g) => real::NodeId::Guid(*ns, *g),
        NodeId::Opaque(ns, b) => real::NodeId::Opaque(*ns, b.clone().into()),
    }
}

fn real_variant(v: &Variant) -> real::Variant {
    use real::Variant as R;
    match v {
        Variant::Empty => R::Empty,
        Variant::Boolean(x) => R::Boolean(*x),
        Variant::SByte(x) => R::SByte(*x),
        Variant::Byte(x) => R::Byte(*x),
        Variant::Int16(x) => R::Int16(*x),
        Variant::UInt16(x) => R::UInt16(*x),
        Variant::Int32(x) => R::Int32(*x),
        Variant::UInt32(x) => R::UInt32(*x),
        Variant::Int64(x) => R::Int64(*x),
        Variant::UInt64(x) => R::UInt64(*x),
        Variant::Float(x) => R::Float(*x),
        Variant::Double(x) => R::Double(*x),
        Variant::String(s) => R::String(Some(s.as_str().into())),
        Variant::DateTime(t) => R::DateTime(*t),
        Variant::Guid(g) => R::Guid(*g),
        Variant::ByteString(b) => R::ByteString(Some(b.clone().into())),
        Variant::NodeId(id) => R::NodeId(Box::new(real_node_id(id))),
        Variant::StatusCode(c) => R::StatusCode(*c),
        Variant::QualifiedName(q) => {
            R::QualifiedName(Box::new(real::QualifiedName { ns: q.ns, name: q.name.as_str().into() }))
        }
        Variant::LocalizedText(t) => R::LocalizedText(Box::new(real::LocalizedText {
            locale: (!t.locale.is_empty()).then(|| t.locale.as_str().into()),
            text: (!t.text.is_empty()).then(|| t.text.as_str().into()),
        })),
        Variant::ExtensionObject(e) => R::ExtensionObject(Box::new(real::ExtensionObject {
            type_id: real_node_id(&e.type_id),
            encoding: 1,
            body: e.body.clone().into(),
        })),
        Variant::Array(ty, items) => R::Array(Box::new(real::VariantArray {
            type_id: *ty,
            items: items.iter().map(real_variant).collect(),
            dims: None,
        })),
    }
}

fn node_ids() -> Vec<NodeId> {
    vec![
        NodeId::Numeric(0, 0),
        NodeId::Numeric(0, 72),
        NodeId::Numeric(0, 255),
        NodeId::Numeric(0, 256),
        NodeId::Numeric(5, 1025),
        NodeId::Numeric(255, 65535),
        NodeId::Numeric(256, 1),
        NodeId::Numeric(1, 65536),
        NodeId::Numeric(3, u32::MAX),
        NodeId::String(1, "Demo.Setpoint".into()),
        NodeId::String(0, String::new()),
        NodeId::Guid(2, std::array::from_fn(|i| i as u8 * 7)),
        NodeId::Opaque(4, vec![1, 2, 3]),
    ]
}

#[test]
fn node_id_encodings_from_the_specification() {
    // Part 6 §5.2.2.9: two-byte, four-byte, numeric and string encodings.
    assert_eq!(ours(|w| w.node_id(&NodeId::Numeric(0, 72))), [0x00, 0x48]);
    assert_eq!(ours(|w| w.node_id(&NodeId::Numeric(5, 1025))), [0x01, 0x05, 0x01, 0x04]);
    assert_eq!(ours(|w| w.node_id(&NodeId::Numeric(1, 65536))), [0x02, 0x01, 0x00, 0x00, 0x00, 0x01, 0x00]);
    assert_eq!(
        ours(|w| w.node_id(&NodeId::String(1, "Hot水".into()))),
        [0x03, 0x01, 0x00, 0x06, 0x00, 0x00, 0x00, 0x48, 0x6F, 0x74, 0xE6, 0xB0, 0xB4]
    );
}

#[test]
fn node_ids_match_fastua() {
    for id in node_ids() {
        let a = ours(|w| w.node_id(&id));
        assert_eq!(a, reference(|w| w.node_id(&real_node_id(&id))), "{id:?}");
        let mut r = Reader::new(&a);
        assert_eq!(r.node_id(), Ok(id.clone()));
        assert_eq!(r.remaining(), 0);
    }
}

#[test]
fn node_id_errors() {
    assert!(Reader::new(&[0x06, 0, 0]).node_id().is_err(), "unknown encoding byte");
    assert!(Reader::new(&[0x01, 0]).node_id().is_err(), "truncated");
}

#[test]
fn expanded_node_id_keeps_the_node_id() {
    // Flag 0x80: a namespace URI follows; 0x40: a server index follows.
    let mut buf = vec![0x80 | 0x01, 2, 0x10, 0x00];
    buf.extend_from_slice(&[3, 0, 0, 0, b'u', b'r', b'n']);
    buf.extend_from_slice(&[0x40, 0x07]);
    buf.extend_from_slice(&5u32.to_le_bytes());
    let mut r = Reader::new(&buf);
    assert_eq!(r.expanded_node_id(), Ok(NodeId::Numeric(2, 16)));
    assert_eq!(r.expanded_node_id(), Ok(NodeId::Numeric(0, 7)));
    assert_eq!(r.remaining(), 0);
}

#[test]
fn names_and_texts() {
    let q = QualifiedName { ns: 1, name: "Setpoint".into() };
    let a = ours(|w| w.qualified_name(&q));
    assert_eq!(a, reference(|w| w.qualified_name(&real::QualifiedName { ns: 1, name: "Setpoint".into() })));
    assert_eq!(Reader::new(&a).qualified_name(), Ok(q));

    let cases = [("", ""), ("", "Text"), ("en", "Text"), ("fr", "")];
    for (locale, text) in cases {
        let t = LocalizedText { locale: locale.into(), text: text.into() };
        let r = real::LocalizedText {
            locale: (!locale.is_empty()).then(|| locale.into()),
            text: (!text.is_empty()).then(|| text.into()),
        };
        let a = ours(|w| w.localized_text(&t));
        assert_eq!(a, reference(|w| w.localized_text(&r)), "{t:?}");
        assert_eq!(Reader::new(&a).localized_text(), Ok(t));
    }
    assert_eq!(ours(|w| w.localized_text(&LocalizedText::new("Hi"))), [0x02, 2, 0, 0, 0, b'H', b'i']);
}

#[test]
fn extension_objects() {
    assert_eq!(ours(|w| w.null_extension_object()), [0, 0, 0]);
    let e = ExtensionObject { type_id: NodeId::Numeric(0, 324), body: vec![1, 2, 3] };
    let a = ours(|w| w.extension_object(&e));
    assert_eq!(a, [0x01, 0x00, 0x44, 0x01, 0x01, 3, 0, 0, 0, 1, 2, 3]);
    assert_eq!(Reader::new(&a).extension_object(), Ok(e));
    // begin/end write the body length once the body is written.
    let b = ours(|w| {
        let at = w.begin_extension_object(324);
        w.raw(&[1, 2, 3]);
        w.end_extension_object(at);
    });
    assert_eq!(a, b);
    let null = Reader::new(&[0, 0, 0]).extension_object().unwrap();
    assert_eq!(null.type_id, NodeId::NULL);
    assert!(null.body.is_empty());
}

fn variants() -> Vec<Variant> {
    vec![
        Variant::Empty,
        Variant::Boolean(true),
        Variant::SByte(-5),
        Variant::Byte(200),
        Variant::Int16(-30000),
        Variant::UInt16(60000),
        Variant::Int32(-1),
        Variant::UInt32(42),
        Variant::Int64(i64::MIN),
        Variant::UInt64(u64::MAX),
        Variant::Float(1.5),
        Variant::Double(-0.25),
        Variant::String("text".into()),
        Variant::DateTime(133_000_000_000_000_000),
        Variant::Guid([0xAB; 16]),
        Variant::ByteString(vec![0, 1, 2]),
        Variant::NodeId(Box::new(NodeId::String(1, "x".into()))),
        Variant::StatusCode(0x8034_0000),
        Variant::QualifiedName(Box::new(QualifiedName { ns: 2, name: "n".into() })),
        Variant::LocalizedText(Box::new(LocalizedText { locale: "en".into(), text: "t".into() })),
        Variant::ExtensionObject(Box::new(ExtensionObject { type_id: NodeId::Numeric(0, 864), body: vec![9; 5] })),
        Variant::Array(11, vec![Variant::Double(1.0), Variant::Double(2.0)]),
        Variant::Array(12, vec![Variant::String("a".into()), Variant::String("b".into())]),
        Variant::Array(6, vec![]),
        Variant::Array(24, vec![Variant::Int32(1), Variant::String("x".into())]),
    ]
}

#[test]
fn variants_match_fastua() {
    for v in variants() {
        let a = ours(|w| w.variant(&v));
        assert_eq!(a, reference(|w| w.variant(&real_variant(&v))), "{v:?}");
        let mut r = Reader::new(&a);
        assert_eq!(r.variant(), Ok(v.clone()), "{v:?}");
        assert_eq!(r.remaining(), 0);
    }
    assert_eq!(ours(|w| w.variant(&Variant::Int32(5))), [6, 5, 0, 0, 0]);
    assert_eq!(ours(|w| w.variant(&Variant::Array(1, vec![Variant::Boolean(true)]))), [0x81, 1, 0, 0, 0, 1]);
}

#[test]
fn variant_type_ids() {
    assert_eq!(Variant::Double(0.0).type_id(), 11);
    assert_eq!(Variant::Array(12, vec![]).type_id(), 12);
    assert_eq!(Variant::Empty.type_id(), 0);
    assert!(Variant::Array(1, vec![]).is_array());
    assert!(!Variant::Boolean(false).is_array());
}

#[test]
fn matrices_read_as_flat_arrays() {
    // Int32 array with dimensions [2, 1] (flag 0x40).
    let mut buf = vec![0x80 | 0x40 | 6];
    buf.extend_from_slice(&2i32.to_le_bytes());
    buf.extend_from_slice(&7i32.to_le_bytes());
    buf.extend_from_slice(&8i32.to_le_bytes());
    buf.extend_from_slice(&2i32.to_le_bytes());
    buf.extend_from_slice(&2i32.to_le_bytes());
    buf.extend_from_slice(&1i32.to_le_bytes());
    let mut r = Reader::new(&buf);
    assert_eq!(r.variant(), Ok(Variant::Array(6, vec![Variant::Int32(7), Variant::Int32(8)])));
    assert_eq!(r.remaining(), 0);
}

#[test]
fn variant_errors() {
    assert!(Reader::new(&[63]).variant().is_err(), "unknown built-in type");
    assert!(Reader::new(&[0x80, 1, 0, 0, 0]).variant().is_err(), "an array of Empty");
    // An array of Variants holding an array of Variants holding... must be
    // refused before the stack overflows.
    let deep: Vec<u8> = [0x80 | 24, 1, 0, 0, 0].repeat(20_000);
    assert!(Reader::new(&deep).variant().is_err());
}

#[test]
fn data_values_match_fastua() {
    let cases = [
        DataValue::default(),
        DataValue::value(Variant::Double(1.5)),
        DataValue::status(0x8034_0000),
        DataValue {
            value: Some(Variant::Int32(3)),
            status: Some(0x4000_0000),
            source_timestamp: Some(1),
            server_timestamp: Some(2),
        },
        DataValue { value: None, status: None, source_timestamp: None, server_timestamp: Some(9) },
    ];
    for dv in cases {
        let r = real::DataValue {
            value: dv.value.as_ref().map(real_variant),
            status: dv.status,
            source_timestamp: dv.source_timestamp,
            server_timestamp: dv.server_timestamp,
            ..Default::default()
        };
        let a = ours(|w| w.data_value(&dv));
        assert_eq!(a, reference(|w| w.data_value(&r)), "{dv:?}");
        assert_eq!(Reader::new(&a).data_value(), Ok(dv));
    }
    // Picoseconds (0x10, 0x20) are read and dropped.
    let buf = [0x04 | 0x10, 1, 0, 0, 0, 0, 0, 0, 0, 0x34, 0x12];
    let mut r = Reader::new(&buf);
    assert_eq!(r.data_value(), Ok(DataValue { source_timestamp: Some(1), ..Default::default() }));
    assert_eq!(r.remaining(), 0);
}

#[test]
fn diagnostic_infos_are_skipped() {
    // SymbolicId, LocalizedText, AdditionalInfo, InnerStatusCode, then an
    // inner DiagnosticInfo with a NamespaceUri.
    let mut buf = vec![0x01 | 0x04 | 0x10 | 0x20 | 0x40];
    buf.extend_from_slice(&1i32.to_le_bytes());
    buf.extend_from_slice(&2i32.to_le_bytes());
    buf.extend_from_slice(&[2, 0, 0, 0, b'h', b'i']);
    buf.extend_from_slice(&0x8000_0000u32.to_le_bytes());
    buf.push(0x02);
    buf.extend_from_slice(&3i32.to_le_bytes());
    buf.push(0xEE);
    let mut r = Reader::new(&buf);
    assert_eq!(r.diagnostic_info(), Ok(()));
    assert_eq!(r.u8(), Ok(0xEE));
    assert_eq!(ours(|w| w.empty_diagnostic_info()), [0]);
}

#[test]
fn datetime_now_is_after_2024() {
    // 2024-01-01 as an OPC UA DateTime (100 ns since 1601-01-01).
    assert!(miniua::types::now() > 133_485_408_000_000_000);
}
