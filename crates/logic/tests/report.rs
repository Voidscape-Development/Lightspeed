//! Port of test_game_report, plus the start.gg reporter queue and a scoreboard's reporting (test_report_dirty).
mod common;

use lightspeed_logic::hub::Hub;
use lightspeed_logic::report::*;
use parking_lot::Mutex;
use serde_json::{Value, json};
use std::sync::Arc;
use std::time::{Duration, Instant};

fn winners(r: &GameReport) -> Vec<Option<i64>> {
    r.games.iter().map(|g| g.winner).collect()
}

fn strs(v: &[&str]) -> Vec<String> {
    v.iter().map(|s| s.to_string()).collect()
}

#[test]
fn score_sync() {
    let mut r = GameReport::default();
    r.set_best_of(5);
    assert_eq!(r.games.len(), 5);
    r.set_score(1, 2);
    r.set_score(2, 1);
    assert_eq!(r.score(), [2, 1]);
    assert_eq!(winners(&r), [Some(1), Some(1), Some(2), None, None]);
    // Lowering a score removes the team's last win
    r.set_score(1, 1);
    assert_eq!(winners(&r), [Some(1), None, Some(2), None, None]);
    assert_eq!(r.current(), 1);
    // Draws are kept and don't count
    r.set_winner(1, Some(DRAW));
    assert_eq!(r.score(), [1, 1]);
    r.set_score(2, 2);
    assert_eq!(winners(&r), [Some(1), Some(DRAW), Some(2), Some(2), None]);
    // Fewer games shown keeps the ones played
    r.set_best_of(3);
    assert_eq!(r.games.len(), 4);
    r.set_best_of(7);
    assert_eq!(r.games.len(), 7);
}

#[test]
fn score_after_and_swap() {
    let mut r = GameReport::default();
    r.set_best_of(5);
    for (i, w) in [1, DRAW, 2, 2].into_iter().enumerate() {
        r.set_winner(i, Some(w));
    }
    let after: Vec<_> = (0..5).map(|i| r.score_after(i)).collect();
    assert_eq!(after, [Some([1, 0]), Some([1, 0]), Some([1, 1]), Some([1, 2]), None]);
    assert_eq!(r.score_after(9), None);
    r.set_characters(0, 1, strs(&["Mario"]));
    r.set_characters(0, 2, strs(&["Fox"]));
    r.swap();
    assert_eq!(r.score_after(3), Some([2, 1]));
    assert_eq!(r.games[0].winner, Some(2));
    assert_eq!(r.games[0].characters, [strs(&["Fox"]), strs(&["Mario"])]);
}

#[test]
fn game_data() {
    let mut r = GameReport::default();
    r.set_best_of(3);
    r.set_winner(0, Some(1));
    r.set_stage(0, Some("battlefield"));
    r.set_characters(0, 1, strs(&["Mario"]));
    r.set_characters(0, 2, strs(&["Fox", ""]));
    r.set_winner(1, Some(DRAW));
    r.set_winner(2, Some(2));
    let chars = |c: &str| [("Mario", 1302), ("Fox", 1279)].iter().find(|(k, _)| *k == c).map(|(_, v)| *v);
    let stages = |s: &str| (s == "battlefield").then(|| json!(311));
    let e = strs(&["e1", "e2"]);
    assert_eq!(
        build_game_data(&r, &e, false, chars, stages),
        [
            json!({"gameNum": 1, "winnerId": "e1", "stageId": "311", "selections": [
                {"entrantId": "e1", "characterId": 1302}, {"entrantId": "e2", "characterId": 1279}]}),
            json!({"gameNum": 3, "winnerId": "e2"}),
        ]
    );
    assert_eq!(set_winner_entrant(&r, &e, false), None);
    // Teams swapped on the scoreboard: team 1 is start.gg's second slot
    let data = build_game_data(&r, &e, true, chars, stages);
    assert_eq!(data[0]["winnerId"], "e2");
    assert_eq!(data[0]["selections"][0], json!({"entrantId": "e2", "characterId": 1302}));
    r.set_winner(1, Some(1));
    assert_eq!(set_winner_entrant(&r, &e, false).as_deref(), Some("e1"));
    assert_eq!(set_winner_entrant(&r, &e, true).as_deref(), Some("e2"));
}

