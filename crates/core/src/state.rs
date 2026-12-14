//! The program state: one JSON object, sent to the clients (layouts, web
//! app, Stream Deck plugin) as deltas and exported to out/.
//! See HyperDrive's docs/state-protocol.md.

use crate::{
    diff::{Action, Change, Path, apply_delta, diff_states},
    json::{Object, atomic_write, deep_get, deep_set, deep_unset, py_str},
    settings::Settings,
};
use parking_lot::Mutex;
use serde_json::{Value, json};
use std::{
    fs,
    path::{Path as FsPath, PathBuf},
    sync::{Arc, Weak},
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};
use tokio::sync::broadcast;

/// Changes made within this window are saved together.
pub const SAVE_DEBOUNCE: Duration = Duration::from_millis(40);
/// More changes than this are sent as a whole state (or an object as a whole).
pub const MAX_DELTA: usize = 100;
const DEFAULT_BLOCK_WATCHDOG_SECS: f64 = 30.0;
/// Large lookup tables only useful as JSON, not exported as files.
const EXPORT_EXCLUDED: [&str; 1] = ["game/stages"];

/// What the clients are told after a save.
#[derive(Clone, Debug)]
pub enum StateEvent {
    /// `program_state_update`: `{delta_index, delta}`
    Update(Arc<Value>),
    /// Too much for a delta: every client gets the whole state again.
    BigChange,
}

#[derive(Default)]
struct Inner {
    state: Object,
    /// The state as of the last save: what the layouts and out/ have.
    last_saved: Object,
    changed_paths: Vec<Path>,
    delta_index: u64,
    save_blocked: i32,
    blocked_since: Option<Instant>,
    save_pending: bool,
    timer_running: bool,
}

pub struct StateManager {
    inner: Mutex<Inner>,
    settings: Arc<Settings>,
    out_dir: PathBuf,
    events: broadcast::Sender<StateEvent>,
    me: Weak<StateManager>,
    pub load_error: Mutex<Option<String>>,
}

/// Holds saving back until dropped, so several changes go out together.
pub struct SaveBlock(Arc<StateManager>);

impl Drop for SaveBlock {
    fn drop(&mut self) {
        self.0.release_saving();
    }
}

impl StateManager {
    /// Loads `out_dir`/program_state.json, if there is one.
    pub fn new(out_dir: impl Into<PathBuf>, settings: Arc<Settings>) -> Arc<Self> {
        let sm = Arc::new_cyclic(|me| StateManager {
            inner: Default::default(),
            settings,
            out_dir: out_dir.into(),
            events: broadcast::channel(1024).0,
            me: me.clone(),
            load_error: Default::default(),
        });
        let _ = fs::create_dir_all(&sm.out_dir);
        if sm.json_path().is_file() {
            sm.load()
        } else {
            sm.export_json(&sm.inner.lock())
        }
        sm
    }

    pub fn subscribe(&self) -> broadcast::Receiver<StateEvent> {
        self.events.subscribe()
    }

    fn json_path(&self) -> PathBuf {
        self.out_dir.join("program_state.json")
    }

    fn load(&self) {
        let mut inner = self.inner.lock();
        let parsed = fs::read(self.json_path()).map_err(|e| e.to_string()).and_then(|b| {
            match serde_json::from_slice(&b).map_err(|e| e.to_string())? {
                Value::Object(map) => Ok(map),
                _ => Err("Expected an object".to_owned()),
            }
        });
        match parsed {
            Ok(mut state) => {
                state.shift_remove("notes");
                state.shift_remove("timestamp");
                inner.last_saved = state.clone();
                inner.state = state;
                inner.changed_paths.clear();
                let _ = self.events.send(StateEvent::BigChange);
            }
            Err(e) => {
                log::error!("program_state.json: {e}");
                *self.load_error.lock() = Some(format!("{}\n\n{e}", self.json_path().display()));
                inner.state.clear();
                inner.changed_paths = vec![vec![]];
                self.save(&mut inner);
            }
        }
    }

