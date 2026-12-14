//! HyperDrive's test_data_manager.py and test_player_mains.py, against a fake start.gg.

use lightspeed_core::countries::Countries;
use lightspeed_core::terms::Terms;
use lightspeed_core::{Settings, StateManager};
use lightspeed_db::PlayerDb;
use lightspeed_games::Games;
use lightspeed_startgg::client::{Client, Request, Response, SleptClock, Transport, TransportError};
use lightspeed_startgg::{ErrorKind, Result};
use lightspeed_tournament::{AppContext, Event, Manager, same_queue};
use parking_lot::{Mutex, RwLock};
use serde_json::{Value, json};
use std::sync::atomic::Ordering;
use std::sync::{Arc, mpsc};
use std::time::{Duration, Instant};

/// Answers each operation with `(status, body)`.
type Answer = Box<dyn Fn(&str) -> (u16, Value) + Send + Sync>;
struct Fake(RwLock<Answer>, Mutex<Vec<String>>);

impl Transport for Fake {
    fn send(&self, r: &Request, _: Duration) -> std::result::Result<Response, TransportError> {
        let op = r.json.as_ref().map_or("", |b| b["operationName"].as_str().unwrap_or("")).to_owned();
        self.1.lock().push(op.clone());
        let (status, body) = (self.0.read())(&op);
        Ok(Response {
            status,
            retry_after: None,
            text: body.to_string(),
        })
    }
}

fn event_data(op: &str) -> (u16, Value) {
    let player = json!({"id": 7, "sets": {"nodes": [{"games": [{"selections": [{"selectionValue": 1302, "entrant": {"participants": [{"player": {"id": 7}}]}}]}]}]}});
    let data = match op {
        "TournamentDataQuery" => json!({"event": {"name": "Singles", "videogame": {"id": 1386}, "tournament": {"name": "Weekly"}}}),
        "TournamentPhasesQuery" => json!({"event": {"phases": [{"id": 1, "name": "Bracket", "phaseGroups": {"nodes": []}}]}}),
        "EventEntrantsListQuery" => json!({"event": {"entrants": {"pageInfo": {"totalPages": 1}, "nodes": [
            {"initialSeedNum": 1, "participants": [{"player": {"id": 7, "gamerTag": "Pat"}, "user": {"id": 70, "slug": "user/pat"}}]}
        ]}}}),
        "UserMainsQuery" => json!({"user": {"player": player}}),
        "TournamentSlugQuery" => json!({"event": {"slug": "tournament/weekly/event/singles"}}),
        _ => json!({}),
    };
    (200, json!({ "data": data }))
}

struct App {
    _dir: tempfile::TempDir,
    manager: Arc<Manager>,
    fake: Arc<Fake>,
    events: Arc<Mutex<Vec<Event>>>,
}

fn app() -> App {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    for (file, text) in [
        (
            "assets/characters.json",
            r#"{"entities": {"character": [{"id": 1302, "name": "Mario", "videogameId": 1386}]}}"#,
        ),
        (
            "user_data/games/ssbu/base_files/config.json",
            r#"{"name": "Ultimate", "smashgg_game_id": 1386, "character_to_codename": {"Mario": {"codename": "mario", "smashgg_name": "Mario"}}}"#,
        ),
    ] {
        std::fs::create_dir_all(root.join(file).parent().unwrap()).unwrap();
        std::fs::write(root.join(file), text).unwrap();
    }
    let settings = Arc::new(Settings::load(root.join("user_data/settings.json")));
    let state = StateManager::new(root.join("out"), settings.clone());
    let games = Games::new(root, state.clone());
    games.load_games();
    let ctx = Arc::new(AppContext {
        state,
        settings,
        games,
        db: Arc::new(PlayerDb::open(root.join("user_data/local_players.db")).unwrap()),
        countries: Countries::default(),
        terms: RwLock::new(Terms::load(root.join("user_data/tournament_terms.json"))),
    });
    let fake = Arc::new(Fake(RwLock::new(Box::new(event_data)), Mutex::default()));
    let events = Arc::new(Mutex::new(vec![]));
    let sink = events.clone();
    let manager = Manager::new(ctx, Client::with(fake.clone(), Arc::new(SleptClock::default())), move |e| {
        sink.lock().push(e)
    });
    App {
        _dir: dir,
        manager,
        fake,
        events,
    }
}

fn wait(what: &str, ok: impl Fn() -> bool) {
    let start = Instant::now();
    while !ok() {
        assert!(start.elapsed() < Duration::from_secs(10), "timed out waiting for {what}");
        std::thread::sleep(Duration::from_millis(5));
    }
}

