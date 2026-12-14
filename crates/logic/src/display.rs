//! Display Controls: shows and hides layouts by layout folder and by group (a layout's
//! `?display=<group>`), saved in the settings and sent to the layouts as `display`.

use lightspeed_core::Settings;
use serde_json::{Map, Value, json};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

const SETTINGS_KEY: &str = "display_controls";
const MAX_GROUP_NAME: usize = 40;

/// Lowercase, without commas (they separate a layout's groups) or extra spaces.
pub fn group_name(name: &str) -> String {
    let name = name
        .replace(',', " ")
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .to_lowercase();
    name.chars().take(MAX_GROUP_NAME).collect::<String>().trim().to_string()
}

/// Whether something is shown after "show", "hide" or "toggle"; None for anything else.
pub fn resolve(action: &str, shown: bool) -> Option<bool> {
    match action.trim().to_lowercase().as_str() {
        "show" => Some(true),
        "hide" => Some(false),
        "toggle" => Some(!shown),
        _ => None,
    }
}

/// Every folder under `root` with a page in it, by name, sorted ignoring case.
pub fn layout_folders(root: &Path) -> Vec<String> {
    fn walk(dir: &Path, root: &Path, out: &mut Vec<String>) {
        let Ok(entries) = std::fs::read_dir(dir) else { return };
        let mut has_page = false;
        for e in entries.flatten() {
            let name = e.file_name().to_string_lossy().to_string();
            if e.path().is_dir() {
                if name != "include" && !name.starts_with('.') {
                    walk(&e.path(), root, out);
                }
            } else if name.to_lowercase().ends_with(".html") {
                has_page = true;
            }
        }
        if has_page && dir != root {
            out.push(dir.file_name().unwrap().to_string_lossy().to_string());
        }
    }
    let mut out = vec![];
    walk(root, root, &mut out);
    out.sort_by_key(|f| f.to_lowercase());
    out.dedup();
    out
}

pub fn match_folder(name: &str, folders: &[String]) -> Option<String> {
    let name = name.trim();
    folders
        .iter()
        .find(|f| *f == name)
        .or_else(|| folders.iter().find(|f| f.to_lowercase() == name.to_lowercase()))
        .cloned()
}

pub struct Display {
    root: PathBuf,
    settings: Arc<Settings>,
    pub folders: Vec<String>,
    folder_values: BTreeMap<String, bool>,
    group_values: BTreeMap<String, bool>,
}

fn error(code: &str) -> Value {
    json!({ "error": code })
}

impl Display {
    pub fn new(root: impl Into<PathBuf>, settings: Arc<Settings>) -> Self {
        let root = root.into();
        let saved = settings.get(SETTINGS_KEY).unwrap_or_default();
        let values = |key: &str| -> Vec<(String, bool)> {
            saved[key]
                .as_object()
                .map(|m| m.iter().map(|(k, v)| (k.clone(), *v != false)).collect())
                .unwrap_or_default()
        };
        let folder_values = values("folders").into_iter().collect();
        let group_values = values("groups")
            .into_iter()
            .map(|(k, v)| (group_name(&k), v))
            .filter(|(k, _)| !k.is_empty())
            .collect();
        Self {
            folders: layout_folders(&root),
            root,
            settings,
            folder_values,
            group_values,
        }
    }

    /// What the layouts get: every folder and group with whether it's on.
    pub fn state(&self) -> Value {
        let mut folders: Map<String, Value> = self
            .folders
            .iter()
            .map(|f| (f.clone(), (*self.folder_values.get(f).unwrap_or(&true)).into()))
            .collect();
        for (f, v) in &self.folder_values {
            folders.entry(f.clone()).or_insert((*v).into());
        }
        json!({"folders": folders, "groups": self.group_values})
    }

    pub fn refresh_folders(&mut self) {
        self.folders = layout_folders(&self.root);
    }

