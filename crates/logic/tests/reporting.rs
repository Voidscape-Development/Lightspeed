//! Port of test_web_reporting: the sets read from start.gg, station results and their approval,
//! the Admin page's actions and the PINs. start.gg is replaced by fakes.

use lightspeed_logic::report::{MARK_IN_PROGRESS, REPORT_SET, RESET_SET, SendError, UPDATE_SET};
use lightspeed_logic::reporting::*;
use parking_lot::Mutex;
use serde_json::{Value, json};
use std::sync::Arc;

const SLUG: &str = "tournament/test/event/singles";

fn node(id: i64, state: i64, entrants: [Option<&str>; 2], updated: i64, extra: Value) -> Value {
    let slots: Vec<Value> = entrants
        .iter()
        .map(|e| json!({"entrant": e.map(|e| json!({"id": e, "name": format!("Player {e}")}))}))
        .collect();
    let mut n = json!({
        "id": id, "identifier": "A", "round": 1, "fullRoundText": "Winners Round 1", "state": state, "totalGames": 3,
        "updatedAt": updated, "slots": slots, "event": {"slug": SLUG},
        "phaseGroup": {"id": 7, "displayIdentifier": "A1", "phase": {"id": 8, "name": "Pools"}},
    });
    n.as_object_mut().unwrap().extend(extra.as_object().cloned().unwrap_or_default());
    n
}

fn open(id: i64, state: i64) -> Value {
    node(id, state, [Some("e1"), Some("e2")], 100, json!({}))
}

#[derive(Default)]
struct World {
    nodes: Mutex<Vec<Value>>,
    calls: Mutex<Vec<Option<i64>>>,
    down: Mutex<bool>,
    sent: Mutex<Vec<(String, Value)>>,
    error: Mutex<Option<SendError>>,
    now: Mutex<f64>,
    settings: Mutex<Value>,
    token: Mutex<String>,
}

struct Fake(Arc<World>);

impl Fetcher for Fake {
    fn sets(&self, _: &str, after: Option<i64>) -> Option<Vec<Value>> {
        self.0.calls.lock().push(after);
        let nodes = self.0.nodes.lock();
        (!*self.0.down.lock()).then(|| {
            nodes
                .iter()
                .filter(|n| after.is_none_or(|a| n["updatedAt"].as_i64().unwrap() > a))
                .cloned()
                .collect()
        })
    }
    fn set(&self, id: &str) -> Option<Value> {
        (!*self.0.down.lock()).then(|| {
            self.0
                .nodes
                .lock()
                .iter()
                .find(|n| n["id"].as_i64().map(|i| i.to_string()).as_deref() == Some(id))
                .cloned()
                .unwrap_or_default()
        })
    }
    fn stations_and_streams(&self, _: &str) -> Option<Value> {
        Some(json!({"stations": [{"id": "s5", "number": 5, "stream": ""}], "streams": [{"id": "t1", "name": "main"}]}))
    }
}

impl Env for Fake {
    fn event_slug(&self) -> Result<String, (Value, u16)> {
        Ok(SLUG.into())
    }
    fn token(&self) -> String {
        self.0.token.lock().clone()
    }
    fn setting(&self, key: &str) -> Option<Value> {
        let s = self.0.settings.lock();
        let (a, b) = key.split_once('.').unwrap();
        s.get(a).and_then(|v| v.get(b)).cloned()
    }
    fn character_id(&self, key: &str) -> Option<i64> {
        [("Mario", 1302), ("Fox", 1279)].iter().find(|(k, _)| *k == key).map(|(_, v)| *v)
    }
    fn stage_id(&self, codename: &str) -> Option<Value> {
        (codename == "bf").then(|| json!(311))
    }
    fn stage_codename(&self, id: &Value) -> Option<String> {
        (*id == 311).then(|| "bf".into())
    }
    fn character_name(&self, _: &Value) -> Option<String> {
        None
    }
}

fn setup(nodes: Vec<Value>) -> (tempfile::TempDir, Arc<World>, Reporting) {
    let dir = tempfile::tempdir().unwrap();
    let w = Arc::new(World {
        nodes: Mutex::new(nodes),
        now: Mutex::new(1000.),
        token: Mutex::new("t".into()),
        settings: Mutex::new(json!({})),
        ..Default::default()
    });
    let (w1, w2) = (w.clone(), w.clone());
    let clock: Clock = Arc::new(move || *w1.now.lock());
    let sender = Box::new(move |q: &str, v: &Value, _: &str| {
        if let Some(e) = w2.error.lock().take() {
            return Err(e);
        }
        w2.sent.lock().push((q.into(), v.clone()));
        Ok(json!({}))
    });
    let store = Store::new(dir.path().join("web_reporting.json"), clock.clone());
    let r = Reporting::new(store, Box::new(Fake(w.clone())), Box::new(Fake(w.clone())), sender, clock).no_retries();
    (dir, w, r)
}

