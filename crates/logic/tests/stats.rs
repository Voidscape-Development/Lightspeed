//! Port of test_head_to_head, plus player media, history entries and the commentary preview.
mod common;

use lightspeed_logic::hub::Hub;
use lightspeed_logic::media;
use lightspeed_logic::stats::*;
use serde_json::{Value, json};

fn char(c: &str) -> Value {
    let mut name = c.to_string();
    name[..1].make_ascii_uppercase();
    json!({"character": {"1": {"codename": c, "name": name}}})
}

fn set(winner: i64, score: Value, ts: i64, p1: &str, p2: &str, winners: &[i64], stages: &[&str]) -> Value {
    let games: Vec<Value> = winners
        .iter()
        .enumerate()
        .map(|(i, w)| {
            let st = stages
                .get(i)
                .filter(|s| !s.is_empty())
                .map_or(Value::Null, |s| json!({"codename": s, "name": s.to_uppercase()}));
            json!({"winner": w, "p1": p1, "p2": p2, "stage": st})
        })
        .collect();
    json!({"winner": winner, "score": score, "timestamp": ts, "p1_char": char(p1), "p2_char": char(p2), "games": games})
}

fn sets() -> Vec<Value> {
    vec![
        set(
            0,
            json!([3, 2]),
            600,
            "mario",
            "link",
            &[1, 1, 0, 0, 0],
            &["bf", "sv", "bf", "ps2", "bf"],
        ),
        set(1, json!([1, 3]), 500, "mario", "link", &[1, 0, 1, 1], &["fd"; 4]),
        set(1, json!([0, 2]), 400, "mario", "samus", &[1, 1], &[]),
        set(0, json!(["W", "L"]), 300, "mario", "link", &[], &[]),
        set(0, json!([2, 1]), 200, "pikachu", "link", &[1, 0, 0], &[]),
        json!({"winner": null, "score": [0, 0]}),
    ]
}

fn codenames(entries: &Value, keys: &[&str]) -> Vec<Vec<String>> {
    entries
        .as_array()
        .unwrap()
        .iter()
        .map(|e| {
            keys.iter()
                .map(|k| e[k]["character"]["1"]["codename"].as_str().unwrap().into())
                .collect()
        })
        .collect()
}

#[test]
fn record_and_clutch() {
    let h = head_to_head(&sets());
    assert_eq!(h["sets"], json!([3, 2]));
    assert_eq!(h["games"], json!([6, 8]));
    assert_eq!(h["streak"], json!({"winner": 0, "count": 1}));
    assert_eq!(h["form"], json!([0, 1, 1, 0, 0]));
    assert_eq!((h["first_met"].clone(), h["last_met"].clone()), (json!(200), json!(600)));
    assert_eq!(h["game1"], json!([0, 4]));
    assert_eq!(h["deciders"], json!([2, 0]));
    assert_eq!(h["comebacks"], json!([2, 0]));
    assert_eq!(h["reverse_sweeps"], json!([1, 0]));
}

#[test]
fn characters_and_stages() {
    let h = head_to_head(&sets());
    assert_eq!(
        codenames(&h["matchups"], &["p1", "p2"]),
        [["mario", "link"], ["pikachu", "link"], ["mario", "samus"]]
    );
    assert_eq!(
        h["matchups"]
            .as_array()
            .unwrap()
            .iter()
            .map(|m| m["games"].clone())
            .collect::<Vec<_>>(),
        [json!([4, 5]), json!([2, 1]), json!([0, 2])]
    );
    assert_eq!(h["matchups"][0]["p1"]["character"]["1"]["name"], "Mario");
    let usage: Vec<Vec<(String, i64, i64)>> = h["usage"]
        .as_array()
        .unwrap()
        .iter()
        .map(|side| {
            side.as_array()
                .unwrap()
                .iter()
                .map(|u| {
                    (
                        u["character"]["1"]["codename"].as_str().unwrap().into(),
                        u["games"].as_i64().unwrap(),
                        u["won"].as_i64().unwrap(),
                    )
                })
                .collect()
        })
        .collect();
    assert_eq!(
        usage,
        [
            vec![("mario".into(), 11, 4), ("pikachu".into(), 3, 2)],
            vec![("link".into(), 12, 6), ("samus".into(), 2, 2)]
        ]
    );
    let stages: Vec<(String, Value)> = h["stages"]
        .as_array()
        .unwrap()
        .iter()
        .map(|s| (s["stage"]["codename"].as_str().unwrap().into(), s["games"].clone()))
        .collect();
    assert_eq!(
        stages,
        [
            ("fd".into(), json!([1, 3])),
            ("bf".into(), json!([2, 1])),
            ("sv".into(), json!([0, 1])),
            ("ps2".into(), json!([1, 0]))
        ]
    );
    assert_eq!(h["stages"][0]["stage"]["name"], "FD");
    assert!(head_to_head(&[]).is_null());
    assert!(head_to_head(&[json!({"winner": null})]).is_null());
}

