//! Step 7: the address space and the View services, Browse and BrowseNext.

use fastua::client::{service_result, skip_response_header, Client};
use fastua::codec::Reader;
use fastua::types::NodeId;
use miniua::server::{Config, Server};
use std::net::TcpListener;

fn start() -> String {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap().to_string();
    let server = Server::new(Config::new(&format!("opc.tcp://{addr}")));
    std::thread::spawn(move || server.serve(listener));
    addr
}

fn session(addr: &str) -> Client {
    let mut c = Client::connect(addr, &format!("opc.tcp://{addr}")).unwrap();
    c.create_session("browse").unwrap();
    c
}

fn demo(name: &str) -> NodeId {
    NodeId::String(1, format!("Demo.{name}").into())
}

const OBJECTS: u32 = 85;
const SERVER: u32 = 2253;
const ORGANIZES: u32 = 35;
const HAS_CHILD: u32 = 34;
const HAS_COMPONENT: u32 = 47;
const HIERARCHICAL: u32 = 33;
const BAD_NODE_ID_UNKNOWN: u32 = 0x8034_0000;
const BAD_SESSION_NOT_ACTIVATED: u32 = 0x8027_0000;
const BAD_CONTINUATION_POINT_INVALID: u32 = 0x804A_0000;
const BAD_BROWSE_DIRECTION_INVALID: u32 = 0x804D_0000;
const BAD_NOTHING_TO_DO: u32 = 0x800F_0000;

/// One ReferenceDescription, every field.
#[derive(Debug, Clone, PartialEq)]
struct Ref {
    type_id: NodeId,
    forward: bool,
    target: NodeId,
    name: (u16, String),
    display: String,
    class: u32,
    type_def: NodeId,
}

/// Browse of one node with every option: (status, continuation point, references).
fn browse(
    c: &mut Client,
    node: &NodeId,
    direction: u32,
    ref_type: u32,
    subtypes: bool,
    class_mask: u32,
    result_mask: u32,
) -> (u32, Option<Vec<u8>>, Vec<Ref>) {
    let (ty, body) = c
        .call(527, |w| {
            w.node_id(&NodeId::NULL);
            w.i64(0);
            w.u32(0);
            w.u32(0);
            w.i32(1);
            w.node_id(node);
            w.u32(direction);
            w.node_id(&NodeId::ns0(ref_type));
            w.bool(subtypes);
            w.u32(class_mask);
            w.u32(result_mask);
        })
        .unwrap();
    assert_eq!(ty, 530, "BrowseResponse, got 0x{:08X}", service_result(body));
    let mut r = Reader::new(body);
    skip_response_header(&mut r).unwrap();
    assert_eq!(r.i32().unwrap(), 1);
    let status = r.u32().unwrap();
    let cp = r.bytes().unwrap().map(<[u8]>::to_vec);
    let refs = r
        .array(1, |r| {
            Ok(Ref {
                type_id: r.node_id()?,
                forward: r.bool()?,
                target: r.expanded_node_id()?.node_id,
                name: {
                    let q = r.qualified_name()?;
                    (q.ns, q.name.to_string())
                },
                display: r.localized_text()?.text.map(String::from).unwrap_or_default(),
                class: r.u32()?,
                type_def: r.expanded_node_id()?.node_id,
            })
        })
        .unwrap();
    assert_eq!(r.i32().unwrap_or(0), 0, "diagnostic infos");
    (status, cp, refs)
}

fn targets(refs: &[Ref]) -> Vec<NodeId> {
    refs.iter().map(|r| r.target.clone()).collect()
}

#[test]
fn root_objects_and_demo() {
    let addr = start();
    let mut c = session(&addr);
    let (st, cp, root) = c.browse(&NodeId::ns0(84), 0).unwrap();
    assert_eq!((st, cp), (0, None));
    for id in [85, 86, 87] {
        assert!(root.contains(&NodeId::ns0(id)), "Root organizes {id}");
    }
    let (_, _, objects) = c.browse(&NodeId::ns0(OBJECTS), 0).unwrap();
    assert!(objects.contains(&NodeId::ns0(SERVER)));
    assert!(objects.contains(&NodeId::String(1, "Demo".into())));
    let (_, _, vars) = c.browse(&NodeId::String(1, "Demo".into()), 0).unwrap();
    for name in ["Setpoint", "Count", "Message", "Temperatures", "SerialNumber"] {
        assert!(vars.contains(&demo(name)), "Demo has {name}");
    }
    let (_, _, server) = c.browse(&NodeId::ns0(SERVER), 0).unwrap();
    for id in [2254, 2255, 2256] {
        assert!(server.contains(&NodeId::ns0(id)), "Server has {id}");
    }
}

