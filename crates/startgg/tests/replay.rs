//! Runs the provider against HyperDrive's recorded start.gg event and
//! compares every result with what HyperDrive's provider gave for it
//! (fixtures/expected.json, from HyperDrive's test/startgg_harness.py).

use lightspeed_core::{countries::Countries, json::Object, terms::Terms};
use lightspeed_startgg::{
    Context, StartGG,
    client::{Client, Request, Response, SleptClock, Transport, TransportError},
    context::term_from,
};
use parking_lot::Mutex;
use serde_json::{Value, json};
use std::{io::Read, sync::Arc, time::Duration};

const ULTIMATE: i64 = 1386;
const ROOT: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../..");

/// Answers from the recording; what it doesn't have is answered {}.
struct Replay {
    responses: Vec<(Value, Value)>,
    misses: Mutex<Vec<Value>>,
}

impl Transport for Replay {
    fn send(&self, r: &Request, _: Duration) -> Result<Response, TransportError> {
        let body = r.json.clone().unwrap_or(Value::Null);
        let query = body["query"].as_str().unwrap_or("");
        let key = json!({
            "url": r.url, "operation": body["operationName"],
            "query": &sha1_smol::Sha1::from(query).digest().to_string()[..12],
            "variables": body["variables"], "params": if r.params.is_empty() { Value::Null } else { Value::Object(r.params.clone()) },
        });
        let text = match self.responses.iter().find(|(k, _)| *k == key) {
            Some((_, response)) => response.to_string(),
            None => {
                self.misses.lock().push(key);
                "{}".into()
            }
        };
        Ok(Response {
            status: 200,
            retry_after: None,
            text,
        })
    }
}

fn slug(name: &str) -> String {
    let s: String = name
        .to_lowercase()
        .chars()
        .map(|c| if c.is_ascii_lowercase() || c.is_ascii_digit() { c } else { '_' })
        .collect();
    let mut out = String::new();
    for c in s.chars() {
        if !(c == '_' && out.ends_with('_')) {
            out.push(c);
        }
    }
    out.trim_matches('_').to_owned()
}

/// A loaded Ultimate with start.gg's characters and the recording's stages.
struct Fake {
    startgg: Vec<Value>,
    characters: Object,
    stages: Object,
    countries: Countries,
    terms: Terms,
}

impl Context for Fake {
    fn selected_game(&self) -> Option<Object> {
        json!({"codename": "ssbu", "name": "Super Smash Bros. Ultimate", "smashgg_game_id": ULTIMATE, "assets": {}, "path": "./user_data/games/ssbu"}).as_object().cloned()
    }
    fn character_from_startgg_id(&self, id: &Value) -> Option<(String, Object)> {
        let id = lightspeed_core::json::py_str(id);
        let name = &self.startgg.iter().find(|c| lightspeed_core::json::py_str(&c["id"]) == id)?["name"];
        self.characters
            .iter()
            .find(|(_, c)| c["smashgg_name"] == *name)
            .map(|(k, c)| (k.clone(), c.as_object().unwrap().clone()))
    }
    fn stage_from_startgg_id(&self, id: &Value) -> Option<(String, Object)> {
        let id = lightspeed_core::json::py_str(id);
        self.stages
            .iter()
            .find(|(_, s)| lightspeed_core::json::py_str(&s["smashgg_id"]) == id)
            .map(|(k, s)| (k.clone(), s.as_object().unwrap().clone()))
    }
    fn character(&self, key: &str) -> Option<Object> {
        self.characters.get(key).and_then(|c| c.as_object().cloned())
    }
    fn character_assets(&self, _: &str, _: i64) -> Value {
        json!({})
    }
    fn use_local_player_data(&self) -> bool {
        false
    }
    fn saved_player(&self, _: &str) -> Option<Object> {
        None
    }
    fn save_players(&self, _: Vec<Object>) {}
    fn countries(&self) -> &Countries {
        &self.countries
    }
    fn term(&self, kind: &str, key: &str, args: &[&str]) -> String {
        term_from(&self.terms, kind, key, args)
    }
}

/// Every stage id in the responses, named "Stage <id>".
fn stages_in(v: &Value, found: &mut Vec<Value>) {
    match v {
        Value::Object(m) => {
            if let Some(id) = m.get("stage").and_then(|s| s.get("id")).filter(|i| !i.is_null()) {
                found.push(id.clone());
            }
            if let Some(id) = m.get("stageId").filter(|i| !i.is_null()) {
                found.push(id.clone());
            }
            m.values().for_each(|v| stages_in(v, found));
        }
        Value::Array(a) => a.iter().for_each(|v| stages_in(v, found)),
        _ => {}
    }
}

