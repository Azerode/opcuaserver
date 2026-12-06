//! Step 13: compact built-in types, status codes, fast clocks.

use miniua::types::*;
use std::hash::{BuildHasher, Hash, Hasher};
use std::time::{SystemTime, UNIX_EPOCH};

/// The size of the types every request moves around. Smaller values mean
/// fewer bytes copied and more of them per cache line.
#[cfg(target_pointer_width = "64")]
#[test]
fn types_are_compact() {
    use std::mem::size_of;
    assert!(size_of::<NodeId>() <= 24, "NodeId: {} bytes", size_of::<NodeId>());
    assert!(size_of::<Variant>() <= 24, "Variant: {} bytes", size_of::<Variant>());
    assert!(size_of::<QualifiedName>() <= 24, "QualifiedName: {} bytes", size_of::<QualifiedName>());
    assert!(size_of::<LocalizedText>() <= 32, "LocalizedText: {} bytes", size_of::<LocalizedText>());
    assert!(size_of::<DataValue>() <= 72, "DataValue: {} bytes", size_of::<DataValue>());
    // An Option of a box costs nothing: None is the null pointer.
    assert_eq!(size_of::<Option<Box<str>>>(), size_of::<Box<str>>());
}

#[test]
fn null_and_empty_strings_differ() {
    assert_ne!(Variant::String(None), Variant::string(""));
    assert_eq!(Variant::string("a"), Variant::String(Some("a".into())));
    assert_ne!(Variant::ByteString(None), Variant::ByteString(Some(Box::new([]))));
    let t = LocalizedText::new("Pump");
    assert_eq!((t.locale, t.text.as_deref()), (None, Some("Pump")));
    assert_eq!(LocalizedText::default().text, None);
}

#[test]
fn node_id_helpers() {
    let id = NodeId::ns0(2253);
    assert_eq!(id, NodeId::Numeric(0, 2253));
    assert_eq!(id.as_ns0(), Some(2253));
    assert_eq!(NodeId::Numeric(2, 2253).as_ns0(), None);
    assert_eq!(NodeId::String(3, "a".into()).namespace(), 3);
    assert_eq!(NodeId::String(3, "a".into()).with_namespace(5), NodeId::String(5, "a".into()));
    assert!(NodeId::NULL.is_null());
    assert!(NodeId::String(0, "".into()).is_null());
    assert!(NodeId::Guid(0, [0; 16]).is_null());
    assert!(NodeId::Opaque(0, Box::new([])).is_null());
    assert!(!NodeId::Numeric(1, 0).is_null());
    assert!(!NodeId::String(0, "x".into()).is_null());
}

#[test]
fn node_id_text_form() {
    assert_eq!(NodeId::parse("ns=5;i=1000").unwrap(), NodeId::Numeric(5, 1000));
    assert_eq!(NodeId::parse("i=85").unwrap(), NodeId::ns0(85));
    assert_eq!(NodeId::parse(" ns=2;s=Pump.Speed ").unwrap(), NodeId::String(2, "Pump.Speed".into()));
    // A string identifier may itself contain '=' and ';'.
    assert_eq!(NodeId::parse("ns=1;s=a=b;c").unwrap(), NodeId::String(1, "a=b;c".into()));
    let g = NodeId::parse("ns=1;g=09087e75-8e5e-499b-954f-f2a9603db28a").unwrap();
    // Stored in wire order: Data1, Data2 and Data3 little-endian.
    let wire = [0x75, 0x7e, 0x08, 0x09, 0x5e, 0x8e, 0x9b, 0x49, 0x95, 0x4f, 0xf2, 0xa9, 0x60, 0x3d, 0xb2, 0x8a];
    assert_eq!(g, NodeId::Guid(1, wire));
    assert_eq!(NodeId::parse("b=AQID").unwrap(), NodeId::Opaque(0, vec![1, 2, 3].into()));
    for bad in ["ns=x;i=1", "i=abc", "q=1", "ns=1", "s=", "ns=70000;i=1", "g=1234"] {
        assert!(NodeId::parse(bad).is_err(), "{bad} should be refused");
    }

    assert_eq!(NodeId::Numeric(5, 1000).to_string(), "ns=5;i=1000");
    assert_eq!(NodeId::ns0(85).to_string(), "i=85");
    assert_eq!(NodeId::String(2, "Pump.Speed".into()).to_string(), "ns=2;s=Pump.Speed");
    assert_eq!(g.to_string(), "ns=1;g=09087e75-8e5e-499b-954f-f2a9603db28a");
}

