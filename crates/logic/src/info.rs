//! Tournament Info (HyperDrive's TournamentInfoWidget): what the layouts show about the event,
//! `tournamentInfo.*`. Filled from the loaded tournament; anything can be changed afterwards, and a
//! field changed since knows the tournament's value to go back to.

use lightspeed_core::json::{ValueExt, py_str};
use lightspeed_tournament::AppContext;
use serde_json::{Map, Value, json};
use std::path::PathBuf;
use std::sync::Arc;

pub const TEXT_FIELDS: [&str; 8] = [
    "tournamentName",
    "eventName",
    "address",
    "cityState",
    "shortLink",
    "timezone",
    "hashtag",
    "discord",
];
pub const DATE_FIELDS: [&str; 2] = ["startAt", "endAt"];
pub const NUMBER_FIELDS: [&str; 2] = ["numEntrants", "numAttendees"];
/// locationType's values and labels
pub const LOCATION_TYPES: [(&str, &str); 4] = [
    ("", "Not set"),
    ("offline", "In person"),
    ("online", "Online"),
    ("hybrid", "Hybrid"),
];
/// The user's own line, kept between sessions and when a tournament loads
pub const TAGLINE: &str = "tagline";
const TAGLINE_SETTING: &str = "tournament_info_tagline";
/// Timestamps that have no field, exported as dates
const OTHER_DATES: [&str; 2] = ["eventStartAt", "eventEndAt"];

/// A Unix time's local (year, month, day).
fn local_date(secs: f64) -> Option<(i16, i8, i8)> {
    let date = jiff::Timestamp::from_second(secs as i64)
        .ok()?
        .to_zoned(jiff::tz::TimeZone::system())
        .date();
    Some((date.year(), date.month(), date.day()))
}

/// A Unix time's local date as M/d/yyyy, "" if it isn't one.
pub fn short_date(secs: f64) -> String {
    local_date(secs).map_or(String::new(), |(y, m, d)| format!("{m}/{d}/{y}"))
}

/// "yyyy-mm-dd" (the fields' and the browser's form) as the layouts get it: M/d/yy, en-US's short date.
fn export_date(iso: &str) -> Option<String> {
    let mut parts = iso.splitn(3, '-').map(|p| p.parse::<u32>().ok());
    let (y, m, d) = (parts.next()??, parts.next()??, parts.next()??);
    (y >= 2000 && (1..=12).contains(&m) && (1..=31).contains(&d)).then(|| format!("{m}/{d}/{:02}", y % 100))
}

pub struct TournamentInfo {
    ctx: Arc<AppContext>,
    /// Each field's value; dates as yyyy-mm-dd, "" for not set
    pub values: Map<String, Value>,
    /// The tournament's values, of the fields it filled, and its banner
    pub loaded: Map<String, Value>,
}

impl TournamentInfo {
    pub fn new(ctx: Arc<AppContext>) -> Self {
        let mut i = Self {
            ctx,
            values: Map::new(),
            loaded: Map::new(),
        };
        for key in TEXT_FIELDS.into_iter().chain(["locationType"]) {
            i.set(key, &json!(""));
        }
        let tagline = i.ctx.settings.get_str(TAGLINE_SETTING).unwrap_or_default();
        i.set(TAGLINE, &tagline.into());
        i
    }

