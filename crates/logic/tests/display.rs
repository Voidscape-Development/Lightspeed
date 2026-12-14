use lightspeed_core::Settings;
use lightspeed_logic::display::{Display, group_name, layout_folders, match_folder, resolve};
use serde_json::{Value, json};
use std::path::Path;
use std::sync::Arc;

pub fn make_layouts(root: &Path) {
    for path in [
        "scoreboard/ssbultimate.html",
        "scoreboard - MTF/fgc.html",
        "commentators/tag.html",
        "include/globals.js",
        "include/page.html",
        "deprecated/README.txt",
        "deprecated/player_list/index.html",
        "empty/index.css",
    ] {
        let full = root.join(path);
        std::fs::create_dir_all(full.parent().unwrap()).unwrap();
        std::fs::write(full, "").unwrap();
    }
}

#[test]
fn helpers() {
    assert_eq!(group_name("  Main   Stage "), "main stage");
    assert_eq!(group_name("a,b"), "a b");
    assert_eq!(group_name(&"x".repeat(100)).len(), 40);
    assert_eq!(resolve("SHOW", false), Some(true));
    assert_eq!(resolve("nope", false), None);
    assert_eq!(
        (resolve("hide", true), resolve("toggle", true), resolve("toggle", false)),
        (Some(false), Some(false), Some(true))
    );

    let dir = tempfile::tempdir().unwrap();
    make_layouts(dir.path());
    let folders = layout_folders(dir.path());
    assert_eq!(folders, ["commentators", "player_list", "scoreboard", "scoreboard - MTF"]);
    assert_eq!(match_folder("Scoreboard", &folders).as_deref(), Some("scoreboard"));
    assert_eq!(match_folder("scoreboard - mtf", &folders).as_deref(), Some("scoreboard - MTF"));
    assert_eq!(match_folder("nope", &folders), None);
    assert!(layout_folders(Path::new("/does/not/exist")).is_empty());
}

#[test]
fn controls() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("layout");
    make_layouts(&root);
    let settings = Arc::new(Settings::load(dir.path().join("settings.json")));
    let mut c = Display::new(&root, settings.clone());
    let state = c.state();
    assert!(state["folders"].as_object().unwrap().values().all(|v| v == true));
    assert_eq!(state["groups"], json!({}));

    assert_eq!(
        c.set("folder", "SCOREBOARD", "hide"),
        json!({"kind": "folder", "name": "scoreboard", "shown": false})
    );
    assert_eq!(c.state()["folders"]["scoreboard"], false);
    assert_eq!(settings.get("display_controls.folders"), Some(json!({"scoreboard": false})));
    assert_eq!(c.set("folder", "scoreboard", "toggle")["shown"], true);
    assert_eq!(settings.get("display_controls.folders"), Some(json!({})));
    assert_eq!(c.set("folder", "nope", "hide"), json!({"error": "NO_FOLDER"}));
    assert_eq!(c.set("folder", "scoreboard", "explode"), json!({"error": "UNKNOWN_ACTION"}));
    assert_eq!(c.set("thing", "scoreboard", "hide"), json!({"error": "UNKNOWN_KIND"}));

    // Groups are added the first time they're used
    assert_eq!(c.get("group", "Main"), json!({"error": "NO_GROUP"}));
    assert_eq!(c.set("group", "Main", "hide")["shown"], false);
    assert_eq!(c.get("group", "main")["shown"], false);
    c.add_groups(&[json!("main"), json!("Top 8"), json!(""), Value::Null]);
    assert_eq!(c.state()["groups"], json!({"main": false, "top 8": true}));

    assert!(!c.all_shown());
    assert_eq!(c.set_all("toggle")["shown"], true);
    assert!(c.all_shown());
    assert_eq!(c.set_all("toggle")["shown"], false);
    let state = c.state();
    assert!(
        state["folders"]
            .as_object()
            .unwrap()
            .values()
            .chain(state["groups"].as_object().unwrap().values())
            .all(|v| v == false)
    );
    c.set_all("show");
    c.set("folder", "commentators", "hide");
    c.set("group", "top 8", "hide");
    c.remove_group("MAIN");
    assert!(c.state()["groups"].get("main").is_none());

    // Saved: a new one starts where this one was
    let mut again = Display::new(&root, settings);
    assert_eq!(again.state(), c.state());
    assert_eq!(
        (
            again.get("folder", "commentators")["shown"].clone(),
            again.get("group", "top 8")["shown"].clone()
        ),
        (json!(false), json!(false))
    );

    // A new layout folder starts out shown
    make_layouts(&root.join("new_layout"));
    std::fs::create_dir_all(root.join("bracket")).unwrap();
    std::fs::write(root.join("bracket/index.html"), "").unwrap();
    again.refresh_folders();
    assert_eq!(again.state()["folders"]["bracket"], true);
}