#[test]
fn guid_and_base64() {
    let g = parse_guid("72962b91-fa75-4ae6-8d28-b404dc7daf63").unwrap();
    assert_eq!(&g[..4], &[0x91, 0x2b, 0x96, 0x72]);
    assert_eq!(format_guid(&g), "72962b91-fa75-4ae6-8d28-b404dc7daf63");
    assert!(parse_guid("72962b91fa754ae68d28b404dc7daf63").is_none());
    assert!(parse_guid("zz962b91-fa75-4ae6-8d28-b404dc7daf63").is_none());
    assert_eq!(decode_base64("aGVsbG8=").unwrap(), b"hello");
    assert_eq!(decode_base64("aGVsbG8").unwrap(), b"hello");
    assert_eq!(decode_base64("").unwrap(), b"");
    assert!(decode_base64("a*==").is_none());
}

/// FxHash, the hash of rustc: one rotate, one xor and one multiply per
/// 64-bit word.
#[test]
fn fx_hasher() {
    let mut h = FxHasher::default();
    h.write_u64(1);
    assert_eq!(h.finish(), 0x517c_c1b7_2722_0a95);
    let mut h = FxHasher::default();
    h.write_u64(1);
    h.write_u64(2);
    let seed = 0x517c_c1b7_2722_0a95u64;
    assert_eq!(h.finish(), (seed.rotate_left(5) ^ 2).wrapping_mul(seed));
    // Bytes go in 8 at a time, the last word padded with zeros.
    let (mut a, mut b) = (FxHasher::default(), FxHasher::default());
    a.write(b"abc");
    b.write_u64(u64::from_le_bytes(*b"abc\0\0\0\0\0"));
    assert_eq!(a.finish(), b.finish());
}

/// A numeric NodeId hashes as one 64-bit word: namespace << 32 | value.
#[test]
fn numeric_node_id_hashes_as_one_word() {
    let hash = |id: &NodeId| {
        let mut h = FxHasher::default();
        id.hash(&mut h);
        h.finish()
    };
    let mut h = FxHasher::default();
    h.write_u64(3 << 32 | 1000);
    assert_eq!(hash(&NodeId::Numeric(3, 1000)), h.finish());
    assert_ne!(hash(&NodeId::Numeric(0, 1)), hash(&NodeId::Numeric(1, 0)));
    // The kinds never collide by construction: a string id "\x01" in ns 0
    // and the numeric id 1 differ.
    assert_ne!(hash(&NodeId::String(0, "\u{1}".into())), hash(&NodeId::ns0(1)));

    let mut m: FxHashMap<NodeId, u32> = FxHashMap::default();
    m.insert(NodeId::Numeric(2, 7), 1);
    m.insert(NodeId::String(2, "x".into()), 2);
    assert_eq!(m.get(&NodeId::Numeric(2, 7)), Some(&1));
    assert_eq!(m.get(&NodeId::String(2, "x".into())), Some(&2));
    // Not randomised: the same key hashes the same in every map.
    assert_eq!(FxBuild::default().hash_one(NodeId::ns0(85)), FxBuild::default().hash_one(NodeId::ns0(85)));
}

#[test]
fn variant_type_ids() {
    use builtin::*;
    assert_eq!(Variant::Empty.type_id(), 0);
    assert_eq!(Variant::Boolean(true).type_id(), BOOLEAN);
    assert_eq!(Variant::Double(1.0).type_id(), DOUBLE);
    assert_eq!(Variant::String(None).type_id(), STRING);
    assert_eq!(Variant::XmlElement(None).type_id(), XMLELEMENT);
    assert_eq!(Variant::StatusCode(0).type_id(), STATUSCODE);
    let e = ExpandedNodeId { node_id: NodeId::ns0(1), namespace_uri: Some("urn:x".into()), server_index: 2 };
    assert_eq!(Variant::ExpandedNodeId(Box::new(e)).type_id(), EXPANDEDNODEID);
    let a = Variant::string_array(&["a", "b"]);
    assert_eq!(a.type_id(), STRING);
    let Variant::Array(a) = a else { panic!() };
    assert_eq!(a.items, vec![Variant::string("a"), Variant::string("b")]);
    assert_eq!(a.dims, None);
    let m = VariantArray { type_id: INT32, items: vec![Variant::Int32(0); 6], dims: Some(vec![2, 3]) };
    assert_eq!(Variant::Array(Box::new(m)).type_id(), INT32);
    assert_eq!(
        (BOOLEAN, DOUBLE, STRING, DATETIME, EXTENSIONOBJECT, VARIANT, DIAGNOSTICINFO),
        (1, 11, 12, 13, 22, 24, 25)
    );
}

