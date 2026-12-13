//! Exercise R.8: History::lock (src/history.rs).

use intro::history::{History, Sample};
use std::sync::Arc;

#[test]
fn a_reader_sees_every_staged_value() {
    let h = History::new();
    h.stage(Sample { t: 1, v: 1.5 });
    h.stage(Sample { t: 2, v: 2.5 });
    assert_eq!(h.lock().samples, vec![Sample { t: 1, v: 1.5 }, Sample { t: 2, v: 2.5 }]);
    h.stage(Sample { t: 3, v: 3.5 });
    assert_eq!(h.lock().samples.len(), 3);
}

#[test]
fn the_history_survives_a_panic_while_locked() {
    let h = Arc::new(History::new());
    h.stage(Sample { t: 1, v: 1.0 });
    let h2 = h.clone();
    let crashed = std::thread::spawn(move || {
        let _guard = h2.lock();
        panic!("a bug while holding the history lock (expected by the test)");
    })
    .join();
    assert!(crashed.is_err());
    h.stage(Sample { t: 2, v: 2.0 });
    let st = h.lock();
    assert_eq!(st.samples.len(), 2, "the history must stay readable after a panic");
}

#[test]
fn values_staged_from_many_threads_all_arrive() {
    let h = Arc::new(History::new());
    let threads: Vec<_> = (0..4)
        .map(|k| {
            let h = h.clone();
            std::thread::spawn(move || {
                for i in 0..100 {
                    h.stage(Sample { t: k * 100 + i, v: 0.0 });
                    if i % 10 == 0 {
                        drop(h.lock());
                    }
                }
            })
        })
        .collect();
    for t in threads {
        t.join().unwrap();
    }
    assert_eq!(h.lock().samples.len(), 400);
}