    // ---------------------------------------------------------------
    // Reading and writing

    pub fn get(&self, key: &str) -> Option<Value> {
        deep_get(&self.inner.lock().state, key).cloned()
    }

    pub fn set(&self, key: &str, value: impl Into<Value>) {
        let mut inner = self.inner.lock();
        deep_set(&mut inner.state, key, value.into());
        self.changed(&mut inner, key);
    }

    pub fn unset(&self, key: &str) {
        let mut inner = self.inner.lock();
        deep_unset(&mut inner.state, key);
        self.changed(&mut inner, key);
    }

    /// The `program_state` message, `{state, delta_index}`, encoded.
    pub fn program_state_json(&self) -> Vec<u8> {
        let inner = self.inner.lock();
        serde_json::to_vec(&json!({"state": inner.state, "delta_index": inner.delta_index})).expect("JSON")
    }

    pub fn delta_index(&self) -> u64 {
        self.inner.lock().delta_index
    }

    fn changed(&self, inner: &mut Inner, key: &str) {
        inner.changed_paths.push(key.split('.').map(String::from).collect());
        if inner.save_blocked == 0 {
            self.request_save(inner);
        } else {
            self.check_watchdog(inner);
        }
    }

    // ---------------------------------------------------------------
    // Save blocks

    pub fn save_block(&self) -> SaveBlock {
        self.block_saving(true);
        SaveBlock(self.me.upgrade().expect("StateManager alive"))
    }

    /// `watchdog` false marks a block expected to last (app startup).
    pub fn block_saving(&self, watchdog: bool) {
        let mut inner = self.inner.lock();
        inner.save_blocked += 1;
        if inner.save_blocked == 1 {
            inner.blocked_since = watchdog.then(Instant::now);
        }
    }

    pub fn release_saving(&self) {
        let mut inner = self.inner.lock();
        inner.save_blocked -= 1;
        if inner.save_blocked < 0 {
            log::error!("Save block counter went negative: a release without a block. Resetting to 0.");
            inner.save_blocked = 0;
        }
        if inner.save_blocked == 0 {
            inner.blocked_since = None;
            self.save(&mut inner);
        }
    }

    fn check_watchdog(&self, inner: &mut Inner) {
        let timeout = self
            .settings
            .get_f64("general.statemanager_block_timeout", DEFAULT_BLOCK_WATCHDOG_SECS);
        if let Some(since) = inner.blocked_since
            && timeout > 0.0
            && since.elapsed().as_secs_f64() > timeout
        {
            log::error!(
                "Saving stuck blocked ({}) for {:.1}s: forcing a save",
                inner.save_blocked,
                since.elapsed().as_secs_f64()
            );
            inner.save_blocked = 0;
            inner.blocked_since = None;
            self.save(inner);
        }
    }

    // ---------------------------------------------------------------
    // Saving

    fn request_save(&self, inner: &mut Inner) {
        inner.save_pending = true;
        if inner.timer_running {
            return; // not restarted, so a stream of changes can't postpone the save
        }
        inner.timer_running = true;
        let me = self.me.clone();
        std::thread::spawn(move || {
            std::thread::sleep(SAVE_DEBOUNCE);
            if let Some(sm) = me.upgrade() {
                sm.flush();
            }
        });
    }

    /// Saves now if changes are waiting for the scheduled save.
    pub fn flush(&self) {
        let mut inner = self.inner.lock();
        inner.timer_running = false;
        if inner.save_pending {
            self.save(&mut inner);
        }
    }