fn games(winners: &[i64], characters: bool) -> Value {
    winners
        .iter()
        .map(|w| json!({"winner": w, "stage": if characters { json!("bf") } else { json!(null) }, "characters": if characters { json!({"1": ["Mario"], "2": ["Fox"]}) } else { json!({}) }}))
        .collect::<Vec<_>>()
        .into()
}

fn error(r: Res) -> String {
    r.err().map(|(e, _)| e["error"].as_str().unwrap().to_string()).unwrap_or_default()
}

fn status(r: Res) -> u16 {
    r.err().map_or(200, |(_, s)| s)
}

fn queries(w: &World) -> Vec<String> {
    w.sent.lock().iter().map(|(q, _)| q.clone()).collect()
}

#[test]
fn parse_and_normalize() {
    let set = parse_set(&node(
        5,
        CALLED,
        [Some("e1"), Some("e2")],
        100,
        json!({"station": {"id": 3, "number": 12}}),
    ));
    assert_eq!((set["id"].clone(), set["state"].clone()), (json!("5"), json!(CALLED)));
    assert_eq!(
        set["entrants"],
        json!([{"id": "e1", "name": "Player e1"}, {"id": "e2", "name": "Player e2"}])
    );
    assert_eq!(set["station"], json!({"id": "3", "number": 12}));
    assert!(set["stream"].is_null() && set["phase"] == "Pools" && set["phaseGroup"] == "A1" && is_open(&set));
    let waiting = parse_set(&node(6, 1, [Some("e1"), None], 100, json!({})));
    assert_eq!(waiting["entrants"][1], json!({"id": null, "name": ""}));
    assert!(!is_open(&waiting) && !is_open(&parse_set(&open(7, COMPLETED))));

    let g = normalize_games(&json!([
        {"winner": "1", "stage": "bf", "characters": {"1": ["Mario", ""], "2": ["Fox"]}},
        {"winner": 7, "characters": null}, {"winner": 2}, {"winner": null}, "junk",
    ]))
    .unwrap();
    let empty = json!({"1": [], "2": []});
    assert_eq!(
        Value::from(g.clone()),
        json!([{"winner": 1, "stage": "bf", "characters": {"1": ["Mario"], "2": ["Fox"]}},
            {"winner": null, "stage": null, "characters": empty}, {"winner": 2, "stage": null, "characters": empty}])
    );
    assert_eq!((score(&g), winner_team(&g)), ([1, 1], None));
    assert!(normalize_games(&json!("2-0")).is_err());

    let g = normalize_games(&games(&[1, 2, 1], true)).unwrap();
    let ids = |c: &str| [("Mario", 1302), ("Fox", 1279)].iter().find(|(k, _)| *k == c).map(|(_, v)| *v);
    let v = variables(&set, &g, true, ids, |s| (s == "bf").then(|| json!(311)));
    assert_eq!(v["winnerId"], "e1");
    assert_eq!(
        v["gameData"][1],
        json!({"gameNum": 2, "winnerId": "e2", "stageId": "311", "selections": [{"entrantId": "e1", "characterId": 1302}, {"entrantId": "e2", "characterId": 1279}]})
    );
    assert!(variables(&set, &g, false, |_| None, |_| None).get("winnerId").is_none());
    assert_eq!(dq_variables(&set, 2), json!({"winnerId": "e2"}));

    let n = node(
        5,
        1,
        [Some("e1"), Some("e2")],
        100,
        json!({"games": [
            {"orderNum": 2, "winnerId": "e2", "stage": null, "selections": [{"entrant": {"id": "e2"}, "selectionValue": 9}]},
            {"orderNum": 1, "winnerId": "e1", "stage": {"id": 311}, "selections": [{"entrant": {"id": "e1"}, "selectionValue": 1302}]},
        ]}),
    );
    let pg = provider_games(&n, &[json!("e1"), json!("e2")], |i| (*i == 311).then(|| "bf".into()), |_| None);
    assert_eq!(
        Value::from(pg),
        json!([{"winner": 1, "stage": "bf", "characters": empty}, {"winner": 2, "stage": null, "characters": empty}])
    );
}

