use lightspeed_core::countries::Countries;
use lightspeed_core::terms::Terms;
use lightspeed_core::{Settings, StateManager};
use lightspeed_db::PlayerDb;
use lightspeed_games::Games;
use lightspeed_tournament::AppContext;
use parking_lot::RwLock;
use std::sync::Arc;

/// A context with a game (Mario, Fox; stages bf, fd, tc) loaded.
pub fn ctx() -> (tempfile::TempDir, Arc<AppContext>) {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let config = r#"{"name": "Ultimate", "character_to_codename": {"Mario": {"codename": "mario"}, "Fox": {"codename": "fox"}},
        "stage_to_codename": {"Battlefield": {"codename": "bf"}, "Final Destination": {"codename": "fd"}, "Town": {"codename": "tc"}}}"#;
    std::fs::create_dir_all(root.join("user_data/games/ssbu/base_files")).unwrap();
    std::fs::write(root.join("user_data/games/ssbu/base_files/config.json"), config).unwrap();
    let settings = Arc::new(Settings::load(root.join("user_data/settings.json")));
    let state = StateManager::new(root.join("out"), settings.clone());
    let games = Games::new(root, state.clone());
    games.load_games();
    games.load_game("ssbu", false, false);
    let ctx = Arc::new(AppContext {
        state,
        settings,
        games,
        db: Arc::new(PlayerDb::open(root.join("user_data/local_players.db")).unwrap()),
        countries: Countries::default(),
        terms: RwLock::new(Terms::load(root.join("user_data/tournament_terms.json"))),
    });
    (dir, ctx)
}
