mod common;

use lightspeed_core::json::Object;
use lightspeed_logic::hub::Hub;
use lightspeed_logic::strike::Ruleset;
use lightspeed_server::actions::{Source, by_name, run_action};
use lightspeed_server::{Host, Reply};
use serde_json::{Value, json};

fn obj(v: Value) -> Object {
    v.as_object().cloned().unwrap_or_default()
}

/// Runs an action with a body and a query, like a page would.
fn call(hub: &Hub, name: &str, body: Value, query: Value) -> (Value, Option<u16>) {
    let source = Source {
        body: obj(body),
        query: obj(query),
        ..Default::default()
    };
    match run_action(hub, by_name(name), &source) {
        Ok(Reply { body, status }) => (body, status),
        Err(e) => (e.message.into(), Some(e.status)),
    }
}

fn state(hub: &Hub, key: &str) -> Value {
    hub.ctx.state.get(key).unwrap_or(Value::Null)
}

#[test]
fn scoreboards_and_scores() {
    let (_dir, ctx) = common::ctx();
    let hub = Hub::new(ctx, None);
    assert_eq!(hub.scoreboard_number(&json!(1)).unwrap_err().status, 503);
    hub.add_scoreboard();
    assert_eq!(hub.scoreboard_number(&json!("2")).unwrap_err().status, 404);
    assert_eq!(hub.scoreboard_number(&json!("1")).unwrap(), 1);

    call(&hub, "team_scoreup", json!({"scoreboardNumber": 1, "team": 2}), json!({}));
    assert_eq!(state(&hub, "score.1.team.2.score"), 1);
    call(
        &hub,
        "set_team_data",
        json!({"scoreboardNumber": 1, "team": 1, "player": 1, "gamerTag": "Pat", "mains": {"ssbu": [["mario", 2]]}}),
        json!({}),
    );
    assert_eq!(state(&hub, "score.1.team.1.player.1.character.1.en_name"), "Mario");
    call(&hub, "swap_teams", json!({"scoreboardNumber": 1}), json!({}));
    assert_eq!(call(&hub, "get_swap", json!({"scoreboardNumber": 1}), json!({})).0, "True");
    assert_eq!(state(&hub, "score.1.team.2.player.1.name"), "Pat");
    assert_eq!(state(&hub, "score.1.team.1.score"), 1);
}

#[test]
fn stage_strike_from_team_pages() {
    let (_dir, ctx) = common::ctx();
    let hub = Hub::new(ctx, None);
    hub.add_scoreboard();
    hub.set_ruleset(Ruleset {
        neutral: vec!["bf".into(), "fd".into(), "tc".into()],
        strike_order: vec![1, 1],
        ..Default::default()
    });
    assert_eq!(state(&hub, "score.ruleset")["neutralStages"][0]["codename"], "bf");

    let t1 = json!({"team": "1"});
    let t2 = json!({"team": "2"});
    call(&hub, "rps_win", json!({"winner": 0}), t1.clone());
    // Team 2 can't strike on team 1's turn
    assert_eq!(
        call(&hub, "stage_clicked", json!({"codename": "bf"}), t2.clone()),
        (json!("NOT_YOUR_TURN"), Some(409))
    );
    call(&hub, "stage_clicked", json!({"codename": "bf"}), t1.clone());
    call(&hub, "confirm_clicked", json!({}), t1.clone());
    assert_eq!(call(&hub, "stage_strike_undo", json!({}), t2.clone()).1, Some(409));
    call(&hub, "stage_clicked", json!({"codename": "fd"}), t2.clone());
    call(&hub, "confirm_clicked", json!({}), t2.clone());
    assert_eq!(state(&hub, "score.1.stage_strike")["selectedStage"], "tc");

    // Both teams report the winner, then the score follows
    assert_eq!(
        call(&hub, "match_win", json!({"winner": 1}), t1.clone()).0,
        "WAITING_FOR_OTHER_TEAM"
    );
    assert_eq!(
        state(&hub, "score.1.stage_strike")["pendingWinner"],
        json!({"winner": 1, "team": 1})
    );
    assert_eq!(call(&hub, "match_win", json!({"winner": 1}), t2.clone()).0, "OK");
    assert_eq!(state(&hub, "score.1.team.2.score"), 1);

    // Characters for the next game reach the scoreboard once both teams sent theirs
    call(&hub, "report_characters", json!({"characters": {"1": {"1": [["Fox", 1]]}}}), t1);
    assert_eq!(state(&hub, "score.1.team.1.player.1.character.1.name"), "");
    call(
        &hub,
        "report_characters",
        json!({"characters": {"2": {"1": [["Mario", 0]]}}}),
        t2.clone(),
    );
    assert_eq!(state(&hub, "score.1.team.1.player.1.character.1.en_name"), "Fox");
    assert_eq!(state(&hub, "score.1.team.2.player.1.character.1.en_name"), "Mario");

    assert_eq!(call(&hub, "reset", json!({}), t2).1, Some(403));
    call(&hub, "reset", json!({}), json!({}));
    assert_eq!(state(&hub, "score.1.team.2.score"), 0);

    let page = call(&hub, "ruleset", json!({}), json!({})).0;
    assert_eq!((page["scoreboard"].clone(), page["teams"][0]["team"].clone()), (json!(1), json!(1)));
}

