//! The web dashboard's API and the reporting station's session, as the pages call them.
mod common;

use lightspeed_logic::hub::Hub;
use lightspeed_server::{ApiCall, Host};
use serde_json::{Value, json};

fn call(hub: &Hub, api: &str, method: &str, path: &str, body: Value, token: Option<&str>) -> (Value, u16) {
    let call = ApiCall {
        method: method.into(),
        path: path.split('/').filter(|p| !p.is_empty()).map(Into::into).collect(),
        body,
        address: "10.0.0.2".into(),
        token: token.map(Into::into),
        ..Default::default()
    };
    let reply = hub.web_api(api, &call);
    (reply.body, reply.status.unwrap_or(200))
}

#[test]
fn pin_and_controls() {
    let (_dir, ctx) = common::ctx();
    let hub = Hub::new(ctx.clone(), None);
    hub.add_scoreboard();
    let d = |m: &str, p: &str, b: Value, t: Option<&str>| call(&hub, "dashboard", m, p, b, t);
    // Without a PIN everything is open
    assert_eq!(
        d("GET", "session", json!({}), None).0,
        json!({"pinRequired": false, "unlocked": true})
    );
    assert_eq!(
        d("GET", "status", json!({}), None).0["scoreboards"],
        json!([{"number": 1, "name": "Scoreboard 1"}])
    );

    ctx.settings.set("general.dashboard_pin", "1234".into());
    assert_eq!(d("GET", "status", json!({}), None), (json!({"detail": "PIN_REQUIRED"}), 401));
    assert_eq!(d("GET", "theme", json!({}), None).0["dark"], false);
    assert_eq!(
        d("POST", "unlock", json!({"pin": "9999"}), None),
        (json!({"error": "WRONG_PIN"}), 401)
    );
    let token = d("POST", "unlock", json!({"pin": "1234"}), None).0["token"]
        .as_str()
        .unwrap()
        .to_string();
    let t = Some(token.as_str());
    assert_eq!(d("GET", "session", json!({}), t).0["unlocked"], true);
    // The station's token doesn't open the dashboard
    let station = lightspeed_logic::reporting::token_for("1234", lightspeed_logic::reporting::STATION);
    assert_eq!(d("GET", "status", json!({}), Some(&station)).1, 401);

    // Scoreboards
    assert_eq!(d("POST", "scoreboards/add", json!({}), t).0, json!({"amount": 2}));
    assert_eq!(d("POST", "scoreboards/2/name", json!({"name": "Stream"}), t).0, "OK");
    assert_eq!(d("POST", "scoreboards/9/name", json!({"name": "x"}), t).1, 404);
    let status = d("GET", "status", json!({}), t).0;
    assert_eq!(status["scoreboards"][1], json!({"number": 2, "name": "Stream"}));
    assert_eq!(
        (
            status["tournament"]["loaded"].clone(),
            status["pinSet"].clone(),
            status["reporting"]["pending"].clone()
        ),
        (json!(false), json!(true), json!(0))
    );

    // Stream queue
    assert_eq!(d("POST", "stream-queue/streams", json!({"name": "Main"}), t).0, "OK");
    assert_eq!(
        d("POST", "stream-queue/streams/Main/scoreboard", json!({"scoreboard": 2}), t).0,
        "OK"
    );
    assert_eq!(
        d(
            "POST",
            "stream-queue/streams/Main/add-custom",
            json!({"team1": "Alpha", "team2": "Beta"}),
            t
        )
        .0,
        "OK"
    );
    assert_eq!(d("POST", "stream-queue/streams/Main/add-custom", json!({}), t).1, 400);
    assert_eq!(d("POST", "stream-queue/streams/Nope/reset", json!({}), t).1, 404);
    assert_eq!(
        d("POST", "stream-queue/options", json!({"afterSet": "load_next", "interval": 20}), t).0,
        "OK"
    );
    let options = d("GET", "stream-queue/options", json!({}), t).0;
    assert_eq!(
        (options["afterSet"].clone(), options["interval"].clone()),
        (json!("load_next"), json!(20))
    );
    let key = hub.queue.lock().model.queue("Main")[0].key.clone();
    assert_eq!(d("POST", "stream-queue/streams/Main/load", json!({"key": key}), t).0, "OK");
    assert_eq!(ctx.state.get("score.2.team.1.player.1.name"), Some(json!("Alpha")));

    // Commentary, team battle, bracket, display
    assert_eq!(
        d("POST", "commentary/options", json!({"commentators": 3, "characters": 2}), t).0,
        "OK"
    );
    assert_eq!(
        d("GET", "commentary/options", json!({}), t).0,
        json!({"commentators": 3, "characters": 2})
    );
    assert_eq!(
        d("POST", "team-battle/options", json!({"mode": "FIRST_TO", "players": 4}), t).0,
        "OK"
    );
    let battle = d("GET", "team-battle/options", json!({}), t).0;
    assert_eq!((battle["mode"].clone(), battle["players"].clone()), (json!("FIRST_TO"), json!(4)));
    assert_eq!(d("POST", "team-battle/teams/1", json!({"name": "Reds"}), t).0, "OK");
    assert_eq!(ctx.state.get("team_battle.team.1.sponsor"), Some(json!("Reds")));
    assert_eq!(d("POST", "team-battle/teams/2/players/9", json!({}), t).1, 404);
    assert_eq!(d("GET", "bracket/options", json!({}), t).0["loaded"], false);
    assert_eq!(d("POST", "bracket/channels/nope", json!({}), t).1, 404);
    assert_eq!(d("POST", "display/groups", json!({"name": "Overlay"}), t).0, "OK");
    assert_eq!(d("POST", "player-list/options", json!({}), t), (json!("NO_PLAYER_LIST"), 404));

    // Reporting needs a start.gg event
    assert_eq!(d("GET", "reporting/sets", json!({}), t).0["error"], "NO_TOURNAMENT");
    assert_eq!(d("GET", "reporting/submissions", json!({}), t).0, json!({"submissions": []}));

    // The station's own PIN
    let r = |m: &str, p: &str, b: Value, t: Option<&str>| call(&hub, "reporting", m, p, b, t);
    assert_eq!(
        r("GET", "session", json!({}), None).0,
        json!({"pinRequired": false, "unlocked": true, "enabled": true})
    );
    ctx.settings.set("web_reporting.station_pin", "777".into());
    assert_eq!(r("GET", "sets", json!({}), None), (json!({"detail": "STATION_PIN_REQUIRED"}), 401));
    let station = r("POST", "unlock", json!({"pin": "777"}), None).0["token"]
        .as_str()
        .unwrap()
        .to_string();
    assert_eq!(r("GET", "sets", json!({}), Some(&station)).0["error"], "NO_TOURNAMENT");
}
