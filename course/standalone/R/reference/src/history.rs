//! R.8: a Mutex that survives a panic.

use std::sync::{Mutex, MutexGuard};

/// One historical value: a time (ms) and a value.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Sample {
    pub t: i64,
    pub v: f64,
}

/// The values of a variable, oldest first.
#[derive(Default, Debug)]
pub struct Store {
    pub samples: Vec<Sample>,
}

/// The history of one variable. Writers put new values in `staged`, a
/// short lock; the next reader moves them into the store.
#[derive(Default)]
pub struct History {
    store: Mutex<Store>,
    staged: Mutex<Vec<Sample>>,
}

impl History {
    pub fn new() -> History {
        History::default()
    }

    /// Given: records a new value.
    pub fn stage(&self, s: Sample) {
        self.staged.lock().unwrap_or_else(|e| e.into_inner()).push(s);
    }

    /// Given: moves the staged values into the store.
    pub fn drain(&self, st: &mut Store) {
        let mut staged = self.staged.lock().unwrap_or_else(|e| e.into_inner());
        st.samples.append(&mut staged);
    }

    // R.8
    pub fn lock(&self) -> MutexGuard<'_, Store> {
        let mut st = self.store.lock().unwrap_or_else(|e| e.into_inner());
        self.drain(&mut st);
        st
    }
}