#[test]
fn reference_descriptions_are_complete() {
    let addr = start();
    let mut c = session(&addr);
    let (_, _, refs) = browse(&mut c, &NodeId::ns0(OBJECTS), 0, HIERARCHICAL, true, 0, 0x3F);
    let demo_ref = refs.iter().find(|r| r.target == NodeId::String(1, "Demo".into())).unwrap();
    assert_eq!(demo_ref.type_id, NodeId::ns0(ORGANIZES));
    assert!(demo_ref.forward);
    assert_eq!(demo_ref.name, (1, "Demo".to_string()));
    assert_eq!(demo_ref.display, "Demo");
    assert_eq!(demo_ref.class, 1, "Object");
    assert_eq!(demo_ref.type_def, NodeId::ns0(61), "FolderType");

    let (_, _, refs) = browse(&mut c, &NodeId::String(1, "Demo".into()), 0, HIERARCHICAL, true, 0, 0x3F);
    let sp = refs.iter().find(|r| r.target == demo("Setpoint")).unwrap();
    assert_eq!(sp.type_id, NodeId::ns0(HAS_COMPONENT));
    assert_eq!(sp.class, 2, "Variable");
    assert_eq!(sp.type_def, NodeId::ns0(63), "BaseDataVariableType");

    // Result mask 0: only the target is filled in.
    let (_, _, bare) = browse(&mut c, &NodeId::ns0(OBJECTS), 0, HIERARCHICAL, true, 0, 0);
    assert_eq!(targets(&bare), targets(&refs_of(&mut c, OBJECTS)));
    for r in bare {
        assert_eq!((r.type_id, r.class, r.name.1.as_str(), r.type_def), (NodeId::NULL, 0, "", NodeId::NULL));
    }
}

fn refs_of(c: &mut Client, id: u32) -> Vec<Ref> {
    browse(c, &NodeId::ns0(id), 0, HIERARCHICAL, true, 0, 0x3F).2
}

#[test]
fn filters() {
    let addr = start();
    let mut c = session(&addr);
    let objects = NodeId::ns0(OBJECTS);
    let demo_folder = NodeId::String(1, "Demo".into());
    // Inverse: the parent of Setpoint.
    let (_, _, up) = browse(&mut c, &demo("Setpoint"), 1, HIERARCHICAL, true, 0, 0x3F);
    assert_eq!(targets(&up), vec![demo_folder.clone()]);
    assert!(!up[0].forward);
    // Both directions: the parent and HasTypeDefinition (non-hierarchical).
    let (_, _, all) = browse(&mut c, &demo("Setpoint"), 2, 0, false, 0, 0x3F);
    assert!(all.iter().any(|r| r.target == demo_folder && !r.forward));
    assert!(all.iter().any(|r| r.target == NodeId::ns0(63) && r.forward));
    // Exact type without subtypes: Organizes matches Organizes only.
    let (_, _, org) = browse(&mut c, &objects, 0, ORGANIZES, false, 0, 0x3F);
    assert!(targets(&org).contains(&NodeId::ns0(SERVER)));
    // HasChild without subtypes: nothing is exactly HasChild.
    let (_, _, none) = browse(&mut c, &demo_folder, 0, HAS_CHILD, false, 0, 0x3F);
    assert!(none.is_empty());
    // HasChild with subtypes: HasComponent is a HasChild (through Aggregates).
    let (_, _, children) = browse(&mut c, &demo_folder, 0, HAS_CHILD, true, 0, 0x3F);
    assert_eq!(children.len(), 5);
    // Node class mask: variables only, objects only.
    let (_, _, vars) = browse(&mut c, &demo_folder, 0, HIERARCHICAL, true, 2, 0x3F);
    assert_eq!(vars.len(), 5);
    let (_, _, objs) = browse(&mut c, &demo_folder, 0, HIERARCHICAL, true, 1, 0x3F);
    assert!(objs.is_empty());
    // Bad direction.
    let (st, _, _) = browse(&mut c, &objects, 3, HIERARCHICAL, true, 0, 0x3F);
    assert_eq!(st, BAD_BROWSE_DIRECTION_INVALID);
}