#[test]
fn from_provider() {
    let mut r = GameReport::default();
    r.set_best_of(5);
    let games = json!([
        {"winner": 0, "stage": "fd", "characters": [["Mario"], ["Fox"]]},
        {"winner": 1, "stage": null, "characters": [[], []]},
    ]);
    r.set_from_provider(&games, true);
    assert_eq!(r.games[0].winner, Some(2));
    assert_eq!(r.games[0].characters, [strs(&["Fox"]), strs(&["Mario"])]);
    assert_eq!(r.score(), [1, 1]);
    assert_eq!(r.games.len(), 5);
    assert_eq!(GameReport::from_value(&r.to_value()), r);
    assert!(reportable(Some("123")) && !reportable(Some("preview_1_2")) && !reportable(None));
}

/// A fake start.gg: what it was sent, and what it answers next (Ok when none).
type Sent = Arc<Mutex<Vec<(String, Value)>>>;
type Answers = Arc<Mutex<Vec<Result<Value, SendError>>>>;

fn fake() -> (Sent, Answers, Box<Sender>) {
    let (sent, answers): (Sent, Answers) = Default::default();
    let (s, a) = (sent.clone(), answers.clone());
    let sender = Box::new(move |query: &str, vars: &Value, _: &str| {
        std::thread::sleep(Duration::from_millis(30));
        let kind = query.split_whitespace().nth(1).unwrap_or("").split('(').next().unwrap().to_string();
        s.lock().push((kind, vars.clone()));
        let mut a = a.lock();
        if a.is_empty() { Ok(json!({})) } else { a.remove(0) }
    });
    (sent, answers, sender)
}

fn wait(what: &str, f: impl Fn() -> bool) {
    let start = Instant::now();
    while !f() {
        assert!(start.elapsed() < Duration::from_secs(5), "timed out waiting for {what}");
        std::thread::sleep(Duration::from_millis(10));
    }
}

#[test]
fn reporter_queue() {
    let (sent, answers, sender) = fake();
    let (r, _events) = Reporter::new(sender, vec![0]);
    assert_eq!(r.submit(1, UPDATE, "preview_1", json!({}), "t"), None);
    assert_eq!(r.status(1).state, ERROR);
    // Updates not sent yet are replaced by newer ones
    r.submit(1, START, "5", json!({}), "t");
    r.submit(1, UPDATE, "5", json!({"n": 1}), "t");
    r.submit(1, UPDATE, "5", json!({"n": 2}), "t");
    r.submit(1, REPORT, "5", json!({}), "t");
    wait("the report", || r.status(1).state == REPORTED);
    let kinds: Vec<_> = sent.lock().iter().map(|(k, v)| format!("{k}{}", v["n"])).collect();
    assert_eq!(kinds, ["MarkSetInProgressnull", "UpdateBracketSet2", "ReportBracketSetnull"]);
    assert_eq!(sent.lock()[1].1["setId"], "5");
    // A network failure is retried; a refusal drops what's left but resets
    sent.lock().clear();
    answers.lock().extend([
        Err(SendError::Retry("down".into())),
        Ok(json!({})),
        Err(SendError::Refused("no".into())),
    ]);
    r.submit(2, UPDATE, "6", json!({}), "t");
    r.submit(2, REPORT, "6", json!({}), "t");
    r.submit(2, UPDATE, "6", json!({}), "t");
    r.submit(2, RESET, "6", json!({}), "t");
    wait("the reset", || r.status(2).message == "Set reset on start.gg");
    let kinds: Vec<_> = sent.lock().iter().map(|(k, _)| k.clone()).collect();
    assert_eq!(kinds, ["UpdateBracketSet", "UpdateBracketSet", "ReportBracketSet", "ResetSet"]);
    assert!(!r.busy(2));
}

