//! Port of test_bracket_focus: what the bracket focus layouts zoom to, from the previews' sample bracket.

use lightspeed_logic::focus::*;
use serde_json::{Map, Value, json};

fn bracket() -> Value {
    serde_json::from_str(include_str!("data/sample_bracket.json")).unwrap()
}

fn team(names: &[&str]) -> Value {
    let players: Map<String, Value> = names
        .iter()
        .enumerate()
        .map(|(i, n)| ((i + 1).to_string(), json!({"name": n, "mergedName": n})))
        .collect();
    json!({"teamName": "", "player": players})
}

fn res(b: &Value, r: Value) -> Value {
    resolve(b, &r, &Value::Null, 0, &Map::new())
}

#[test]
fn normalize() {
    assert_eq!(normalize_request(&Value::Null), json!({"mode": "all"}));
    assert_eq!(normalize_request(&json!({"mode": "nope", "sets": ["m1"]})), json!({"mode": "all"}));
    assert_eq!(
        normalize_request(&json!({"mode": "sets", "sets": ["m1", null, ""]})),
        json!({"mode": "sets", "sets": ["m1"], "rounds": []})
    );
    assert_eq!(normalize_request(&json!({"mode": "player", "player": "3"}))["player"], 3);
    assert!(normalize_request(&json!({"mode": "player", "player": "x"}))["player"].is_null());
    assert_eq!(normalize_request(&json!({"mode": "follow", "scoreboard": "0"}))["scoreboard"], 1);
    assert_eq!(normalize_request(&json!({"mode": "tour", "interval": 1}))["interval"], MIN_INTERVAL);
    assert_eq!(
        normalize_request(&json!({"mode": "tour", "interval": null}))["interval"],
        DEFAULT_INTERVAL
    );
    assert_eq!(normalize_channel_name("  Losers   cam "), "Losers cam");
    assert_eq!(normalize_channel_name("stream.2"), "stream 2");
    assert_eq!(normalize_channel_name(" . "), "");
    assert_eq!(normalize_channel_name(&"x".repeat(100)).len(), MAX_CHANNEL_NAME);
    assert_eq!(normalize_limit(&Value::Null), None);
    assert_eq!(normalize_limit(&json!("8")), Some(8));
    assert_eq!(normalize_limit(&json!(1)), None);
    assert_eq!(normalize_limit(&json!("x")), None);
}

#[test]
fn all_sets_and_rounds() {
    let b = bracket();
    let f = res(&b, json!({"mode": "all"}));
    assert_eq!(
        (f["sets"].clone(), f["rounds"].clone(), f["label"].clone()),
        (json!([]), json!([]), json!(""))
    );
    assert_eq!(
        res(&json!({}), json!({"mode": "rounds", "rounds": ["winners:1"]}))["sets"],
        json!([])
    );

    let f = res(&b, json!({"mode": "sets", "sets": ["m9", "gone", "m1"]}));
    assert_eq!(f["sets"], json!(["m1", "m9"]));
    assert_eq!(f["label"], "");
    assert_eq!(
        res(&b, json!({"mode": "sets", "sets": ["m1"]}))["label"],
        b["sets"]["m1"]["roundName"]
    );

    let f = res(&b, json!({"mode": "rounds", "rounds": ["winners:3", "winners:4"]}));
    assert_eq!(f["sets"], json!(["m13", "m14", "m15"]));
    assert_eq!(f["rounds"], json!(["winners:3", "winners:4"]));
    assert_eq!(f["label"], "Winners Semi-Final, Winners Final");

    let f = res(&b, json!({"mode": "sets", "sets": ["m1"], "rounds": ["winners:4"]}));
    assert_eq!(f["sets"], json!(["m1", "m15"]));
    assert_eq!(f["rounds"], json!(["winners:4"]));
    assert_eq!(f["label"], "");

    let picked = res(&b, json!({"mode": "sets", "rounds": ["winners:3"]}));
    let stepped = res(&b, json!({"mode": "rounds", "rounds": ["winners:3"]}));
    assert_eq!(
        (picked["mode"].as_str(), stepped["mode"].as_str()),
        (Some(MODE_SETS), Some(MODE_ROUNDS))
    );
    for k in ["sets", "rounds", "label"] {
        assert_eq!(picked[k], stepped[k], "{k}");
    }
}