#[test]
fn set_cache() {
    let (_d, w, r) = setup(vec![open(1, 1), node(2, 1, [Some("e1"), Some("e2")], 200, json!({}))]);
    let data = r.sets(false).unwrap();
    let mut ids: Vec<_> = data["sets"].as_array().unwrap().iter().map(|s| s["id"].clone()).collect();
    ids.sort_by_key(|i| i.to_string());
    assert_eq!(ids, [json!("1"), json!("2")]);
    assert!(data["stations"][0]["number"] == 5 && data["hasToken"] == true);
    assert_eq!(*w.calls.lock(), [None]);
    // Fresh enough: not fetched again
    r.sets(false).unwrap();
    assert_eq!(w.calls.lock().len(), 1);
    // Then only the sets updated since the newest one seen
    *w.now.lock() += 60.;
    w.nodes.lock()[0] = node(1, IN_PROGRESS, [Some("e1"), Some("e2")], 300, json!({}));
    let data = r.sets(false).unwrap();
    assert_eq!(*w.calls.lock().last().unwrap(), Some(200 - UPDATED_MARGIN_SECS));
    let state = |d: &Value, id: &str| d["sets"].as_array().unwrap().iter().find(|s| s["id"] == id).unwrap()["state"].clone();
    assert_eq!((state(&data, "1"), state(&data, "2")), (json!(IN_PROGRESS), json!(1)));
    // start.gg down: the sets are kept, with the error
    *w.now.lock() += 60.;
    *w.down.lock() = true;
    let data = r.sets(false).unwrap();
    assert!(data["sets"].as_array().unwrap().len() == 2 && data["error"].as_str().unwrap() != "");
    *w.down.lock() = false;
    // Changed from here: start.gg's older answer doesn't undo it
    let mut two = r.find("2").unwrap();
    two["state"] = CALLED.into();
    r.put(two);
    *w.now.lock() += 60.;
    r.sets(true).unwrap();
    assert_eq!(r.find("2").unwrap()["state"], CALLED);
    *w.now.lock() += LOCAL_CHANGE_SECS + 60.;
    r.sets(true).unwrap();
    assert_eq!(r.find("2").unwrap()["state"], 1);
}

#[test]
fn station_submit_and_approve() {
    let (_d, w, r) = setup(vec![
        open(1, IN_PROGRESS),
        open(2, COMPLETED),
        node(3, 1, [Some("e1"), None], 100, json!({})),
    ]);
    let sets = r.station_sets().unwrap()["sets"].clone();
    assert_eq!(
        sets.as_array().unwrap().iter().map(|s| s["id"].clone()).collect::<Vec<_>>(),
        [json!("1")]
    );
    assert!(sets[0].get("updatedAt").is_none());
    let submit = |id: &str, g: Value| r.submit(&json!({"setId": id, "games": g}), "");
    assert_eq!(error(submit("1", games(&[1, 2], false))), "TIED");
    assert_eq!(error(submit("2", games(&[1, 1], false))), "SET_COMPLETED");
    assert_eq!(error(submit("3", games(&[1, 1], false))), "NOT_READY");
    assert_eq!(error(submit("1", json!("2-0"))), "NO_GAMES");

    let result = r
        .submit(
            &json!({"setId": "1", "games": games(&[1, 2, 1], true), "station": "Setup 5"}),
            "10.0.0.9",
        )
        .unwrap();
    assert_eq!((result["ok"].clone(), result["score"].clone()), (json!(true), json!([2, 1])));
    assert_eq!(r.store.pending_count(), 1);
    assert_eq!(r.station_sets().unwrap()["sets"][0]["pending"], 1);
    assert!(w.sent.lock().is_empty());
    let pending = r.submissions(Some(PENDING)).unwrap();
    assert_eq!(pending.as_array().unwrap().len(), 1);
    assert_eq!(
        (
            pending[0]["conflicts"].clone(),
            pending[0]["station"].clone(),
            pending[0]["address"].clone()
        ),
        (json!([]), json!("Setup 5"), json!("10.0.0.9"))
    );

    let id = result["id"].as_str().unwrap();
    assert_eq!(r.approve(id, &json!({}), "Admin").unwrap()["ok"], true);
    let (q, v) = w.sent.lock().last().cloned().unwrap();
    assert_eq!((q.as_str(), &v["setId"], &v["winnerId"]), (REPORT_SET, &json!("1"), &json!("e1")));
    assert_eq!(v["gameData"].as_array().unwrap().len(), 3);
    assert_eq!(r.store.pending_count(), 0);
    assert_eq!(
        (r.find("1").unwrap()["state"].clone(), r.find("1").unwrap()["scores"].clone()),
        (json!(COMPLETED), json!([2, 1]))
    );
    assert_eq!(error(r.approve(id, &json!({}), "Admin")), "RESOLVED");
    assert_eq!(
        r.store.log(200).iter().map(|e| e["action"].clone()).collect::<Vec<_>>(),
        [json!("approved"), json!("submitted")]
    );
}