#[test]
fn scoreboard_reporting() {
    let (_dir, ctx) = common::ctx();
    let (sent, answers, sender) = fake();
    let hub = Hub::with_reporter(ctx.clone(), None, Reporter::new(sender, vec![]));
    hub.add_scoreboard();
    let games = |k: &str| ctx.state.get(&format!("score.1.{k}")).unwrap_or_default();
    hub.with(1, |b| {
        b.sb.set_best_of(3);
        b.sb.new_set(Some(&"77".into()));
        b.sb.apply_set_data(&json!({"id": "77", "entrant_ids": ["e1", "e2"], "state": 1}));
    })
    .unwrap();
    // No token: nothing is sent, the games still follow the score
    assert_eq!(
        hub.with(1, |b| b.sb.can_send()).unwrap(),
        Err("Set a start.gg API token in Settings > API Keys to report sets")
    );
    hub.with(1, |b| b.sb.set_score(0, 1)).unwrap();
    assert_eq!(games("games")["1"]["winner"], 1);
    assert_eq!(games("games")["2"]["current"], true);
    assert_eq!(games("report")["setId"], "77");

    ctx.settings.set("api_keys.startgg", "token".into());
    hub.with(1, |b| b.sb.apply_set_data(&json!({"id": "77", "state": 1}))).unwrap();
    wait("the set marked in progress", || sent.lock().len() == 1);
    // A game won here goes out as a live update; the score follows the games
    hub.with(1, |b| b.sb.set_game_winner(1, Some(2))).unwrap();
    assert_eq!(hub.with(1, |b| (b.sb.score, b.sb.games.dirty)).unwrap(), ([1, 1], true));
    hub.with(1, |b| b.sb.send_live_update()).unwrap();
    wait("the update", || hub.with(1, |b| !b.sb.games.dirty).unwrap());
    assert_eq!(
        sent.lock()[1].1["gameData"],
        json!([{"gameNum": 1, "winnerId": "e1"}, {"gameNum": 2, "winnerId": "e2"}])
    );
    // start.gg's older games don't replace the ones just sent
    assert!(hub.with(1, |b| b.sb.hold_provider_results()).unwrap());

    // A refused report keeps the set open and can be retried
    assert_eq!(
        hub.with(1, |b| b.sb.report_set()).unwrap(),
        Err("The set has no winner yet: the score is tied.".into())
    );
    hub.with(1, |b| b.sb.set_score(1, 2)).unwrap();
    answers.lock().push(Err(SendError::Refused("Not an admin".into())));
    hub.with(1, |b| b.sb.report_set()).unwrap().unwrap();
    wait("the error", || hub.with(1, |b| b.sb.can_retry()).unwrap());
    assert_eq!(
        hub.with(1, |b| b.sb.report_text()).unwrap(),
        ("start.gg error: Not an admin".into(), "error")
    );
    assert!(hub.with(1, |b| b.sb.games.dirty).unwrap());
    hub.with(1, |b| b.sb.retry_last()).unwrap();
    wait("the report", || hub.with(1, |b| b.sb.games.set_state == Some(3)).unwrap());
    let last = sent.lock().last().unwrap().clone();
    assert_eq!((last.0.as_str(), &last.1["winnerId"]), ("ReportBracketSet", &json!("e2")));
    assert_eq!(games("report")["status"], "reported");
    // Swapping keeps the games, from the other side
    hub.with(1, |b| b.sb.swap_teams()).unwrap();
    assert_eq!(games("games")["1"]["winner"], 2);
    assert_eq!(hub.with(1, |b| b.sb.score).unwrap(), [2, 1]);
}