impl App {
    fn load(&self, url: &str) {
        self.events.lock().clear();
        self.manager.set_tournament(url, false);
        self.settle();
    }
    /// Waits until no activity is running.
    fn settle(&self) {
        wait("the requests", || {
            let events = self.events.lock();
            let count = |f: fn(&Event) -> bool| events.iter().filter(|e| f(e)).count();
            count(|e| matches!(e, Event::ActivityStarted(_))) == count(|e| matches!(e, Event::ActivityFinished(_)))
        });
        std::thread::sleep(Duration::from_millis(50));
    }
    fn of<T>(&self, f: impl Fn(&Event) -> Option<T>) -> Vec<T> {
        self.events.lock().iter().filter_map(f).collect()
    }
    fn set_answer(&self, answer: impl Fn(&str) -> (u16, Value) + Send + Sync + 'static) {
        *self.fake.0.write() = Box::new(answer);
    }
}

#[test]
fn connect() {
    let app = app();
    app.load("https://www.start.gg/admin/tournament/weekly/brackets/123");
    let url = "https://www.start.gg/tournament/weekly/event/singles";
    // The link the provider resolves is the one kept
    assert_eq!(app.manager.provider().unwrap().url(), url);
    assert_eq!(app.manager.ctx.settings.get_str("TOURNAMENT_URL").as_deref(), Some(url));
    let data = app.of(|e| if let Event::TournamentData(d) = e { Some(d.clone()) } else { None });
    assert_eq!(
        (data.len(), &data[0]["tournamentName"], &data[0]["initial_load"]),
        (1, &json!("Weekly"), &json!(false))
    );
    assert_eq!(app.of(|e| if let Event::Phases(p) = e { Some(p.len()) } else { None }), [1]);
    assert!(app.events.lock().contains(&Event::TournamentChanged));
    // The event's game is loaded
    assert_eq!(app.manager.ctx.state.get("game.codename"), Some(json!("ssbu")));
    assert_eq!(app.manager.ctx.state.get("provider_videogame"), Some(json!({"id": 1386})));

    // The same link again: nothing to do
    let sent = app.fake.1.lock().len();
    app.load(url);
    assert!(app.events.lock().is_empty() && app.fake.1.lock().len() == sent);
}

#[test]
fn connect_errors() {
    let app = app();
    app.set_answer(|op| {
        if op == "TournamentSlugQuery" {
            (200, json!({"data": {"event": null}}))
        } else {
            event_data(op)
        }
    });
    let url = "https://www.start.gg/admin/tournament/weekly/brackets/123";
    app.load(url);
    assert!(app.manager.provider().is_none());
    assert_eq!(
        app.of(|e| if let Event::TournamentData(d) = e { Some(d.clone()) } else { None }),
        [Default::default()]
    );
    let error = app.of(|e| {
        if let Event::TournamentError {
            url,
            kind,
            message,
            retry,
            show,
        } = e
        {
            Some((url.clone(), *kind, message.clone(), *retry, *show))
        } else {
            None
        }
    });
    assert_eq!(
        error,
        [(
            url.into(),
            ErrorKind::NotFound,
            "This event wasn't found on start.gg. Check its link.".into(),
            false,
            true
        )]
    );
    assert!(
        app.of(|e| if let Event::ProviderError { what, .. } = e {
            Some(*what)
        } else {
            None
        })
        .contains(&"connect")
    );
    // The link is kept, to be tried at the next start too, and loading it again tries again
    assert_eq!(app.manager.ctx.settings.get_str("TOURNAMENT_URL").as_deref(), Some(url));
    app.set_answer(event_data);
    app.load(url);
    assert!(app.manager.provider().is_some() && app.of(|e| matches!(e, Event::TournamentError { .. }).then_some(())).is_empty());
}

#[test]
fn data_errors() {
    let app = app();
    app.set_answer(|op| {
        if op == "TournamentDataQuery" {
            (200, json!({"data": {"event": null}}))
        } else {
            event_data(op)
        }
    });
    let url = "https://www.start.gg/tournament/weekly/event/singles";
    app.load(url);
    assert!(app.manager.provider().is_some());
    assert_eq!(
        app.of(|e| if let Event::TournamentData(d) = e {
            Some(Value::from(d.clone()))
        } else {
            None
        }),
        [json!({"initial_load": false})]
    );
    assert_eq!(
        app.of(|e| if let Event::TournamentError { kind, .. } = e {
            Some(*kind)
        } else {
            None
        }),
        [ErrorKind::NotFound]
    );
    // Loading it again tries again
    app.set_answer(event_data);
    app.load(url);
    assert_eq!(
        app.of(|e| if let Event::TournamentData(d) = e {
            Some(d["tournamentName"].clone())
        } else {
            None
        }),
        [json!("Weekly")]
    );

    // A refresh that fails keeps what's shown
    app.set_answer(|op| {
        if op == "EventEntrantsListQuery" {
            event_data(op)
        } else {
            (400, json!({"errors": [{"message": "no network"}]}))
        }
    });
    app.events.lock().clear();
    app.manager.get_tournament_data(false);
    app.manager.get_tournament_phases();
    app.settle();
    assert!(
        app.of(|e| matches!(e, Event::TournamentData(_) | Event::Phases(_) | Event::TournamentError { .. }).then_some(()))
            .is_empty()
    );
    let mut failed = app.of(|e| {
        if let Event::ProviderError { what, .. } = e {
            Some(*what)
        } else {
            None
        }
    });
    failed.sort();
    assert_eq!(failed, ["phases", "tournament"]);

    // The set list says it couldn't load, instead of showing no sets
    app.manager.load_sets(false);
    wait("the sets", || {
        !app.of(|e| if let Event::SetsData(d) = e { Some(d.clone()) } else { None })
            .is_empty()
    });
    let sets = app.of(|e| if let Event::SetsData(d) = e { Some(d.clone()) } else { None });
    assert!(sets[0]["error"].is_string(), "{sets:?}");
}

