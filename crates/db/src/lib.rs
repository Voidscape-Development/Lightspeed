//! The local player database: players kept in memory, saved to HyperDrive's
//! SQLite file (user_data/players.db) with the same table, so an existing
//! database is used as it is.

use anyhow::Result;
use indexmap::IndexMap;
use lightspeed_core::{
    json::{Object, py_str},
    socials,
};
use parking_lot::{Mutex, RwLock};
use rusqlite::{Connection, params_from_iter};
use serde_json::Value;
use std::{fs, path::Path, path::PathBuf};
use tokio::sync::broadcast;

/// The columns saved from a player (everything but id and tag).
pub const FIELDS: [&str; 10] = [
    "prefix",
    "gamerTag",
    "name",
    "twitter",
    "socials",
    "country_code",
    "state_code",
    "mains",
    "pronoun",
    "custom_textbox",
];
/// Saved as JSON, the others as text.
const JSON_FIELDS: [&str; 2] = ["socials", "mains"];

const SCHEMA: &str = r#"
CREATE TABLE IF NOT EXISTS players (
    id INTEGER NOT NULL, tag VARCHAR NOT NULL, prefix VARCHAR, "gamerTag" VARCHAR NOT NULL, name VARCHAR,
    twitter VARCHAR, socials JSON, country_code VARCHAR, state_code VARCHAR, mains JSON, pronoun VARCHAR,
    custom_textbox VARCHAR, PRIMARY KEY (id));
CREATE UNIQUE INDEX IF NOT EXISTS ix_players_tag ON players (tag);
"#;

/// The key a player is saved under: prefix + gamerTag, or just gamerTag.
pub fn make_tag(prefix: Option<&str>, gamer_tag: Option<&str>) -> String {
    let (prefix, tag) = (prefix.unwrap_or("").trim(), gamer_tag.unwrap_or("").trim());
    if prefix.is_empty() {
        tag.to_owned()
    } else {
        format!("{prefix} {tag}")
    }
}

pub fn tag_of(player: &Object) -> String {
    make_tag(
        player.get("prefix").and_then(Value::as_str),
        player.get("gamerTag").and_then(Value::as_str),
    )
}

pub struct PlayerDb {
    path: PathBuf,
    /// {tag: player}. Fields that aren't saved (avatar, seed...) only live here.
    players: RwLock<IndexMap<String, Object>>,
    /// Held from taking the copy to save until it's written, so saves keep their order.
    conn: Mutex<Connection>,
    updated: broadcast::Sender<()>,
}

impl PlayerDb {
    /// Opens (or creates) the database, importing the legacy
    /// local_players.json into an empty one.
    pub fn open(path: impl Into<PathBuf>) -> Result<Self> {
        let path = path.into();
        if let Some(dir) = path.parent() {
            fs::create_dir_all(dir)?;
        }
        let conn = Connection::open(&path)?;
        conn.execute_batch(SCHEMA)?;
        add_missing_columns(&conn)?;
        let db = PlayerDb {
            players: RwLock::new(read_rows(&conn)?),
            conn: Mutex::new(conn),
            updated: broadcast::channel(16).0,
            path,
        };
        if db.players.read().is_empty() {
            db.migrate_legacy();
        }
        Ok(db)
    }

    /// Fires after every change.
    pub fn subscribe(&self) -> broadcast::Receiver<()> {
        self.updated.subscribe()
    }

    fn migrate_legacy(&self) {
        let legacy = self.path.with_file_name("local_players.json");
        if !legacy.exists() {
            return;
        }
        match read_json(&legacy) {
            Ok(players) => {
                log::info!("Importing {} players from local_players.json", players.len());
                *self.players.write() = players.into_iter().map(|p| (tag_of(&p), p)).collect();
                self.save();
                let mut backup = legacy.with_extension("json.bak");
                if backup.exists() {
                    let now = std::time::SystemTime::now()
                        .duration_since(std::time::UNIX_EPOCH)
                        .unwrap_or_default()
                        .as_secs();
                    backup = legacy.with_extension(format!("json.{now}.bak"));
                }
                let _ = fs::rename(&legacy, backup);
            }
            Err(e) => log::error!("Couldn't import local_players.json: {e}"),
        }
    }