    fn save(&self, inner: &mut Inner) {
        if inner.save_blocked != 0 {
            return;
        }
        inner.save_pending = false;
        let changed = std::mem::take(&mut inner.changed_paths);
        let export_files = !self.settings.get_bool("general.disable_export");
        let (changes, delta) = diff_states(&inner.last_saved, &inner.state, &changed, Some(MAX_DELTA), export_files);
        if delta.is_empty() {
            return;
        }
        inner.delta_index += 1;
        if delta.len() <= MAX_DELTA && apply_delta(&mut inner.last_saved, &delta) {
            let message: Vec<Value> = delta
                .iter()
                .map(|c| match c.action {
                    Action::Removed => json!({"path": c.path, "action": c.action.as_str()}),
                    _ => json!({"path": c.path, "action": c.action.as_str(), "value": c.new}),
                })
                .collect();
            let update = json!({"delta_index": inner.delta_index, "delta": message});
            let _ = self.events.send(StateEvent::Update(Arc::new(update)));
        } else {
            inner.last_saved = inner.state.clone();
            let _ = self.events.send(StateEvent::BigChange);
        }
        self.export_json(inner);
        if let Some(changes) = changes {
            self.export_changes(&changes);
        }
    }

    /// Writes out/program_state.json, with a timestamp.
    fn export_json(&self, inner: &Inner) {
        let mut state = inner.state.clone();
        let now = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_secs_f64();
        state.insert("timestamp".into(), json!(now));
        if let Err(e) = atomic_write(&self.json_path(), &serde_json::to_vec(&state).expect("JSON")) {
            log::error!("Couldn't write program_state.json: {e}");
        }
    }

    // ---------------------------------------------------------------
    // out/ files: every value that isn't an object has one, named after its
    // path: a/b.txt with the value as text, or a/b.png for a local file
    // ("./...", copied) or an image's address (downloaded). Null has none.

    fn export_changes(&self, changes: &[Change]) {
        for c in changes {
            let path = c.path.iter().map(|k| k.replace('/', "_")).collect::<Vec<_>>().join("/");
            match c.action {
                Action::Added => self.create_files(&path, &c.new),
                Action::Removed => self.remove_files(&path, &c.old),
                Action::Changed => {
                    let new_file = file_name(&path, &c.new);
                    if new_file.is_none() || new_file != file_name(&path, &c.old) {
                        self.remove_files(&path, &c.old);
                    }
                    self.create_files(&path, &c.new);
                }
            }
        }
    }

    fn create_files(&self, path: &str, value: &Value) {
        if value.is_null() || excluded(path) {
            return;
        }
        if let Value::Object(map) = value {
            for (k, v) in map {
                self.create_files(&format!("{path}/{}", k.replace('/', "_")), v);
            }
            return;
        }
        let dest = self.out_dir.join(file_name(path, value).unwrap());
        let _ = fs::create_dir_all(dest.parent().unwrap());
        let result = match value.as_str().filter(|s| is_file(s)) {
            None => fs::write(&dest, py_str(value)),
            Some(local) if local.starts_with("./") => {
                let _ = fs::remove_file(&dest);
                if FsPath::new(local).exists() {
                    fs::copy(local, &dest).map(drop)
                } else {
                    Ok(())
                }
            }
            Some(url) => {
                let _ = fs::remove_file(&dest);
                let url = url.to_owned();
                std::thread::spawn(move || download_image(&url, &dest));
                Ok(())
            }
        };
        if let Err(e) = result {
            log::error!("Couldn't export {path}: {e}");
        }
    }

    fn remove_files(&self, path: &str, value: &Value) {
        if excluded(path) {
            return;
        }
        match value {
            Value::Object(map) => map
                .iter()
                .for_each(|(k, v)| self.remove_files(&format!("{path}/{}", k.replace('/', "_")), v)),
            Value::Null => {}
            v => {
                let _ = fs::remove_file(self.out_dir.join(file_name(path, v).unwrap()));
            }
        }
        let dir = self.out_dir.join(path);
        if dir.is_dir() {
            let _ = fs::remove_dir_all(dir);
        }
    }
}

fn excluded(path: &str) -> bool {
    EXPORT_EXCLUDED
        .iter()
        .any(|e| path == *e || path.strip_prefix(e).is_some_and(|r| r.starts_with('/')))
}

