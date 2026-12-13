//! Step 18: the configuration directory: namespace files parsed and checked,
//! their variables built into the address space, a store that rebuilds the
//! snapshot and keeps the values.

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

use miniua::address_space::*;
use miniua::config::*;
use miniua::reload::Store;
use miniua::types::*;
use std::path::{Path, PathBuf};
use std::sync::Arc;

const PRESS: &str = r#"{
  "Name": "Press", "Url": "opc.tcp://ignored:4840", "Namespace": "urn:press",
  "Subscriptions": [
    { "Name": "DATA", "Items": [
      { "Name": "Speed", "NodeId": "ns=7;i=1", "Type": "System.Double", "EURange": { "Low": 0, "High": 120 } },
      { "Name": "Count", "NodeId": "ns=7;i=2", "Type": "Int32" },
      { "Name": "Label", "NodeId": "s=Label", "Type": "string" },
      { "Name": "Locked", "NodeId": "i=3", "Type": "Boolean", "Writable": false },
      { "Name": "Gain", "NodeId": "i=4", "Type": "Single", "EURange": [-1, 1] } ] },
    { "Name": "STATE", "Items": [
      { "Name": "Mode", "NodeId": "i=10", "Type": "System.UInt16" } ] } ] }"#;

fn press() -> NamespaceConfig {
    parse_file(Path::new("press.json"), PRESS).unwrap()
}

/// A fresh directory under the system temp dir.
fn temp_dir(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("miniua-step18-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn one_item(uri: &str, item: &str) -> String {
    format!(r#"{{"Namespace":"{uri}","Subscriptions":[{{"Name":"G","Items":[{item}]}}]}}"#)
}

fn build_with(
    configs: &[NamespaceConfig],
    registry: &mut NamespaceRegistry,
    previous: Option<&AddressSpace>,
) -> AddressSpace {
    build(configs, registry, previous, Arc::new(ServerInfo::default()), 1).unwrap()
}

fn cell<'a>(space: &'a AddressSpace, id: &NodeId) -> &'a Arc<miniua::value::ValueCell> {
    match &space.get(id).unwrap_or_else(|| panic!("no node {id}")).kind {
        NodeKind::Variable { value: ValueSource::Cell(c), .. } => c,
        _ => panic!("{id} has no cell"),
    }
}

/// Forward references of `node` of type `ref_type`, as target NodeIds.
fn targets(space: &AddressSpace, node: &NodeId, ref_type: u32) -> Vec<NodeId> {
    let n = space.get(node).unwrap();
    n.refs.iter().filter(|r| r.forward && r.type_id == ref_type).map(|r| space.node(r.target).id.clone()).collect()
}

#[test]
fn type_names() {
    use builtin::*;
    for (name, id) in [
        ("System.Int16", INT16),
        ("Int16", INT16),
        ("int16", INT16),
        ("short", INT16),
        ("System.Boolean", BOOLEAN),
        ("bool", BOOLEAN),
        ("SByte", SBYTE),
        ("uint8", BYTE),
        ("UInt16", UINT16),
        ("int", INT32),
        ("UInt32", UINT32),
        ("long", INT64),
        ("ulong", UINT64),
        ("Single", FLOAT),
        ("float", FLOAT),
        ("Double", DOUBLE),
        (" String ", STRING),
        ("DateTime", DATETIME),
        ("Guid", GUID),
        ("byte[]", BYTESTRING),
        ("ByteString", BYTESTRING),
    ] {
        assert_eq!(parse_type(name), Some(id), "{name}");
    }
    assert_eq!(parse_type("Quux"), None);
    assert_eq!(parse_type("System.Decimal"), None);
}