#[test]
fn mirror() {
    let mirrored: Vec<Value> = sets().iter().map(mirror_set).collect();
    let (m, h) = (head_to_head(&mirrored), head_to_head(&sets()));
    for key in ["sets", "games", "game1", "deciders", "comebacks", "reverse_sweeps"] {
        let mut r = h[key].as_array().unwrap().clone();
        r.reverse();
        assert_eq!(m[key], json!(r), "{key}");
    }
    assert_eq!(
        m["form"],
        json!(
            h["form"]
                .as_array()
                .unwrap()
                .iter()
                .map(|w| 1 - w.as_i64().unwrap())
                .collect::<Vec<_>>()
        )
    );
    let mut usage = h["usage"].as_array().unwrap().clone();
    usage.reverse();
    assert_eq!(m["usage"], json!(usage));
    assert_eq!(codenames(&m["matchups"], &["p1", "p2"])[0], ["link", "mario"]);
    assert_eq!(m["stages"][0]["games"], json!([3, 1]));
    assert_eq!(mirrored.iter().map(mirror_set).collect::<Vec<_>>(), sets());
}

#[test]
fn entries() {
    assert_eq!(date(0), (1970, 1, 1));
    assert_eq!(date(1_700_000_000), (2023, 11, 14));
    let e = history_set_entry(&json!({"placement": 5, "seed": "9", "bracket_type": "DOUBLE_ELIMINATION", "event_date": 1_700_000_000}));
    assert_eq!(
        (
            e["spr"].clone(),
            e["event_date_month"].clone(),
            e["event_date_day"].clone(),
            e["event_date_year"].clone()
        ),
        (json!(2), json!("November"), json!("14"), json!("2023"))
    );
    let e = last_set_entry(&json!({"round_name": "Winners Round 1", "player1_score": 2, "player2_name": "Kestrel"}));
    assert_eq!(
        (e["player_score"].clone(), e["oponent_name"].clone(), e["player_char"].clone()),
        (json!(2), json!("Kestrel"), json!({}))
    );
}

