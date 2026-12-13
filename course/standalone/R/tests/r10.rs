//! Exercise R.10: Ids::next_id and count_request (src/diagnostics.rs).

use intro::diagnostics::*;
use intro::node_id::NodeId;
use std::collections::HashSet;
use std::sync::Arc;

#[test]
fn ids_start_at_one_and_skip_zero() {
    let ids = Ids::new();
    assert_eq!(ids.next_id(), 1);
    assert_eq!(ids.next_id(), 2);
    let ids = Ids::starting_at(u32::MAX);
    assert_eq!(ids.next_id(), u32::MAX);
    assert_eq!(ids.next_id(), 1, "0 is not a valid id");
}

#[test]
fn ids_are_unique_across_threads() {
    let ids = Arc::new(Ids::new());
    let threads: Vec<_> = (0..8)
        .map(|_| {
            let ids = ids.clone();
            std::thread::spawn(move || (0..10_000).map(|_| ids.next_id()).collect::<Vec<u32>>())
        })
        .collect();
    let mut all = HashSet::new();
    for t in threads {
        for id in t.join().unwrap() {
            assert!(all.insert(id), "id {id} given twice");
        }
    }
    assert_eq!(all.len(), 80_000);
}

const READ: NodeId = NodeId::Numeric(0, 631);
const WRITE: NodeId = NodeId::Numeric(0, 673);

#[test]
fn counts_totals_errors_and_services() {
    let s = Session::new(7);
    count_request(Some(&s), 7, &READ, Ok(()));
    count_request(Some(&s), 7, &READ, Err(0x8034_0000));
    count_request(Some(&s), 7, &WRITE, Err(BAD_USER_ACCESS_DENIED));
    count_request(Some(&s), 7, &NodeId::Numeric(0, 9999), Ok(()));
    count_request(Some(&s), 7, &NodeId::Numeric(1, 631), Ok(()));
    let read = service_slot(631).unwrap();
    let write = service_slot(673).unwrap();
    assert_eq!(s.counter(TOTAL_REQUESTS), 5);
    assert_eq!(s.counter(TOTAL_REQUESTS + 1), 2);
    assert_eq!(s.counter(UNAUTHORIZED_REQUESTS), 1);
    assert_eq!((s.counter(2 * read), s.counter(2 * read + 1)), (2, 1));
    assert_eq!((s.counter(2 * write), s.counter(2 * write + 1)), (1, 1));
}

#[test]
fn other_sessions_and_no_session_count_nothing() {
    let s = Session::new(7);
    count_request(Some(&s), 8, &READ, Err(BAD_USER_ACCESS_DENIED));
    count_request(None, 7, &READ, Ok(()));
    assert!((0..COUNTERS).all(|i| s.counter(i) == 0));
}

#[test]
fn counters_are_exact_under_contention() {
    let s = Arc::new(Session::new(1));
    let threads: Vec<_> = (0..8)
        .map(|_| {
            let s = s.clone();
            std::thread::spawn(move || {
                for _ in 0..10_000 {
                    count_request(Some(&s), 1, &READ, Ok(()));
                }
            })
        })
        .collect();
    for t in threads {
        t.join().unwrap();
    }
    assert_eq!(s.counter(TOTAL_REQUESTS), 80_000);
    assert_eq!(s.counter(2 * service_slot(631).unwrap()), 80_000);
}
