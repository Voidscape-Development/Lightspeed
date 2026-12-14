//! start.gg sends null for much of what it doesn't have: none of it may
//! stop a result (HyperDrive's test_startgg_nulls.py and test_startgg_standings.py).

use lightspeed_core::{countries::Countries, json::Object, terms::Terms};
use lightspeed_startgg::{
    Context, StartGG,
    client::{Client, Request, Response, SleptClock, Transport, TransportError},
    context::term_from,
    convert::{parse_match_data_old_api, process_entrant_data, progression_name},
    provider::parse_stream,
};
use parking_lot::Mutex;
use serde_json::{Value, json};
use std::{
    sync::{Arc, LazyLock, atomic::AtomicBool},
    time::Duration,
};

/// Answers each operation with `answer(operation, variables)`.
type Answer = Box<dyn Fn(&str, &Value) -> Value + Send + Sync>;
struct Answers(Answer, Mutex<Vec<Value>>);

impl Transport for Answers {
    fn send(&self, r: &Request, _: Duration) -> Result<Response, TransportError> {
        let body = r.json.clone().unwrap_or_default();
        self.1.lock().push(body["variables"].clone());
        Ok(Response {
            status: 200,
            retry_after: None,
            text: (self.0)(body["operationName"].as_str().unwrap_or(""), &body["variables"]).to_string(),
        })
    }
}

struct Ctx(Countries, Terms);
static TERMS_DIR: LazyLock<tempfile::TempDir> = LazyLock::new(|| tempfile::tempdir().unwrap());

impl Context for Ctx {
    fn selected_game(&self) -> Option<Object> {
        None
    }
    fn character_from_startgg_id(&self, _: &Value) -> Option<(String, Object)> {
        None
    }
    fn stage_from_startgg_id(&self, _: &Value) -> Option<(String, Object)> {
        None
    }
    fn character(&self, _: &str) -> Option<Object> {
        None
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
        &self.0
    }
    fn term(&self, kind: &str, key: &str, args: &[&str]) -> String {
        term_from(&self.1, kind, key, args)
    }
}

fn ctx() -> Arc<Ctx> {
    Arc::new(Ctx(Countries::default(), Terms::load(TERMS_DIR.path().join("t.json"))))
}

fn provider(answer: impl Fn(&str, &Value) -> Value + Send + Sync + 'static) -> (StartGG, Arc<Answers>) {
    let answers = Arc::new(Answers(Box::new(answer), Mutex::new(vec![])));
    let client = Client::with(answers.clone(), Arc::new(SleptClock::default()));
    (
        StartGG::with_client("https://www.start.gg/tournament/test/event/singles", ctx(), client),
        answers,
    )
}

fn by_op(answers: Value) -> (StartGG, Arc<Answers>) {
    provider(move |op, _| answers.get(op).cloned().unwrap_or(json!({})))
}

fn participant(tag: &str, id: i64) -> Value {
    json!({"id": id, "player": {"id": id, "gamerTag": tag, "prefix": null}, "user": null})
}

#[test]
fn history() {
    let good = json!({"placement": 3, "entrant": {"initialSeedNum": 5, "event": {"name": "Singles", "numEntrants": 64, "startAt": 1700000000,
        "phases": [null, {"bracketType": "DOUBLE_ELIMINATION"}], "tournament": {"name": "Weekly", "images": null}}}});
    let (p, _) = by_op(
        json!({"TournamentHistoryDataQuery": {"data": {"player": {"recentStandings": [null, {"placement": 1, "entrant": {"initialSeedNum": 1, "event": null}}, good]}}}}),
    );
    let h = p.get_player_history_standings(&json!(1), "1", &json!(1386));
    assert_eq!(h["history_sets"].as_array().unwrap().len(), 1);
    assert_eq!(h["history_sets"][0]["bracket_type"], "DOUBLE_ELIMINATION");
    assert!(h["history_sets"][0]["tournament_picture"].is_null());
}

#[test]
fn sets() {
    let (p, _) = by_op(json!({}));
    let s = p.parse_match_data_new_api(&json!({"id": 1, "phaseGroup": {"phase": {"name": null, "groupCount": null}},
        "stream": {"streamName": null, "streamSource": "TWITCH"}, "station": null,
        "slots": [null, {"entrant": {"id": 7, "name": "Pell", "participants": [null, {"player": null, "user": null}], "standing": {"setRecordWithoutByes": null}}}]}));
    assert_eq!(
        (s["id"].clone(), s["p1_name"].clone(), s["p2_name"].clone()),
        (json!(1), json!(""), json!("Pell"))
    );
    assert_eq!(
        (s["station"].clone(), s["stream"].clone(), s["stream_name"].clone()),
        (json!(""), json!(""), json!(""))
    );
    assert_eq!(s["entrants"][0], json!([]));
    assert_eq!(s["entrants"][1][0]["id"], json!([null, 0]));
    let s = p.parse_match_data_new_api(&json!({"id": 2, "phaseGroup": {"displayIdentifier": "A1", "phase": {"groupCount": 4}}}));
    assert!(s["isPools"] == true && s["tournament_phase"].as_str().unwrap().ends_with("A1"));
    let (p, _) = by_op(json!({"SetQuery": {"data": {"set": null}}}));
    assert_eq!(p.get_match(&json!(1)).unwrap()["entrants"], json!([]));
}