fn call_path(hub: &Hub, name: &str, path: Value, body: Value) -> (Value, Option<u16>) {
    let source = Source {
        path: obj(path),
        body: obj(body),
        ..Default::default()
    };
    match run_action(hub, by_name(name), &source) {
        Ok(Reply { body, status }) => (body, status),
        Err(e) => (e.message.into(), Some(e.status)),
    }
}

#[test]
fn display_battle_and_commentary() {
    let (dir, ctx) = common::ctx();
    for page in ["layout/scoreboard/index.html", "layout/commentators/tag.html"] {
        std::fs::create_dir_all(dir.path().join(page).parent().unwrap()).unwrap();
        std::fs::write(dir.path().join(page), "").unwrap();
    }
    let hub = Hub::new(ctx, None);
    hub.add_scoreboard();
    let display = |kind: &str, name: Value, action: Value| {
        call_path(&hub, "display", json!({"kind": kind, "name": name, "action": action}), json!({}))
    };
    assert_eq!(display("folder", json!("scoreboard"), json!("hide")).0["shown"], false);
    assert_eq!(display("folder", json!("scoreboard"), Value::Null).0["shown"], false);
    assert_eq!(display("folder", json!("nope"), json!("hide")), (json!("NO_FOLDER"), Some(404)));
    assert_eq!(
        display("folder", json!("scoreboard"), json!("nope")),
        (json!("UNKNOWN_ACTION"), Some(400))
    );
    assert_eq!(
        display("other", json!("scoreboard"), Value::Null),
        (json!("UNKNOWN_KIND"), Some(400))
    );
    assert_eq!(display("group", json!("nope"), Value::Null), (json!("NO_GROUP"), Some(404)));
    let all = call_path(&hub, "display_state", json!({}), json!({})).0;
    assert_eq!(
        (all["shown"].clone(), all["folders"]["scoreboard"].clone()),
        (json!(false), json!(false))
    );
    assert_eq!(
        call_path(&hub, "display_all", json!({"action": "show"}), json!({})).0,
        json!({"kind": "all", "shown": true})
    );
    assert_eq!(state(&hub, "display.folders.scoreboard"), true);
    call(&hub, "display_register", json!({"groups": ["Main"]}), json!({}));
    call(&hub, "display_register", json!({"groups": "not a list"}), json!({}));
    assert_eq!(display("group", json!("main"), Value::Null).0["shown"], true);

    // Team battle
    assert_eq!(
        call_path(&hub, "team_battle_scoreup", json!({"team": 3}), json!({})),
        (json!("ERROR : team must be 1 or 2"), Some(400))
    );
    assert_eq!(
        call_path(&hub, "team_battle_set_active", json!({"team": 2, "player": 5}), json!({})).1,
        Some(400)
    );
    call_path(&hub, "team_battle_set_active", json!({"team": 2, "player": 1}), json!({}));
    call_path(&hub, "team_battle_scoreup", json!({"team": 1}), json!({}));
    assert_eq!(
        call(&hub, "get_team_battle", json!({}), json!({})).0["team"]["2"]["player"]["1"]["dynamic_spinner"],
        2
    );
    call_path(&hub, "team_battle_scoredown", json!({"team": 1}), json!({}));
    assert_eq!(state(&hub, "team_battle.team.2.player.1.dynamic_spinner"), 3);

    // Commentary
    call_path(
        &hub,
        "set_commentary_data",
        json!({"caster": 3}),
        json!({"gamerTag": "Caster", "prefix": "LS"}),
    );
    assert_eq!(state(&hub, "commentary.3.mergedName"), "LS | Caster");
    assert_eq!(call_path(&hub, "get_comms", json!({}), json!({})).0["3"]["name"], "Caster");
}

#[test]
fn a_scoreboard_can_have_its_own_ruleset() {
    let (_dir, ctx) = common::ctx();
    let hub = Hub::new(ctx, None);
    hub.add_scoreboard();
    hub.add_scoreboard();
    hub.edit_ruleset(0, |r| r.neutral = vec!["bf".into()]);
    // Its own ruleset starts as a copy of the shared one, and edits stay on it
    hub.set_own_ruleset(2, true);
    hub.edit_ruleset(2, |r| r.neutral.push("fd".into()));
    assert_eq!(hub.ruleset_for(2).neutral, ["bf", "fd"]);
    assert_eq!(hub.ruleset_for(1).neutral, ["bf"]);
    assert_eq!(state(&hub, "score.2.ruleset")["neutralStages"][1]["codename"], "fd");
    // The shared one no longer reaches it
    hub.edit_ruleset(0, |r| r.ban_count = 2);
    assert_eq!((hub.ruleset_for(1).ban_count, hub.ruleset_for(2).ban_count), (2, 0));
    assert_eq!(state(&hub, "score.ruleset")["neutralStages"].as_array().unwrap().len(), 1);
    // Back to the shared one
    hub.set_own_ruleset(2, false);
    assert_eq!(hub.ruleset_for(2), hub.ruleset_for(0));
    assert_eq!(state(&hub, "score.2.ruleset")["neutralStages"].as_array().unwrap().len(), 1);
}