    /// Loads the players again after the file was edited elsewhere. Fields
    /// that aren't saved are kept.
    pub fn reload(&self) -> Result<()> {
        let saved = read_rows(&self.conn.lock())?;
        let mut players = self.players.write();
        players.retain(|tag, _| saved.contains_key(tag));
        for (tag, player) in saved {
            let entry = players.entry(tag).or_default();
            FIELDS.iter().for_each(|f| drop(entry.shift_remove(*f)));
            entry.extend(player);
        }
        drop(players);
        let _ = self.updated.send(());
        Ok(())
    }

    // ---------------------------------------------------------------
    // Lookups

    pub fn get(&self, tag: &str) -> Option<Object> {
        self.players.read().get(tag).cloned()
    }

    pub fn contains(&self, tag: &str) -> bool {
        self.players.read().contains_key(tag)
    }

    /// The first player whose gamerTag is `tag`, ignoring case.
    pub fn get_by_gamer_tag(&self, tag: &str) -> Option<Object> {
        let tag = tag.to_lowercase();
        self.players
            .read()
            .values()
            .find(|p| p.get("gamerTag").and_then(Value::as_str).is_some_and(|g| g.to_lowercase() == tag))
            .cloned()
    }

    pub fn snapshot(&self) -> IndexMap<String, Object> {
        self.players.read().clone()
    }

    // ---------------------------------------------------------------
    // Editing

    /// Adds or merges players. Without `overwrite`, mains are merged per game
    /// and socials per platform; `keep_existing` (general.disable_overwrite)
    /// makes the saved fields win over the incoming ones.
    pub fn add_players(&self, incoming: Vec<Object>, overwrite: bool, keep_existing: bool) {
        let mut players = self.players.write();
        for mut player in incoming {
            let tag = tag_of(&player);
            if tag.trim().is_empty() {
                log::warn!("Not adding a player without a tag");
                continue;
            }
            socials::normalize(&mut player);
            match players.get_mut(&tag) {
                Some(entry) if overwrite => {
                    if let (Some(Value::Object(mut mains)), Some(Value::Object(new))) = (entry.get("mains").cloned(), player.get("mains")) {
                        mains.extend(new.clone());
                        player.insert("mains".into(), mains.into());
                    }
                    *entry = player;
                }
                None => {
                    for mains in player
                        .get_mut("mains")
                        .and_then(Value::as_object_mut)
                        .into_iter()
                        .flat_map(|m| m.values_mut())
                    {
                        for main in mains.as_array_mut().into_iter().flatten().filter_map(Value::as_array_mut) {
                            if main.len() == 1 {
                                main.push(0.into());
                            }
                        }
                    }
                    players.insert(tag, player);
                }
                Some(entry) => {
                    let mut mains = entry.get("mains").and_then(Value::as_object).cloned().unwrap_or_default();
                    for (game, list) in player.get("mains").and_then(Value::as_object).cloned().unwrap_or_default() {
                        let known = mains.get(&game).and_then(Value::as_array).cloned().unwrap_or_default();
                        let list: Vec<Value> = list
                            .as_array()
                            .cloned()
                            .unwrap_or_default()
                            .into_iter()
                            .map(|mut main| {
                                if let Some(m) = main.as_array_mut().filter(|m| m.len() == 1) {
                                    let skin = known.iter().find(|k| k.get(0) == m.first()).and_then(|k| k.get(1).cloned());
                                    m.push(skin.unwrap_or(0.into()));
                                }
                                main
                            })
                            .collect();
                        mains.insert(game, list.into());
                    }
                    let (saved, new) = (socials::get(entry), socials::get(&player));
                    let merged = if keep_existing {
                        let mut kept = player.clone();
                        kept.extend(std::mem::take(entry));
                        *entry = kept;
                        socials::merge(&new, &saved)
                    } else {
                        entry.extend(player);
                        socials::merge(&saved, &new)
                    };
                    entry.insert("mains".into(), mains.into());
                    if !merged.is_empty() || entry.contains_key("socials") {
                        entry.insert("twitter".into(), merged.get("twitter").cloned().unwrap_or_else(|| "".into()));
                        entry.insert("socials".into(), merged.into());
                    }
                }
            }
        }
        drop(players);
        self.changed();
    }

