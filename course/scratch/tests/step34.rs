//! Step 34: the JSON encoding. The data type table, every built-in type and
//! the structures (optional fields, unions, enumerations, DiagnosticInfo)
//! through JSON -> binary -> JSON, the binary produced byte for byte as the
//! binary codec reads it, namespace URIs, Base64, and the errors (bad JSON,
//! unknown types, values of the wrong type, nesting limits). In process:
//! the network comes at step 35.

use miniua::codec::Reader;
use miniua::json::{encode_base64, Kind, Transcoder, Types};
use miniua::types::{decode_base64, NodeId};
use serde_json::Value;
use std::sync::Arc;

fn namespaces() -> Vec<Arc<str>> {
    vec!["http://opcfoundation.org/UA/".into(), "urn:a".into(), "urn:b".into()]
}

/// JSON -> binary -> JSON.
fn round_trip(t: &Transcoder, json: &str) -> Value {
    let mut bin = Vec::new();
    t.message_to_binary(json.as_bytes(), &mut bin).unwrap_or_else(|e| panic!("{e}: {json}"));
    let back = t.message_to_json(&bin).unwrap_or_else(|e| panic!("{e}: {json}"));
    serde_json::from_slice(&back).unwrap()
}

#[test]
fn types_table() {
    let t = Types::get();
    let read = t.by_id(629).unwrap();
    assert_eq!(&*read.name, "ReadRequest");
    assert_eq!(read.kind, Kind::Structure);
    assert_eq!(read.binary_encoding, 631);
    assert_eq!(t.by_encoding(631).unwrap().id, 629);
    // The fields, in encoding order.
    let names: Vec<&str> = read.fields.iter().map(|f| &*f.name).collect();
    assert_eq!(names, ["RequestHeader", "MaxAge", "TimestampsToReturn", "NodesToRead"]);
    let nodes = &read.fields[3];
    assert_eq!((nodes.data_type, nodes.value_rank), (626, 1), "an array of ReadValueId");
    // An enumeration and its values.
    let ttr = t.by_id(625).unwrap();
    assert_eq!((&*ttr.name, ttr.kind), ("TimestampsToReturn", Kind::Enumeration));
    assert!(ttr.values.iter().any(|(n, v)| &**n == "Neither" && *v == 3));
    // Subtypes of built-in types resolve to them: Duration -> Double,
    // UtcTime -> DateTime; enumerations are Int32, structures 22.
    assert_eq!(t.builtin(290), 11);
    assert_eq!(t.builtin(294), 13);
    assert_eq!(t.builtin(625), 6);
    assert_eq!(t.builtin(629), 22);
    // A structure with optional fields (namespace 0 has one: LogRecord).
    assert_eq!(t.by_id(19361).map(|d| d.kind), Some(Kind::StructureWithOptionalFields));
    assert!(t.by_id(1).is_some_and(|d| d.kind == Kind::Other), "Boolean has no definition");
}

/// Every built-in type survives JSON -> binary -> JSON.
#[test]
fn builtins_round_trip() {
    let ns = namespaces();
    let t = Transcoder::new(&ns);
    let values = [
        r#"{"UaType":1,"Value":true}"#,
        r#"{"UaType":2,"Value":-5}"#,
        r#"{"UaType":3,"Value":200}"#,
        r#"{"UaType":4,"Value":-300}"#,
        r#"{"UaType":5,"Value":60000}"#,
        r#"{"UaType":6,"Value":-70000}"#,
        r#"{"UaType":7,"Value":4000000000}"#,
        r#"{"UaType":8,"Value":"-9007199254740993"}"#,
        r#"{"UaType":9,"Value":"18446744073709551615"}"#,
        r#"{"UaType":10,"Value":1.5}"#,
        r#"{"UaType":11,"Value":"NaN"}"#,
        r#"{"UaType":11,"Value":"-Infinity"}"#,
        r#"{"UaType":12,"Value":"héllo"}"#,
        r#"{"UaType":13,"Value":"2026-11-25T21:00:00.1234567Z"}"#,
        r#"{"UaType":14,"Value":"72962b91-fa75-4ae6-8d28-b404dc7daf63"}"#,
        r#"{"UaType":15,"Value":"AAECAwQ="}"#,
        r#"{"UaType":16,"Value":"<a>b</a>"}"#,
        r#"{"UaType":17,"Value":"nsu=urn:b;s=x;y"}"#,
        r#"{"UaType":17,"Value":"g=72962b91-fa75-4ae6-8d28-b404dc7daf63"}"#,
        r#"{"UaType":18,"Value":"svr=1;nsu=urn:other;b=AAE="}"#,
        r#"{"UaType":19,"Value":{"Code":2155085824}}"#,
        r#"{"UaType":20,"Value":"nsu=urn:a;Name"}"#,
        r#"{"UaType":21,"Value":{"Locale":"fr","Text":"bonjour"}}"#,
        r#"{"UaType":22,"Value":{"TypeId":"i=884","Body":{"Low":-1.5,"High":2.5}}}"#,
        r#"{"UaType":6,"Value":[1,2,3,4,5,6],"Dimensions":[2,3]}"#,
        r#"{"UaType":12,"Value":["a",null,"c"]}"#,
    ];
    for v in values {
        let json = format!(
            r#"{{"TypeId":"i=671","Body":{{"RequestHeader":{{}},"NodesToWrite":[{{"NodeId":"i=1","AttributeId":13,"Value":{v}}}]}}}}"#
        );
        let out = round_trip(&t, &json);
        let got = &out["Body"]["NodesToWrite"][0]["Value"];
        let want: Value = serde_json::from_str(v).unwrap();
        assert_eq!(got, &want, "{v}");
    }
}