#[test]
fn picks() {
    assert_eq!(
        without_picks(&json!({"mode": "rounds", "rounds": ["W1", "W2"]}), &[], &["W1"]).unwrap()["mode"],
        MODE_ROUNDS
    );
    let r = json!({"mode": "sets", "sets": ["m1", "m2"], "rounds": ["W1"]});
    assert_eq!(
        without_picks(&r, &["m1"], &[]),
        Some(json!({"mode": "sets", "sets": ["m2"], "rounds": ["W1"]}))
    );
    assert_eq!(
        without_picks(&json!({"mode": "sets", "sets": ["m1"], "rounds": ["W1"]}), &["m1"], &[]),
        Some(json!({"mode": "sets", "sets": [], "rounds": ["W1"]}))
    );
    assert_eq!(
        without_picks(&r, &[], &["W1"]),
        Some(json!({"mode": "sets", "sets": ["m1", "m2"], "rounds": []}))
    );
    assert_eq!(
        without_picks(&json!({"mode": "sets", "sets": ["m1"]}), &["m1"], &[]),
        Some(json!({"mode": "all"}))
    );
    assert_eq!(
        without_picks(&json!({"mode": "rounds", "rounds": ["W1"]}), &[], &["W1"]),
        Some(json!({"mode": "all"}))
    );
    assert_eq!(without_picks(&r, &["m9"], &[]), None);
    assert_eq!(without_picks(&json!({"mode": "follow", "scoreboard": 1}), &["m1"], &[]), None);
    assert_eq!(without_picks(&json!({"mode": "all"}), &["m1"], &[]), None);
}

#[test]
fn player() {
    let b = bracket();
    let f = res(&b, json!({"mode": "player", "player": 1}));
    assert_eq!(f["sets"][0], "m1");
    for id in f["sets"].as_array().unwrap() {
        assert!(
            b["sets"][id.as_str().unwrap()]["players"]
                .as_array()
                .unwrap()
                .iter()
                .any(|p| p["id"] == 1)
        );
    }
    assert_eq!(f["label"], "Azure");
    assert_eq!(res(&b, json!({"mode": "player", "player": 999}))["sets"], json!([]));
}

#[test]
fn follow() {
    let b = bracket();
    let score = json!({"team": {"1": team(&["Kestrel"]), "2": team(&["Azure"])}});
    let id = follow_set(&b, &score).unwrap();
    let names = |id: &str| {
        let mut n: Vec<String> = b["sets"][id]["players"]
            .as_array()
            .unwrap()
            .iter()
            .map(|p| p["name"].as_str().unwrap().into())
            .collect();
        n.sort();
        n
    };
    assert_eq!(names(&id), ["Azure", "Kestrel"]);
    let unfinished = b["sets"]
        .as_object()
        .unwrap()
        .iter()
        .any(|(k, s)| names(k) == names(&id) && s["completed"] != true);
    if unfinished {
        assert_ne!(b["sets"][&id]["completed"], true);
    }
    assert_eq!(
        follow_set(&b, &json!({"team": {"1": team(&[" azure "]), "2": team(&["KESTREL"])}})),
        Some(id.clone())
    );
    let mut b2 = b.clone();
    b2["sets"]["m1"]["startggId"] = json!(12345);
    assert_eq!(
        follow_set(&b2, &json!({"set_id": "12345", "team": score["team"]})).as_deref(),
        Some("m1")
    );
    assert_eq!(
        follow_set(&b, &json!({"team": {"1": team(&["Nobody"]), "2": team(&["Azure"])}})),
        None
    );
    assert_eq!(follow_set(&b, &json!({})), None);
    let f = resolve(&b, &json!({"mode": "follow", "scoreboard": 1}), &score, 0, &Map::new());
    assert_eq!((f["sets"].clone(), f["scoreboard"].clone()), (json!([id]), json!(1)));
    assert_eq!(
        resolve(&b, &json!({"mode": "follow"}), &json!({}), 0, &Map::new())["sets"],
        json!([])
    );
}