#[test]
fn unknown_node() {
    let addr = start();
    let mut c = session(&addr);
    let (st, cp, refs) = c.browse(&NodeId::Numeric(1, 999_999), 0).unwrap();
    assert_eq!(st, BAD_NODE_ID_UNKNOWN);
    assert_eq!(cp, None);
    assert!(refs.is_empty());
}

#[test]
fn continuation_points() {
    let addr = start();
    let mut c = session(&addr);
    let folder = NodeId::String(1, "Demo".into());
    let (st, cp, first) = c.browse(&folder, 2).unwrap();
    assert_eq!((st, first.len()), (0, 2));
    let cp = cp.expect("more references: a continuation point");
    let (st, cp, second) = c.browse_next(&cp).unwrap();
    assert_eq!((st, second.len()), (0, 2));
    let (st, cp2, third) = c.browse_next(&cp.unwrap()).unwrap();
    assert_eq!((st, third.len(), cp2), (0, 1, None));
    let mut all: Vec<_> = first.into_iter().chain(second).chain(third).collect();
    all.sort_by_key(|id| format!("{id:?}"));
    all.dedup();
    assert_eq!(all.len(), 5, "each reference exactly once");
}

#[test]
fn continuation_point_errors() {
    let addr = start();
    let mut c = session(&addr);
    let (st, _, refs) = c.browse_next(b"not a continuation point").unwrap();
    assert_eq!((st, refs.len()), (BAD_CONTINUATION_POINT_INVALID, 0));
    // A continuation point is used once.
    let (_, cp, _) = c.browse(&NodeId::String(1, "Demo".into()), 4).unwrap();
    let cp = cp.unwrap();
    c.browse_next(&cp).unwrap();
    let (st, _, _) = c.browse_next(&cp).unwrap();
    assert_eq!(st, BAD_CONTINUATION_POINT_INVALID);
    // Released: Good with no references, then gone.
    let (_, cp, _) = c.browse(&NodeId::String(1, "Demo".into()), 1).unwrap();
    let cp = cp.unwrap();
    let (ty, body) = c
        .call(533, |w| {
            w.bool(true);
            w.i32(1);
            w.bytes(Some(&cp));
        })
        .unwrap();
    assert_eq!(ty, 536);
    let mut r = Reader::new(body);
    skip_response_header(&mut r).unwrap();
    assert_eq!(r.i32().unwrap(), 1);
    assert_eq!(r.u32().unwrap(), 0);
    assert_eq!(c.browse_next(&cp).unwrap().0, BAD_CONTINUATION_POINT_INVALID);
}

#[test]
fn browse_needs_an_activated_session() {
    let addr = start();
    let mut c = Client::connect(&addr, &format!("opc.tcp://{addr}")).unwrap();
    // No session at all.
    let err = c.browse(&NodeId::ns0(OBJECTS), 0).unwrap_err();
    assert!(err.to_string().contains("80250000"), "{err}");
    // A session created but not activated.
    let (ty, body) = c
        .call(461, |w| {
            w.string("urn:test");
            w.str(None);
            w.text("t");
            w.u32(1);
            w.str(None);
            w.str(None);
            w.null_array();
            w.str(None);
            w.str(None);
            w.string("s");
            w.bytes(Some(&[1; 32]));
            w.bytes(None);
            w.f64(60_000.0);
            w.u32(0);
        })
        .unwrap();
    assert_eq!(ty, 464);
    let mut r = Reader::new(body);
    skip_response_header(&mut r).unwrap();
    r.node_id().unwrap();
    c.auth_token = r.node_id().unwrap();
    let (ty, body) = c
        .call(527, |w| {
            w.node_id(&NodeId::NULL);
            w.i64(0);
            w.u32(0);
            w.u32(0);
            w.i32(0);
        })
        .unwrap();
    assert_eq!((ty, service_result(body)), (397, BAD_SESSION_NOT_ACTIVATED));
}

#[test]
fn empty_browse_is_nothing_to_do() {
    let addr = start();
    let mut c = session(&addr);
    let (ty, body) = c
        .call(527, |w| {
            w.node_id(&NodeId::NULL);
            w.i64(0);
            w.u32(0);
            w.u32(0);
            w.i32(0);
        })
        .unwrap();
    assert_eq!((ty, service_result(body)), (397, BAD_NOTHING_TO_DO));
}
