//! The player list, tournament info and the results text (test_alt_text, test_player_list, test_tournament_info).
mod common;

use lightspeed_logic::alt_text::{self, fill_template, generate, load_options};
use lightspeed_logic::hub::Hub;
use lightspeed_server::{ApiCall, Host};
use serde_json::{Map, Value, json};
use std::collections::HashMap;

fn player(name: &str, twitter: &str, pronoun: &str, seed: i64, country: &str, chars: &[(&str, &str)]) -> Value {
    let character: Map<String, Value> = chars
        .iter()
        .enumerate()
        .map(|(i, (c, v))| {
            (
                (i + 1).to_string(),
                json!({"name": c, "variant": if v.is_empty() { json!({}) } else { json!({"name": v}) }}),
            )
        })
        .collect();
    json!({"mergedName": name, "name": name, "twitter": twitter, "pronoun": pronoun, "seed": seed,
        "country": if country.is_empty() { json!({}) } else { json!({"code": country}) }, "character": character})
}

fn data() -> Value {
    json!({
        "tournamentInfo": {"tournamentName": "Big House", "eventName": "Singles", "startAt": "2026-10-01", "shortLink": "bighouse"},
        "game": {"name": "Ultimate"},
        "commentary": {"1": {"mergedName": "Caster"}},
        "player_list": {"slot": {
            "1": {"player": {"1": player("Alice", "@alice", "she/her", 3, "US", &[("Fox", "Red")])}},
            "2": {"player": {"1": player("Bob", "bob", "", 1, "", &[("Falco", "")])}},
            "5": {"name": "Duo", "player": {"1": player("Cy", "", "", 0, "", &[]), "2": player("Di", "", "", 8, "", &[])}},
            "6": {"name": "", "player": {"1": player("", "", "", 0, "", &[])}},
        }},
    })
}

fn options(changes: Value) -> Map<String, Value> {
    let (_dir, ctx) = common::ctx();
    let mut o = load_options(&ctx.settings);
    o.extend(changes.as_object().unwrap().clone());
    o
}

#[test]
fn results_text() {
    let text = generate(&data(), &options(json!({})), "");
    assert_eq!(
        text.lines().take(3).collect::<Vec<_>>(),
        ["BIG HOUSE", "Singles - 2026-10-01", "Game: Ultimate"]
    );
    for line in [
        "1/ Alice (US, Fox - Red)",
        "2/ Bob (Falco)",
        "5/ Duo [Cy / Di]",
        "Commentators: Caster",
    ] {
        assert!(text.contains(line), "{text}");
    }
    assert!(!text.contains("6/") && !text.contains('@') && !text.contains("Seed") && !text.contains("start.gg"));
    assert!(text.ends_with(alt_text::FOOTER));

    let o = options(
        json!({"show_twitter": true, "show_pronoun": true, "show_seed": true, "show_bracket_link": true,
        "show_variants": false, "header_text": "Results!", "footer_text": "#BigHouse"}),
    );
    let text = generate(&data(), &o, "https://start.gg/t/event/singles");
    assert_eq!(text.lines().next(), Some("Results!"));
    for line in [
        "Bracket: https://start.gg/t/event/singles",
        "1/ Alice @alice (she/her) (US, Fox) - Seed 3",
        "2/ Bob @bob (Falco) - Seed 1",
        "5/ Duo [Cy / Di] - Seed 8",
    ] {
        assert!(text.contains(line), "{text}");
    }
    assert!(text.ends_with("#BigHouse"));
    assert!(generate(&data(), &o, "").contains("Bracket: https://start.gg/bighouse"));

    let values = HashMap::from([("name", "Bob".to_string()), ("twitter", "".into()), ("seed", "4".into())]);
    assert_eq!(fill_template("{name}[[ ({twitter})]][[ #{seed}]]", &values), "Bob #4");
    assert_eq!(fill_template("{nmae}", &values), "{nmae}");

    let o = options(json!({"mode": "template", "template_header": "{tournament} | {bracket_link}",
        "template_entry": "#{placement} [[{team}: ]]{players}[[ (seed {seed})]]", "template_player": "{name}[[ {twitter}]]",
        "template_footer": "[[Casters: {commentators}]]"}));
    assert_eq!(
        generate(&data(), &o, "link"),
        "Big House | link\n\n#1 Alice @alice (seed 3)\n#2 Bob @bob (seed 1)\n#5 Duo: Cy / Di (seed 8)\n\nCasters: Caster"
    );
    assert!(generate(&json!({}), &options(json!({})), "").contains("STANDINGS:"));
    generate(&json!({}), &options(json!({"mode": "template"})), "");
    assert_eq!(
        (1..=10).map(|x| alt_text::placement(x, "DOUBLE_ELIMINATION")).collect::<Vec<_>>(),
        [1, 2, 3, 4, 5, 5, 7, 7, 9, 9]
    );
}

fn call(hub: &Hub, method: &str, path: &str, body: Value) -> (Value, u16) {
    let call = ApiCall {
        method: method.into(),
        path: path.split('/').filter(|p| !p.is_empty()).map(Into::into).collect(),
        body,
        ..Default::default()
    };
    let reply = hub.web_api("dashboard", &call);
    (reply.body, reply.status.unwrap_or(200))
}

