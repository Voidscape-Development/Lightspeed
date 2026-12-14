//! The app's game, player database, settings, countries and terms, as the provider needs them.

use lightspeed_core::countries::Countries;
use lightspeed_core::json::Object;
use lightspeed_core::terms::Terms;
use lightspeed_core::{Settings, StateManager};
use lightspeed_db::PlayerDb;
use lightspeed_games::Games;
use lightspeed_startgg::Context;
use parking_lot::RwLock;
use serde_json::Value;
use std::sync::Arc;

pub struct AppContext {
    pub state: Arc<StateManager>,
    pub settings: Arc<Settings>,
    pub games: Arc<Games>,
    pub db: Arc<PlayerDb>,
    pub countries: Countries,
    pub terms: RwLock<Terms>,
}

impl AppContext {
    /// The loaded game's codename, None without one.
    pub fn game_codename(&self) -> Option<String> {
        self.games
            .loaded()
            .game
            .get("codename")
            .and_then(Value::as_str)
            .filter(|c| !c.is_empty())
            .map(String::from)
    }

    /// Saves players, keeping the saved fields when general.disable_overwrite is on.
    pub fn add_players(&self, players: Vec<Object>) {
        self.db
            .add_players(players, false, self.settings.get_bool("general.disable_overwrite"));
    }
}

impl Context for AppContext {
    fn selected_game(&self) -> Option<Object> {
        let game = self.games.loaded().game.clone();
        (!game.is_empty()).then_some(game)
    }
    fn character_from_startgg_id(&self, id: &Value) -> Option<(String, Object)> {
        self.games.character_from_startgg_id(id)
    }
    fn stage_from_startgg_id(&self, id: &Value) -> Option<(String, Object)> {
        self.games.stage_from_startgg_id(id)
    }
    fn character(&self, key: &str) -> Option<Object> {
        self.games.loaded().characters.get(key).cloned()
    }
    fn character_assets(&self, codename: &str, skin: i64) -> Value {
        self.games.character_assets(codename, skin, None).into()
    }
    fn use_local_player_data(&self) -> bool {
        self.settings.get_bool("general.local_player_data")
    }
    fn saved_player(&self, tag: &str) -> Option<Object> {
        self.db.get(tag)
    }
    fn save_players(&self, players: Vec<Object>) {
        self.add_players(players)
    }
    fn countries(&self) -> &Countries {
        &self.countries
    }
    fn term(&self, kind: &str, key: &str, args: &[&str]) -> String {
        lightspeed_startgg::context::term_from(&self.terms.read(), kind, key, args)
    }
}
