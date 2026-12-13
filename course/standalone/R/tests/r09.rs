//! Exercise R.9: Alarms::upsert, retain, get (src/alarms.rs).

use intro::alarms::{AlarmConfig, Alarms};
use intro::node_id::NodeId;
use std::sync::Arc;

fn id(s: &str) -> NodeId {
    NodeId::String(2, s.into())
}

#[test]
fn upsert_creates_then_updates_in_place() {
    let a = Alarms::new();
    let (c, created) = a.upsert(id("HighLevel"), id("Level"), "Level", AlarmConfig::Limit { high: 90.0 });
    assert!(created);
    c.acknowledge();
    let (c2, created) = a.upsert(id("HighLevel"), id("Level"), "Level", AlarmConfig::Limit { high: 95.0 });
    assert!(!created, "same kind and source: the condition must be updated, not replaced");
    assert!(Arc::ptr_eq(&c, &c2));
    assert!(c2.is_acknowledged(), "a reload must keep the state of the condition");
    assert_eq!(c2.config(), AlarmConfig::Limit { high: 95.0 });
    assert_eq!(a.len(), 1);
}

#[test]
fn another_kind_or_source_replaces_the_condition() {
    let a = Alarms::new();
    let (c, _) = a.upsert(id("A"), id("Level"), "Level", AlarmConfig::Limit { high: 1.0 });
    let (c2, created) = a.upsert(id("A"), id("Level"), "Level", AlarmConfig::Off);
    assert!(created);
    assert!(!Arc::ptr_eq(&c, &c2));
    let (c3, created) = a.upsert(id("A"), id("Pump"), "Pump", AlarmConfig::Off);
    assert!(created);
    assert!(!Arc::ptr_eq(&c2, &c3));
    assert!(Arc::ptr_eq(&a.get(&id("A")).unwrap(), &c3));
    assert_eq!(a.len(), 1);
}

#[test]
fn get_and_retain() {
    let a = Alarms::new();
    for n in ["A", "B", "C"] {
        a.upsert(id(n), id("Level"), "Level", AlarmConfig::Off);
    }
    let b = a.get(&id("B")).expect("B");
    assert_eq!(b.id, id("B"));
    assert!(a.get(&id("Z")).is_none());
    a.retain(&[id("A"), id("C"), id("Z")]);
    assert_eq!(a.len(), 2);
    assert!(a.get(&id("B")).is_none());
    assert!(a.get(&id("A")).is_some() && a.get(&id("C")).is_some());
    // The Arc we kept still works after the table dropped it.
    assert_eq!(b.source_name, "Level");
    a.retain(&[]);
    assert!(a.is_empty());
}

#[test]
fn concurrent_upserts_of_the_same_id_create_one_condition() {
    let a = Arc::new(Alarms::new());
    let threads: Vec<_> = (0..8)
        .map(|_| {
            let a = a.clone();
            std::thread::spawn(move || a.upsert(id("X"), id("Level"), "Level", AlarmConfig::Off).1)
        })
        .collect();
    let created = threads.into_iter().map(|t| t.join().unwrap()).filter(|&c| c).count();
    assert_eq!(created, 1, "only one thread may create the condition: keep the lock between get and insert");
}
