use lightspeed_core::{Settings, StateManager};
use lightspeed_server::actions::Action;
use lightspeed_server::{ActionError, Host, Reply, WebServer};
use serde_json::{Value, json};
use std::{fs, sync::Arc};

struct Fake;
impl Host for Fake {
    fn scoreboard_number(&self, v: &Value) -> Result<i64, ActionError> {
        let n = v.as_i64().or_else(|| v.as_str().and_then(|s| s.parse().ok()));
        n.filter(|n| (1..=2).contains(n))
            .ok_or_else(|| ActionError::new(format!("Scoreboard {} not found", lightspeed_core::json::py_str(v)), 404))
    }
    fn run(&self, action: &Action, args: Vec<Value>) -> Result<Reply, ActionError> {
        Ok(match action.name {
            "stage_strike_undo" => Reply::status("NOT_YOUR_ACTION", 409),
            "get_swap" => "False".into(),
            _ => json!([action.name, args]).into(),
        })
    }
}

/// A socket.io client over long-polling, speaking Engine.IO 4 as socket.io-client does.
struct Polling(reqwest::blocking::Client, String);
impl Polling {
    fn connect(base: &str, auth: Value) -> Self {
        let http = reqwest::blocking::Client::new();
        let open = http
            .get(format!("{base}/socket.io/?EIO=4&transport=polling"))
            .send()
            .unwrap()
            .text()
            .unwrap();
        let sid = serde_json::from_str::<Value>(&open[1..]).unwrap()["sid"]
            .as_str()
            .unwrap()
            .to_owned();
        let client = Polling(http, format!("{base}/socket.io/?EIO=4&transport=polling&sid={sid}"));
        client.send(&format!("40{auth}"));
        client
    }
    fn send(&self, packet: &str) {
        self.0.post(&self.1).body(packet.to_owned()).send().unwrap();
    }
    /// The next socket.io packets, each with its type prefix, answering pings.
    fn receive(&self) -> Vec<String> {
        loop {
            let text = self.0.get(&self.1).send().unwrap().text().unwrap();
            let (pings, packets): (Vec<_>, Vec<_>) = text.split('\x1e').map(String::from).partition(|p| p == "2");
            pings.iter().for_each(|_| self.send("3"));
            let packets: Vec<String> = packets.into_iter().filter_map(|p| p.strip_prefix('4').map(String::from)).collect();
            if !packets.is_empty() {
                return packets;
            }
        }
    }
    /// The next events, skipping the connect packet.
    fn events(&self) -> Vec<Value> {
        loop {
            let events: Vec<Value> = self
                .receive()
                .iter()
                .filter_map(|p| p.strip_prefix('2').and_then(|e| serde_json::from_str(e).ok()))
                .collect();
            if !events.is_empty() {
                return events;
            }
        }
    }
}

#[test]
fn serves_state_actions_and_files() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    for (file, text) in [
        ("layout/Scoreboard/index.html", "<p>"),
        ("layout/Scoreboard/index_preview.png", ""),
        ("layout/include/globals.js", ""),
        ("user_data/settings.json", "{}"),
        ("stage_strike_app/build/index.html", "app"),
    ] {
        fs::create_dir_all(root.join(file).parent().unwrap()).unwrap();
        fs::write(root.join(file), text).unwrap();
    }
    let state = StateManager::new(root.join("out"), Arc::new(Settings::load(root.join("user_data/settings.json"))));
    state.set("score", json!({"1": {"best_of": 3}}));
    state.set("game", json!({"name": "Game"}));
    state.flush();
    let server = WebServer::new(Arc::new(Fake), state.clone(), root);
    let runtime = tokio::runtime::Runtime::new().unwrap();
    let listener = runtime.block_on(tokio::net::TcpListener::bind("127.0.0.1:0")).unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    runtime.spawn(server.clone().serve(listener, Default::default(), std::future::pending()));

    let get = |path: &str| {
        let r = reqwest::blocking::get(format!("{base}{path}")).unwrap();
        (r.status().as_u16(), r.text().unwrap())
    };
    assert_eq!(get("/scoreboard2-team1-scoreup"), (200, r#"["team_scoreup",[2,1]]"#.into()));
    assert_eq!(get("/scoreboard9-get"), (404, "Scoreboard 9 not found".into()));
    assert_eq!(get("/scoreboard1-get-swap"), (200, "False".into()));
    assert_eq!(
        get("/bracket-focus/next-round?channel=side").1,
        r#"["bracket_focus_set",[{"move":1},"side"]]"#
    );
    let layouts: Value = serde_json::from_str(&get("/layouts").1).unwrap();
    let page = json!({"name": "index", "path": "layout/Scoreboard/index.html", "preview": "layout/Scoreboard/index_preview.png"});
    assert_eq!(layouts, json!({"layouts": [{"folder": "Scoreboard", "pages": [page]}]}));
    assert_eq!(get("/layout/Scoreboard/index.html"), (200, "<p>".into()));
    assert_eq!(get("/user_data/settings.json").0, 403);
    assert_eq!(get("/layout/../../etc/passwd").0, 404);
    assert_eq!(get("/character-select"), (200, "app".into()));
    let post = reqwest::blocking::Client::new()
        .post(format!("{base}/stage_strike_undo"))
        .body("{}")
        .send()
        .unwrap();
    assert_eq!((post.status().as_u16(), post.text().unwrap()), (409, "NOT_YOUR_ACTION".into()));

    // Clients get the state they subscribed to, then its updates
    let all = Polling::connect(&base, Value::Null);
    let scores = Polling::connect(&base, json!({"state_keys": ["score"]}));
    let state_message = |c: &Polling| c.events().into_iter().find(|e| e[0] == "program_state").unwrap()[1].clone();
    assert_eq!(state_message(&all)["state"]["game"]["name"], "Game");
    assert_eq!(
        state_message(&scores),
        json!({"state": {"score": {"1": {"best_of": 3}}}, "delta_index": 1})
    );
    state.set("game.name", "Other");
    state.flush();
    let update = |c: &Polling| c.events().into_iter().find(|e| e[0] == "program_state_update").unwrap()[1].clone();
    assert_eq!(update(&scores), json!({"delta_index": 2, "delta": []}));
    assert_eq!(
        update(&all)["delta"],
        json!([{"path": ["game", "name"], "action": "values_changed", "value": "Other"}])
    );

    // Actions answer with their reply events and the acknowledgement
    all.send(r#"421["current_game",{}]"#);
    let packets = all.receive().join("\x1e");
    assert!(packets.contains(r#"2["current_game",["get_current_game",[]]]"#), "{packets}");
    assert!(packets.contains(r#"2["get_current_game",["get_current_game",[]]]"#), "{packets}");
    assert!(packets.contains(r#"31[["get_current_game",[]]]"#), "{packets}");
    all.send(r#"42["stage_strike_undo",{}]"#);
    assert_eq!(all.events(), [json!(["stage_strike_undo", "NOT_YOUR_ACTION", 409])]);
    all.send(r#"42["team_scoreup",{"scoreboardNumber":5,"team":1}]"#);
    assert_eq!(
        all.events(),
        [json!(["team_scoreup", {"error": "Scoreboard 5 not found", "status": 404}])]
    );
    server.broadcast_action("get_playerdb", &Value::Null);
    assert_eq!(scores.events(), [json!(["playerdb", ["get_playerdb", []]])]);
}
