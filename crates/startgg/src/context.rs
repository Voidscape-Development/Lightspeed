//! What the provider needs from the app: the loaded game (start.gg ids to
//! the game's characters and stages), the local player database, the
//! settings, the countries and the tournament terms.

use lightspeed_core::{countries::Countries, json::Object, terms};
use serde_json::Value;

pub trait Context: Send + Sync {
    /// The loaded game (codename, smashgg_game_id, ...), None without one.
    fn selected_game(&self) -> Option<Object>;
    /// The game's character (key, info) for a start.gg character id.
    fn character_from_startgg_id(&self, id: &Value) -> Option<(String, Object)>;
    /// The game's stage (key, info) for a start.gg stage id.
    fn stage_from_startgg_id(&self, id: &Value) -> Option<(String, Object)>;
    /// A character of the game by its key.
    fn character(&self, key: &str) -> Option<Object>;
    /// The character's images for a skin, as the layouts get them.
    fn character_assets(&self, codename: &str, skin: i64) -> Value;
    /// Profile fields come from the local player database (general.local_player_data).
    fn use_local_player_data(&self) -> bool;
    fn saved_player(&self, tag: &str) -> Option<Object>;
    fn save_players(&self, players: Vec<Object>);
    fn countries(&self) -> &Countries;
    /// A round or phase name ("match" or "phase" terms), with its `{0}` filled.
    fn term(&self, kind: &str, key: &str, args: &[&str]) -> String;
}

/// `term()` from a `Terms`, for implementations that hold one.
pub fn term_from(t: &terms::Terms, kind: &str, key: &str, args: &[&str]) -> String {
    let template = if kind == "match" { t.match_name(key) } else { t.phase_name(key) };
    template.map(|s| terms::format(s, args)).unwrap_or_default()
}