    pub fn fields() -> impl Iterator<Item = &'static str> {
        TEXT_FIELDS
            .into_iter()
            .chain(DATE_FIELDS)
            .chain(NUMBER_FIELDS)
            .chain(["locationType", TAGLINE])
    }

    pub fn get(&self, key: &str) -> String {
        self.values.get(key).map(py_str).unwrap_or_default()
    }

    /// Changes a field (a number or date given as text is read) and exports it. False for an
    /// unknown field or a value it can't take.
    pub fn set(&mut self, key: &str, value: &Value) -> bool {
        let text = py_str(value).trim().to_string();
        let (stored, exported): (Value, Value) = if DATE_FIELDS.contains(&key) {
            match export_date(&text) {
                Some(date) => (text.into(), date.into()),
                None => return false,
            }
        } else if NUMBER_FIELDS.contains(&key) {
            let n = value
                .as_i64()
                .or_else(|| text.parse::<f64>().ok().map(|f| f as i64))
                .unwrap_or(0)
                .max(0);
            (n.into(), n.into())
        } else if key == "locationType" {
            if !LOCATION_TYPES.iter().any(|l| l.0 == text) {
                return false;
            }
            (text.clone().into(), text.into())
        } else if TEXT_FIELDS.contains(&key) || key == TAGLINE {
            let text = if value.is_null() { String::new() } else { py_str(value) };
            (text.clone().into(), text.into())
        } else {
            return false;
        };
        if key == TAGLINE && self.ctx.settings.get_str(TAGLINE_SETTING).unwrap_or_default() != stored.text() {
            self.ctx.settings.set(TAGLINE_SETTING, stored.clone());
        }
        self.values.insert(key.into(), stored);
        self.ctx.state.set(&format!("tournamentInfo.{key}"), exported);
        true
    }

    pub fn is_edited(&self, key: &str) -> bool {
        self.loaded.get(key).is_some_and(|v| Some(v) != self.values.get(key))
    }

    pub fn banner(&self) -> String {
        self.ctx
            .state
            .get("tournamentInfo.banner")
            .map(|b| b.text().to_string())
            .unwrap_or_default()
    }

    pub fn banner_removed(&self) -> bool {
        self.loaded.get("banner").is_some_and(|b| b.truthy()) && self.banner().is_empty()
    }

    pub fn edited_count(&self) -> usize {
        Self::fields().filter(|k| self.is_edited(k)).count() + self.banner_removed() as usize
    }

    pub fn set_banner(&self, url: &str) {
        self.ctx.state.set("tournamentInfo.banner", url);
    }

    /// Goes back to the tournament's values.
    pub fn revert(&mut self, keys: &[&str]) {
        for key in keys {
            match self.loaded.get(*key).cloned() {
                Some(v) if *key == "banner" => self.set_banner(v.text()),
                Some(v) => {
                    self.set(key, &v);
                }
                None => {}
            }
        }
    }

    /// Takes the tournament's data (TournamentDataManager's UpdateData): without `initial_load`,
    /// what it doesn't fill is emptied first.
    pub fn update(&mut self, data: &Map<String, Value>) {
        let _block = self.ctx.state.save_block();
        if !data.get("initial_load").is_some_and(|v| v.truthy()) {
            for key in TEXT_FIELDS.into_iter().chain(["locationType"]) {
                self.set(key, &json!(""));
            }
            for key in NUMBER_FIELDS {
                self.set(key, &json!(0));
            }
            for key in ["logo", "banner"] {
                self.ctx.state.set(&format!("tournamentInfo.{key}"), "");
            }
        }
        let mut loaded = Map::new();
        for (key, value) in data.iter().filter(|(k, _)| *k != "initial_load") {
            if Self::fields().any(|f| f == key) && !value.is_null() {
                let value = if DATE_FIELDS.contains(&key.as_str()) {
                    match value.as_f64().or_else(|| value.as_str()?.parse().ok()).and_then(local_date) {
                        Some((y, m, d)) => json!(format!("{y:04}-{m:02}-{d:02}")),
                        None => continue,
                    }
                } else if key == "locationType" && !LOCATION_TYPES.iter().any(|l| value.as_str() == Some(l.0)) {
                    json!("")
                } else {
                    value.clone()
                };
                self.set(key, &value);
                loaded.insert(key.clone(), self.values[key].clone());
            } else {
                let info = match value.as_f64().or_else(|| value.as_str()?.parse().ok()).and_then(local_date) {
                    Some((y, m, d)) if OTHER_DATES.contains(&key.as_str()) => json!(format!("{m:02}/{d:02}/{:02}", y % 100)),
                    _ => value.clone(),
                };
                if key == "banner" {
                    loaded.insert(key.clone(), json!(info.text()));
                }
                self.ctx.state.set(&format!("tournamentInfo.{key}"), info);
            }
        }
        self.loaded = loaded;
    }

    /// Empties everything, the tagline too, which loading keeps.
    pub fn clear(&mut self) {
        self.set(TAGLINE, &json!(""));
        self.update(&Map::new());
    }
}

// ---------------------------------------------------- icon

pub fn logo_path(ctx: &AppContext) -> PathBuf {
    ctx.games.path("layout/logo.png")
}

/// Saves an image (a file's or a download's bytes) as the layouts' logo.
pub fn save_logo(ctx: &AppContext, bytes: &[u8]) -> Result<(), String> {
    let image = image::load_from_memory(bytes).map_err(|e| e.to_string())?;
    image.save(logo_path(ctx)).map_err(|e| e.to_string())
}

pub fn download_logo(ctx: &AppContext, url: &str) -> Result<(), String> {
    let bytes = reqwest::blocking::Client::new()
        .get(url)
        .header("User-Agent", "Mozilla/5.0")
        .send()
        .and_then(|r| r.error_for_status())
        .and_then(|r| r.bytes())
        .map_err(|e| e.to_string())?;
    save_logo(ctx, &bytes)
}

pub fn default_logo(ctx: &AppContext) -> Result<(), String> {
    std::fs::copy(ctx.games.path("assets/icons/icon.png"), logo_path(ctx))
        .map(|_| ())
        .map_err(|e| e.to_string())
}
