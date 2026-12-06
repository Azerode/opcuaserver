//! Step 36: hot reload. The watcher wakes on a change of the configuration
//! directory (inotify on Linux, polling elsewhere) and lets a burst settle;
//! the store follows the directory (new, changed, broken and removed
//! files, new sub-directories, a directory that disappears and comes back)
//! and reports every reload as a server event that clients receive.

use fastua::client::{Client, MonitorSpec};
use fastua::types::*;
use miniua::reload::{Store, Watcher};
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

/// Long enough for the polling watcher of macOS and Windows (250 ms per
/// pass) on a slow runner.
const PATIENCE: Duration = Duration::from_secs(10);

fn temp_dir(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("miniua-step36-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("config")).unwrap();
    dir
}

/// A namespace `uri` with one Int32 variable `i=<id>`, written atomically
/// (a temporary file renamed into place, as a careful tool does).
fn write(dir: &Path, name: &str, uri: &str, id: u32) {
    let text = format!(
        r#"{{"Name":"{name}","Namespace":"{uri}","Subscriptions":[{{"Name":"G","Items":[
        {{"Name":"x","NodeId":"i={id}","Type":"Int32","Writable":true}}]}}]}}"#
    );
    let tmp = dir.join(format!(".{name}.tmp"));
    std::fs::write(&tmp, text).unwrap();
    std::fs::rename(tmp, dir.join(name)).unwrap();
}