#[test]
fn player_list() {
    let (_dir, ctx) = common::ctx();
    let hub = Hub::new(ctx.clone(), None);
    let d = |m: &str, p: &str, b: Value| call(&hub, m, p, b);
    assert_eq!(
        d("GET", "player-list/options", json!({})).0,
        json!({"slots": 8, "playersPerSlot": 1, "charactersPerPlayer": 1, "showScores": false})
    );
    assert_eq!(ctx.state.get("player_list.slot.8.name"), Some(json!("")));
    d(
        "POST",
        "player-list/options",
        json!({"slots": "3", "playersPerSlot": 2, "showScores": true}),
    );
    assert!(ctx.state.get("player_list.slot.4").is_none());
    assert_eq!(ctx.state.get("player_list.slot.3.player.2.name"), Some(json!("")));
    assert_eq!(d("POST", "player-list/slots/2", json!({"name": "Duo", "score": 5})).0, "OK");
    assert_eq!(ctx.state.get("player_list.slot.2.score"), Some(json!(5)));
    d(
        "POST",
        "player-list/slots/2/players/1",
        json!({"gamerTag": "Cy", "prefix": "T", "country_code": "US"}),
    );
    assert_eq!(ctx.state.get("player_list.slot.2.player.1.mergedName"), Some(json!("T | Cy")));
    assert_eq!(hub.players.lock().placeholder(1), "T Cy");
    assert_eq!(d("POST", "player-list/slots/9", json!({})).1, 404);
    assert_eq!(d("POST", "player-list/slots/1/players/3", json!({})).1, 404);
    assert_eq!(d("POST", "player-list/load-standings", json!({})).1, 409);

    // Standings: slots and players per slot follow them
    hub.players.lock().load_standings(&[
        json!({"name": "", "wins": 5, "losses": 1, "winPercentage": 83, "players": [{"gamerTag": "Alice"}]}),
        json!({"name": "Team", "players": [{"gamerTag": "Bob"}]}),
    ]);
    assert_eq!(ctx.state.get("player_list.slot.1.loses"), Some(json!(1)));
    assert_eq!(ctx.state.get("player_list.slot.1.player.1.wins"), Some(json!(5)));
    assert_eq!(ctx.state.get("player_list.slot.2.name"), Some(json!("Team")));
    assert!(ctx.state.get("player_list.slot.3").is_none() && ctx.state.get("player_list.slot.1.player.2").is_none());

    let text = d("GET", "player-list/results", json!({})).0["text"].as_str().unwrap().to_string();
    assert!(text.contains("1/ Alice\n2/ Team [Bob]"), "{text}");
    d("POST", "player-list/results", json!({"options": {"footer_text": "#gg", "nope": 1}}));
    assert_eq!(ctx.settings.get("alt_text.footer_text"), Some(json!("#gg")));
    assert!(ctx.settings.get("alt_text.nope").is_none());
}

#[test]
fn tournament_info() {
    let (_dir, ctx) = common::ctx();
    let hub = Hub::new(ctx.clone(), None);
    let get = |k: &str| ctx.state.get(&format!("tournamentInfo.{k}"));
    let data = json!({"tournamentName": "Big House", "numEntrants": 32, "locationType": "offline", "startAt": 1_790_000_000,
        "endAt": "", "eventStartAt": "", "banner": "http://b", "city": "Ann Arbor"});
    hub.info.lock().update(data.as_object().unwrap());
    assert_eq!(get("tournamentName"), Some(json!("Big House")));
    assert_eq!(get("numEntrants"), Some(json!(32)));
    assert_eq!(get("city"), Some(json!("Ann Arbor")));
    assert!(get("startAt").unwrap().as_str().unwrap().ends_with("/26"));
    assert_eq!(get("tagline"), Some(json!("")));
    assert_eq!(hub.info.lock().edited_count(), 0);

    // Changed from the dashboard, then back to the tournament's
    assert_eq!(
        call(
            &hub,
            "POST",
            "tournament-info",
            json!({"tournamentName": "Mine", "numAttendees": "40", "startAt": "2026-03-07", "tagline": "Top 8"})
        )
        .0,
        "OK"
    );
    assert_eq!(get("startAt"), Some(json!("3/7/26")));
    assert_eq!(get("numAttendees"), Some(json!(40)));
    assert_eq!(ctx.settings.get("tournament_info_tagline"), Some(json!("Top 8")));
    hub.info.lock().set_banner("");
    assert_eq!(hub.info.lock().edited_count(), 3);
    hub.info.lock().revert(&["tournamentName", "banner"]);
    assert_eq!(
        (get("tournamentName"), get("banner")),
        (Some(json!("Big House")), Some(json!("http://b")))
    );

    // Loading keeps the tagline, clearing doesn't
    hub.info.lock().update(&Map::new());
    assert_eq!((get("tournamentName"), get("tagline")), (Some(json!("")), Some(json!("Top 8"))));
    assert_eq!(call(&hub, "POST", "tournament-info/clear", json!({})).0, "OK");
    assert_eq!(get("tagline"), Some(json!("")));
    assert_eq!(call(&hub, "POST", "tournament-info/load", json!({})).1, 409);
    assert_eq!(call(&hub, "POST", "tournament-info/nope", json!({})).1, 400);
}
