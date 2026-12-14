use super::*;
use lightspeed_core::Settings;

fn write(root: &Path, file: &str, text: &str) {
    std::fs::create_dir_all(root.join(file).parent().unwrap()).unwrap();
    if file.ends_with(".png") {
        image::RgbaImage::new(200, 100).save(root.join(file)).unwrap();
    } else {
        std::fs::write(root.join(file), text).unwrap();
    }
}

fn setup() -> (tempfile::TempDir, Arc<Games>, Arc<StateManager>) {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let game = json!({
        "name": "Ultimate", "smashgg_game_id": 1386,
        "character_to_codename": {
            "Mario": {"codename": "mario", "smashgg_name": "Mario", "skin_name": {"1": {"name": "Dr. Mario", "is_different_character": true}}},
            "Luigi": {"codename": "luigi", "modded": true},
            "Bowser": {"codename": "koopa", "locale": {"en": "King Koopa"}},
        },
        "stage_to_codename": {"Battlefield": {"codename": "battlefield", "smashgg_id": 311}},
        "preset_colors": [{"name": "Red", "value": "ff0000"}],
        "alternate_versions": [{"name": "Ultimate (Modded)"}],
    });
    for (file, text) in [
        ("assets/characters.json", r#"{"entities": {"character": [{"id": 1302, "name": "Mario", "videogameId": 1386}]}}"#.to_owned()),
        ("user_data/games/ssbu/base_files/config.json", game.to_string()),
        ("user_data/games/ssbu/base_files/icon/config.json", r#"{"prefix": "chara_2_", "postfix": "_", "type": ["icon"]}"#.into()),
        ("user_data/games/ssbu/base_files/icon/chara_2_mario_00.png", "".into()),
        ("user_data/games/ssbu/base_files/icon/chara_2_mario_01.png", "".into()),
        ("user_data/games/ssbu/base_files/icon/chara_2_koopa_00.png", "".into()),
        ("user_data/games/ssbu/full/config.json", r#"{"prefix": "", "postfix": "_", "type": ["full"], "average_size": {"x": 100, "y": 100}, "eyesights": {"mario": {"0": {"x": 1, "y": 2}}}}"#.into()),
        ("user_data/games/ssbu/full/mario_00.png", "".into()),
        ("user_data/games/ssbu/stage_icon/config.json", r#"{"prefix": "stage_", "postfix": "", "type": ["stage_icon"]}"#.into()),
        ("user_data/games/ssbu/stage_icon/stage_battlefield.png", "".into()),
        ("user_data/games/ssbu/base_files/css/game.css", "a{}".into()),
    ] {
        write(root, file, &text);
    }
    let state = StateManager::new(root.join("out"), Arc::new(Settings::load(root.join("settings.json"))));
    let games = Games::new(root, state.clone());
    (dir, games, state)
}

#[test]
fn loads_a_game() {
    let (dir, games, state) = setup();
    assert!(games.load_games().is_empty());
    assert_eq!(games.games().keys().collect::<Vec<_>>(), ["ssbu", "ssbu__alt_0"]);
    assert_eq!(games.find_game("startgg", &json!("1386")).as_deref(), Some("ssbu"));
    games.load_game("ssbu", false, false);
    let game = state.get("game").unwrap();
    assert_eq!(game["codename"], "ssbu");
    assert_eq!(game["logo"], "./user_data/games/ssbu//base_files/logo.png");
    assert_eq!(game["has_modded_content"], true);
    assert_eq!(
        game["stages"]["battlefield"]["path"],
        "./user_data/games/ssbu/stage_icon/stage_battlefield.png"
    );
    assert!(dir.path().join("out/css/game.css").is_file());

    let l = games.loaded();
    assert_eq!(l.biggest_complete_pack, "base_files/icon", "full lacks Mario's second skin");
    assert_eq!(
        l.stock_icons["Mario"][&1],
        "./user_data/games/ssbu/base_files/icon/chara_2_mario_01.png"
    );
    assert!(l.stock_icons["Luigi"].is_empty());
    drop(l);
    let labels: Vec<String> = games.character_items().into_iter().map(|i| i.label).collect();
    assert_eq!(labels, ["King Koopa / Bowser", "Mario"], "Luigi is modded");
    let assets = games.character_assets("mario", 1, None);
    assert_eq!(
        assets["base_files/icon"]["asset"],
        "./user_data/games/ssbu//base_files/icon/chara_2_mario_01.png"
    );
    assert_eq!(
        assets["full"],
        json!({"type": ["full"], "asset": "./user_data/games/ssbu//full/mario_00.png", "eyesight": {"x": 1, "y": 2}, "average_size": {"x": 100, "y": 100}})
    );
    let skins = games.skin_items("Mario");
    assert_eq!(skins.iter().map(|s| s.label.as_str()).collect::<Vec<_>>(), ["0", "Dr. Mario"]);
    assert_eq!(
        (&skins[1].data["name"], &skins[1].data["en_skin_name"]),
        (&json!("Dr. Mario"), &json!("Dr. Mario"))
    );
    assert_eq!(games.web_characters()["King Koopa"]["skins"].as_array().unwrap().len(), 1);
    let icon = games.skin_icon(&skins[0].data).unwrap();
    assert_eq!(icon.dimensions(), (128, 96));
    assert_eq!(
        games
            .stage_icon(&state.get("game.stages.battlefield").unwrap())
            .unwrap()
            .dimensions(),
        (64, 32)
    );
    assert_eq!(games.character_from_startgg_id(&json!(1302)).unwrap().0, "Mario");
    assert_eq!(games.startgg_character_id("Mario"), Some(1302));
    assert_eq!(games.stage_from_startgg_id(&json!("311")).unwrap().0, "Battlefield");

    // The alternate version has the modded characters
    games.load_game("ssbu__alt_0", false, false);
    assert_eq!(state.get("game.mods_active"), Some(json!(true)));
    assert_eq!(games.character_items().len(), 3);
}

#[test]
fn pack_order_and_initials() {
    let assets = json!({"full": {"type": "full"}, "icon": {"type": ["icon"]}, "stage": {"type": ["stage_icon"]}, "portrait": {"type": ["portrait"]}, "base_files": {}});
    assert_eq!(icon_pack_order(assets.as_object().unwrap(), "full"), ["full", "icon", "portrait"]);
    assert_eq!(
        (initials("Baby Luigi"), initials("mario"), initials("")),
        ("BL".into(), "MA".into(), "?".into())
    );
}