#[test]
fn latest_wins_and_outdated_answers_are_dropped() {
    let app = app();
    app.load("https://www.start.gg/tournament/weekly/event/singles");
    let m = &app.manager;
    let (results, cancelled) = (Arc::new(Mutex::new(vec![])), Arc::new(Mutex::new(vec![])));
    let run = |name: &'static str, key: &str, hold: mpsc::Receiver<()>| {
        let (results, cancelled) = (results.clone(), cancelled.clone());
        m.run(
            Some(key.into()),
            None,
            move |job| -> Result<&str> {
                hold.recv_timeout(Duration::from_secs(5)).ok();
                cancelled.lock().push((name, job.cancel.load(Ordering::Relaxed)));
                Ok(name)
            },
            move |_, result| results.lock().push(result.map(|r| r.unwrap())),
        );
    };
    let (slow, slow_rx) = mpsc::channel();
    let (fast, fast_rx) = mpsc::channel();
    let (other, other_rx) = mpsc::channel();
    run("first", "k", slow_rx);
    run("second", "k", fast_rx);
    // Another key isn't concerned
    run("other", "o", other_rx);
    fast.send(()).unwrap();
    other.send(()).unwrap();
    wait("two answers", || results.lock().len() == 2);
    slow.send(()).unwrap();
    wait("three answers", || results.lock().len() == 3);
    let mut answered: Vec<_> = results.lock().clone();
    answered.sort();
    assert_eq!(answered, [None, Some("other"), Some("second")]);
    let mut flags = cancelled.lock().clone();
    flags.sort();
    assert_eq!(flags, [("first", true), ("other", false), ("second", false)]);

    // Another event loaded before the answer arrives: it's dropped
    let (release, rx) = mpsc::channel::<()>();
    let got = Arc::new(Mutex::new(None));
    let g = got.clone();
    m.run(
        None,
        None,
        move |_| Ok(rx.recv_timeout(Duration::from_secs(5)).is_ok()),
        move |_, r| *g.lock() = Some(r.is_some()),
    );
    app.load("https://www.start.gg/tournament/weekly/event/doubles");
    release.send(()).unwrap();
    wait("the answer", || got.lock().is_some());
    assert_eq!(*got.lock(), Some(false), "event a's data was shown for event b");
}

#[test]
fn entrants_and_their_mains() {
    let app = app();
    app.load("https://www.start.gg/tournament/weekly/event/singles");
    assert!(app.events.lock().contains(&Event::EntrantsUpdated));
    // Their mains are fetched ahead of time, once the game is known
    app.manager.load_entrants();
    let db = app.manager.ctx.db.clone();
    // The player database saves them with their skin
    wait("the mains", || {
        db.get("Pat")
            .is_some_and(|p| p.get("mains") == Some(&json!({"ssbu": [["Mario", 0]]})))
    });
    assert_eq!(db.get("Pat").unwrap()["startgg_user_slug"], "user/pat");

    // A player loaded without blocking gets theirs in the background
    let mut player = json!({"gamerTag": "Sam", "startgg_user_slug": "user/sam"})
        .as_object()
        .unwrap()
        .clone();
    app.events.lock().clear();
    app.manager.enrich_player(&mut player, false);
    assert!(!player.contains_key("mains"));
    wait("the queued mains", || app.events.lock().contains(&Event::PlayerMainsUpdated));
    assert_eq!(db.get("Sam").unwrap()["mains"], json!({"ssbu": [["Mario", 0]]}));
    // Then they're there right away
    app.manager.enrich_player(&mut player, false);
    assert_eq!(player["mains"], json!({"ssbu": [["Mario"]]}));
}

#[test]
fn queues() {
    let set = |id: i64, entrant: i64| json!({"id": id, "state": 1, "slots": [{"entrant": {"id": entrant}}, {"entrant": null}]});
    assert!(same_queue(&[set(1, 2)], &[set(1, 2)]));
    assert!(!same_queue(&[set(1, 2)], &[set(1, 3)]));
    assert!(!same_queue(&[], &[set(1, 2)]));
}