    /// Saves (only hidden folders: new layouts start out shown).
    fn save(&self) {
        let hidden: Map<String, Value> = self
            .folder_values
            .iter()
            .filter(|(_, v)| !**v)
            .map(|(k, _)| (k.clone(), false.into()))
            .collect();
        self.settings
            .set(SETTINGS_KEY, json!({"folders": hidden, "groups": self.group_values}));
    }

    pub fn set(&mut self, kind: &str, name: &str, action: &str) -> Value {
        if resolve(action, true).is_none() {
            return error("UNKNOWN_ACTION");
        }
        match kind {
            "folder" => {
                let Some(folder) = match_folder(name, &self.folders) else {
                    return error("NO_FOLDER");
                };
                let Some(shown) = resolve(action, *self.folder_values.get(&folder).unwrap_or(&true)) else {
                    return error("UNKNOWN_ACTION");
                };
                self.folder_values.insert(folder.clone(), shown);
                self.save();
                json!({"kind": kind, "name": folder, "shown": shown})
            }
            "group" => {
                let group = group_name(name);
                if group.is_empty() {
                    return error("NO_GROUP");
                }
                let Some(shown) = resolve(action, *self.group_values.get(&group).unwrap_or(&true)) else {
                    return error("UNKNOWN_ACTION");
                };
                self.group_values.insert(group.clone(), shown);
                self.save();
                json!({"kind": kind, "name": group, "shown": shown})
            }
            _ => error("UNKNOWN_KIND"),
        }
    }

    pub fn get(&self, kind: &str, name: &str) -> Value {
        match kind {
            "folder" => match match_folder(name, &self.folders) {
                Some(f) => json!({"kind": kind, "shown": *self.folder_values.get(&f).unwrap_or(&true), "name": f}),
                None => error("NO_FOLDER"),
            },
            "group" => match self.group_values.get(&group_name(name)) {
                Some(shown) => json!({"kind": kind, "name": group_name(name), "shown": shown}),
                None => error("NO_GROUP"),
            },
            _ => error("UNKNOWN_KIND"),
        }
    }

    pub fn all_shown(&self) -> bool {
        let state = self.state();
        ["folders", "groups"]
            .iter()
            .all(|k| state[k].as_object().unwrap().values().all(|v| *v == true))
    }

    /// Shows or hides everything; toggle hides everything if all is shown, else shows it.
    pub fn set_all(&mut self, action: &str) -> Value {
        let Some(shown) = resolve(action, self.all_shown()) else {
            return error("UNKNOWN_ACTION");
        };
        for f in self.folders.clone() {
            self.folder_values.insert(f, shown);
        }
        self.folder_values
            .values_mut()
            .chain(self.group_values.values_mut())
            .for_each(|v| *v = shown);
        self.save();
        json!({"kind": "all", "shown": shown})
    }

    /// Adds the groups a layout uses, shown, if they aren't known yet.
    pub fn add_groups(&mut self, groups: &[Value]) {
        let before = self.group_values.len();
        for g in groups.iter().filter_map(Value::as_str).map(group_name).filter(|g| !g.is_empty()) {
            self.group_values.entry(g).or_insert(true);
        }
        if self.group_values.len() != before {
            self.save();
        }
    }

    pub fn remove_group(&mut self, name: &str) {
        if self.group_values.remove(&group_name(name)).is_some() {
            self.save();
        }
    }

    /// The web API's answer: (body, status).
    pub fn action(&mut self, kind: &str, name: &str, action: Option<&str>) -> (Value, Option<u16>) {
        let result = match (kind, action) {
            ("all", None) => {
                let mut state = json!({"kind": "all", "shown": self.all_shown()});
                state
                    .as_object_mut()
                    .unwrap()
                    .extend(self.state().as_object().cloned().unwrap_or_default());
                state
            }
            ("all", Some(a)) => self.set_all(a),
            (k, None) => self.get(k, name),
            (k, Some(a)) => self.set(k, name, a),
        };
        match result["error"].as_str() {
            Some(e @ ("UNKNOWN_ACTION" | "UNKNOWN_KIND")) => (e.into(), Some(400)),
            Some(e) => (e.into(), Some(404)),
            None => (result, None),
        }
    }
}