#[test]
fn tour() {
    let b = bracket();
    let steps = tour_steps(&b);
    assert!(steps[0].2.is_empty());
    let keys: Vec<&str> = steps[1..].iter().map(|s| s.1[0].as_str()).collect();
    assert_eq!(keys[0], "winners:1");
    assert!(keys.iter().position(|k| *k == "losers:1") > keys.iter().position(|k| *k == "winners:4"));
    assert!(keys.last().unwrap().starts_with("grand_final"));
    let f = resolve(&b, &json!({"mode": "tour"}), &Value::Null, 1, &Map::new());
    assert_eq!(
        (f["rounds"].clone(), f["steps"].clone()),
        (json!(["winners:1"]), json!(steps.len()))
    );
    assert_eq!(
        resolve(&b, &json!({"mode": "tour"}), &Value::Null, steps.len() as i64, &Map::new())["step"],
        0
    );
}

#[test]
fn side() {
    let b = bracket();
    assert_eq!(
        normalize_request(&json!({"mode": "side", "side": "losers"})),
        json!({"mode": "side", "side": "losers"})
    );
    assert_eq!(normalize_request(&json!({"mode": "side", "side": "nope"}))["side"], SIDE_WINNERS);
    assert_eq!(normalize_request(&json!({"mode": "side"}))["side"], SIDE_WINNERS);

    let f = res(&b, json!({"mode": "side", "side": "winners"}));
    let winners: Vec<String> = (1..16).chain(30..32).map(|i| format!("m{i}")).collect();
    assert_eq!(f["sets"], json!(winners));
    let mut rounds: Vec<String> = (1..5).map(|i| format!("winners:{i}")).collect();
    rounds.extend(["grand_final:1".into(), "grand_final:2".into()]);
    assert_eq!(f["rounds"], json!(rounds));
    assert_eq!(
        (f["label"].as_str(), f["side"].as_str()),
        (Some("Winners Side"), Some(SIDE_WINNERS))
    );

    let f = res(&b, json!({"mode": "side", "side": "losers"}));
    assert_eq!(f["sets"], json!((16..30).map(|i| format!("m{i}")).collect::<Vec<_>>()));
    assert_eq!(f["rounds"], json!((1..7).map(|i| format!("losers:{i}")).collect::<Vec<_>>()));
    assert_eq!(f["label"], "Losers Side");

    let names: Map<String, Value> = json!({"losers": "Lado de perdedores"}).as_object().unwrap().clone();
    assert_eq!(
        resolve(&b, &json!({"mode": "side", "side": "losers"}), &Value::Null, 0, &names)["label"],
        "Lado de perdedores"
    );
    assert_eq!(side_name("winners", &names), "Winners Side");

    let mut single = b.clone();
    single["sides"] = json!({"winners": b["sides"]["winners"]});
    assert!(has_side(&single, SIDE_WINNERS) && !has_side(&single, SIDE_LOSERS));
    let f = res(&single, json!({"mode": "side", "side": "losers"}));
    assert_eq!(
        (f["sets"].clone(), f["rounds"].clone(), f["label"].clone()),
        (json!([]), json!([]), json!(""))
    );
    assert_eq!(res(&json!({}), json!({"mode": "side"}))["sets"], json!([]));
    assert_eq!(
        next_round(&b, &res(&b, json!({"mode": "side", "side": "losers"})), 1)["rounds"],
        json!(["losers:2"])
    );
}

#[test]
fn rounds() {
    let b = bracket();
    assert_eq!(
        next_round(&b, &json!({"sets": []}), 1),
        json!({"mode": "rounds", "rounds": ["winners:1"]})
    );
    assert_eq!(next_round(&b, &json!({"sets": []}), -1)["rounds"], json!(["grand_final:2"]));
    assert_eq!(next_round(&b, &json!({"rounds": ["winners:1"]}), 1)["rounds"], json!(["winners:2"]));
    assert_eq!(
        next_round(&b, &json!({"rounds": ["winners:1"]}), -1)["rounds"],
        json!(["grand_final:2"])
    );
    assert_eq!(next_round(&b, &json!({"sets": ["m13"]}), 1)["rounds"], json!(["winners:4"]));
    assert_eq!(next_round(&json!({}), &json!({}), 1), json!({"mode": "all"}));
}