    /// Saves an edited player, maybe renamed (`old_tag` None for a new one).
    /// Returns the new tag, or None if it's empty or taken by another player.
    pub fn update_player(&self, old_tag: Option<&str>, player: Object) -> Option<String> {
        let new_tag = tag_of(&player);
        if new_tag.is_empty() {
            return None;
        }
        let mut players = self.players.write();
        if Some(new_tag.as_str()) != old_tag && players.contains_key(&new_tag) {
            return None;
        }
        let mut entry = old_tag.and_then(|t| players.get(t).cloned()).unwrap_or_default();
        entry.extend(player);
        for key in ["prefix", "gamerTag"] {
            let v = entry.get(key).and_then(Value::as_str).unwrap_or("").trim().to_owned();
            entry.insert(key.into(), v.into());
        }
        socials::normalize(&mut entry);
        if let Some(old) = old_tag.filter(|t| *t != new_tag) {
            players.shift_remove(old);
        }
        players.insert(new_tag.clone(), entry);
        drop(players);
        self.changed();
        Some(new_tag)
    }

    pub fn delete_players<S: AsRef<str>>(&self, tags: &[S]) {
        let mut players = self.players.write();
        tags.iter().for_each(|t| drop(players.shift_remove(t.as_ref())));
        drop(players);
        self.changed();
    }

    // ---------------------------------------------------------------
    // Import and export, in the format of local_players.json

    pub fn import_json(&self, path: &Path) -> Result<usize> {
        let players = read_json(path)?;
        let count = players.len();
        self.add_players(players, false, false);
        Ok(count)
    }

    pub fn export_json(&self, path: &Path) -> Result<()> {
        let list: Vec<Object> = self
            .snapshot()
            .into_values()
            .map(|p| p.into_iter().filter(|(k, _)| FIELDS.contains(&k.as_str())).collect())
            .collect();
        Ok(fs::write(path, serde_json::to_vec_pretty(&list)?)?)
    }

    // ---------------------------------------------------------------
    // Saving

    fn changed(&self) {
        self.save();
        let _ = self.updated.send(());
    }

    pub fn save(&self) {
        let mut conn = self.conn.lock();
        let players = self.snapshot();
        if let Err(e) = write_rows(&mut conn, &players) {
            log::error!("Couldn't save the player database: {e}");
        }
    }
}

