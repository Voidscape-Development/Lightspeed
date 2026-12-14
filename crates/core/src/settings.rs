//! user_data/settings.json, read and written the way HyperDrive does.

use crate::json::{Object, atomic_write, deep_get, deep_set, deep_unset};
use parking_lot::RwLock;
use serde_json::Value;
use std::{fs, path::PathBuf};

/// Settings of removed features, dropped on load (bsky_account held a password).
const REMOVED_KEYS: [&str; 4] = ["bsky_account", "thumbnail_config", "general.disable_thumbnail_widget", "hotkeys"];

pub struct Settings {
    path: PathBuf,
    settings: RwLock<Object>,
    /// Never written to: settings.json couldn't be read nor moved aside, and
    /// writing would replace what may be the user's only copy.
    save_disabled: bool,
    pub load_error: Option<String>,
    pub first_launch: bool,
}

impl Settings {
    pub fn load(path: impl Into<PathBuf>) -> Self {
        let path = path.into();
        let first_launch = !path.is_file();
        let mut s = Settings {
            path,
            settings: Default::default(),
            save_disabled: false,
            load_error: None,
            first_launch,
        };
        if first_launch {
            s.save();
            return s;
        }
        let read = fs::read(&s.path)
            .map_err(|e| (e.to_string(), true))
            .and_then(|bytes| match serde_json::from_slice::<Value>(&bytes) {
                Ok(Value::Object(map)) => Ok(map),
                Ok(_) => Err(("Expected an object".to_owned(), false)),
                Err(e) => Err((e.to_string(), false)),
            });
        match read {
            Ok(mut map) => {
                let removed: Vec<_> = REMOVED_KEYS
                    .iter()
                    .filter(|k| deep_get(&map, k).is_some_and(|v| !v.is_null()))
                    .collect();
                removed.iter().for_each(|k| deep_unset(&mut map, k));
                *s.settings.write() = map;
                if !removed.is_empty() {
                    s.save();
                }
            }
            // A file that can't even be read (permissions, a lock) isn't broken
            Err((e, unreadable)) => {
                let mut error = format!("{}\n\n{e}\n\n", s.path.display());
                match (!unreadable).then(|| s.keep_broken()).flatten() {
                    Some(kept) => {
                        error += &format!(
                            "The file was kept as {}. HyperDrive starts with its default settings.",
                            kept.display()
                        )
                    }
                    None => {
                        s.save_disabled = true;
                        error += "The file was left as it is: HyperDrive starts with its default settings, and the changes made to them won't be saved.";
                    }
                }
                log::error!("{error}");
                s.load_error = Some(error);
            }
        }
        s
    }

    /// Moves a broken settings.json aside, keeping earlier broken copies.
    fn keep_broken(&self) -> Option<PathBuf> {
        let base = format!("{}.broken", self.path.display());
        let dest = (1..)
            .map(|n| if n == 1 { base.clone() } else { format!("{base}.{n}") })
            .map(PathBuf::from)
            .find(|p| !p.exists())?;
        fs::rename(&self.path, &dest)
            .map_err(|e| log::error!("Couldn't move settings to {}: {e}", dest.display()))
            .ok()?;
        Some(dest)
    }

    /// Where settings.json is: user_data.
    pub fn path(&self) -> &std::path::Path {
        &self.path
    }

    pub fn get(&self, key: &str) -> Option<Value> {
        deep_get(&self.settings.read(), key).cloned()
    }

    pub fn get_bool(&self, key: &str) -> bool {
        self.get(key).and_then(|v| v.as_bool()).unwrap_or(false)
    }

    pub fn get_f64(&self, key: &str, default: f64) -> f64 {
        self.get(key).and_then(|v| v.as_f64()).unwrap_or(default)
    }

    pub fn get_str(&self, key: &str) -> Option<String> {
        self.get(key).and_then(|v| v.as_str().map(String::from))
    }

    pub fn set(&self, key: &str, value: Value) {
        deep_set(&mut self.settings.write(), key, value);
        self.save();
    }

    pub fn unset(&self, key: &str) {
        deep_unset(&mut self.settings.write(), key);
        self.save();
    }

    pub fn snapshot(&self) -> Object {
        self.settings.read().clone()
    }

    fn save(&self) {
        if self.save_disabled {
            return;
        }
        // Held while writing, so writes land in order
        let settings = self.settings.write();
        let encoded = serde_json::to_vec_pretty(&*settings).expect("JSON");
        if let Err(e) = atomic_write(&self.path, &encoded) {
            log::error!("Couldn't save {}: {e}", self.path.display());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn load_save_and_broken_files() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("user_data/settings.json");
        let s = Settings::load(&path);
        assert!(s.first_launch && path.is_file());
        s.set("general.port", json!(5500));
        assert_eq!(Settings::load(&path).get("general.port"), Some(json!(5500)));

        fs::write(&path, br#"{"hotkeys": {"a": 1}, "x": 1}"#).unwrap();
        let s = Settings::load(&path);
        assert!(s.get("hotkeys").is_none());
        assert!(!fs::read_to_string(&path).unwrap().contains("hotkeys"));

        for n in ["", ".2"] {
            fs::write(&path, b"{broken").unwrap();
            let s = Settings::load(&path);
            assert!(s.load_error.is_some() && s.get("x").is_none());
            assert!(dir.path().join(format!("user_data/settings.json.broken{n}")).is_file());
        }
    }
}