/// Optional fields, enumerations, DiagnosticInfo, and the defaults that the
/// compact encoding leaves out.
#[test]
fn structures_round_trip() {
    let t = Transcoder::new(&[]);
    let json = r#"{"TypeId":"i=395","Body":{"ResponseHeader":{"Timestamp":"2026-01-01T00:00:00Z",
        "ServiceResult":{"Code":2147549184},
        "ServiceDiagnostics":{"SymbolicId":1,"LocalizedText":2,"AdditionalInfo":"x",
            "InnerStatusCode":{"Code":2147483648},"InnerDiagnosticInfo":{"AdditionalInfo":"y"}},
        "StringTable":["a","b","c"]}}}"#;
    let out = round_trip(&t, json);
    let want: Value = serde_json::from_str(json).unwrap();
    assert_eq!(out, want);

    // Enumerations are numbers; "Name_N" is accepted.
    let json = r#"{"TypeId":"i=629","Body":{"RequestHeader":{},"TimestampsToReturn":"Neither_3","NodesToRead":[]}}"#;
    let out = round_trip(&t, json);
    assert_eq!(out["Body"]["TimestampsToReturn"], 3);

    // Default values are omitted: a Good status, a zero, a null string.
    let json = r#"{"TypeId":"i=395","Body":{"ResponseHeader":{"RequestHandle":0,"ServiceResult":{"Code":0}}}}"#;
    let out = round_trip(&t, json);
    let h = &out["Body"]["ResponseHeader"];
    assert!(h.get("ServiceResult").is_none(), "{out}");
    assert!(h.get("RequestHandle").is_none(), "{out}");
    // The type id of the message may be the DataType or its binary encoding;
    // the answer always names the DataType.
    let a = round_trip(&t, r#"{"TypeId":"i=631","Body":{}}"#);
    assert_eq!(a["TypeId"], "i=629");
}

/// The binary written from JSON is the binary encoding of step 14: the
/// binary codec reads it field by field.
#[test]
fn json_and_binary_agree() {
    let ns = namespaces();
    let t = Transcoder::new(&ns);
    let json = r#"{"TypeId":"i=629","Body":{
        "RequestHeader":{"AuthenticationToken":"b=AAEC","Timestamp":"2026-01-01T00:00:00Z","RequestHandle":7,"TimeoutHint":5000},
        "MaxAge":250.5,"TimestampsToReturn":2,
        "NodesToRead":[{"NodeId":"nsu=urn:a;i=1","AttributeId":13},{"NodeId":"i=2256","AttributeId":13,"IndexRange":"1:2"}]}}"#;
    let mut bin = Vec::new();
    t.message_to_binary(json.as_bytes(), &mut bin).unwrap();

    let mut r = Reader::new(&bin);
    assert_eq!(r.node_id().unwrap(), NodeId::ns0(631), "ReadRequest_Encoding_DefaultBinary");
    // RequestHeader.
    assert_eq!(r.node_id().unwrap(), NodeId::Opaque(0, vec![0, 1, 2].into()));
    assert_eq!(r.i64().unwrap(), 134_116_992_000_000_000, "2026-01-01 in 100 ns ticks since 1601");
    assert_eq!(r.u32().unwrap(), 7);
    assert_eq!(r.u32().unwrap(), 0, "ReturnDiagnostics");
    assert_eq!(r.str().unwrap(), None, "AuditEntryId");
    assert_eq!(r.u32().unwrap(), 5000);
    assert_eq!(r.node_id().unwrap(), NodeId::NULL, "AdditionalHeader: a null ExtensionObject");
    assert_eq!(r.u8().unwrap(), 0);
    // The request itself.
    assert_eq!(r.f64().unwrap(), 250.5);
    assert_eq!(r.i32().unwrap(), 2);
    let nodes = r
        .array(10, |r| {
            let id = r.node_id()?;
            let attr = r.u32()?;
            let range = r.str()?.map(str::to_string);
            let q = r.qualified_name()?;
            assert_eq!((q.ns, &*q.name), (0, ""), "DataEncoding: null QualifiedName");
            Ok((id, attr, range))
        })
        .unwrap();
    assert_eq!(
        nodes,
        vec![(NodeId::Numeric(1, 1), 13, None), (NodeId::ns0(2256), 13, Some("1:2".to_string()))],
        "nsu=urn:a is namespace 1 of the table"
    );
    assert_eq!(r.remaining(), 0, "nothing more");

    // And back: namespace URIs instead of indexes.
    let back: Value = serde_json::from_slice(&t.message_to_json(&bin).unwrap()).unwrap();
    assert_eq!(back["Body"]["NodesToRead"][0]["NodeId"], "nsu=urn:a;i=1", "{back}");
    assert_eq!(back["Body"]["MaxAge"], 250.5);
    assert_eq!(back["Body"]["RequestHeader"]["AuthenticationToken"], "b=AAEC");
}