fn wait_until(mut f: impl FnMut() -> bool) -> bool {
    let t = Instant::now();
    while t.elapsed() < PATIENCE {
        if f() {
            return true;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    false
}

fn has(store: &Store, ns: u16, id: u32) -> bool {
    store.load().get(&miniua::types::NodeId::Numeric(ns, id)).is_some()
}

#[test]
fn the_watcher_wakes_on_a_change() {
    let dir = temp_dir("watcher");
    let cfg = dir.join("config");
    write(&cfg, "a.json", "urn:a", 1);
    // Armed when created: a change made right after is not missed.
    let mut w = Watcher::new(&cfg);
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || loop {
        w.wait_for_change();
        if tx.send(Instant::now()).is_err() {
            return;
        }
    });
    std::thread::sleep(Duration::from_millis(100));
    assert!(rx.try_recv().is_err(), "nothing changed yet");

    let written = Instant::now();
    write(&cfg, "a.json", "urn:a", 2);
    let woke = rx.recv_timeout(PATIENCE).expect("the watcher woke up");
    // Not before the quiet period that lets a burst settle.
    assert!(woke - written >= miniua::reload::DEBOUNCE, "{:?}", woke - written);

    // A new file in a sub-directory created after the watcher started.
    std::fs::create_dir_all(cfg.join("line2")).unwrap();
    while rx.recv_timeout(Duration::from_millis(600)).is_ok() {}
    write(&cfg.join("line2"), "b.json", "urn:b", 3);
    assert!(rx.recv_timeout(PATIENCE).is_ok(), "sub-directories are watched too");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn the_store_follows_the_directory() {
    let dir = temp_dir("follow");
    let cfg = dir.join("config");
    write(&cfg, "a.json", "urn:a", 1);
    let store = Store::open(&cfg, Default::default()).unwrap();
    store.watch().unwrap();
    assert!(has(&store, 2, 1));

    // A new file: a new namespace.
    write(&cfg, "b.json", "urn:b", 9);
    assert!(wait_until(|| has(&store, 3, 9)));
    let generation = store.load().generation;

    // A broken file: the snapshot stays, and so does its generation.
    std::fs::write(cfg.join("c.json"), "{ not json").unwrap();
    std::thread::sleep(Duration::from_millis(800));
    assert!(has(&store, 3, 9));
    assert_eq!(store.load().generation, generation, "a rejected configuration is not a new snapshot");
    std::fs::remove_file(cfg.join("c.json")).unwrap();

    // A node that moves; namespace indexes stay (urn:a is still 2).
    write(&cfg, "a.json", "urn:a", 2);
    assert!(wait_until(|| has(&store, 2, 2) && !has(&store, 2, 1)));

    // A removed file: its nodes go, its namespace index is kept for later.
    std::fs::remove_file(cfg.join("b.json")).unwrap();
    assert!(wait_until(|| !has(&store, 3, 9)));
    write(&cfg, "b.json", "urn:b", 10);
    assert!(wait_until(|| has(&store, 3, 10)), "urn:b keeps index 3");

    // A sub-directory created while the server runs.
    std::fs::create_dir_all(cfg.join("hall/line3")).unwrap();
    write(&cfg.join("hall/line3"), "c.json", "urn:c", 4);
    assert!(wait_until(|| has(&store, 4, 4)));
    let _ = std::fs::remove_dir_all(&dir);
}

/// Values survive a hot reload; a burst of writes costs a few reloads, not
/// one per write.
#[test]
fn values_survive_and_bursts_settle() {
    let dir = temp_dir("burst");
    let cfg = dir.join("config");
    write(&cfg, "a.json", "urn:a", 1);
    let store = Store::open(&cfg, Default::default()).unwrap();
    store.watch().unwrap();
    let x = miniua::types::NodeId::Numeric(2, 1);
    let cell = |store: &Store| match &store.load().get(&x).unwrap().kind {
        miniua::address_space::NodeKind::Variable { value: miniua::address_space::ValueSource::Cell(c), .. } => {
            c.clone()
        }
        _ => panic!("not a variable with a cell"),
    };
    cell(&store).write(&miniua::types::Variant::Int32(42), miniua::types::status::GOOD, 1, 1);

    let before = store.load().generation;
    for i in 0..20 {
        write(&cfg, "b.json", "urn:b", 100 + i);
        std::thread::sleep(Duration::from_millis(2));
    }
    assert!(wait_until(|| has(&store, 3, 119)));
    std::thread::sleep(Duration::from_millis(800));
    let reloads = store.load().generation - before;
    assert!((1..=4).contains(&reloads), "20 writes in ~60 ms gave {reloads} reloads");
    assert_eq!(cell(&store).read().value, miniua::types::Variant::Int32(42), "the cell is taken over");
    let _ = std::fs::remove_dir_all(&dir);
}

/// The directory disappears (a deployment replacing it) and comes back.
#[test]
fn a_directory_that_comes_back() {
    let dir = temp_dir("gone");
    let cfg = dir.join("config");
    write(&cfg, "a.json", "urn:a", 1);
    let store = Store::open(&cfg, Default::default()).unwrap();
    store.watch().unwrap();
    std::fs::remove_dir_all(&cfg).unwrap();
    std::thread::sleep(Duration::from_millis(800));
    assert!(has(&store, 2, 1), "a missing directory is not an empty configuration");
    std::fs::create_dir_all(&cfg).unwrap();
    write(&cfg, "a.json", "urn:a", 5);
    assert!(wait_until(|| has(&store, 2, 5)));
    let _ = std::fs::remove_dir_all(&dir);
}

/// Each reload, and each rejected configuration, is a server event.
#[test]
fn reloads_are_server_events() {
    let dir = temp_dir("events");
    let cfg = dir.join("config");
    write(&cfg, "a.json", "urn:a", 1);
    let store = Store::open(&cfg, Default::default()).unwrap();
    store.watch().unwrap();
    let pki = miniua::pki::Pki::open(&dir.join("pki"), "urn:test:step36", "localhost", false).unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap().to_string();
    let mut config = miniua::server::ServerConfig::all_endpoints(addr.clone(), format!("opc.tcp://{addr}"));
    config.anonymous = Some(miniua::users::Access::ReadWrite);
    let server = miniua::server::Server::new(store.clone(), config, pki, miniua::users::Users::default());
    std::thread::spawn(move || server.serve(listener));

    let mut c = Client::connect(&addr, &format!("opc.tcp://{addr}")).unwrap();
    c.create_session("watcher").unwrap();
    let (sub, ..) = c.create_subscription(20.0, 300, 10).unwrap();
    let spec = MonitorSpec::events(NodeId::ns0(2253), 1, &["EventType", "Message", "Severity"]);
    assert_eq!(c.monitor(sub, &[spec]).unwrap()[0].0, status::GOOD);

    write(&cfg, "b.json", "urn:b", 2);
    let reloaded = next_event(&mut c);
    assert_eq!(reloaded[0], Variant::NodeId(Box::new(NodeId::ns0(2132))), "BaseModelChangeEventType");
    assert!(text(&reloaded[1]).starts_with("configuration reloaded (generation 2"), "{:?}", reloaded[1]);
    assert_eq!(reloaded[2], Variant::UInt16(100));

    std::fs::write(cfg.join("b.json"), "{ broken").unwrap();
    let rejected = next_event(&mut c);
    assert_eq!(rejected[0], Variant::NodeId(Box::new(NodeId::ns0(2130))), "SystemEventType");
    assert!(text(&rejected[1]).starts_with("configuration rejected"), "{:?}", rejected[1]);
    assert_eq!(rejected[2], Variant::UInt16(700));
    // The clients' view did not change: urn:b's node is still there.
    assert!(has(&store, 3, 2));
    let _ = std::fs::remove_dir_all(&dir);
}

fn next_event(c: &mut Client) -> Vec<Variant> {
    let deadline = Instant::now() + PATIENCE;
    let mut acks = Vec::new();
    while Instant::now() < deadline {
        let p = c.publish(&acks).unwrap();
        acks.clear();
        if !p.message.is_keep_alive() {
            acks.push((p.subscription, p.message.seq));
        }
        if let Some((_, fields)) = p.message.events.into_iter().next() {
            return fields;
        }
    }
    panic!("no event within {PATIENCE:?}");
}

fn text(v: &Variant) -> String {
    match v {
        Variant::LocalizedText(t) => t.text.as_deref().unwrap_or("").to_string(),
        Variant::String(Some(s)) => s.to_string(),
        other => format!("{other:?}"),
    }
}
