//! HyperDrive's GUI-free logic: stage striking, team battles, display controls, bracket focus.

pub mod alt_text;
pub mod battle;
pub mod bracket;
pub mod bracket_export;
pub mod comms;
pub mod display;
pub mod focus;
pub mod hub;
pub mod info;
pub mod media;
pub mod player_list;
pub mod queue;
pub mod report;
pub mod reporting;
pub mod scoreboard;
pub mod stats;
pub mod strike;

use serde_json::{Map, Value};

/// Where the logic reads and writes the program state.
pub trait Store: Send + Sync {
    fn get(&self, key: &str) -> Option<Value>;
    fn set(&self, key: &str, value: Value);
}

impl Store for lightspeed_core::StateManager {
    fn get(&self, key: &str) -> Option<Value> {
        lightspeed_core::StateManager::get(self, key)
    }
    fn set(&self, key: &str, value: Value) {
        lightspeed_core::StateManager::set(self, key, value)
    }
}

/// An in-memory store, for tests.
#[derive(Default)]
pub struct MemStore(pub parking_lot::Mutex<Map<String, Value>>);

impl Store for MemStore {
    fn get(&self, key: &str) -> Option<Value> {
        self.0.lock().get(key).cloned()
    }
    fn set(&self, key: &str, value: Value) {
        self.0.lock().insert(key.into(), value);
    }
}

/// Python's `int(value or 0)`, 0 when it isn't a number.
pub fn int(value: Option<&Value>) -> i64 {
    match value {
        Some(Value::Number(n)) => n.as_i64().or_else(|| n.as_f64().map(|f| f as i64)).unwrap_or(0),
        Some(Value::String(s)) => s.trim().parse().unwrap_or(0),
        Some(Value::Bool(b)) => *b as i64,
        _ => 0,
    }
}