fn diff(path: &str, a: &Value, b: &Value, out: &mut Vec<String>) {
    match (a, b) {
        (Value::Object(x), Value::Object(y)) => {
            for k in x.keys().chain(y.keys().filter(|k| !x.contains_key(*k))) {
                diff(
                    &format!("{path}.{k}"),
                    x.get(k).unwrap_or(&json!("<missing>")),
                    y.get(k).unwrap_or(&json!("<missing>")),
                    out,
                );
            }
        }
        (Value::Array(x), Value::Array(y)) if x.len() == y.len() => x
            .iter()
            .zip(y)
            .enumerate()
            .for_each(|(i, (a, b))| diff(&format!("{path}[{i}]"), a, b, out)),
        // Python's ints and floats compare equal across int/float in JSON only when the same
        _ if a != b => out.push(format!("{path}: got {a} expected {b}")),
        _ => {}
    }
}

#[test]
fn replays_recorded_event() {
    let mut gz = String::new();
    flate2::read::GzDecoder::new(std::fs::File::open(format!("{ROOT}/crates/startgg/tests/fixtures/test_event.json.gz")).unwrap())
        .read_to_string(&mut gz)
        .unwrap();
    let recording: Value = serde_json::from_str(&gz).unwrap();
    let expected: Value =
        serde_json::from_str(&std::fs::read_to_string(format!("{ROOT}/crates/startgg/tests/fixtures/expected.json")).unwrap()).unwrap();

    let responses = recording["requests"]
        .as_array()
        .unwrap()
        .iter()
        .map(|r| (serde_json::from_str(r["key"].as_str().unwrap()).unwrap(), r["response"].clone()))
        .collect();
    let replay = Arc::new(Replay {
        responses,
        misses: Mutex::new(vec![]),
    });
    let mut stages = vec![];
    stages_in(&recording, &mut stages);
    stages.sort_by_key(lightspeed_core::json::py_str);
    stages.dedup();
    let startgg: Value = serde_json::from_str(&std::fs::read_to_string(format!("{ROOT}/assets/characters.json")).unwrap()).unwrap();
    let startgg = startgg["entities"]["character"].as_array().unwrap().clone();
    let characters = startgg
        .iter()
        .filter(|c| c["videogameId"] == ULTIMATE)
        .map(|c| (c["name"].as_str().unwrap().to_owned(), json!({"codename": slug(c["name"].as_str().unwrap()), "smashgg_name": c["name"], "display_name": c["name"], "en_name": c["name"]})))
        .collect();
    let stages = stages
        .iter()
        .map(|id| {
            let name = format!("Stage {}", lightspeed_core::json::py_str(id));
            (
                slug(&name),
                json!({"smashgg_id": id, "name": name, "display_name": name, "en_name": name, "codename": slug(&name)}),
            )
        })
        .collect();
    let dir = tempfile::tempdir().unwrap();
    let ctx = Arc::new(Fake {
        startgg,
        characters,
        stages,
        countries: Countries::default(),
        terms: Terms::load(dir.path().join("t.json")),
    });
    let p = StartGG::with_client(
        recording["event"].as_str().unwrap(),
        ctx,
        Client::with(replay.clone(), Arc::new(SleptClock::default())),
    );

    let mut out = serde_json::Map::new();
    let v = |r: lightspeed_startgg::Result<Value>| r.unwrap_or_else(|e| json!({"exception": e.to_string()}));
    let o = |r: lightspeed_startgg::Result<Object>| v(r.map(Value::Object));
    out.insert("tournament_data".into(), o(p.get_tournament_data()));
    out.insert("icon_url".into(), json!(p.get_icon_url()));
    out.insert("streams_and_stations".into(), o(p.get_streams_and_stations()));
    let phases = v(p.get_tournament_phases().map(Value::from));
    let group = phases[0]["groups"][0]["id"].clone();
    out.insert("phases".into(), phases);
    out.insert("phase_group".into(), o(p.get_tournament_phase_group(&group, None)));
    out.insert("phase_group_sets".into(), o(p.get_tournament_phase_group_sets(&group, None)));
    out.insert(
        "matches_open".into(),
        v(p.get_matches(false, None, None).map(|m| m.into_iter().map(Value::Object).collect())),
    );
    let all = v(p.get_matches(true, None, None).map(|m| m.into_iter().map(Value::Object).collect()));
    let mut ids: Vec<String> = all
        .as_array()
        .unwrap()
        .iter()
        .filter(|m| !m["id"].is_null())
        .map(|m| lightspeed_core::json::py_str(&m["id"]))
        .collect();
    ids.sort();
    out.insert("matches_all".into(), all);
    out.insert(
        "match".into(),
        ids.iter()
            .map(|id| (id.clone(), o(p.get_match(&json!(id)))))
            .collect::<Object>()
            .into(),
    );
    out.insert(
        "future_match".into(),
        ids.iter()
            .take(3)
            .map(|id| (id.clone(), o(p.get_future_match(&json!(id)))))
            .collect::<Object>()
            .into(),
    );
    out.insert(
        "future_matches_list".into(),
        p.get_future_matches_list(&ids.iter().take(3).map(|i| json!({"id": i})).collect::<Vec<_>>())
            .into(),
    );
    let stations = v(p.get_stations().map(Value::from));
    out.insert("stream_queue".into(), o(p.get_stream_queue()));
    let (mut stream_match, mut station_matches) = (Object::new(), Object::new());
    for s in stations.as_array().unwrap() {
        if s["type"] == "stream" {
            stream_match.insert(
                lightspeed_core::json::py_str(&s["identifier"]),
                v(p.get_stream_match_id(s).map(|m| m.unwrap_or(Value::Null))),
            );
        } else {
            station_matches.insert(
                lightspeed_core::json::py_str(&s["id"]),
                v(p.get_station_matches_id(&s["id"]).map(Value::from)),
            );
        }
    }
    out.insert("stations".into(), stations);
    out.insert("stream_match".into(), stream_match.into());
    out.insert("station_matches".into(), station_matches.into());
    out.insert("completed_sets".into(), v(p.get_completed_sets().map(Value::from)));
    out.insert("set_durations".into(), v(p.get_set_durations(40).map(Value::from)));
    let standings = v(p.get_standings(8, None, None).map(Value::from));
    let players: Vec<Value> = standings
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|t| t["players"].get(0).filter(|p| !p["id"].is_null()).cloned())
        .take(2)
        .collect();
    out.insert("standings".into(), standings);
    for (n, pl) in players.iter().enumerate() {
        out.insert(format!("last_sets_{}", n + 1), p.get_last_sets(&pl["id"][0], &(n + 1).to_string()));
        out.insert(
            format!("history_sets_{}", n + 1),
            p.get_player_history_standings(&pl["id"][0], &(n + 1).to_string(), &json!(ULTIMATE)),
        );
    }
    out.insert(
        "recent_sets".into(),
        p.get_recent_sets(&players[0]["id"], &players[1]["id"], &json!(ULTIMATE), &json!(0), None)
            .unwrap(),
    );
    let mut entrants: Vec<Object> = p.fetch_entrants(None).unwrap();
    let canon = |o: &Object| {
        let mut v = Value::Object(o.clone());
        v.sort_all_objects();
        v.to_string()
    };
    entrants.sort_by_key(canon);
    let mut seeded: Vec<&Object> = entrants
        .iter()
        .filter(|e| e.get("startgg_user_slug").is_some_and(|s| !s.is_null()))
        .collect();
    seeded.sort_by_key(|e| e.get("seed").and_then(Value::as_i64).unwrap_or(0));
    out.insert(
        "user_mains".into(),
        seeded
            .iter()
            .take(2)
            .map(|e| {
                (
                    e["startgg_user_slug"].as_str().unwrap().to_owned(),
                    p.get_user_mains(e["startgg_user_slug"].as_str().unwrap(), &json!(ULTIMATE)),
                )
            })
            .collect::<Object>()
            .into(),
    );
    out.insert(
        "entrants_added".into(),
        entrants.into_iter().map(Value::Object).collect::<Vec<_>>().into(),
    );

    let mut diffs = vec![];
    diff("", &Value::Object(out), &expected, &mut diffs);
    let misses = replay.misses.lock();
    assert!(misses.is_empty(), "requests not in the recording: {misses:#?}");
    assert!(
        diffs.is_empty(),
        "{} differences:\n{}",
        diffs.len(),
        diffs.iter().take(60).cloned().collect::<Vec<_>>().join("\n")
    );
}
