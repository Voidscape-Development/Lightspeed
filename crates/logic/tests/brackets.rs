//! The Hub's brackets: phases built here, a start.gg phase group, exports, focus actions, saving.
mod common;

use lightspeed_logic::hub::Hub;
use lightspeed_server::Reply;
use lightspeed_server::actions::{Source, by_name, run_action};
use lightspeed_tournament::Event;
use serde_json::{Value, json};

fn call(hub: &Hub, name: &str, body: Value, query: Value) -> (Value, Option<u16>) {
    let obj = |v: Value| v.as_object().cloned().unwrap_or_default();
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

#[test]
fn local_phase_and_focus() {
    let (_dir, ctx) = common::ctx();
    let hub = Hub::new(ctx.clone(), None);
    // A double elimination phase of the 8 local slots, on the main channel
    let phases = ctx.state.get("bracket.phases").unwrap();
    assert_eq!(phases.as_array().unwrap().len(), 1);
    assert_eq!(phases[0]["source"], "local");
    assert_eq!(phases[0]["channels"], json!(["main"]));
    let bracket = ctx.state.get("bracket.bracket").unwrap();
    assert!(bracket["sides"]["losers"].as_array().is_some_and(|l| !l.is_empty()));
    assert!(ctx.state.get("bracket.channels.main.placement").is_some_and(|p| p.is_object()));

    // Names typed in the player list show in the bracket
    hub.brackets_do(|b| b.local()[0] = json!({"name": "", "players": [{"gamerTag": "Azure"}]}));
    hub.export_rosters();
    hub.export_brackets();
    assert_eq!(ctx.state.get("bracket.rosters.local.slot.1.player.1.name"), Some(json!("Azure")));
    assert_eq!(ctx.state.get("bracket.players.slot.1.player.1.name"), Some(json!("Azure")));
    let first = ctx
        .state
        .get("bracket.bracket.sets")
        .unwrap()
        .as_object()
        .unwrap()
        .values()
        .find(|s| s["players"][0]["id"] == 1)
        .cloned()
        .unwrap();
    assert_eq!(first["players"][0]["name"], "Azure");

    let (state, status) = call(&hub, "bracket_focus", Value::Null, Value::Null);
    assert_eq!(status, None);
    assert_eq!(state["channel"], "main");
    assert!(!state["rounds"].as_array().unwrap().is_empty());
    assert_eq!(call(&hub, "bracket_focus", Value::Null, json!({"channel": "nope"})).1, Some(404));

    let (state, _) = call(&hub, "bracket_focus_set", json!({"move": 1}), Value::Null);
    assert_eq!(state["focus"]["mode"], "rounds");
    assert_eq!(state["focus"]["rounds"], json!(["winners:1"]));
    assert_eq!(ctx.state.get("bracket.focus.main.rounds"), Some(json!(["winners:1"])));
    assert_eq!(call(&hub, "bracket_focus_set", json!({"move": "x"}), Value::Null).1, Some(400));
    assert_eq!(call(&hub, "bracket_focus_set", json!({"phase": "nope"}), Value::Null).1, Some(404));
    let (state, _) = call(&hub, "bracket_focus_set", json!({"projected": "toggle"}), Value::Null);
    assert_eq!(state["projected"], true);
    let (state, _) = call(&hub, "bracket_focus_set", json!({"mode": "side", "side": "losers"}), Value::Null);
    assert_eq!(state["focus"]["label"], "Losers Side");
    assert_eq!(ctx.settings.get("bracket_focus_channels.main.mode"), Some(json!("side")));

    // A second channel with its own phase
    let second = hub.brackets_do(|b| {
        let id = b.new_phase("SINGLE_ELIMINATION", Some("Top 8"));
        b.focus.add("Side cam", Some(json!("phase1")));
        id
    });
    assert_eq!(ctx.state.get("bracket.channels.Side cam.phaseId"), Some(json!("phase1")));
    assert_eq!(ctx.state.get("bracket.channels.main.phaseId"), Some(json!(second)));
    let (state, _) = call(&hub, "bracket_focus_set", json!({"phase": second}), json!({"channel": "Side cam"}));
    assert_eq!(state["phase"], json!(second));

    // Saved, and loaded again
    drop(hub);
    let hub = Hub::new(ctx.clone(), None);
    let b = hub.brackets.lock();
    assert_eq!(b.tournament.phases.len(), 2);
    assert_eq!(b.rosters["local"][0]["players"][0]["gamerTag"], "Azure");
    assert_eq!(b.focus.channels.keys().collect::<Vec<_>>(), ["main", "Side cam"]);
    assert!(b.focus.channels["main"].projected);
}

#[test]
fn startgg_phase_group() {
    let (_dir, ctx) = common::ctx();
    let hub = Hub::new(ctx.clone(), None);
    let seed = |p: i64| json!({"prereqType": "seed", "prereqId": format!("seed{p}"), "player": p});
    let set = |id: &str, round: i64, slots: Vec<Value>, score: [i64; 2], finished: bool| json!({"id": id, "round": round, "identifier": id, "name": "Pools", "slots": slots, "score": score, "finished": finished, "winnerSlot": null});
    let sets = vec![
        set("1", 1, vec![seed(1), seed(2)], [2, 0], true),
        set("2", 1, vec![seed(3), seed(1)], [0, 0], false),
    ];
    let entrants: Vec<Value> = ["A", "B", "C"]
        .iter()
        .map(|n| json!({"name": "", "players": [{"gamerTag": n}]}))
        .collect();
    let data = json!({"phaseGroupId": 77, "entrants": entrants, "sets": sets, "entrantIds": ["e1", "e2", "e3"]});
    hub.brackets
        .lock()
        .group_info
        .insert("77".into(), json!({"phase": "Pools", "group": "A", "bracketType": "ROUND_ROBIN"}));
    hub.bracket_event(&Event::PhaseGroup(data.as_object().unwrap().clone()));
    let phases = ctx.state.get("bracket.phases").unwrap();
    let pool = phases.as_array().unwrap().iter().find(|p| p["source"] == "startgg").unwrap();
    assert_eq!(pool["name"], "Pools - A");
    assert_eq!(ctx.state.get("bracket.rosters.77.slot.3.player.1.name"), Some(json!("C")));

    // Shown on a channel, with its names and player list
    let id = pool["id"].clone();
    call(&hub, "bracket_focus_set", json!({"phase": id}), Value::Null);
    assert_eq!(ctx.state.get("bracket.phase"), Some(json!("Pools")));
    assert_eq!(ctx.state.get("bracket.phaseGroup"), Some(json!("A")));
    assert_eq!(
        ctx.state.get("bracket.channels.main.playersPath"),
        Some(json!("bracket.rosters.77"))
    );
    assert_eq!(ctx.state.get("bracket.players.slot.2.player.1.name"), Some(json!("B")));

    // New results
    let mut sets = sets.clone();
    sets[1] = set("2", 1, vec![seed(3), seed(1)], [2, 1], true);
    hub.bracket_event(&Event::PhaseGroupSets {
        id: json!(77),
        data: json!({"sets": sets}).as_object().unwrap().clone(),
    });
    let b = hub.brackets.lock();
    let phase = b.provider_phase("77").unwrap();
    assert!(
        phase
            .bracket
            .as_ref()
            .unwrap()
            .matches
            .values()
            .any(|m| m.provider_id.as_deref() == Some("2") && m.finished)
    );
    drop(b);
    // Without a provider there's nothing to update
    assert_eq!(call(&hub, "update_bracket_sets", Value::Null, Value::Null).0, "NO_PHASE_GROUP");
}
