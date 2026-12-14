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