#[test]
fn player_media_and_preview() {
    let (dir, ctx) = common::ctx();
    let ud = dir.path().join("user_data");
    for d in ["player_avatar", "sponsor_logo", "custom_player_export/azure"] {
        std::fs::create_dir_all(ud.join(d)).unwrap();
    }
    std::fs::write(ud.join("player_avatar/Azure.png"), b"png").unwrap();
    std::fs::write(ud.join("sponsor_logo/GG.png"), b"png").unwrap();
    std::fs::write(ud.join("custom_player_export/azure/bio.txt"), "Two-time champion\n").unwrap();
    std::fs::write(ud.join("custom_player_export/azure/stats.json"), r#"{"wins": 12}"#).unwrap();
    std::fs::write(ud.join("custom_player_export/azure/photo.jpg"), b"jpg").unwrap();

    assert_eq!(
        media::sponsor_paths("HD | GG"),
        [
            "./user_data/sponsor_logo/HD _ GG.png",
            "./user_data/sponsor_logo/HD.png",
            "./user_data/sponsor_logo/GG.png"
        ]
    );
    media::export_player_media(&ctx, "Azure", "HD | GG", "score.1.team.1.player.1");
    let p = ctx.state.get("score.1.team.1.player.1").unwrap();
    assert_eq!(p["avatar"], "./user_data/player_avatar/Azure.png");
    assert_eq!(p["sponsor_logo"], "./user_data/sponsor_logo/GG.png");
    assert_eq!(p["sponsor_logos"], json!({"1": "./user_data/sponsor_logo/GG.png"}));
    assert_eq!(
        p["custom"],
        json!({"bio": "Two-time champion", "photo": "./user_data/custom_player_export/azure/photo.jpg", "stats": {"wins": 12}})
    );

    // Changed files are exported again
    std::fs::write(ud.join("custom_player_export/azure/bio.txt"), "Three-time champion").unwrap();
    media::refresh(&ctx, false);
    assert_eq!(
        ctx.state.get("score.1.team.1.player.1.custom.bio"),
        Some(json!("Three-time champion"))
    );
    ctx.settings.set(media::SETTING, false.into());
    media::refresh(&ctx, false);
    assert_eq!(ctx.state.get("score.1.team.1.player.1.custom"), None);
    ctx.settings.set(media::SETTING, true.into());

    // The preview without a tournament: media only
    let hub = Hub::new(ctx.clone(), None);
    let r = hub.commentary_preview(&json!([[{"name": "Azure", "team": "HD", "id": [1, 2]}], [{"gamerTag": "Nobody"}]]));
    assert_eq!(r["stats"], false);
    assert!(r["recent_sets"].is_null());
    assert_eq!(r["teams"][0][0]["custom"]["stats"], json!({"wins": 12}));
    assert_eq!(r["teams"][0][0]["avatar"], "./user_data/player_avatar/Azure.png");
    assert_eq!(r["teams"][1][0]["custom"], json!({}));
    assert!(r["teams"][0][0].get("last_sets").is_none());
    assert_eq!(hub.commentary_preview(&Value::Null)["teams"], json!([]));
    // 1st seed against 9th: 6 placement rounds apart in double elimination
    hub.add_scoreboard();
    ctx.state.set("score.1.team.1.player.1.seed", 1);
    ctx.state.set("score.1.team.2.player.1.seed", 9);
    let source = lightspeed_server::actions::Source {
        path: json!({"scoreboardNumber": "1"}).as_object().unwrap().clone(),
        ..Default::default()
    };
    lightspeed_server::actions::run_action(&*hub, lightspeed_server::actions::by_name("stats_upset_factor"), &source).unwrap();
    assert_eq!(ctx.state.get("score.1.upset_factor"), Some(json!(6)));
    assert_eq!(hub.commentary_preview(&json!([["x"], null]))["teams"], json!([[], []]));
}

#[test]
fn a_players_files_are_saved_where_they_are_looked_for() {
    let (dir, ctx) = common::ctx();
    let root = media::root(&ctx);
    // An avatar is saved as the tag alone, then over the one there is
    assert_eq!(media::new_avatar_path(&root, "HD", "Azure"), "./user_data/player_avatar/Azure.png");
    let source = dir.path().join("photo.jpg");
    image::RgbImage::new(2, 2).save(&source).unwrap();
    media::save_png(&root, &source, "./user_data/player_avatar/HD Azure.png").unwrap();
    assert_eq!(
        media::find_avatar(&root, "HD", "Azure").unwrap(),
        "./user_data/player_avatar/HD Azure.png"
    );
    assert_eq!(
        media::new_avatar_path(&root, "HD", "Azure"),
        "./user_data/player_avatar/HD Azure.png"
    );
    // It was converted, not just renamed
    let saved = media::on_disk(&root, "./user_data/player_avatar/HD Azure.png");
    assert_eq!(
        image::ImageReader::open(saved).unwrap().with_guessed_format().unwrap().format(),
        Some(image::ImageFormat::Png)
    );
    assert!(media::save_png(&root, &dir.path().join("missing.jpg"), "./user_data/player_avatar/X.png").is_err());

    // Custom data goes in the folder there is, else one named after the tag
    assert_eq!(media::custom_folder(&root, "Azure", "HD"), "./user_data/custom_player_export/Azure");
    std::fs::create_dir_all(root.join("user_data/custom_player_export/AZURE")).unwrap();
    std::fs::write(root.join("user_data/custom_player_export/AZURE/bio.txt"), "hi").unwrap();
    assert_eq!(media::custom_folder(&root, "Azure", "HD"), "./user_data/custom_player_export/AZURE");
    assert_eq!(media::custom_files(&root, "./user_data/custom_player_export/AZURE"), ["bio.txt"]);
}