#[test]
fn parses_a_namespace_file() {
    let ns = press();
    assert_eq!(ns.uri, "urn:press");
    assert_eq!(ns.name, "Press");
    assert_eq!(ns.source, Path::new("press.json"));
    assert_eq!(ns.groups.len(), 2);
    let data = &ns.groups[0];
    assert_eq!(data.name, "DATA");
    assert_eq!(data.items.len(), 5);
    let speed = &data.items[0];
    assert_eq!(speed.name, "Speed");
    assert_eq!(speed.node_id, NodeId::Numeric(0, 1), "the ns= part is dropped");
    assert_eq!(speed.data_type, builtin::DOUBLE);
    assert!(speed.writable, "Writable defaults to true");
    assert_eq!(speed.eu_range, Some((0.0, 120.0)));
    assert_eq!(data.items[1].eu_range, None);
    assert_eq!(data.items[2].node_id, NodeId::String(0, "Label".into()));
    assert!(!data.items[3].writable);
    assert_eq!(data.items[4].eu_range, Some((-1.0, 1.0)), "an EURange may be a pair");
    assert_eq!(ns.groups[1].items[0].data_type, builtin::UINT16);

    // Name defaults to the URI; "Groups" is accepted for "Subscriptions";
    // unknown keys are ignored.
    let minimal = r#"{"Namespace":" urn:m ","Comment":"x","Groups":[{"Name":"g","Items":[]}]}"#;
    let ns = parse_file(Path::new("m.json"), minimal).unwrap();
    assert_eq!(ns.uri, "urn:m", "the URI is trimmed");
    assert_eq!(ns.name, "urn:m");
    assert_eq!(ns.groups[0].name, "g");
    let empty = parse_file(Path::new("e.json"), r#"{"Namespace":"urn:e"}"#).unwrap();
    assert!(empty.groups.is_empty());
}

#[test]
fn errors_name_the_file_and_the_item() {
    let p = Path::new("dir/bad.json");
    let err = |text: &str| parse_file(p, text).unwrap_err();
    assert!(err("{").contains("bad.json"), "{}", err("{"));
    assert!(err(r#"{"Name":"x"}"#).contains("bad.json"), "Namespace is required");
    assert!(err(r#"{"Namespace":"  "}"#).contains("empty Namespace"));

    let e = err(&one_item("u", r#"{"Name":"Pump","NodeId":"i=1","Type":"Quux"}"#));
    assert!(e.contains("bad.json") && e.contains("Pump") && e.contains("unsupported type 'Quux'"), "{e}");
    let e = err(&one_item("u", r#"{"Name":"Pump","NodeId":"x=1","Type":"Double"}"#));
    assert!(e.contains("Pump"), "an invalid NodeId names the item: {e}");
    let e = err(&one_item("u", r#"{"Name":"R","NodeId":"i=1","Type":"Double","EURange":[5,1]}"#));
    assert!(e.contains("EURange"), "{e}");
    let e = err(&one_item("u", r#"{"Name":"T","NodeId":"i=1","Type":"String","EURange":[0,1]}"#));
    assert!(e.contains("numeric"), "{e}");
    let e = err(&one_item("u", r#"{"Name":"B","NodeId":"i=1","Type":"Boolean","EURange":[0,1]}"#));
    assert!(e.contains("numeric"), "Boolean is not an analog type: {e}");
}

#[test]
fn lists_json_files_recursively_in_order() {
    let dir = temp_dir("list");
    std::fs::create_dir_all(dir.join("b/c")).unwrap();
    for f in ["z.json", "a.JSON", "notes.txt", "b/m.json", "b/c/k.json", "b/readme"] {
        std::fs::write(dir.join(f), "{}").unwrap();
    }
    let files = list_files(&dir).unwrap();
    let names: Vec<String> =
        files.iter().map(|f| f.strip_prefix(&dir).unwrap().to_string_lossy().replace('\\', "/")).collect();
    assert_eq!(names, ["a.JSON", "b/c/k.json", "b/m.json", "z.json"]);
    assert!(list_files(&dir.join("missing")).is_err());
}

#[test]
fn load_dir_is_all_or_nothing() {
    let dir = temp_dir("load");
    std::fs::write(dir.join("press.json"), PRESS).unwrap();
    std::fs::create_dir_all(dir.join("line2")).unwrap();
    std::fs::write(dir.join("line2/oven.json"), one_item("urn:oven", r#"{"Name":"T","NodeId":"i=1","Type":"Double"}"#))
        .unwrap();
    let all = load_dir(&dir).unwrap();
    let uris: Vec<&str> = all.iter().map(|n| n.uri.as_str()).collect();
    assert_eq!(uris, ["urn:oven", "urn:press"], "sorted by path");

    // A second file with the same URI: the whole load fails.
    std::fs::write(dir.join("zz.json"), one_item("urn:press", r#"{"Name":"T","NodeId":"i=1","Type":"Double"}"#))
        .unwrap();
    let e = load_dir(&dir).unwrap_err();
    assert!(e.contains("urn:press") && e.contains("twice"), "{e}");
    std::fs::remove_file(dir.join("zz.json")).unwrap();

    // One broken file: the whole load fails, naming it.
    std::fs::write(dir.join("broken.json"), "{ not json").unwrap();
    let e = load_dir(&dir).unwrap_err();
    assert!(e.contains("broken.json"), "{e}");
}

/// The course's configuration directory, `config/` at the root of your
/// crate (a copy of `course/scratch/fast/config`).
#[test]
fn course_configuration_loads() {
    let dir = Path::new(crate_dir!()).join("config");
    let all = load_dir(&dir).unwrap();
    assert_eq!(all.len(), 1);
    assert_eq!(all[0].uri, "urn:miniua:demo");
    let items: Vec<&str> = all[0].groups.iter().flat_map(|g| &g.items).map(|i| i.name.as_str()).collect();
    assert_eq!(items, ["Setpoint", "Count", "Message", "SerialNumber", "Speed", "Pieces", "Running"]);
    let store = Store::open(&dir, ServerInfo::default()).unwrap();
    let space = store.load();
    let setpoint = space.get(&NodeId::String(2, "Demo.Setpoint".into())).unwrap();
    assert_eq!(setpoint.eu_range(&space), Some((0.0, 100.0)));
}

#[test]
fn configured_nodes_in_the_address_space() {
    let mut reg = NamespaceRegistry::new("urn:test:step18");
    let space = build_with(&[press()], &mut reg, None);
    // Index 0 and 1 are taken: the first file gets 2, whatever its NodeIds said.
    assert_eq!(space.namespaces.len(), 3);
    assert_eq!(&*space.namespaces[2], "urn:press");
    let ns = 2;
    let speed = NodeId::Numeric(ns, 1);
    assert!(space.get(&NodeId::Numeric(7, 1)).is_none());

    // Objects organises a folder per file, which organises a folder per group.
    let objects = NodeId::ns0(ids::OBJECTS_FOLDER);
    let file_folder = targets(&space, &objects, ids::ORGANIZES)
        .into_iter()
        .find(|id| space.get(id).unwrap().browse_name.name.as_ref() == "Press")
        .expect("a folder named after the file under Objects");
    assert_eq!(file_folder.namespace(), ns);
    assert_eq!(targets(&space, &file_folder, ids::HAS_TYPE_DEFINITION), vec![NodeId::ns0(ids::FOLDER_TYPE)]);
    let groups = targets(&space, &file_folder, ids::ORGANIZES);
    let names: Vec<_> = groups.iter().map(|g| space.get(g).unwrap().browse_name.name.to_string()).collect();
    assert_eq!(names, ["DATA", "STATE"]);
    let data_vars = targets(&space, &groups[0], ids::HAS_COMPONENT);
    assert_eq!(
        data_vars,
        [
            NodeId::Numeric(ns, 1),
            NodeId::Numeric(ns, 2),
            NodeId::String(ns, "Label".into()),
            NodeId::Numeric(ns, 3),
            NodeId::Numeric(ns, 4)
        ]
    );

    // A variable: browse name in its namespace, data type, access level.
    let n = space.get(&speed).unwrap();
    assert_eq!(n.browse_name, QualifiedName { ns, name: "Speed".into() });
    assert_eq!(n.display_name, LocalizedText::new("Speed"));
    let NodeKind::Variable { data_type, value_rank, access, .. } = &n.kind else { panic!("Speed is not a variable") };
    assert_eq!(*data_type, NodeId::ns0(builtin::DOUBLE as u32));
    assert_eq!(*value_rank, -1);
    assert_eq!(access & (ACCESS_READ | ACCESS_WRITE), ACCESS_READ | ACCESS_WRITE);
    let NodeKind::Variable { access, .. } = &space.get(&NodeId::Numeric(ns, 3)).unwrap().kind else { panic!() };
    assert_eq!(access & ACCESS_WRITE, 0, "Writable: false");

    // EURange: an AnalogItem with an EURange property; the others are BaseDataVariables.
    assert_eq!(targets(&space, &speed, ids::HAS_TYPE_DEFINITION), vec![NodeId::ns0(ids::ANALOG_ITEM_TYPE)]);
    assert_eq!(n.eu_range(&space), Some((0.0, 120.0)));
    let prop = n.property(&space, "EURange").unwrap();
    assert_eq!(prop.browse_name.ns, 0, "a standard property name");
    assert_eq!(space.get(&NodeId::Numeric(ns, 4)).unwrap().eu_range(&space), Some((-1.0, 1.0)));
    let count = NodeId::Numeric(ns, 2);
    assert_eq!(targets(&space, &count, ids::HAS_TYPE_DEFINITION), vec![NodeId::ns0(ids::BASE_DATA_VARIABLE_TYPE)]);
    assert_eq!(space.get(&count).unwrap().eu_range(&space), None);

    // A new cell holds the default value of its type.
    assert_eq!(cell(&space, &count).kind(), builtin::INT32);
    assert_eq!(cell(&space, &count).read().value, Variant::Int32(0));
    assert_eq!(cell(&space, &NodeId::Numeric(ns, 10)).read().value, Variant::UInt16(0));

    // The NamespaceArray node lists the URIs.
    let NodeKind::Variable { value: ValueSource::Static(Variant::Array(a)), .. } =
        &space.get(&NodeId::ns0(2255)).unwrap().kind
    else {
        panic!("NamespaceArray")
    };
    assert_eq!(a.items.len(), 3);
    assert_eq!(a.items[2], Variant::string("urn:press"));
}

#[test]
fn every_configured_node_is_found() {
    // Numeric ids dense enough for a direct table, and a sparse namespace.
    let items: Vec<String> =
        (1..=300).map(|i| format!(r#"{{"Name":"V{i}","NodeId":"i={i}","Type":"Int32"}}"#)).collect();
    let dense = parse_file(Path::new("d.json"), &one_item("urn:dense", &items.join(","))).unwrap();
    let sparse = parse_file(
        Path::new("s.json"),
        &one_item(
            "urn:sparse",
            r#"{"Name":"A","NodeId":"i=1","Type":"Int32"},{"Name":"B","NodeId":"i=4000000","Type":"Int32"}"#,
        ),
    )
    .unwrap();
    let space = build_with(&[dense, sparse], &mut NamespaceRegistry::new("urn:t"), None);
    for (i, n) in space.nodes.iter().enumerate() {
        assert_eq!(space.find(&n.id), Some(i as u32), "{}", n.id);
    }
    assert!(space.find(&NodeId::Numeric(2, 301)).is_none());
    assert!(space.find(&NodeId::Numeric(2, 0)).is_none());
    assert!(space.find(&NodeId::Numeric(3, 4_000_000)).is_some());
    assert!(space.find(&NodeId::Numeric(3, 2)).is_none());
    assert!(space.find(&NodeId::Numeric(9, 1)).is_none(), "an unknown namespace");
}

#[test]
fn duplicates_are_rejected() {
    let dup = one_item(
        "urn:dup",
        r#"{"Name":"A","NodeId":"i=5","Type":"Int32"},{"Name":"B","NodeId":"ns=3;i=5","Type":"Double"}"#,
    );
    let c = parse_file(Path::new("dup.json"), &dup).unwrap();
    let Err(e) = build(&[c], &mut NamespaceRegistry::new("urn:t"), None, Arc::new(ServerInfo::default()), 1) else {
        panic!("a duplicate NodeId must fail the build")
    };
    assert!(e.contains("dup.json") && e.contains("B"), "the error names the file and the item: {e}");
}

#[test]
fn indexes_are_stable_and_values_survive() {
    let mut reg = NamespaceRegistry::new("urn:t");
    let a =
        parse_file(Path::new("a.json"), &one_item("urn:a", r#"{"Name":"X","NodeId":"i=1","Type":"Int32"}"#)).unwrap();
    let b =
        parse_file(Path::new("b.json"), &one_item("urn:b", r#"{"Name":"Y","NodeId":"i=1","Type":"Double"}"#)).unwrap();
    let s1 = build_with(&[a.clone(), b.clone()], &mut reg, None);
    let y = NodeId::Numeric(3, 1);
    cell(&s1, &y).write(&Variant::Double(4.5), 0, 11, 12);

    // urn:a disappears: urn:b keeps index 3 and its value (the same cell).
    let s2 = build_with(std::slice::from_ref(&b), &mut reg, Some(&s1));
    assert!(s2.get(&NodeId::Numeric(2, 1)).is_none());
    assert_eq!(s2.namespaces.len(), 4, "the registry never forgets a URI");
    assert!(Arc::ptr_eq(cell(&s1, &y), cell(&s2, &y)));
    assert_eq!(cell(&s2, &y).read().value, Variant::Double(4.5));

    // urn:a comes back at its old index.
    let s3 = build_with(&[b, a], &mut reg, Some(&s2));
    assert_eq!(&*s3.namespaces[2], "urn:a");
    assert!(s3.get(&NodeId::Numeric(2, 1)).is_some());
    assert_eq!(cell(&s3, &y).read().value, Variant::Double(4.5));

    // A type change gives a new cell with the default value.
    let b16 =
        parse_file(Path::new("b.json"), &one_item("urn:b", r#"{"Name":"Y","NodeId":"i=1","Type":"Int16"}"#)).unwrap();
    let s4 = build_with(&[b16], &mut reg, Some(&s3));
    assert!(!Arc::ptr_eq(cell(&s3, &y), cell(&s4, &y)));
    assert_eq!(cell(&s4, &y).read().value, Variant::Int16(0));
}

#[test]
fn store_reloads_and_keeps_values() {
    let dir = temp_dir("store");
    std::fs::write(dir.join("press.json"), PRESS).unwrap();
    let info = ServerInfo { application_uri: "urn:test:store".into(), ..ServerInfo::default() };
    let store = Store::open(&dir, info).unwrap();
    assert_eq!(store.info().application_uri, "urn:test:store");
    let s1 = store.load_full();
    assert_eq!(s1.generation, 1);
    assert_eq!(&*s1.namespaces[1], "urn:test:store");
    assert!(Arc::ptr_eq(&s1.info, store.info()), "the snapshot shares the store's ServerInfo");
    let count = NodeId::Numeric(2, 2);
    cell(&s1, &count).write(&Variant::Int32(42), 0, 1, 1);

    // The per-connection cache: the same snapshot while nothing changes.
    let mut cache = None;
    assert!(std::ptr::eq(store.cached(&mut cache), &*s1));
    assert!(std::ptr::eq(store.cached(&mut cache), &*s1));

    // Add a file and reload: a new snapshot, values kept.
    std::fs::write(dir.join("oven.json"), one_item("urn:oven", r#"{"Name":"T","NodeId":"i=1","Type":"Double"}"#))
        .unwrap();
    assert_eq!(store.reload().unwrap(), 2);
    let s2 = store.load_full();
    assert_eq!(s2.generation, 2);
    assert!(s2.get(&NodeId::Numeric(3, 1)).is_some());
    assert_eq!(cell(&s2, &count).read().value, Variant::Int32(42));
    assert!(std::ptr::eq(store.cached(&mut cache), &*s2), "the cache follows the generation");
    assert_eq!(store.load().generation, 2);
    // The old snapshot stays valid for whoever still holds it.
    assert_eq!(s1.generation, 1);
    assert!(s1.get(&NodeId::Numeric(3, 1)).is_none());

    // A broken file: the reload fails and the current snapshot stays.
    std::fs::write(dir.join("broken.json"), "{").unwrap();
    assert!(store.reload().unwrap_err().contains("broken.json"));
    assert_eq!(store.load().generation, 2);
    std::fs::remove_file(dir.join("broken.json")).unwrap();
    assert_eq!(store.reload().unwrap(), 3);

    // A broken initial configuration: no store.
    let bad = temp_dir("store-bad");
    std::fs::write(bad.join("x.json"), "[]").unwrap();
    assert!(Store::open(&bad, ServerInfo::default()).is_err());
}

#[test]
fn snapshots_are_shared_across_threads() {
    fn shareable<T: Send + Sync>() {}
    shareable::<Store>();
    shareable::<AddressSpace>();
    let dir = temp_dir("threads");
    std::fs::write(dir.join("press.json"), PRESS).unwrap();
    let store = Store::open(&dir, ServerInfo::default()).unwrap();
    let readers: Vec<_> = (0..3)
        .map(|_| {
            let store = store.clone();
            std::thread::spawn(move || {
                let mut cache = None;
                let mut last = 0;
                for _ in 0..20_000 {
                    let s = store.cached(&mut cache);
                    assert!(s.generation >= last, "generations never go back");
                    last = s.generation;
                    assert!(s.get(&NodeId::Numeric(2, 1)).is_some());
                }
            })
        })
        .collect();
    for _ in 0..20 {
        store.reload().unwrap();
    }
    for r in readers {
        r.join().unwrap();
    }
    assert_eq!(store.load().generation, 21);
}
