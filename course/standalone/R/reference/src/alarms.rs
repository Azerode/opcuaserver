//! R.9: the table of conditions, shared with Arc.

use crate::node_id::NodeId;
use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};

/// The configuration of an alarm.
#[derive(Clone, Debug, PartialEq)]
pub enum AlarmConfig {
    /// Active when the value is above `high`.
    Limit { high: f64 },
    /// Active when the value is false.
    Off,
}

impl AlarmConfig {
    /// The kind of condition, as the NodeId of its type in namespace 0.
    pub fn type_id(&self) -> u32 {
        match self {
            AlarmConfig::Limit { .. } => 2955,
            AlarmConfig::Off => 10637,
        }
    }
}

/// Given: one alarm, shared by everyone that needs it.
#[derive(Debug)]
pub struct Condition {
    pub id: NodeId,
    pub source: NodeId,
    pub source_name: String,
    config: Mutex<AlarmConfig>,
    acked: AtomicBool,
}

impl Condition {
    pub fn new(id: NodeId, source: NodeId, source_name: &str, cfg: AlarmConfig) -> Condition {
        Condition {
            id,
            source,
            source_name: source_name.to_string(),
            config: Mutex::new(cfg),
            acked: AtomicBool::new(false),
        }
    }

    pub fn type_id(&self) -> u32 {
        self.config().type_id()
    }

    pub fn config(&self) -> AlarmConfig {
        self.config.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }

    pub fn set_config(&self, cfg: AlarmConfig) {
        *self.config.lock().unwrap_or_else(|e| e.into_inner()) = cfg;
    }

    pub fn acknowledge(&self) {
        self.acked.store(true, Ordering::Relaxed);
    }

    pub fn is_acknowledged(&self) -> bool {
        self.acked.load(Ordering::Relaxed)
    }
}

/// The conditions of the server, by NodeId.
#[derive(Default)]
pub struct Alarms {
    map: Mutex<HashMap<NodeId, Arc<Condition>>>,
}

impl Alarms {
    pub fn new() -> Alarms {
        Alarms::default()
    }

    /// Given: the map, even if a thread panicked while holding it.
    fn lock(&self) -> MutexGuard<'_, HashMap<NodeId, Arc<Condition>>> {
        self.map.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Given: how many conditions there are.
    pub fn len(&self) -> usize {
        self.lock().len()
    }

    /// Given: whether there is none.
    pub fn is_empty(&self) -> bool {
        self.lock().is_empty()
    }

    // R.9
    pub fn upsert(&self, id: NodeId, source: NodeId, source_name: &str, cfg: AlarmConfig) -> (Arc<Condition>, bool) {
        let mut map = self.lock();
        if let Some(c) = map.get(&id) {
            if c.type_id() == cfg.type_id() && c.source == source {
                c.set_config(cfg);
                return (c.clone(), false);
            }
        }
        let c = Arc::new(Condition::new(id.clone(), source, source_name, cfg));
        map.insert(id, c.clone());
        (c, true)
    }

    // R.9
    pub fn retain(&self, keep: &[NodeId]) {
        let keep: HashSet<&NodeId> = keep.iter().collect();
        self.lock().retain(|id, _| keep.contains(id));
    }

    // R.9
    pub fn get(&self, id: &NodeId) -> Option<Arc<Condition>> {
        self.lock().get(id).cloned()
    }
}