#[test]
fn streams() {
    assert_eq!(parse_stream(&Value::Null), (String::new(), String::new()));
    assert_eq!(
        parse_stream(&json!({"streamName": "mainstage", "streamSource": "TWITCH"})),
        ("https://twitch.tv/mainstage".into(), "mainstage".into())
    );
    let channel = "UCiHOK00jVASaoM7WPgi-hyg";
    assert_eq!(
        parse_stream(&json!({"streamName": "Smash Club", "streamSource": "YOUTUBE", "streamId": channel})),
        (format!("https://youtube.com/channel/{channel}"), "Smash Club".into())
    );
    let stream = json!({"streamName": channel, "streamSource": "YOUTUBE", "streamId": "71418924", "shortName": "GQ Youtube"});
    assert_eq!(
        parse_stream(&stream),
        (format!("https://youtube.com/channel/{channel}"), "GQ Youtube".into())
    );
    assert_eq!(
        parse_stream(&json!({"streamName": channel, "streamSource": "YOUTUBE", "shortName": null})).1,
        channel
    );
    assert_eq!(
        parse_stream(&json!({"streamName": "Club", "streamSource": "YOUTUBE"})),
        ("https://youtube.com/Club".into(), "Club".into())
    );
    assert_eq!(
        parse_stream(&json!({"streamName": "https://x.tv/a", "streamSource": "OTHER"})).0,
        "https://x.tv/a"
    );
}

#[test]
fn future_set() {
    let (p, _) = by_op(json!({}));
    let s = p.process_future_set(&json!({"id": 3, "fullRoundText": null, "totalGames": null,
        "phaseGroup": {"phase": {"name": null, "groupCount": 2}, "displayIdentifier": "B"},
        "slots": [null, {"entrant": {"name": "Rook", "participants": [null, {"player": {"gamerTag": null}, "user": {"location": {"country": "Japan", "state": "XX"}}}]}}]}), "tournament/test/event/singles");
    assert!(s["best_of"] == 0 && s["match"] == "" && s["phase"].as_str().unwrap().ends_with('B'));
    assert_eq!(s["team"].as_object().unwrap().keys().collect::<Vec<_>>(), ["2"]);
    assert_eq!(s["team"]["2"]["player"]["1"]["name"], "");
    assert_eq!(s["team"]["2"]["player"]["1"]["state"], json!({}));
}

#[test]
fn lists() {
    let nodes = json!([null,
        {"winnerId": 1, "slots": [{"entrant": {"id": 1, "participants": []}}, null], "games": [null, {"selections": [null]}]},
        {"winnerId": 2, "slots": [{"entrant": {"id": 1, "participants": [participant("Ash", 10)]}}, {"entrant": {"id": 2, "participants": null}}], "games": null}]);
    let sets = json!({"data": {"event": {"sets": {"nodes": nodes}}}});
    let (p, _) = by_op(json!({"PlayerLastSetsQuery": sets, "CompletedSetsQuery": sets}));
    assert_eq!(p.get_last_sets(&json!(10), "1")["last_sets"].as_array().unwrap().len(), 2);
    assert_eq!(p.get_completed_sets().unwrap().len(), 2);

    let queue = json!({"data": {"event": {"slug": "tournament/test/event/singles", "id": 1, "tournament": {"streamQueue": [null,
        {"stream": null, "sets": [null, {"id": 5, "slots": null}]}, {"stream": {"streamName": "main"}, "sets": null}]}}}});
    let (p, _) = by_op(json!({"StreamQueueQuery": queue, "StreamSetsQuery": queue}));
    let queues = p.get_stream_queue().unwrap();
    assert_eq!(queues.keys().collect::<Vec<_>>(), ["", "main"]);
    assert_eq!(queues[""].as_object().unwrap().keys().collect::<Vec<_>>(), ["1"]);
    assert_eq!(p.get_stream_match_id(&json!("main")).unwrap(), None);
    assert_eq!(p.get_stream_match_id(&Value::Null).unwrap(), None);

    let (p, _) = by_op(json!({"StationSetsQuery": {"data": {"event": {"sets": {"nodes": [null, {"id": 8, "station": {"id": 4}}]}}}}}));
    assert_eq!(
        p.get_station_matches_id(&json!(4)).unwrap(),
        vec![json!({"id": 8, "station": {"id": 4}})]
    );
    assert!(by_op(json!({})).0.get_station_matches_id(&json!(4)).is_err());

    let entrants = json!({"data": {"event": {"entrants": {"pageInfo": {"totalPages": null}, "nodes": [null, {"initialSeedNum": 1, "participants": [null, participant("Ash", 10)]}]}}}});
    let players = by_op(json!({"EventEntrantsListQuery": entrants})).0.fetch_entrants(None).unwrap();
    assert_eq!(players.iter().map(|p| p["gamerTag"].clone()).collect::<Vec<_>>(), [json!("Ash")]);
}

