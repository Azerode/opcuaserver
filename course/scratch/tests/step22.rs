//! Step 22: the services: one dispatcher, Read and Write of every attribute
//! with index ranges, Browse with continuation points, BrowseNext,
//! TranslateBrowsePathsToNodeIds, RegisterNodes, GetEndpoints, FindServers,
//! and the per-session request counters.

/// The directory of the crate under test: yours when `cargo course` runs
/// these tests from outside it (`COURSE_CRATE_DIR`), the reference's in CI.
macro_rules! crate_dir {
    () => {
        match option_env!("COURSE_CRATE_DIR") {
            Some(d) => d,
            None => env!("CARGO_MANIFEST_DIR"),
        }
    };
}

use fastua::client::{service_result, skip_response_header, Client};
use fastua::codec::Reader;
use fastua::types::*;
use miniua::address_space::ServerInfo;
use miniua::pki::Pki;
use miniua::reload::Store;
use miniua::server::{Limits, Server, ServerConfig};
use miniua::services::{apply_range, parse_range, splice_range, RequestHeader};
use miniua::users::{Access, Users};
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::sync::{Arc, OnceLock};

const APP_URI: &str = "urn:test:step22";

/// A configuration directory holding the course's demo configuration.
fn temp_config(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("miniua-step22-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let demo = Path::new(crate_dir!()).join("config/demo.json");
    std::fs::copy(demo, dir.join("demo.json")).unwrap();
    dir
}

fn pki() -> Arc<Pki> {
    static PKI: OnceLock<Arc<Pki>> = OnceLock::new();
    PKI.get_or_init(|| {
        let root = std::env::temp_dir().join(format!("miniua-step22-pki-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        Pki::open(&root, APP_URI, "localhost", true).unwrap()
    })
    .clone()
}

struct Setup {
    limits: Limits,
    anonymous: Access,
    session_diagnostics: bool,
}

impl Default for Setup {
    fn default() -> Self {
        Setup { limits: Limits::default(), anonymous: Access::ReadWrite, session_diagnostics: false }
    }
}

fn start(dir: &Path, setup: Setup) -> (String, Arc<Store>) {
    let info = ServerInfo { application_uri: APP_URI.into(), limits: setup.limits.clone(), ..ServerInfo::default() };
    let store = Store::open(dir, info).unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap().to_string();
    let mut config = ServerConfig::all_endpoints(addr.clone(), format!("opc.tcp://{addr}"));
    config.limits = setup.limits;
    config.anonymous = Some(setup.anonymous);
    config.session_diagnostics = setup.session_diagnostics;
    let server = Server::new(store.clone(), config, pki(), Users::default());
    std::thread::spawn(move || server.serve(listener));
    (addr, store)
}

fn session(addr: &str, name: &str) -> Client {
    let mut c = Client::connect(addr, &format!("opc.tcp://{addr}")).unwrap();
    c.create_session(name).unwrap();
    c
}

fn demo(name: &str) -> NodeId {
    NodeId::String(2, format!("Demo.{name}").into())
}

fn folder(path: &str) -> NodeId {
    NodeId::String(2, format!("__folder/{path}").into())
}

const SPEED: NodeId = NodeId::Numeric(2, 1);

/// One ReadValueId: node, attribute, index range, data encoding name.
type ReadItem<'a> = (NodeId, u32, Option<&'a str>, Option<&'a str>);

/// Read with every request field under control; `Err` is a ServiceFault.
fn read_raw(c: &mut Client, max_age: f64, ttr: u32, items: &[ReadItem]) -> Result<Vec<DataValue>, u32> {
    let (ty, body) = c
        .call(ids::READ_REQUEST, |w| {
            w.f64(max_age);
            w.u32(ttr);
            w.i32(items.len() as i32);
            for (id, attribute, range, encoding) in items {
                w.node_id(id);
                w.u32(*attribute);
                w.str(*range);
                w.u16(0);
                w.str(*encoding);
            }
        })
        .unwrap();
    if ty != ids::READ_RESPONSE {
        return Err(service_result(body));
    }
    let mut r = Reader::new(body);
    skip_response_header(&mut r).unwrap();
    Ok(r.array(1, |r| r.data_value()).unwrap())
}

fn read_attr(c: &mut Client, id: &NodeId, attribute: u32) -> DataValue {
    read_raw(c, 0.0, 0, &[(id.clone(), attribute, None, None)]).unwrap().remove(0)
}

fn read_range(c: &mut Client, id: &NodeId, range: &str) -> DataValue {
    read_raw(c, 0.0, 0, &[(id.clone(), 13, Some(range), None)]).unwrap().remove(0)
}

/// Write with the whole DataValue under control.
fn write_raw(c: &mut Client, items: &[(NodeId, u32, Option<&str>, DataValue)]) -> Vec<u32> {
    let (ty, body) = c
        .call(ids::WRITE_REQUEST, |w| {
            w.i32(items.len() as i32);
            for (id, attribute, range, dv) in items {
                w.node_id(id);
                w.u32(*attribute);
                w.str(*range);
                w.data_value(dv);
            }
        })
        .unwrap();
    assert_eq!(ty, ids::WRITE_RESPONSE, "{:08X}", service_result(body));
    let mut r = Reader::new(body);
    skip_response_header(&mut r).unwrap();
    r.array(4, |r| r.u32()).unwrap()
}

/// A ReferenceDescription as the server encodes it.
#[derive(Debug)]
struct RefDesc {
    ref_type: NodeId,
    forward: bool,
    target: NodeId,
    name: QualifiedName,
    display: Option<Box<str>>,
    class: i32,
    type_def: NodeId,
}

/// One BrowseResult: status, continuation point, references.
type BrowseResult = (u32, Option<Vec<u8>>, Vec<RefDesc>);

fn parse_browse(ty: u32, expected: u32, body: &[u8]) -> Result<Vec<BrowseResult>, u32> {
    if ty != expected {
        return Err(service_result(body));
    }
    let mut r = Reader::new(body);
    skip_response_header(&mut r).unwrap();
    let results = r
        .array(9, |r| {
            let code = r.u32()?;
            let cp = r.bytes()?.map(<[u8]>::to_vec);
            let refs = r.array(20, |r| {
                Ok(RefDesc {
                    ref_type: r.node_id()?,
                    forward: r.bool()?,
                    target: r.expanded_node_id()?.node_id,
                    name: r.qualified_name()?,
                    display: r.localized_text()?.text,
                    class: r.i32()?,
                    type_def: r.expanded_node_id()?.node_id,
                })
            })?;
            Ok((code, cp, refs))
        })
        .unwrap();
    Ok(results)
}

/// BrowseDescription: node, direction, reference type, subtypes, class mask, result mask.
type BrowseItem = (NodeId, u32, NodeId, bool, u32, u32);

fn browse_raw(c: &mut Client, view: &NodeId, max: u32, items: &[BrowseItem]) -> Result<Vec<BrowseResult>, u32> {
    let (ty, body) = c
        .call(ids::BROWSE_REQUEST, |w| {
            w.node_id(view);
            w.i64(0);
            w.u32(0);
            w.u32(max);
            w.i32(items.len() as i32);
            for (id, direction, ref_type, subtypes, class_mask, result_mask) in items {
                w.node_id(id);
                w.u32(*direction);
                w.node_id(ref_type);
                w.bool(*subtypes);
                w.u32(*class_mask);
                w.u32(*result_mask);
            }
        })
        .unwrap();
    parse_browse(ty, ids::BROWSE_RESPONSE, body)
}

fn browse_next_raw(c: &mut Client, release: bool, cps: &[&[u8]]) -> Result<Vec<BrowseResult>, u32> {
    let (ty, body) = c
        .call(ids::BROWSE_NEXT_REQUEST, |w| {
            w.bool(release);
            w.i32(cps.len() as i32);
            for cp in cps {
                w.bytes(Some(cp));
            }
        })
        .unwrap();
    parse_browse(ty, ids::BROWSE_NEXT_RESPONSE, body)
}

/// Forward hierarchical references, every field.
fn children(node: NodeId) -> BrowseItem {
    (node, 0, NodeId::ns0(ids::HIERARCHICAL_REFERENCES), true, 0, 0x3F)
}

fn targets(refs: &[RefDesc]) -> Vec<NodeId> {
    refs.iter().map(|r| r.target.clone()).collect()
}

#[test]
fn request_header_fast_and_slow_paths() {
    // Server-side types: the header decoder is yours.
    use miniua::codec::{Reader, Writer};
    use miniua::types::NodeId;
    let header = |token: &NodeId, audit: Option<&str>| {
        let mut b = Vec::new();
        let mut w = Writer::new(&mut b);
        w.node_id(token);
        w.i64(1);
        w.u32(42); // requestHandle
        w.u32(0); // returnDiagnostics
        w.str(audit);
        w.u32(3000); // timeoutHint
        w.null_extension_object();
        w.u8(0x5A); // first byte of the request body
        b
    };
    let guid = NodeId::Guid(1, [7; 16]);
    for (token, audit) in [(&guid, None), (&guid, Some("who")), (&NodeId::Numeric(1, 9), None)] {
        let b = header(token, audit);
        let mut r = Reader::new(&b);
        let h = RequestHeader::decode(&mut r).unwrap();
        assert_eq!((&h.auth_token, h.handle, h.timeout_hint), (token, 42, 3000));
        assert!(h.now > 0, "the coarse clock stamps the request");
        assert_eq!(r.u8().unwrap(), 0x5A, "the reader stops right after the header");
    }
    let b = header(&guid, None);
    assert!(RequestHeader::decode(&mut Reader::new(&b[..30])).is_err(), "a truncated header is an error");
}

#[test]
fn every_request_gets_an_answer() {
    let dir = temp_config("dispatch");
    let limits = Limits { max_operations_per_request: 4, ..Limits::default() };
    let (addr, _) = start(&dir, Setup { limits, ..Setup::default() });

    // No session: discovery works, the rest is refused.
    let mut c = Client::connect(&addr, &format!("opc.tcp://{addr}")).unwrap();
    assert_eq!(read_raw(&mut c, 0.0, 0, &[(SPEED, 13, None, None)]), Err(status::BAD_SESSION_ID_INVALID));
    let (ty, _) = c
        .call(ids::GET_ENDPOINTS_REQUEST, |w| {
            w.str(None);
            w.null_array();
            w.null_array();
        })
        .unwrap();
    assert_eq!(ty, ids::GET_ENDPOINTS_RESPONSE);
    c.create_session("dispatch").unwrap();

    let (ty, body) = c.call(999_999, |_| {}).unwrap();
    assert_eq!((ty, service_result(body)), (ids::SERVICE_FAULT, status::BAD_SERVICE_UNSUPPORTED));
    assert_eq!(read_raw(&mut c, 0.0, 0, &[]), Err(status::BAD_NOTHING_TO_DO));
    let five = vec![(SPEED, 13, None, None); 5];
    assert_eq!(read_raw(&mut c, 0.0, 0, &five), Err(status::BAD_TOO_MANY_OPERATIONS));
    assert_eq!(read_raw(&mut c, 0.0, 0, &five[..4]).unwrap().len(), 4);

    // Two items announced, one sent: the half-written response is replaced
    // by a ServiceFault, and the connection keeps working.
    let (ty, body) = c
        .call(ids::READ_REQUEST, |w| {
            w.f64(0.0);
            w.u32(0);
            w.i32(2);
            w.node_id(&SPEED);
            w.u32(13);
            w.str(None);
            w.u16(0);
            w.str(None);
        })
        .unwrap();
    assert_eq!((ty, service_result(body)), (ids::SERVICE_FAULT, status::BAD_DECODING_ERROR));
    let mut r = Reader::new(body); // the ResponseHeader, after the type id
    assert!(r.i64().unwrap() > 0, "the fault has a timestamp");
    assert_ne!(r.u32().unwrap(), 0, "and the request's handle");
    assert_eq!(c.read(&[(SPEED, 13)]).unwrap()[0].value, Some(Variant::Double(0.0)));
}

#[test]
fn read_parameters_and_timestamps() {
    let dir = temp_config("read");
    let (addr, _) = start(&dir, Setup::default());
    let mut c = session(&addr, "read");
    let sp = demo("Setpoint");
    let item = |a: u32| (sp.clone(), a, None, None);
    assert_eq!(read_raw(&mut c, -1.0, 0, &[item(13)]), Err(status::BAD_MAX_AGE_INVALID));
    assert_eq!(read_raw(&mut c, f64::NAN, 0, &[item(13)]), Err(status::BAD_MAX_AGE_INVALID));
    assert_eq!(read_raw(&mut c, 0.0, 4, &[item(13)]), Err(status::BAD_TIMESTAMPS_TO_RETURN_INVALID));

    // TimestampsToReturn: 0 source, 1 server, 2 both, 3 neither.
    for (ttr, source, server) in [(0, true, false), (1, false, true), (2, true, true), (3, false, false)] {
        let dv = read_raw(&mut c, 0.0, ttr, &[item(13), item(3)]).unwrap();
        assert_eq!(dv[0].value, Some(Variant::Double(0.0)));
        assert_eq!((dv[0].source_timestamp.is_some(), dv[0].server_timestamp.is_some()), (source, server), "{ttr}");
        assert!(dv[1].source_timestamp.is_none(), "attributes other than Value have no source timestamp");
        assert_eq!(dv[1].server_timestamp.is_some(), server, "{ttr}");
    }

    // A DataEncoding is only for structured values; none here.
    let dv = read_raw(&mut c, 0.0, 0, &[(sp.clone(), 13, None, Some("Default Binary"))]).unwrap();
    assert_eq!(dv[0].status, Some(status::BAD_DATA_ENCODING_UNSUPPORTED));
    let dv = read_raw(&mut c, 0.0, 0, &[(sp.clone(), 3, None, Some("Default Binary"))]).unwrap();
    assert_eq!(dv[0].status, Some(status::BAD_DATA_ENCODING_INVALID));
    let dv = read_raw(&mut c, 0.0, 0, &[(NodeId::Numeric(2, 999), 13, None, None)]).unwrap();
    assert_eq!(dv[0].status, Some(status::BAD_NODE_ID_UNKNOWN));
}

#[test]
fn every_attribute_of_every_node_class() {
    let dir = temp_config("attributes");
    let (addr, _) = start(&dir, Setup::default());
    let mut c = session(&addr, "attributes");
    let bad = Some(status::BAD_ATTRIBUTE_ID_INVALID);
    let mut value = |id: &NodeId, a: u32| {
        let dv = read_attr(&mut c, id, a);
        dv.value.ok_or(dv.status)
    };
    let nodeid = |id: NodeId| Ok(Variant::NodeId(Box::new(id)));

    // A configured variable.
    let sp = demo("Setpoint");
    assert_eq!(value(&sp, 1), nodeid(sp.clone()));
    assert_eq!(value(&sp, 2), Ok(Variant::Int32(2)), "NodeClass Variable");
    assert_eq!(value(&sp, 3), Ok(Variant::QualifiedName(Box::new(QualifiedName { ns: 2, name: "Setpoint".into() }))));
    let Ok(Variant::LocalizedText(t)) = value(&sp, 4) else { panic!("DisplayName") };
    assert_eq!(t.text.as_deref(), Some("Setpoint"));
    assert_eq!(value(&sp, 6), Ok(Variant::UInt32(0)), "WriteMask");
    assert_eq!(value(&sp, 7), Ok(Variant::UInt32(0)), "UserWriteMask");
    assert_eq!(value(&sp, 14), nodeid(NodeId::ns0(11)), "DataType Double");
    assert_eq!(value(&sp, 15), Ok(Variant::Int32(-1)), "ValueRank scalar");
    assert_eq!(value(&sp, 16), Err(bad), "no ArrayDimensions for a scalar");
    assert_eq!(value(&sp, 17), Ok(Variant::Byte(3)), "AccessLevel CurrentRead | CurrentWrite");
    assert_eq!(value(&sp, 18), Ok(Variant::Byte(3)), "UserAccessLevel");
    assert_eq!(value(&sp, 19), Ok(Variant::Double(0.0)), "MinimumSamplingInterval");
    assert_eq!(value(&sp, 20), Ok(Variant::Boolean(false)), "Historizing");
    assert_eq!(value(&sp, 27), Ok(Variant::UInt32(3)), "AccessLevelEx");
    for a in [0, 8, 9, 10, 11, 12, 21, 22, 23, 24, 99] {
        assert_eq!(value(&sp, a), Err(bad), "attribute {a} on a Variable");
    }
    assert_eq!(value(&demo("SerialNumber"), 17), Ok(Variant::Byte(1)), "read-only");

    // An array variable of namespace 0.
    let ns_array = NodeId::ns0(ids::SERVER_NAMESPACE_ARRAY);
    assert_eq!(value(&ns_array, 15), Ok(Variant::Int32(1)));
    let Ok(Variant::Array(dims)) = value(&ns_array, 16) else { panic!("ArrayDimensions") };
    assert_eq!(dims.items, [Variant::UInt32(0)], "one dimension, length not fixed");

    // Objects, types, references.
    let objects = NodeId::ns0(ids::OBJECTS_FOLDER);
    assert_eq!(value(&objects, 2), Ok(Variant::Int32(1)), "NodeClass Object");
    assert!(matches!(value(&objects, 12), Ok(Variant::Byte(_))), "EventNotifier");
    assert_eq!(value(&objects, 13), Err(bad), "an Object has no Value");
    assert_eq!(value(&NodeId::ns0(61), 2), Ok(Variant::Int32(8)), "FolderType is an ObjectType");
    assert_eq!(value(&NodeId::ns0(61), 8), Ok(Variant::Boolean(false)));
    let base_variable = NodeId::ns0(63);
    assert_eq!(value(&base_variable, 2), Ok(Variant::Int32(16)), "BaseDataVariableType is a VariableType");
    assert_eq!(value(&base_variable, 15), Ok(Variant::Int32(-2)), "any value rank");
    assert_eq!(value(&base_variable, 14), nodeid(NodeId::ns0(24)), "BaseDataType");
    assert_eq!(value(&NodeId::ns0(24), 2), Ok(Variant::Int32(64)), "a DataType");
    assert_eq!(value(&NodeId::ns0(24), 8), Ok(Variant::Boolean(true)), "BaseDataType is abstract");
    assert_eq!(value(&NodeId::ns0(11), 8), Ok(Variant::Boolean(false)), "Double is not");
    let references = NodeId::ns0(31);
    assert_eq!(value(&references, 2), Ok(Variant::Int32(32)), "a ReferenceType");
    assert_eq!(value(&references, 8), Ok(Variant::Boolean(true)));
    assert_eq!(value(&references, 9), Ok(Variant::Boolean(true)), "References is symmetric");
    let organizes = NodeId::ns0(ids::ORGANIZES);
    assert_eq!(value(&organizes, 9), Ok(Variant::Boolean(false)));
    let Ok(Variant::LocalizedText(t)) = value(&organizes, 10) else { panic!("InverseName") };
    assert_eq!(t.text.as_deref(), Some("OrganizedBy"));

    // A read-only session sees the write bit cleared in UserAccessLevel only.
    let (addr, _) = start(&dir, Setup { anonymous: Access::ReadOnly, ..Setup::default() });
    let mut c = session(&addr, "reader");
    assert_eq!(read_attr(&mut c, &sp, 17).value, Some(Variant::Byte(3)));
    assert_eq!(read_attr(&mut c, &sp, 18).value, Some(Variant::Byte(1)));
}

#[test]
fn numeric_ranges() {
    assert_eq!(parse_range("3"), Ok((3, 3)));
    assert_eq!(parse_range("1:2"), Ok((1, 2)));
    for bad in ["", "2:1", "1:1", "a", "-1", "1:", ":2", "1:2:3", " 1", "0:1,x"] {
        assert_eq!(parse_range(bad), Err(true), "{bad:?} is not a range");
    }
    assert_eq!(parse_range("0:1,0:1"), Err(false), "valid, but scalars have one dimension at most");

    let hello = miniua::types::Variant::string("héllo");
    assert_eq!(apply_range(&hello, (1, 2)), Ok(miniua::types::Variant::string("él")), "characters, not bytes");
    assert_eq!(apply_range(&hello, (3, 99)), Ok(miniua::types::Variant::string("lo")), "clipped at the end");
    assert_eq!(apply_range(&hello, (5, 6)), Err(status::BAD_INDEX_RANGE_NO_DATA));
    assert_eq!(apply_range(&miniua::types::Variant::Double(1.0), (0, 0)), Err(status::BAD_INDEX_RANGE_NO_DATA));
    let new = miniua::types::Variant::string("ip");
    assert_eq!(splice_range(&hello, (1, 2), &new), Ok(miniua::types::Variant::string("hiplo")));
    assert_eq!(splice_range(&hello, (1, 3), &new), Err(status::BAD_INDEX_RANGE_INVALID), "lengths differ");
    assert_eq!(splice_range(&hello, (4, 5), &new), Err(status::BAD_INDEX_RANGE_NO_DATA), "past the end");
    let bytes = miniua::types::Variant::ByteString(Some(vec![1, 2, 3].into()));
    assert_eq!(splice_range(&hello, (0, 1), &bytes), Err(status::BAD_TYPE_MISMATCH));
}

#[test]
fn index_ranges_over_the_network() {
    let dir = temp_config("ranges");
    let (addr, _) = start(&dir, Setup::default());
    let mut c = session(&addr, "ranges");
    let msg = demo("Message");
    assert_eq!(c.write(&[(msg.clone(), Variant::string("héllo"))]).unwrap(), [status::GOOD]);
    assert_eq!(read_range(&mut c, &msg, "1:3").value, Some(Variant::string("éll")));
    assert_eq!(read_range(&mut c, &msg, "4:10").value, Some(Variant::string("o")));
    assert_eq!(read_range(&mut c, &msg, "5").status, Some(status::BAD_INDEX_RANGE_NO_DATA));
    assert_eq!(read_range(&mut c, &msg, "3:1").status, Some(status::BAD_INDEX_RANGE_INVALID));
    assert_eq!(read_range(&mut c, &demo("Setpoint"), "0").status, Some(status::BAD_INDEX_RANGE_NO_DATA));
    let dv = read_range(&mut c, &msg, "0");
    assert!(dv.source_timestamp.is_some(), "the value's timestamps come with the range");

    // Static arrays of namespace 0 too.
    let ns = NodeId::ns0(ids::SERVER_NAMESPACE_ARRAY);
    let Some(Variant::Array(a)) = read_range(&mut c, &ns, "2").value else { panic!("an array") };
    assert_eq!(a.items, [Variant::string("urn:miniua:demo")]);
    let Some(Variant::Array(a)) = read_range(&mut c, &ns, "0:1").value else { panic!("an array") };
    assert_eq!(a.items.len(), 2);

    let w = c
        .write_ranges(&[
            (msg.clone(), Some("1:2"), Variant::string("ip")),
            (msg.clone(), Some("1:2"), Variant::string("x")),
            (msg.clone(), Some("9:10"), Variant::string("ab")),
            (msg.clone(), Some("1:2"), Variant::Int32(1)),
            (demo("Setpoint"), Some("0"), Variant::Double(1.0)),
            (msg.clone(), Some("2:1"), Variant::string("ab")),
        ])
        .unwrap();
    assert_eq!(
        w,
        [
            status::GOOD,
            status::BAD_INDEX_RANGE_INVALID,
            status::BAD_INDEX_RANGE_NO_DATA,
            status::BAD_TYPE_MISMATCH,
            status::BAD_INDEX_RANGE_NO_DATA,
            status::BAD_INDEX_RANGE_INVALID,
        ]
    );
    assert_eq!(read_attr(&mut c, &msg, 13).value, Some(Variant::string("hiplo")));
}

#[test]
fn write_rules() {
    let dir = temp_config("write");
    let (addr, _) = start(&dir, Setup::default());
    let mut c = session(&addr, "write");
    let sp = demo("Setpoint");
    let array = Variant::Array(Box::new(VariantArray { type_id: 11, items: vec![Variant::Double(1.0)], dims: None }));
    let res = c
        .write(&[
            (sp.clone(), Variant::Double(42.0)),
            (sp.clone(), Variant::Int32(42)),
            (sp.clone(), array),
            (demo("Message"), Variant::String(None)),
            (demo("SerialNumber"), Variant::string("x")),
            (NodeId::ns0(ids::OBJECTS_FOLDER), Variant::Int32(1)),
            (NodeId::ns0(ids::SERVER_NAMESPACE_ARRAY), Variant::string("x")),
            (NodeId::Numeric(2, 999), Variant::Int32(1)),
        ])
        .unwrap();
    assert_eq!(
        res,
        [
            status::GOOD,
            status::BAD_TYPE_MISMATCH,
            status::BAD_TYPE_MISMATCH,
            status::BAD_TYPE_MISMATCH,
            status::BAD_NOT_WRITABLE,
            status::BAD_ATTRIBUTE_ID_INVALID,
            status::BAD_NOT_WRITABLE,
            status::BAD_NODE_ID_UNKNOWN,
        ]
    );

    let uncertain = 0x4000_0000;
    let stamped = DataValue {
        value: Some(Variant::Double(7.0)),
        status: Some(uncertain),
        source_timestamp: Some(133_000_000_000_000_000),
        ..Default::default()
    };
    let with_server_ts = DataValue { server_timestamp: Some(1), ..DataValue::value(Variant::Double(1.0)) };
    let res = write_raw(
        &mut c,
        &[
            (sp.clone(), 13, None, stamped),
            (sp.clone(), 4, None, DataValue::value(Variant::string("name"))),
            (sp.clone(), 0, None, DataValue::value(Variant::Double(1.0))),
            (sp.clone(), 13, None, with_server_ts),
        ],
    );
    assert_eq!(
        res,
        [status::GOOD, status::BAD_NOT_WRITABLE, status::BAD_ATTRIBUTE_ID_INVALID, status::BAD_WRITE_NOT_SUPPORTED]
    );
    let dv = read_raw(&mut c, 0.0, 2, &[(sp.clone(), 13, None, None)]).unwrap().remove(0);
    assert_eq!(dv.value, Some(Variant::Double(7.0)));
    assert_eq!(dv.status, Some(uncertain), "the written status is kept");
    assert_eq!(dv.source_timestamp, Some(133_000_000_000_000_000), "and the source timestamp");
    assert!(dv.server_timestamp.unwrap() > 133_000_000_000_000_000, "the server stamps its own time");

    let (addr, _) = start(&dir, Setup { anonymous: Access::ReadOnly, ..Setup::default() });
    let mut c = session(&addr, "reader");
    assert_eq!(c.write(&[(sp, Variant::Double(1.0))]).unwrap(), [status::BAD_USER_ACCESS_DENIED]);
}

#[test]
fn browse_filters_and_masks() {
    let dir = temp_config("browse");
    let (addr, _) = start(&dir, Setup::default());
    let mut c = session(&addr, "browse");
    let objects = NodeId::ns0(ids::OBJECTS_FOLDER);
    let hierarchical = NodeId::ns0(ids::HIERARCHICAL_REFERENCES);
    let sp = demo("Setpoint");

    let res = browse_raw(&mut c, &NodeId::NULL, 0, &[children(objects.clone())]).unwrap();
    let (code, cp, refs) = &res[0];
    assert_eq!((*code, cp.is_none()), (status::GOOD, true));
    let server = refs.iter().find(|r| r.target == NodeId::ns0(ids::SERVER)).expect("Objects organizes Server");
    assert_eq!(server.ref_type, NodeId::ns0(ids::ORGANIZES));
    assert!(server.forward);
    assert_eq!(server.name, QualifiedName { ns: 0, name: "Server".into() });
    assert_eq!(server.display.as_deref(), Some("Server"));
    assert_eq!(server.class, 1);
    assert_eq!(server.type_def, NodeId::ns0(2004), "ServerType");
    assert!(targets(refs).contains(&folder("Demo")));

    // Result mask 0: only the target.
    let res = browse_raw(&mut c, &NodeId::NULL, 0, &[(objects.clone(), 0, hierarchical.clone(), true, 0, 0)]).unwrap();
    let server = res[0].2.iter().find(|r| r.target == NodeId::ns0(ids::SERVER)).unwrap();
    assert_eq!((&server.ref_type, server.forward, server.class), (&NodeId::NULL, false, 0));
    assert_eq!((server.name.name.as_ref(), server.display.as_deref()), ("", None));
    assert_eq!(server.type_def, NodeId::NULL);

    // Filters: node class, reference type with and without subtypes, direction.
    let items = [
        (objects.clone(), 0, hierarchical.clone(), true, 2, 0x3F), // Variables only
        (objects.clone(), 0, hierarchical.clone(), false, 0, 0x3F), // HierarchicalReferences itself
        (sp.clone(), 1, NodeId::NULL, true, 0, 0x3F),              // inverse, any type
        (sp.clone(), 0, NodeId::ns0(ids::HAS_TYPE_DEFINITION), false, 0, 0x3F),
        (sp.clone(), 2, NodeId::NULL, true, 0, 0x3F), // both directions
    ];
    let res = browse_raw(&mut c, &NodeId::NULL, 0, &items).unwrap();
    assert!(res.iter().all(|r| r.0 == status::GOOD));
    assert!(res[0].2.is_empty(), "Objects organizes no variable");
    assert!(res[1].2.is_empty(), "HierarchicalReferences is abstract: no reference has exactly that type");
    assert!(res[2].2.iter().all(|r| !r.forward));
    assert!(targets(&res[2].2).contains(&folder("Demo/Process")), "the group has the variable");
    assert_eq!(targets(&res[3].2), [NodeId::ns0(2368)], "AnalogItemType");
    assert_eq!(
        res[4].2.len(),
        res[2].2.len()
            + browse_raw(&mut c, &NodeId::NULL, 0, &[(sp.clone(), 0, NodeId::NULL, true, 0, 0)]).unwrap()[0].2.len()
    );

    // Errors per item, and for the whole request.
    let items = [
        (NodeId::Numeric(2, 999), 0, hierarchical.clone(), true, 0, 0x3F),
        (objects.clone(), 3, hierarchical.clone(), true, 0, 0x3F),
        (objects.clone(), 0, NodeId::Numeric(2, 1), true, 0, 0x3F),
    ];
    let codes: Vec<u32> = browse_raw(&mut c, &NodeId::NULL, 0, &items).unwrap().iter().map(|r| r.0).collect();
    assert_eq!(
        codes,
        [status::BAD_NODE_ID_UNKNOWN, status::BAD_BROWSE_DIRECTION_INVALID, status::BAD_REFERENCE_TYPE_ID_INVALID]
    );
    let view = browse_raw(&mut c, &NodeId::Numeric(2, 5), 0, &[children(objects)]);
    assert_eq!(view.err(), Some(status::BAD_VIEW_ID_UNKNOWN));
}

#[test]
fn continuation_points() {
    let dir = temp_config("cps");
    let limits = Limits { max_browse_continuation_points: 2, max_references_per_browse: 3, ..Limits::default() };
    let (addr, store) = start(&dir, Setup { limits, ..Setup::default() });
    let mut c = session(&addr, "cps");
    let objects = NodeId::ns0(ids::OBJECTS_FOLDER);

    // One reference at a time, then the rest by BrowseNext.
    let res = browse_raw(&mut c, &NodeId::NULL, 1, &[children(objects.clone())]).unwrap();
    let (_, mut cp, mut refs) = res.into_iter().next().unwrap();
    assert_eq!(refs.len(), 1);
    let mut rounds = 0;
    while let Some(p) = cp {
        let (code, next, more) = browse_next_raw(&mut c, false, &[&p]).unwrap().remove(0);
        assert_eq!(code, status::GOOD);
        assert!(more.len() == 1, "the maximum of the Browse holds for BrowseNext");
        refs.extend(more);
        cp = next;
        rounds += 1;
    }
    assert!(rounds >= 1);
    let mut all = targets(&refs);
    // Asking for everything: the server's own maximum (3) applies.
    let (_, cp, first) = browse_raw(&mut c, &NodeId::NULL, 0, &[children(objects.clone())]).unwrap().remove(0);
    assert_eq!(first.len(), 3.min(all.len()));
    let mut again = targets(&first);
    let mut cp = cp;
    while let Some(p) = cp {
        let (_, next, more) = browse_next_raw(&mut c, false, &[&p]).unwrap().remove(0);
        again.extend(targets(&more));
        cp = next;
    }
    all.sort_by_key(|n| n.to_string());
    again.sort_by_key(|n| n.to_string());
    assert_eq!(all, again);

    // At most two at a time per session; a used or released point is gone.
    let server = NodeId::ns0(ids::SERVER);
    let three = [children(server.clone()), children(server.clone()), children(server)];
    let res = browse_raw(&mut c, &NodeId::NULL, 1, &three).unwrap();
    assert_eq!(res.iter().map(|r| r.0).collect::<Vec<_>>()[2], status::BAD_NO_CONTINUATION_POINTS);
    let (a, b) = (res[0].1.clone().unwrap(), res[1].1.clone().unwrap());
    let mut other = session(&addr, "other");
    let other = browse_next_raw(&mut other, false, &[&a]).unwrap().remove(0).0;
    assert_eq!(other, status::BAD_CONTINUATION_POINT_INVALID, "continuation points belong to their session");
    let released = browse_next_raw(&mut c, true, &[&a, &b]).unwrap();
    assert!(released.iter().all(|r| r.0 == status::GOOD && r.2.is_empty() && r.1.is_none()));
    let gone = browse_next_raw(&mut c, false, &[&a, b"nonsense"]).unwrap();
    assert!(gone.iter().all(|r| r.0 == status::BAD_CONTINUATION_POINT_INVALID));

    // A continuation point keeps the address space it started on.
    let demo_folder = folder("Demo");
    let (_, cp, first) = browse_raw(&mut c, &NodeId::NULL, 1, &[children(demo_folder.clone())]).unwrap().remove(0);
    assert_eq!(targets(&first), [folder("Demo/Process")]);
    // Git may check the file out with CRLF line ends (Windows).
    let text = std::fs::read_to_string(dir.join("demo.json")).unwrap().replace("\r\n", "\n");
    let start = text.find(",\n    {\n      \"Name\": \"Line\"").expect("the Line group");
    let end = text.rfind("]\n}").unwrap();
    std::fs::write(dir.join("demo.json"), format!("{}\n  {}", &text[..start], &text[end..])).unwrap();
    store.reload().unwrap();
    let (_, _, now) = browse_raw(&mut c, &NodeId::NULL, 0, &[children(demo_folder)]).unwrap().remove(0);
    assert_eq!(targets(&now), [folder("Demo/Process")], "the Line group is gone");
    let (_, _, rest) = browse_next_raw(&mut c, false, &[&cp.unwrap()]).unwrap().remove(0);
    assert_eq!(targets(&rest), [folder("Demo/Line")], "but not for the Browse in progress");
}

#[test]
fn translate_browse_paths() {
    let dir = temp_config("translate");
    let (addr, _) = start(&dir, Setup::default());
    let mut c = session(&addr, "translate");
    let hierarchical = NodeId::ns0(ids::HIERARCHICAL_REFERENCES);
    let objects = NodeId::ns0(ids::OBJECTS_FOLDER);
    // (start node, [(reference type, inverse, subtypes, namespace, browse name)])
    type Path<'a> = (NodeId, Vec<(NodeId, bool, bool, u16, &'a str)>);
    let fwd = |ns: u16, name: &'static str| (NodeId::NULL, false, true, ns, name);
    let paths: Vec<Path> = vec![
        (
            objects.clone(),
            vec![
                (hierarchical.clone(), false, true, 0, "Server"),
                (hierarchical.clone(), false, true, 0, "ServerStatus"),
                (hierarchical.clone(), false, true, 0, "State"),
            ],
        ),
        (objects.clone(), vec![fwd(2, "Demo"), fwd(2, "Line"), fwd(2, "Speed")]),
        (SPEED, vec![(hierarchical.clone(), true, true, 2, "Line")]),
        (objects.clone(), vec![(NodeId::ns0(47), false, false, 0, "Server")]), // HasComponent: Objects organizes Server
        (objects.clone(), vec![(NodeId::ns0(ids::ORGANIZES), false, false, 0, "Server")]),
        (objects.clone(), vec![fwd(0, "Nope")]),
        (objects.clone(), vec![fwd(2, "Server")]), // right name, wrong namespace
        (NodeId::Numeric(9, 9), vec![fwd(0, "Server")]),
        (objects.clone(), vec![]),
        (objects.clone(), vec![fwd(0, "")]),
        (objects, vec![(NodeId::Numeric(2, 1), false, true, 0, "Server")]),
    ];
    let (ty, body) = c
        .call(ids::TRANSLATE_BROWSE_PATHS_REQUEST, |w| {
            w.i32(paths.len() as i32);
            for (start, elements) in &paths {
                w.node_id(start);
                w.i32(elements.len() as i32);
                for (rt, inverse, subtypes, ns, name) in elements {
                    w.node_id(rt);
                    w.bool(*inverse);
                    w.bool(*subtypes);
                    w.qualified_name(&QualifiedName { ns: *ns, name: (*name).into() });
                }
            }
        })
        .unwrap();
    assert_eq!(ty, ids::TRANSLATE_BROWSE_PATHS_RESPONSE);
    let mut r = Reader::new(body);
    assert_eq!(skip_response_header(&mut r).unwrap(), status::GOOD);
    let results = r
        .array(8, |r| {
            let code = r.u32()?;
            let targets = r.array(8, |r| {
                let id = r.expanded_node_id()?.node_id;
                assert_eq!(r.u32()?, u32::MAX, "remaining path index: the whole path matched");
                Ok(id)
            })?;
            Ok((code, targets))
        })
        .unwrap();
    let good = |id: NodeId| (status::GOOD, vec![id]);
    let none = |code: u32| (code, vec![]);
    assert_eq!(
        results,
        [
            good(NodeId::ns0(ids::SERVER_SERVER_STATUS_STATE)),
            good(SPEED),
            good(folder("Demo/Line")),
            none(status::BAD_NO_MATCH),
            good(NodeId::ns0(ids::SERVER)),
            none(status::BAD_NO_MATCH),
            none(status::BAD_NO_MATCH),
            none(status::BAD_NODE_ID_UNKNOWN),
            none(status::BAD_NOTHING_TO_DO),
            none(status::BAD_BROWSE_NAME_INVALID),
            none(status::BAD_REFERENCE_TYPE_ID_INVALID),
        ]
    );
}

#[test]
fn register_and_unregister_nodes() {
    let dir = temp_config("register");
    let (addr, _) = start(&dir, Setup::default());
    let mut c = session(&addr, "register");
    let nodes = [demo("Setpoint"), SPEED];
    let (ty, body) = c
        .call(ids::REGISTER_NODES_REQUEST, |w| {
            w.i32(2);
            nodes.iter().for_each(|n| w.node_id(n));
        })
        .unwrap();
    assert_eq!(ty, ids::REGISTER_NODES_RESPONSE);
    let mut r = Reader::new(body);
    skip_response_header(&mut r).unwrap();
    let registered = r.array(2, |r| r.node_id()).unwrap();
    assert_eq!(registered, nodes, "the same ids: they are already as fast as they can be");
    assert_eq!(c.read(&[(registered[1].clone(), 13)]).unwrap()[0].value, Some(Variant::Double(0.0)));
    let (ty, _) = c
        .call(ids::UNREGISTER_NODES_REQUEST, |w| {
            w.i32(2);
            registered.iter().for_each(|n| w.node_id(n));
        })
        .unwrap();
    assert_eq!(ty, ids::UNREGISTER_NODES_RESPONSE);
    let (ty, body) = c.call(ids::REGISTER_NODES_REQUEST, |w| w.i32(0)).unwrap();
    assert_eq!((ty, service_result(body)), (ids::SERVICE_FAULT, status::BAD_NOTHING_TO_DO));
}

#[test]
fn discovery_filters() {
    let dir = temp_config("discovery");
    let (addr, _) = start(&dir, Setup::default());
    let mut c = Client::connect(&addr, &format!("opc.tcp://{addr}")).unwrap();
    let mut call = |service: u32, filter: &[&str]| {
        let (ty, body) = c
            .call(service, |w| {
                w.string("opc.tcp://x");
                w.null_array(); // localeIds
                w.i32(filter.len() as i32);
                filter.iter().for_each(|s| w.string(s));
            })
            .unwrap();
        let mut r = Reader::new(body);
        assert_eq!(skip_response_header(&mut r).unwrap(), status::GOOD, "{ty}");
        let n = r.i32().unwrap();
        let first = if n > 0 { r.str().unwrap().map(str::to_string) } else { None };
        (n, first)
    };
    let binary = "http://opcfoundation.org/UA-Profile/Transport/uatcp-uasc-uabinary";
    let (all, url) = call(ids::GET_ENDPOINTS_REQUEST, &[]);
    assert!(all > 0);
    assert!(url.unwrap().starts_with("opc.tcp://"), "an EndpointDescription starts with the endpoint URL");
    assert_eq!(call(ids::GET_ENDPOINTS_REQUEST, &[binary]).0, all, "every endpoint here is UA TCP");
    assert_eq!(call(ids::GET_ENDPOINTS_REQUEST, &["http://example.com/none"]).0, 0);

    assert_eq!(call(ids::FIND_SERVERS_REQUEST, &[]), (1, Some(APP_URI.to_string())));
    assert_eq!(call(ids::FIND_SERVERS_REQUEST, &[APP_URI]), (1, Some(APP_URI.to_string())));
    assert_eq!(call(ids::FIND_SERVERS_REQUEST, &["urn:someone:else"]), (0, None));
}

/// TotalRequestCount (total, errors), then ReadCount (total, errors) and
/// BrowseCount, from SessionDiagnosticsArray for the session named `name`.
fn counters(c: &mut Client, name: &str) -> [u32; 5] {
    let Some(Variant::Array(a)) = read_attr(c, &NodeId::ns0(3707), 13).value else { panic!("SessionDiagnosticsArray") };
    for x in a.items {
        let Variant::ExtensionObject(x) = x else { panic!("not a structure") };
        let mut r = Reader::new(&x.body);
        r.node_id().unwrap();
        if r.str().unwrap() != Some(name) {
            continue;
        }
        // ClientDescription (ApplicationDescription).
        r.str().unwrap();
        r.str().unwrap();
        r.localized_text().unwrap();
        r.i32().unwrap();
        r.str().unwrap();
        r.str().unwrap();
        r.skip_string_array().unwrap();
        r.str().unwrap(); // ServerUri
        r.str().unwrap(); // EndpointUrl
        r.skip_string_array().unwrap(); // LocaleIds
        r.f64().unwrap(); // ActualSessionTimeout
        r.u32().unwrap(); // MaxResponseMessageSize
        r.i64().unwrap(); // ClientConnectionTime
        r.i64().unwrap(); // ClientLastContactTime
        r.u32().unwrap(); // CurrentSubscriptionsCount
        r.u32().unwrap(); // CurrentMonitoredItemsCount
        r.u32().unwrap(); // CurrentPublishRequestsInQueue
        let total = [r.u32().unwrap(), r.u32().unwrap()];
        r.u32().unwrap(); // UnauthorizedRequestCount
        let mut services = Vec::new();
        while let Ok(v) = r.u32() {
            services.push(v);
        }
        let browse = miniua::diagnostics::service_slot(ids::BROWSE_REQUEST).unwrap();
        return [total[0], total[1], services[0], services[1], services[2 * browse]];
    }
    panic!("no session named {name}");
}

#[test]
fn per_session_request_counters() {
    let dir = temp_config("counters");
    let (addr, _) = start(&dir, Setup { session_diagnostics: true, ..Setup::default() });
    let mut c = session(&addr, "counted");
    let mut other = session(&addr, "other");
    let before = counters(&mut c, "counted");
    for _ in 0..3 {
        c.read(&[(SPEED, 13)]).unwrap();
    }
    assert_eq!(read_raw(&mut c, 0.0, 0, &[]), Err(status::BAD_NOTHING_TO_DO));
    browse_raw(&mut c, &NodeId::NULL, 0, &[children(NodeId::ns0(ids::OBJECTS_FOLDER))]).unwrap();
    other.read(&[(SPEED, 13)]).unwrap();
    let after = counters(&mut c, "counted");
    let delta: Vec<u32> = after.iter().zip(before).map(|(a, b)| a - b).collect();
    // The first diagnostics Read, three Reads, a failed Read, a Browse; nothing from the other session.
    assert_eq!(delta, [6, 1, 5, 1, 1], "total, total errors, Read, Read errors, Browse");

    // Off by default: nothing is counted.
    let (addr, _) = start(&dir, Setup::default());
    let mut c = session(&addr, "quiet");
    c.read(&[(SPEED, 13)]).unwrap();
    assert_eq!(read_attr(&mut c, &NodeId::ns0(2294), 13).value, Some(Variant::Boolean(false)), "EnabledFlag");
}