#[test]
fn approve_edited_and_conflicts() {
    let (_d, w, r) = setup(vec![open(1, IN_PROGRESS)]);
    let submit = |g: Value| {
        r.submit(&json!({"setId": "1", "games": g}), "").unwrap()["id"]
            .as_str()
            .unwrap()
            .to_string()
    };
    let (first, second) = (submit(games(&[1, 1], false)), submit(games(&[2, 2], false)));
    let c = r.submissions(Some(PENDING)).unwrap();
    assert!(c.as_array().unwrap().iter().all(|s| s["conflicts"] == json!([CONFLICT_DUPLICATE])));
    // Reported on start.gg meanwhile
    *w.now.lock() += 60.;
    w.nodes.lock()[0] = node(1, COMPLETED, [Some("e1"), Some("e2")], 1060, json!({}));
    r.sets(true).unwrap();
    assert!(
        r.submissions(Some(PENDING)).unwrap()[0]["conflicts"]
            .as_array()
            .unwrap()
            .contains(&json!(CONFLICT_COMPLETED))
    );
    assert_eq!(error(r.approve(&second, &json!({}), "Admin")), "SET_COMPLETED");
    assert!(w.sent.lock().is_empty());
    // Approved anyway, edited: reset then reported
    assert_eq!(
        r.approve(&second, &json!({"force": true, "games": games(&[2, 1, 2], false)}), "Admin")
            .unwrap()["ok"],
        true
    );
    assert_eq!(queries(&w), [RESET_SET, REPORT_SET]);
    assert_eq!(w.sent.lock()[1].1["winnerId"], "e2");
    let approved = r.store.get(&second).unwrap();
    assert_eq!(
        (approved["status"].clone(), approved["score"].clone()),
        (json!(APPROVED), json!([1, 2]))
    );
    assert_eq!(
        approved["originalGames"],
        Value::from(normalize_games(&games(&[2, 2], false)).unwrap())
    );
    assert_eq!(r.store.get(&first).unwrap()["status"], SUPERSEDED);
    // Players changed on start.gg: can't be approved
    let third = r
        .store
        .add(
            &parse_set(&open(1, 1)),
            &games(&[1, 1], false),
            &Value::Null,
            &Value::Null,
            &Value::Null,
            "",
        )
        .unwrap();
    let third = third["id"].as_str().unwrap();
    w.nodes.lock()[0] = node(1, 1, [Some("e1"), Some("e9")], 100, json!({}));
    assert_eq!(error(r.approve(third, &json!({}), "Admin")), "ENTRANTS_CHANGED");
    assert_eq!(r.reject(third, &json!("wrong players"), "Admin").unwrap()["ok"], true);
    assert_eq!(r.store.get(third).unwrap()["message"], "wrong players");
    assert_eq!(error(r.reject(third, &Value::Null, "Admin")), "RESOLVED");
}

#[test]
fn stations_disabled_and_persistence() {
    let (_d, w, r) = setup(vec![open(1, 1)]);
    *w.settings.lock() = json!({"web_reporting": {"stations_enabled": false}});
    assert_eq!(status(r.station_sets()), 403);
    assert_eq!(
        error(r.submit(&json!({"setId": "1", "games": games(&[1, 1], false)}), "")),
        "STATIONS_DISABLED"
    );
    *w.settings.lock() = json!({});

    let id = r
        .submit(&json!({"setId": "1", "games": games(&[1, 1], false), "submitter": "Tweek"}), "")
        .unwrap()["id"]
        .clone();
    let store = Store::new(r.store.path.clone(), Arc::new(|| 0.));
    assert_eq!(store.get(id.as_str().unwrap()).unwrap()["submitter"], "Tweek");
    assert_eq!(store.pending_by_set().get("1"), Some(&1));
    assert_eq!(store.log(200)[0]["action"], "submitted");
    // A broken file is put aside, not lost
    std::fs::write(&store.path, "{not json").unwrap();
    let store = Store::new(store.path.clone(), Arc::new(|| 0.));
    assert!(store.submissions(None).is_empty());
    assert!(store.path.with_extension("json.broken").exists());
}