/// Exported as a file of its own type (copied or downloaded) instead of text.
fn is_file(s: &str) -> bool {
    s.starts_with("./") || (s.starts_with("http") && (s.ends_with(".png") || s.ends_with(".jpg")))
}

/// The file exported for `value`, relative to out/; None for objects and null.
fn file_name(path: &str, value: &Value) -> Option<String> {
    match value {
        Value::Null | Value::Object(_) => None,
        Value::String(s) if is_file(s) => Some(format!("{path}.{}", s.rsplit('.').next().unwrap())),
        _ => Some(format!("{path}.txt")),
    }
}

fn download_image(url: &str, dest: &FsPath) {
    let result = (|| -> Result<(), Box<dyn std::error::Error>> {
        let response = reqwest::blocking::Client::builder()
            .timeout(Duration::from_secs(15))
            .build()?
            .get(url)
            .send()?;
        if !response.status().is_success() {
            return Ok(());
        }
        let bytes = response.bytes()?;
        if url.ends_with(".jpg") {
            image::load_from_memory(&bytes)?.save(dest.with_extension("png"))?;
        } else {
            fs::write(dest, bytes)?;
        }
        Ok(())
    })();
    if let Err(e) = result {
        log::error!("Couldn't download {url}: {e}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn setup() -> (tempfile::TempDir, Arc<StateManager>) {
        let dir = tempfile::tempdir().unwrap();
        let settings = Arc::new(Settings::load(dir.path().join("settings.json")));
        let sm = StateManager::new(dir.path().join("out"), settings);
        (dir, sm)
    }

    #[test]
    fn saves_deltas_and_files() {
        let (dir, sm) = setup();
        let mut rx = sm.subscribe();
        {
            let _block = sm.save_block();
            sm.set("score.1.team.1.name", "Team A");
            sm.set("score.1.best_of", 3);
            sm.set("list", json!(["a", 1.0, true]));
        }
        let StateEvent::Update(update) = rx.try_recv().unwrap() else {
            panic!()
        };
        assert_eq!(update["delta_index"], 1);
        assert_eq!(update["delta"].as_array().unwrap().len(), 2);
        let out = dir.path().join("out");
        assert_eq!(fs::read_to_string(out.join("score/1/best_of.txt")).unwrap(), "3");
        assert_eq!(fs::read_to_string(out.join("list.txt")).unwrap(), "['a', 1.0, True]");

        let _block = sm.save_block();
        sm.unset("score.1.team");
        drop(_block);
        let StateEvent::Update(update) = rx.try_recv().unwrap() else {
            panic!()
        };
        assert_eq!(
            update["delta"],
            json!([{"path": ["score", "1", "team"], "action": "dictionary_item_removed"}])
        );
        assert!(!out.join("score/1/team").exists());

        // Debounced: several sets, one save
        sm.set("a", 1);
        sm.set("b", 2);
        let t = std::time::Instant::now();
        while rx.is_empty() && t.elapsed() < Duration::from_secs(5) {
            std::thread::sleep(SAVE_DEBOUNCE);
        }
        std::thread::sleep(SAVE_DEBOUNCE * 4);
        let StateEvent::Update(update) = rx.try_recv().unwrap() else {
            panic!()
        };
        assert_eq!(update["delta_index"], 3);
        assert!(rx.try_recv().is_err());

        // Reloaded from program_state.json
        let again = StateManager::new(&out, Arc::new(Settings::load(dir.path().join("settings.json"))));
        assert_eq!(again.get("score.1.best_of"), Some(json!(3)));
        assert_eq!(again.get("timestamp"), None);
    }

    #[test]
    fn big_changes_send_whole_state() {
        let (_dir, sm) = setup();
        let mut rx = sm.subscribe();
        let _block = sm.save_block();
        for i in 0..=MAX_DELTA {
            sm.set(&format!("k{i}"), i);
        }
        drop(_block);
        assert!(matches!(rx.try_recv().unwrap(), StateEvent::BigChange));
        assert_eq!(sm.delta_index(), 1);
    }
}
