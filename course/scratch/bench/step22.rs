//! Benchmark of step 22: the services alone, without the network: a request
//! is encoded once, then `services::dispatch` decodes it and writes the
//! response into a reused buffer, for your crate (`miniua`) and for fastua,
//! on the course's demo configuration. `cargo course scratch bench 22`.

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

mod common;

use common::{best_of, black_box, ns_per_op, report, Row};
use std::path::Path;

macro_rules! measure {
    ($ua:ident) => {{
        use $ua::codec::Writer;
        use $ua::server::*;
        use $ua::services::{dispatch, ConnState, Ctx};
        use $ua::types::{ids, DataValue, NodeId, QualifiedName, Variant};
        let config_dir = Path::new(crate_dir!()).join("config");
        let server_with = |session_diagnostics: bool| {
            let store = $ua::reload::Store::open(&config_dir, $ua::address_space::ServerInfo::default()).unwrap();
            let pki_dir =
                std::env::temp_dir().join(format!("course-bench22-{}-{}", stringify!($ua), std::process::id()));
            let pki = $ua::pki::Pki::open(&pki_dir, "urn:bench", "localhost", true).unwrap();
            let mut config = ServerConfig::all_endpoints("127.0.0.1:0".into(), "opc.tcp://localhost:4840".into());
            config.session_diagnostics = session_diagnostics;
            let server = Server::new(store, config, pki, $ua::users::Users::default());
            let session = server
                .create_session(NewSession {
                    name: "bench".into(),
                    channel_id: 1,
                    timeout_ms: 60_000.0,
                    security: $ua::channel::Security::NONE,
                    server_nonce: vec![0; 32],
                    client_nonce: vec![0; 32],
                    diag: SessionDiag::new(&[], None, None, 0),
                })
                .unwrap();
            session.activated.store(true, std::sync::atomic::Ordering::Release);
            session.can_write.store(true, std::sync::atomic::Ordering::Relaxed);
            (server, session)
        };
        // Type id, RequestHeader (the layout of the fast path), then the body.
        let request = |token: &NodeId, type_id: u32, body: &dyn Fn(&mut Writer)| {
            let mut b = Vec::new();
            let mut w = Writer::new(&mut b);
            w.node_id(&NodeId::ns0(type_id));
            w.node_id(token);
            w.i64(0);
            w.u32(1);
            w.u32(0);
            w.str(None);
            w.u32(0);
            w.null_extension_object();
            body(&mut w);
            b
        };
        let read = |w: &mut Writer, items: &[(NodeId, u32, Option<&'static str>)]| {
            w.f64(0.0);
            w.u32(2);
            w.i32(items.len() as i32);
            for (id, attribute, range) in items {
                w.node_id(id);
                w.u32(*attribute);
                w.str(*range);
                w.u16(0);
                w.str(None);
            }
        };
        let speed = NodeId::Numeric(2, 1);
        let hundred: Vec<_> = (0..100).map(|_| (speed.clone(), 13, None)).collect();
        let write = |w: &mut Writer| {
            w.i32(1);
            w.node_id(&speed);
            w.u32(13);
            w.str(None);
            w.data_value(&DataValue::value(Variant::Double(1.5)));
        };
        let browse = |w: &mut Writer| {
            w.node_id(&NodeId::NULL);
            w.i64(0);
            w.u32(0);
            w.u32(0);
            w.i32(1);
            w.node_id(&NodeId::ns0(ids::OBJECTS_FOLDER));
            w.u32(0);
            w.node_id(&NodeId::ns0(ids::HIERARCHICAL_REFERENCES));
            w.bool(true);
            w.u32(0);
            w.u32(0x3F);
        };
        let translate = |w: &mut Writer| {
            w.i32(1);
            w.node_id(&NodeId::ns0(ids::OBJECTS_FOLDER));
            w.i32(3);
            for name in ["Demo", "Line", "Speed"] {
                w.node_id(&NodeId::NULL);
                w.bool(false);
                w.bool(true);
                w.qualified_name(&QualifiedName { ns: 2, name: name.into() });
            }
        };
        let endpoints = |w: &mut Writer| {
            w.str(None);
            w.null_array();
            w.null_array();
        };

        let mut results = Vec::new();
        for diagnostics in [false, true] {
            let (server, session) = server_with(diagnostics);
            let token = session.token.clone();
            let mut cached = Some(session);
            let mut space = None;
            let mut conn = ConnState::new(1 << 24);
            let security = $ua::channel::Security::NONE;
            let mut out = Vec::with_capacity(1 << 20);
            let mut time = |iters: u64, req: Vec<u8>| {
                ns_per_op(iters, || {
                    out.clear();
                    let mut ctx = Ctx {
                        server: &server,
                        channel_id: 1,
                        security: &security,
                        session: &mut cached,
                        space: &mut space,
                        conn: &mut conn,
                    };
                    let mut r = $ua::codec::Reader::new(&req);
                    black_box(dispatch(&mut ctx, &mut r, &mut Writer::new(&mut out)));
                    black_box(&out);
                })
            };
            if diagnostics {
                results.push(time(
                    1_000_000,
                    request(&token, ids::READ_REQUEST, &|w| read(w, &[(speed.clone(), 13, None)])),
                ));
                break;
            }
            results
                .push(time(1_000_000, request(&token, ids::READ_REQUEST, &|w| read(w, &[(speed.clone(), 13, None)]))));
            results.push(time(20_000, request(&token, ids::READ_REQUEST, &|w| read(w, &hundred))) / 100.0);
            results.push(time(500_000, request(&token, ids::READ_REQUEST, &|w| read(w, &[(speed.clone(), 3, None)]))));
            results.push(time(
                500_000,
                request(&token, ids::READ_REQUEST, &|w| {
                    read(w, &[(NodeId::ns0(ids::SERVER_NAMESPACE_ARRAY), 13, Some("0:1"))])
                }),
            ));
            results.push(time(1_000_000, request(&token, ids::WRITE_REQUEST, &write)));
            results.push(time(200_000, request(&token, ids::BROWSE_REQUEST, &browse)));
            results.push(time(200_000, request(&token, ids::TRANSLATE_BROWSE_PATHS_REQUEST, &translate)));
            results.push(time(200_000, request(&token, ids::GET_ENDPOINTS_REQUEST, &endpoints)));
        }
        <[f64; 9]>::try_from(results).unwrap()
    }};
}

fn main() {
    let (yours, fastua) = (measure!(miniua), measure!(fastua));
    let (yours, fastua) = (best_of(yours, measure!(miniua)), best_of(fastua, measure!(fastua)));
    let what = [
        ("Read x1 Value (decode, dispatch, encode)", "ns"),
        ("Read x100 Values, per value", "ns"),
        ("Read x1 BrowseName (not the Value)", "ns"),
        ("Read NamespaceArray[0:1] (index range)", "ns"),
        ("Write x1 Double", "ns"),
        ("Browse the Objects folder", "ns"),
        ("TranslateBrowsePaths, 3 elements", "ns"),
        ("GetEndpoints (encoded at start)", "ns"),
        ("Read x1 Value, session diagnostics on", "ns"),
    ];
    let rows: Vec<Row> = what
        .iter()
        .zip(yours.iter().zip(fastua))
        .map(|(&(what, unit), (&yours, fastua))| Row { what, unit, yours, fastua })
        .collect();
    report("Step 22: the services, in process (no network)", &rows);
}