#[test]
fn namespaces_and_base64() {
    let ns = namespaces();
    let t = Transcoder::new(&ns);
    let write =
        |id: &str| format!(r#"{{"TypeId":"i=629","Body":{{"NodesToRead":[{{"NodeId":"{id}","AttributeId":13}}]}}}}"#);
    // ns= is accepted, and comes back as a URI.
    let out = round_trip(&t, &write("ns=2;s=Temp"));
    assert_eq!(out["Body"]["NodesToRead"][0]["NodeId"], "nsu=urn:b;s=Temp");
    // Namespace 0 has no prefix.
    let out = round_trip(&t, &write("i=85"));
    assert_eq!(out["Body"]["NodesToRead"][0]["NodeId"], "i=85");
    // An unknown namespace URI in a NodeId is an error (an ExpandedNodeId
    // keeps it, see builtins_round_trip).
    let mut bin = Vec::new();
    let e = t.message_to_binary(write("nsu=urn:nobody;i=1").as_bytes(), &mut bin).unwrap_err();
    assert!(e.contains("urn:nobody"), "{e}");

    // Base64, standard alphabet with padding.
    for b in [&b""[..], b"f", b"fo", b"foo", b"foob", &[0xFF, 0xFE, 0x00, 0x7F]] {
        let s = encode_base64(b);
        assert_eq!(s.len() % 4, 0);
        assert_eq!(decode_base64(&s).as_deref(), Some(b), "{s}");
    }
    assert_eq!(encode_base64(b"foobar"), "Zm9vYmFy");
    assert_eq!(encode_base64(&[0xFB, 0xFF]), "+/8=");
}

#[test]
fn errors() {
    let t = Transcoder::new(&[]);
    let mut bin = Vec::new();
    let mut fails = |json: &str| {
        bin.clear();
        t.message_to_binary(json.as_bytes(), &mut bin).err().unwrap_or_else(|| panic!("accepted: {json}"))
    };
    assert!(fails("{").contains("JSON"));
    fails("[]");
    fails(r#"{"Body":{}}"#);
    fails(r#"{"TypeId":"i=1","Body":{}}"#);
    fails(r#"{"TypeId":"i=629","Body":{"MaxAge":"x"}}"#);
    fails(r#"{"TypeId":"i=629","Body":{"TimestampsToReturn":"Sometimes"}}"#);
    fails(
        r#"{"TypeId":"i=671","Body":{"NodesToWrite":[{"NodeId":"i=1","AttributeId":13,"Value":{"UaType":3,"Value":300}}]}}"#,
    );
    // Nesting is bounded: a DiagnosticInfo 200 levels deep is refused,
    // without exhausting the stack.
    let mut deep = String::from(r#"{"AdditionalInfo":"x"}"#);
    for _ in 0..200 {
        deep = format!(r#"{{"InnerDiagnosticInfo":{deep}}}"#);
    }
    fails(&format!(r#"{{"TypeId":"i=395","Body":{{"ResponseHeader":{{"ServiceDiagnostics":{deep}}}}}}}"#));

    // Binary -> JSON: an unknown encoding id, a truncated body.
    assert!(t.message_to_json(&[0x01, 0x00, 0x01, 0x00]).is_err());
    let mut ok = Vec::new();
    t.message_to_binary(br#"{"TypeId":"i=629","Body":{"NodesToRead":[{"NodeId":"i=1"}]}}"#, &mut ok).unwrap();
    assert!(t.message_to_json(&ok[..ok.len() - 3]).is_err());
}