#[test]
fn data_value_and_extension_object() {
    let dv = DataValue::value(Variant::Int32(4));
    assert_eq!(dv.value, Some(Variant::Int32(4)));
    assert_eq!((dv.status, dv.source_timestamp, dv.server_timestamp), (None, None, None));
    assert_eq!((dv.source_picoseconds, dv.server_picoseconds), (None, None));
    let x = ExtensionObject { type_id: NodeId::ns0(864), encoding: 1, body: Box::new([1, 2]) };
    assert_eq!(x.clone(), x);
}

#[test]
fn status_codes() {
    use status::*;
    assert_eq!(GOOD, 0);
    assert_eq!(UNCERTAIN_INITIAL_VALUE, 0x4092_0000);
    assert_eq!(BAD_DECODING_ERROR, 0x8007_0000);
    assert_eq!(BAD_NODE_ID_UNKNOWN, 0x8034_0000);
    assert_eq!(BAD_ATTRIBUTE_ID_INVALID, 0x8035_0000);
    assert_eq!(BAD_TYPE_MISMATCH, 0x8074_0000);
    assert_eq!(BAD_NOT_WRITABLE, 0x803B_0000);
    assert_eq!(BAD_SESSION_ID_INVALID, 0x8025_0000);
    assert_eq!(BAD_TOO_MANY_OPERATIONS, 0x8010_0000);
    assert!(is_good(GOOD) && is_good(0x00A5_0000));
    assert!(!is_good(UNCERTAIN_INITIAL_VALUE) && !is_good(BAD_NODE_ID_UNKNOWN));
}

#[test]
fn well_known_ids() {
    assert_eq!((ids::ORGANIZES, ids::HAS_COMPONENT, ids::HAS_PROPERTY, ids::HAS_SUBTYPE), (35, 47, 46, 45));
    assert_eq!((ids::HAS_TYPE_DEFINITION, ids::HIERARCHICAL_REFERENCES, ids::REFERENCES), (40, 33, 31));
    assert_eq!((ids::FOLDER_TYPE, ids::BASE_DATA_VARIABLE_TYPE, ids::PROPERTY_TYPE), (61, 63, 68));
    assert_eq!((ids::OBJECTS_FOLDER, ids::SERVER, ids::SERVER_NAMESPACE_ARRAY), (85, 2253, 2255));
    assert_eq!((ids::SERVER_SERVER_STATUS, ids::SERVER_SERVER_STATUS_CURRENT_TIME), (2256, 2258));
    assert_eq!((ids::READ_REQUEST, ids::READ_RESPONSE, ids::SERVICE_FAULT), (631, 634, 397));
}

fn system_ticks() -> i64 {
    let d = SystemTime::now().duration_since(UNIX_EPOCH).unwrap();
    116_444_736_000_000_000 + (d.as_nanos() / 100) as i64
}

#[test]
fn clocks() {
    let (a, now, b) = (system_ticks(), now_ticks(), system_ticks());
    assert!(a - 10_000 <= now && now <= b + 10_000, "now_ticks {now} not between {a} and {b}");
    // The coarse clock is at most one kernel tick behind (1-4 ms on Linux,
    // up to 15.6 ms on Windows).
    let coarse = coarse_now_ticks();
    let precise = now_ticks();
    assert!((precise - coarse).abs() < 500_000, "coarse clock {} ms away", (precise - coarse) / 10_000);
    let mut last = now_ticks();
    for _ in 0..1000 {
        let t = now_ticks();
        assert!(t >= last - 10_000, "the clock went back by more than 1 ms");
        last = t;
    }
}