#[test]
fn admin_actions() {
    let (_d, w, r) = setup(vec![open(1, 1), open(2, COMPLETED)]);
    r.sets(false).unwrap();
    // A pending result is dropped once the set is reported from here
    r.submit(&json!({"setId": "1", "games": games(&[2, 2], false)}), "").unwrap();
    let act = |id: &str, a: &str, d: Value| r.action(id, a, &d, "Admin");
    assert_eq!(act("1", "call", json!({})).unwrap()["set"]["state"], CALLED);
    assert_eq!(w.sent.lock().last().unwrap().1, json!({"setId": "1"}));

    let result = act("1", "update", json!({"games": games(&[1], false)})).unwrap();
    let (q, v) = w.sent.lock().last().cloned().unwrap();
    assert!(q == UPDATE_SET && v.get("winnerId").is_none());
    assert_eq!(
        (result["set"]["state"].clone(), result["set"]["scores"].clone()),
        (json!(IN_PROGRESS), json!([1, 0]))
    );
    assert_eq!(error(act("1", "update", json!({"games": []}))), "NO_GAMES");
    assert_eq!(status(act("1", "report", json!({"games": games(&[1, 2], false)}))), 400);
    assert_eq!(r.store.pending_count(), 1);
    assert_eq!(act("1", "report", json!({"games": games(&[1], false)})).unwrap()["ok"], true);
    assert_eq!(r.store.pending_count(), 0);
    assert_eq!(act("1", "dq", json!({"winner": 2})).unwrap()["ok"], true);
    assert_eq!(w.sent.lock().last().unwrap().1, json!({"winnerId": "e2", "setId": "1"}));
    assert_eq!(error(act("1", "dq", json!({}))), "NO_WINNER");

    // Completed: reported again only when forced, after a reset
    assert_eq!(error(act("2", "report", json!({"games": games(&[2, 2], false)}))), "SET_COMPLETED");
    let sent = w.sent.lock().len();
    assert_eq!(
        act("2", "report", json!({"games": games(&[2, 2], false), "force": true})).unwrap()["ok"],
        true
    );
    assert_eq!(queries(&w)[sent..], [RESET_SET, REPORT_SET]);
    let reset = act("2", "reset", json!({})).unwrap()["set"].clone();
    assert!(reset["state"] == NOT_STARTED && reset["winnerId"].is_null());

    assert_eq!(
        act("1", "assign_station", json!({"stationId": "s5"})).unwrap()["set"]["station"],
        json!({"id": "s5", "number": 5})
    );
    assert_eq!(
        act("1", "assign_stream", json!({"streamId": "t1"})).unwrap()["set"]["stream"],
        json!({"id": "t1", "name": "main"})
    );

    // start.gg refusing or unreachable
    *w.error.lock() = Some(SendError::Refused("Set is not editable".into()));
    let refused = act("1", "start", json!({}));
    assert_eq!(refused.clone().err().unwrap().0["message"], "Set is not editable");
    assert_eq!(status(refused), 502);
    *w.error.lock() = Some(SendError::Retry("timeout".into()));
    assert_eq!(status(act("1", "start", json!({}))), 504);
    assert_eq!(r.store.log(200)[0]["ok"], false);
    assert!(!queries(&w).contains(&MARK_IN_PROGRESS.to_string()));

    assert_eq!(error(act("1", "explode", json!({}))), "UNKNOWN_ACTION");
    w.token.lock().clear();
    assert_eq!(error(act("1", "call", json!({}))), "NO_TOKEN");
}

#[test]
fn missing_set_and_pins() {
    let (_d, w, r) = setup(vec![open(1, 1)]);
    let missing = r.action("404", "call", &json!({}), "Admin");
    assert_eq!((error(missing.clone()), status(missing)), ("NO_SET".into(), 404));
    *w.down.lock() = true;
    assert_eq!(status(r.action("1", "call", &json!({}), "Admin")), 504);
    assert_eq!(error(r.approve("nope", &json!({"games": "x"}), "Admin")), "NO_SUBMISSION");

    assert!(token_valid("", STATION, None));
    let token = token_for("4321", STATION);
    assert!(token_valid("4321", STATION, Some(&token)));
    assert!(!token_valid("4321", STATION, None));
    assert!(!token_valid("4321", STATION, Some(&token_for("1234", STATION))));
    // Not the dashboard's token
    assert!(!token_valid("4321", STATION, Some(&token_for("4321", DASHBOARD))));
}