#[test]
fn converters() {
    let set = |name: Value, groups: Value, group: Value| json!({"winnerProgressionSeed": {"phaseGroup": {"displayIdentifier": group, "phase": {"name": name, "groupCount": groups}}}});
    assert_eq!(progression_name(&set(json!("R2 Pools"), json!(16), json!("B2"))), "R2 Pools - B2");
    assert_eq!(progression_name(&set(json!("Top 64"), json!(1), json!("1"))), "Top 64");
    assert_eq!(progression_name(&set(json!("Top 64"), Value::Null, Value::Null)), "Top 64");
    assert_eq!(progression_name(&json!({"winnerProgressionSeed": null})), "");

    let c = ctx();
    assert_eq!(process_entrant_data(&*c, &Value::Null, &Value::Null)["id"], json!([null, 0]));
    let d = process_entrant_data(
        &*c,
        &json!({"player": null, "user": {"id": 3, "images": null, "location": null}}),
        &Value::Null,
    );
    assert!(d["id"] == json!([null, 3]) && !d.contains_key("avatar"));
    let d = process_entrant_data(
        &*c,
        &json!({"player": {"id": 4, "sets": {"nodes": [null, {"games": [{"selections": [null]}]}]}}}),
        &Value::Null,
    );
    assert_eq!(d["id"], json!([4, 0]));

    let r = parse_match_data_old_api(
        &*c,
        &json!({"entities": {"sets": {"entrant1Id": 1, "entrant2Id": 2, "isGF": true, "fullRoundText": null},
        "setTask": [null, {"action": "report", "metadata": null}, {"action": "setup_character", "metadata": {"charSelections": {"1": [999999]}}}]}}),
    );
    assert!(r["entrants"] == json!([[], []]) && r["team2losers"] == true);
    assert_eq!(
        parse_match_data_old_api(&*c, &json!({"entities": null}))["entrants"],
        json!([[], []])
    );
}

fn standings(total: u64) -> (StartGG, Arc<Answers>) {
    provider(move |_, vars| {
        let n = vars["playerNumber"].as_u64().unwrap();
        let nodes = if n > total {
            json!([])
        } else {
            json!([{"setRecordWithoutByes": {"wins": n, "losses": 1, "winPercentage": 50},
                "entrant": {"name": format!("Entrant {n}"), "initialSeedNum": n + 10, "participants": [{"player": {"id": n, "gamerTag": format!("P{n}")}}], "paginatedSets": {"nodes": []}}}])
        };
        json!({"data": {"event": {"standings": {"pageInfo": {"total": total}, "nodes": nodes}}}})
    })
}

#[test]
fn standings_order_progress_and_cancel() {
    let (p, asked) = standings(40);
    let progress = Mutex::new(vec![]);
    let report = |n, t| progress.lock().push((n, t));
    let teams = p.get_standings(16, Some(&report), None).unwrap();
    assert_eq!(
        teams.iter().map(|t| t["players"][0]["gamerTag"].clone()).collect::<Vec<_>>(),
        (1..=16).map(|i| json!(format!("P{i}"))).collect::<Vec<_>>()
    );
    assert_eq!(
        teams.iter().map(|t| t["players"][0]["seed"].as_u64().unwrap()).collect::<Vec<_>>(),
        (11..=26).collect::<Vec<_>>()
    );
    assert_eq!(asked.1.lock().len(), 16);
    assert_eq!(progress.lock().len(), 16);
    assert_eq!(progress.lock().iter().map(|p| p.0).max(), Some(16));

    let (p, asked) = standings(5);
    assert_eq!(p.get_standings(32, None, None).unwrap().len(), 5);
    assert_eq!(asked.1.lock().len(), 5);

    let cancel = AtomicBool::new(true);
    assert!(standings(40).0.get_standings(16, None, Some(&cancel)).unwrap().is_empty());
}