fn add_missing_columns(conn: &Connection) -> Result<()> {
    let existing: Vec<String> = conn
        .prepare("PRAGMA table_info(players)")?
        .query_map([], |r| r.get(1))?
        .collect::<Result<_, _>>()?;
    for field in FIELDS.iter().filter(|f| !existing.iter().any(|e| e == *f)) {
        let ty = if JSON_FIELDS.contains(field) { "JSON" } else { "VARCHAR" };
        conn.execute(&format!(r#"ALTER TABLE players ADD COLUMN "{field}" {ty}"#), [])?;
    }
    Ok(())
}

fn columns() -> String {
    FIELDS.iter().map(|f| format!(r#""{f}""#)).collect::<Vec<_>>().join(", ")
}

/// The saved players as {tag: player}; unset fields are left out.
fn read_rows(conn: &Connection) -> Result<IndexMap<String, Object>> {
    let mut stmt = conn.prepare(&format!("SELECT tag, {} FROM players ORDER BY id", columns()))?;
    let rows = stmt.query_map([], |row| {
        let mut player = Object::new();
        for (i, field) in FIELDS.iter().enumerate() {
            let Some(text) = row.get::<_, Option<String>>(i + 1)? else {
                continue;
            };
            let value = if JSON_FIELDS.contains(field) {
                serde_json::from_str(&text).unwrap_or(Value::Null)
            } else {
                text.into()
            };
            if !value.is_null() {
                player.insert(field.to_string(), value);
            }
        }
        socials::normalize(&mut player);
        Ok((row.get::<_, String>(0)?, player))
    })?;
    Ok(rows.collect::<Result<_, _>>()?)
}

/// Makes the table hold exactly `players`, in one transaction.
fn write_rows(conn: &mut Connection, players: &IndexMap<String, Object>) -> Result<()> {
    let tx = conn.transaction()?;
    let saved = read_rows(&tx)?;
    let sets = FIELDS.iter().map(|f| format!(r#""{f}" = ?"#)).collect::<Vec<_>>().join(", ");
    for tag in saved.keys().filter(|t| !players.contains_key(*t)) {
        tx.execute("DELETE FROM players WHERE tag = ?", [tag])?;
    }
    for (tag, player) in players {
        if tag.is_empty() {
            continue;
        }
        let values: Vec<Option<String>> = FIELDS
            .iter()
            .map(|f| match player.get(*f) {
                None | Some(Value::Null) => (*f == "gamerTag").then(String::new),
                Some(Value::String(s)) if JSON_FIELDS.contains(f) => {
                    Some(serde_json::from_str::<Value>(s).map(|v| v.to_string()).unwrap_or("{}".into()))
                }
                Some(v) if JSON_FIELDS.contains(f) => Some(v.to_string()),
                Some(v) => Some(py_str(v)),
            })
            .collect();
        let row_tag = make_tag(values[0].as_deref(), values[1].as_deref());
        let mut params: Vec<Option<String>> = values;
        if saved.contains_key(tag) {
            params.push(Some(tag.clone()));
            params.insert(0, Some(row_tag));
            tx.execute(
                &format!(r#"UPDATE players SET tag = ?, {sets} WHERE tag = ?"#),
                params_from_iter(params),
            )?;
        } else {
            params.insert(0, Some(row_tag));
            tx.execute(
                &format!("INSERT INTO players (tag, {}) VALUES (?{})", columns(), ", ?".repeat(FIELDS.len())),
                params_from_iter(params),
            )?;
        }
    }
    Ok(tx.commit()?)
}

/// Players from a file in the format of local_players.json.
fn read_json(path: &Path) -> Result<Vec<Object>> {
    let list: Vec<Value> = serde_json::from_slice(&fs::read(path)?)?;
    let mut seen = std::collections::HashSet::new();
    Ok(list
        .into_iter()
        .filter_map(|v| v.as_object().cloned())
        .filter_map(|mut p| {
            let tag = tag_of(&p);
            if tag.is_empty() || !seen.insert(tag) {
                return None;
            }
            if let Some(Value::String(mains)) = p.get("mains") {
                p.insert(
                    "mains".into(),
                    serde_json::from_str(mains).unwrap_or_else(|_| Value::Object(Object::new())),
                );
            }
            socials::normalize(&mut p);
            Some(p)
        })
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn p(v: Value) -> Object {
        v.as_object().unwrap().clone()
    }

    #[test]
    fn saves_merges_and_reloads() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("players.db");
        fs::write(
            dir.path().join("local_players.json"),
            r#"[{"prefix": "T ", "gamerTag": "Beast", "mains": "{\"ssbu\": [[\"mario\", 2]]}"}]"#,
        )
        .unwrap();
        let db = PlayerDb::open(&path).unwrap();
        assert_eq!(db.get("T Beast").unwrap()["mains"], json!({"ssbu": [["mario", 2]]}));
        assert!(dir.path().join("local_players.json.bak").exists());

        db.add_players(
            vec![p(
                json!({"prefix": "T", "gamerTag": "Beast", "mains": {"ssbu": [["mario"]]}, "twitter": "b", "seed": 3}),
            )],
            false,
            false,
        );
        let beast = db.get("T Beast").unwrap();
        assert_eq!(beast["mains"], json!({"ssbu": [["mario", 2]]}));
        assert_eq!(beast["socials"], json!({"twitter": "b"}));

        assert_eq!(
            db.update_player(Some("T Beast"), p(json!({"prefix": "", "gamerTag": " Beast "})))
                .as_deref(),
            Some("Beast")
        );
        db.add_players(vec![p(json!({"gamerTag": "Other", "country_code": "US"}))], false, false);
        assert_eq!(db.update_player(Some("Other"), p(json!({"gamerTag": "Beast"}))), None);

        let again = PlayerDb::open(&path).unwrap();
        let snap = again.snapshot();
        assert_eq!(snap.keys().collect::<Vec<_>>(), ["Beast", "Other"]);
        assert!(!snap["Beast"].contains_key("seed"));
        assert_eq!(snap["Other"]["country_code"], "US");

        again.delete_players(&["Other"]);
        db.reload().unwrap();
        assert!(!db.contains("Other") && db.get("Beast").unwrap().contains_key("seed"));
    }
}
