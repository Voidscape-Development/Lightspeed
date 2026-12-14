//! A scoreboard's games and reporting them to start.gg (GameReport, StartGGReporter, GameReportController).
//!
//! Teams are the scoreboard's (1 left, 2 right); start.gg's slots are the other way around once
//! the teams were swapped.

use crate::scoreboard::Scoreboard;
use lightspeed_core::json::{ValueExt, py_str};
use parking_lot::Mutex;
use serde_json::{Value, json};
use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Weak, mpsc};
use std::time::Duration;

pub const DRAW: i64 = 0;
const LIVE_DELAY: f64 = 1.5;
const SEND_GRACE_SECS: f64 = 15.;

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Game {
    /// 1 or 2 for the team that won, DRAW, None while undecided
    pub winner: Option<i64>,
    pub stage: Option<String>,
    /// Each team's characters (keys, "" for none)
    pub characters: [Vec<String>; 2],
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct GameReport {
    pub games: Vec<Game>,
    pub best_of: i64,
}

impl GameReport {
    pub fn reset(&mut self) {
        self.games = vec![Game::default(); self.best_of as usize];
    }

    /// Shows `best_of` games, keeping the ones already played.
    pub fn set_best_of(&mut self, best_of: i64) {
        self.best_of = best_of.max(0);
        let played = self.games.iter().rposition(|g| g.winner.is_some()).map_or(0, |i| i + 1);
        self.games.resize(played.max(self.best_of as usize), Game::default());
    }

    fn game(&mut self, i: usize) -> &mut Game {
        if self.games.len() <= i {
            self.games.resize(i + 1, Game::default());
        }
        &mut self.games[i]
    }

    pub fn set_winner(&mut self, i: usize, winner: Option<i64>) {
        self.game(i).winner = winner;
    }

    pub fn set_stage(&mut self, i: usize, stage: Option<&str>) {
        self.game(i).stage = stage.filter(|s| !s.is_empty()).map(Into::into);
    }

    pub fn set_characters(&mut self, i: usize, team: usize, characters: Vec<String>) {
        self.game(i).characters[team - 1] = characters;
    }

    /// The score was changed outside the games: adds the team's wins to the next games, or
    /// removes its last ones. Whether the games changed.
    pub fn set_score(&mut self, team: i64, value: i64) -> bool {
        let value = value.max(0) as usize;
        let changed = self.wins(team).len() != value;
        while self.wins(team).len() < value {
            self.set_winner(self.current(), Some(team));
        }
        while let Some(&last) = self.wins(team).get(value..).and_then(|w| w.last()) {
            self.set_winner(last, None);
        }
        if changed {
            self.set_best_of(self.best_of);
        }
        changed
    }

    pub fn swap(&mut self) {
        for g in &mut self.games {
            g.winner = g.winner.map(|w| if w == DRAW { w } else { 3 - w });
            g.characters.swap(0, 1);
        }
    }

    /// Games already on start.gg, in slot order: [{winner: slot or null, stage, characters: [[..], [..]]}].
    pub fn set_from_provider(&mut self, games: &Value, swapped: bool) {
        self.games = games
            .items()
            .into_iter()
            .map(|g| {
                let mut game = Game {
                    winner: g["winner"]
                        .as_i64()
                        .filter(|s| *s == 0 || *s == 1)
                        .map(|s| team_of_slot(s, swapped)),
                    stage: g["stage"].as_str().map(Into::into),
                    ..Default::default()
                };
                for (s, chars) in g["characters"].items().into_iter().enumerate().take(2) {
                    game.characters[team_of_slot(s as i64, swapped) as usize - 1] =
                        chars.items().into_iter().map(|c| c.text().to_string()).collect();
                }
                game
            })
            .collect();
        self.set_best_of(self.best_of);
    }

    pub fn score(&self) -> [i64; 2] {
        self.score_of(&self.games)
    }

    fn score_of(&self, games: &[Game]) -> [i64; 2] {
        [1, 2].map(|t| games.iter().filter(|g| g.winner == Some(t)).count() as i64)
    }

    /// The score once game `i` was played, None if it wasn't.
    pub fn score_after(&self, i: usize) -> Option<[i64; 2]> {
        self.games.get(i)?.winner?;
        Some(self.score_of(&self.games[..=i]))
    }

    pub fn wins(&self, team: i64) -> Vec<usize> {
        (0..self.games.len()).filter(|i| self.games[*i].winner == Some(team)).collect()
    }

    /// The game being played: the first one without a result.
    pub fn current(&self) -> usize {
        self.games.iter().position(|g| g.winner.is_none()).unwrap_or(self.games.len())
    }

    /// The team that won the set by games.
    pub fn winner_team(&self) -> Option<i64> {
        let [a, b] = self.score();
        (a != b).then_some(if a > b { 1 } else { 2 })
    }

    pub fn has_results(&self) -> bool {
        self.games.iter().any(|g| g.winner.is_some())
    }

    pub fn to_value(&self) -> Value {
        let games: Vec<Value> = self
            .games
            .iter()
            .map(|g| json!({"winner": g.winner, "stage": g.stage, "characters": {"1": g.characters[0], "2": g.characters[1]}}))
            .collect();
        json!({"bestOf": self.best_of, "games": games})
    }

    pub fn from_value(data: &Value) -> Self {
        let games = data["games"]
            .items()
            .into_iter()
            .map(|g| Game {
                winner: g["winner"].as_i64(),
                stage: g["stage"].as_str().map(Into::into),
                characters: ["1", "2"].map(|t| g["characters"][t].items().into_iter().map(|c| c.text().to_string()).collect()),
            })
            .collect();
        Self {
            games,
            best_of: crate::int(Some(&data["bestOf"])),
        }
    }
}

/// start.gg's slot (0 or 1) of a team (1 or 2).
pub fn slot_of_team(team: i64, swapped: bool) -> usize {
    let slot = (team - 1) as usize;
    if swapped { 1 - slot } else { slot }
}

pub fn team_of_slot(slot: i64, swapped: bool) -> i64 {
    (if swapped { 1 - slot } else { slot }) + 1
}

/// The games as start.gg's BracketSetGameDataInput, without undecided games and draws.
pub fn build_game_data(
    report: &GameReport,
    entrants: &[String],
    swapped: bool,
    character_id: impl Fn(&str) -> Option<i64>,
    stage_id: impl Fn(&str) -> Option<Value>,
) -> Vec<Value> {
    let entrant = |team: i64| entrants[slot_of_team(team, swapped)].clone();
    let mut data = vec![];
    for (i, g) in report.games.iter().enumerate() {
        let Some(winner) = g.winner.filter(|w| *w != DRAW) else { continue };
        let mut game = json!({"gameNum": i + 1, "winnerId": entrant(winner)});
        if let Some(stage) = g.stage.as_deref().and_then(&stage_id) {
            game["stageId"] = py_str(&stage).into();
        }
        let selections: Vec<Value> = [1, 2]
            .into_iter()
            .flat_map(|t| g.characters[t as usize - 1].iter().map(move |c| (t, c)))
            .filter_map(|(t, c)| Some(json!({"entrantId": entrant(t), "characterId": character_id(c).filter(|_| !c.is_empty())?})))
            .collect();
        if !selections.is_empty() {
            game["selections"] = selections.into();
        }
        data.push(game);
    }
    data
}

pub fn set_winner_entrant(report: &GameReport, entrants: &[String], swapped: bool) -> Option<String> {
    Some(entrants[slot_of_team(report.winner_team()?, swapped)].clone())
}

pub const MARK_IN_PROGRESS: &str = "mutation MarkSetInProgress($setId: ID!) { markSetInProgress(setId: $setId) { id state } }";
pub const UPDATE_SET: &str = "mutation UpdateBracketSet($setId: ID!, $winnerId: ID, $gameData: [BracketSetGameDataInput]) { updateBracketSet(setId: $setId, winnerId: $winnerId, gameData: $gameData) { id state } }";
pub const REPORT_SET: &str = "mutation ReportBracketSet($setId: ID!, $winnerId: ID, $gameData: [BracketSetGameDataInput]) { reportBracketSet(setId: $setId, winnerId: $winnerId, gameData: $gameData) { id state } }";
pub const RESET_SET: &str = "mutation ResetSet($setId: ID!) { resetSet(setId: $setId) { id state } }";
pub const CURRENT_USER: &str = "query CurrentUser { currentUser { id slug player { gamerTag } } }";

// ---------------------------------------------------- start.gg requests

pub const API_URL: &str = "https://api.start.gg/gql/alpha";
pub const RETRY_DELAYS: [u64; 5] = [2, 5, 10, 20, 30];

pub const START: &str = "start";
pub const UPDATE: &str = "update";
pub const REPORT: &str = "report";
pub const RESET: &str = "reset";

pub const IDLE: &str = "idle";
pub const PENDING: &str = "pending";
pub const SENDING: &str = "sending";
pub const SYNCED: &str = "synced";
pub const REPORTED: &str = "reported";
pub const ERROR: &str = "error";
pub const RETRYING: &str = "retrying";

#[derive(Debug, PartialEq)]
pub enum SendError {
    /// The network or start.gg failed: trying again might help
    Retry(String),
    /// start.gg refused it
    Refused(String),
}

/// Runs a request on start.gg's API, returning its data.
pub fn send(query: &str, variables: &Value, token: &str) -> Result<Value, SendError> {
    use SendError::*;
    if token.is_empty() {
        return Err(Refused("No start.gg API token. Set one in Settings > API Keys.".into()));
    }
    let response = reqwest::blocking::Client::builder()
        .timeout(Duration::from_secs(20))
        .build()
        .and_then(|c| {
            c.post(API_URL)
                .bearer_auth(token)
                .json(&json!({"query": query, "variables": variables}))
                .send()
        })
        .map_err(|e| Retry(e.to_string()))?;
    let status = response.status().as_u16();
    if status == 429 || status >= 500 {
        return Err(Retry(format!("start.gg answered {status}")));
    }
    let body: Value = response
        .json()
        .map_err(|_| Retry(format!("start.gg answered {status} with something that isn't JSON")))?;
    let message = |default: &str| body["message"].as_str().unwrap_or(default).to_string();
    if status == 401 || status == 403 {
        return Err(Refused(message("The start.gg API token was refused")));
    }
    if body["errors"].truthy() {
        let errors: Vec<String> = body["errors"]
            .items()
            .into_iter()
            .map(|e| e["message"].as_str().map_or(e.to_string(), Into::into))
            .collect();
        return Err(Refused(errors.join("; ")));
    }
    if body["success"] == false {
        return Err(Refused(message("start.gg refused the request")));
    }
    Ok(body["data"].or(&json!({})).clone())
}

/// Sets of a bracket that hasn't started only have preview ids.
pub fn reportable(set_id: Option<&str>) -> bool {
    set_id.is_some_and(|s| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit()))
}

#[derive(Clone)]
pub struct Request {
    pub id: u64,
    pub kind: &'static str,
    pub set_id: String,
    pub variables: Value,
    token: String,
    attempt: usize,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Status {
    pub state: &'static str,
    pub message: String,
    pub set_id: Option<String>,
}

impl Default for Status {
    fn default() -> Self {
        Self {
            state: IDLE,
            message: String::new(),
            set_id: None,
        }
    }
}

/// What the reporter tells: a scoreboard's status changed, with the request start.gg took
/// (true) or that was given up on (false).
pub type Event = (i64, Option<(Arc<Request>, bool)>);
pub type Sender = dyn Fn(&str, &Value, &str) -> Result<Value, SendError> + Send + Sync;

#[derive(Default)]
struct Queues {
    queues: HashMap<i64, Vec<Arc<Request>>>,
    sending: HashSet<i64>,
    status: HashMap<i64, Status>,
    next: u64,
}

/// Each scoreboard's queue of requests, sent one at a time; newer updates replace unsent ones
/// and network failures are retried.
pub struct Reporter {
    me: Weak<Reporter>,
    sender: Box<Sender>,
    delays: Vec<u64>,
    inner: Mutex<Queues>,
    events: Mutex<mpsc::Sender<Event>>,
}

impl Reporter {
    pub fn new(sender: Box<Sender>, delays: Vec<u64>) -> (Arc<Self>, mpsc::Receiver<Event>) {
        let (tx, rx) = mpsc::channel();
        let me = Arc::new_cyclic(|me| Self {
            me: me.clone(),
            sender,
            delays,
            inner: Mutex::default(),
            events: Mutex::new(tx),
        });
        (me, rx)
    }

    pub fn status(&self, n: i64) -> Status {
        self.inner.lock().status.get(&n).cloned().unwrap_or_default()
    }

    pub fn busy(&self, n: i64) -> bool {
        self.inner.lock().queues.get(&n).is_some_and(|q| !q.is_empty())
    }

    fn set_status(&self, q: &mut Queues, n: i64, state: &'static str, message: &str, set_id: Option<&str>) {
        let set_id = set_id.map(Into::into).or_else(|| q.status.get(&n).and_then(|s| s.set_id.clone()));
        q.status.insert(
            n,
            Status {
                state,
                message: message.into(),
                set_id,
            },
        );
        let _ = self.events.lock().send((n, None));
    }

    /// Drops what isn't sent yet, e.g. another set was loaded.
    pub fn clear(&self, n: i64) {
        let mut q = self.inner.lock();
        let keep = q.sending.contains(&n) as usize;
        q.queues.entry(n).or_default().truncate(keep);
        q.status.insert(n, Status::default());
        let _ = self.events.lock().send((n, None));
    }

    /// Queues a request; its id, None if the set can't be reported.
    pub fn submit(&self, n: i64, kind: &'static str, set_id: &str, mut variables: Value, token: &str) -> Option<u64> {
        let mut q = self.inner.lock();
        if !reportable(Some(set_id)) {
            let message = "This set can't be reported: its bracket hasn't started on start.gg yet";
            self.set_status(&mut q, n, ERROR, message, Some(set_id));
            return None;
        }
        if !variables.is_object() {
            variables = json!({});
        }
        variables["setId"] = set_id.into();
        q.next += 1;
        let request = Request {
            id: q.next,
            kind,
            set_id: set_id.into(),
            variables,
            token: token.into(),
            attempt: 0,
        };
        let sending = q.sending.contains(&n);
        let queue = q.queues.entry(n).or_default();
        if kind == UPDATE {
            let mut i = 0;
            queue.retain(|r| {
                i += 1;
                (i == 1 && sending) || r.kind != UPDATE
            });
        }
        queue.push(Arc::new(request));
        let id = q.next;
        if !sending {
            self.set_status(&mut q, n, PENDING, "", Some(set_id));
            self.next(&mut q, n);
        }
        Some(id)
    }

    fn next(&self, q: &mut Queues, n: i64) {
        let Some(request) = q.queues.get(&n).and_then(|q| q.first().cloned()) else {
            return;
        };
        if !q.sending.insert(n) {
            return;
        }
        self.set_status(q, n, SENDING, "", Some(&request.set_id));
        let me = self.me.clone();
        std::thread::spawn(move || {
            let Some(me) = me.upgrade() else { return };
            let query = match request.kind {
                START => MARK_IN_PROGRESS,
                UPDATE => UPDATE_SET,
                REPORT => REPORT_SET,
                _ => RESET_SET,
            };
            let result = (me.sender)(query, &request.variables, &request.token);
            me.done(n, request, result);
        });
    }

    fn done(&self, n: i64, request: Arc<Request>, result: Result<Value, SendError>) {
        let mut q = self.inner.lock();
        q.sending.remove(&n);
        let set_id = Some(request.set_id.as_str());
        let first = q.queues.get(&n).and_then(|q| q.first()).is_some_and(|r| Arc::ptr_eq(r, &request));
        let pop = |q: &mut Queues| {
            if first {
                q.queues.get_mut(&n).map(|q| q.remove(0));
            }
        };
        let message = match result {
            Ok(_) => {
                pop(&mut q);
                log::info!("start.gg: {} for set {} done", request.kind, request.set_id);
                match request.kind {
                    REPORT => self.set_status(&mut q, n, REPORTED, "", set_id),
                    RESET => self.set_status(&mut q, n, IDLE, "Set reset on start.gg", set_id),
                    _ => self.set_status(&mut q, n, SYNCED, "", set_id),
                }
                let _ = self.events.lock().send((n, Some((request, true))));
                return self.next(&mut q, n);
            }
            Err(SendError::Retry(m)) if request.attempt < self.delays.len() && first => {
                let delay = self.delays[request.attempt];
                let mut retry = (*request).clone();
                retry.attempt += 1;
                log::error!("start.gg: {} for set {} failed: {m}", retry.kind, retry.set_id);
                self.set_status(&mut q, n, RETRYING, &format!("{m} Retrying in {delay}s."), Some(&retry.set_id));
                q.queues.get_mut(&n).unwrap()[0] = Arc::new(retry);
                let me = self.me.clone();
                std::thread::spawn(move || {
                    std::thread::sleep(Duration::from_secs(delay));
                    if let Some(me) = me.upgrade() {
                        let mut q = me.inner.lock();
                        me.next(&mut q, n);
                    }
                });
                return;
            }
            Err(SendError::Retry(m) | SendError::Refused(m)) => m,
        };
        log::error!("start.gg: {} for set {} failed: {message}", request.kind, request.set_id);
        pop(&mut q);
        if request.kind != START {
            // What's left can't go through without it
            q.queues.entry(n).or_default().retain(|r| r.kind == RESET);
        }
        self.set_status(&mut q, n, ERROR, &message, set_id);
        let _ = self.events.lock().send((n, Some((request, false))));
        self.next(&mut q, n);
    }

    /// Who a token belongs to, on another thread.
    pub fn test_token(&self, token: String, done: impl FnOnce(Result<String, String>) + Send + 'static) {
        let me = self.me.clone();
        std::thread::spawn(move || {
            let Some(me) = me.upgrade() else { return };
            let result = (me.sender)(CURRENT_USER, &json!({}), &token)
                .map(|d| {
                    let user = d.at("currentUser");
                    user.at("player.gamerTag").or(&user["slug"]).text().to_string()
                })
                .map_err(|(SendError::Retry(e) | SendError::Refused(e))| e);
            done(result)
        });
    }
}

// ---------------------------------------------------- a scoreboard's games

/// A scoreboard's games and what was sent of them (GameReportController).
#[derive(Default)]
pub struct Tracker {
    pub report: GameReport,
    pub reporter: Option<Arc<Reporter>>,
    pub set_id: Option<String>,
    pub entrant_ids: Vec<String>,
    pub set_state: Option<i64>,
    /// Changed here since start.gg last took them
    pub dirty: bool,
    revision: u64,
    sent: Option<(u64, u64)>,
    last_sent: f64,
    /// The kind of the last request, for retrying it
    last: Option<&'static str>,
    marked: HashSet<String>,
    /// When the next live update goes out
    pub live_at: Option<f64>,
    /// The reporter's status for this scoreboard
    pub status: Status,
}

pub fn now() -> f64 {
    crate::queue::now()
}

impl Scoreboard {
    fn token(&self) -> String {
        self.ctx.settings.get_str("api_keys.startgg").unwrap_or_default().trim().to_string()
    }

    fn setting(&self, key: &str) -> bool {
        self.ctx.settings.get(&format!("startgg_reporting.{key}")) != Some(false.into())
    }

    pub fn live_updates(&self) -> bool {
        self.setting("live_updates")
    }

    pub fn mark_in_progress(&self) -> bool {
        self.setting("mark_in_progress")
    }

    pub fn confirm_report(&self) -> bool {
        self.setting("confirm_report")
    }

    /// Another set was loaded on the scoreboard (or none).
    pub fn new_set(&mut self, id: Option<&Value>) {
        let g = &mut self.games;
        g.set_id = id.filter(|v| !v.is_null()).map(py_str);
        (g.entrant_ids, g.set_state, g.dirty, g.sent, g.last, g.last_sent, g.live_at) = (vec![], None, false, None, None, 0., None);
        g.report.reset();
        if let Some(r) = &g.reporter {
            r.clear(self.number);
        }
        self.export_games();
    }

    /// start.gg's score and games are behind the ones here: changes made here are waiting to be
    /// sent, being sent or were just sent.
    pub fn hold_provider_results(&self) -> bool {
        let g = &self.games;
        !self.token().is_empty()
            && (g.dirty || g.reporter.as_ref().is_some_and(|r| r.busy(self.number)) || now() - g.last_sent < SEND_GRACE_SECS)
    }

    /// The set's data from start.gg: its entrants, state and games.
    pub fn apply_set_data(&mut self, data: &Value) {
        if self.games.set_id.is_none() || data["id"].is_null() || Some(py_str(&data["id"])) != self.games.set_id {
            return;
        }
        let ids = data["entrant_ids"].items();
        if !ids.is_empty() && ids.iter().all(|i| i.truthy()) {
            self.games.entrant_ids = ids.into_iter().map(py_str).collect();
        }
        if let Some(state) = data["state"].as_i64() {
            self.games.set_state = Some(state);
        }
        if data["games"].truthy() && !self.hold_provider_results() {
            let before = self.games.report.clone();
            self.games.report.set_from_provider(&data["games"], self.swapped);
            if self.games.report != before {
                self.push_score();
            }
        }
        let id = self.games.set_id.clone().unwrap_or_default();
        if matches!(self.games.set_state, Some(1 | 6))
            && self.mark_in_progress()
            && !self.token().is_empty()
            && reportable(Some(&id))
            && self.games.marked.insert(id.clone())
            && let Some(r) = &self.games.reporter
        {
            r.submit(self.number, START, &id, json!({}), &self.token());
        }
        self.export_games();
    }

    /// The games' score on the scoreboard.
    fn push_score(&mut self) {
        let score = self.games.report.score();
        (0..2).for_each(|t| self.put_score(t, score[t]));
    }

    /// The scoreboard's score was changed (team 0 or 1).
    pub(crate) fn score_changed(&mut self, t: usize, value: i64, from_provider: bool) {
        let before: Vec<bool> = self.games.report.games.iter().map(|g| g.winner.is_some()).collect();
        if self.games.report.set_score(t as i64 + 1, value) {
            for i in 0..self.games.report.games.len() {
                if self.games.report.games[i].winner.is_some() && !before.get(i).copied().unwrap_or(false) {
                    self.fill_characters(i);
                }
            }
            if from_provider {
                self.export_games()
            } else {
                self.games_edited(true)
            }
        }
    }

    pub fn set_game_winner(&mut self, i: usize, winner: Option<i64>) {
        self.games.report.set_winner(i, winner);
        if winner.is_some() {
            self.fill_characters(i);
        }
        self.games_edited(false);
    }

    pub fn set_game_characters(&mut self, i: usize, team: usize, characters: Vec<String>) {
        self.games.report.set_characters(i, team, characters);
        self.games_edited(false);
    }

    pub fn set_game_stage(&mut self, i: usize, stage: Option<&str>) {
        if self
            .games
            .report
            .games
            .get(i)
            .is_some_and(|g| g.stage.as_deref() == stage.filter(|s| !s.is_empty()))
        {
            return;
        }
        self.games.report.set_stage(i, stage);
        self.games_edited(false);
    }

    pub fn reset_all_stages(&mut self) {
        self.games.report.games.iter_mut().for_each(|g| g.stage = None);
        self.games_edited(false);
    }

    pub fn clear_games(&mut self) {
        self.games.report.reset();
        self.games_edited(false);
    }

    /// The games were changed here.
    fn games_edited(&mut self, from_scoreboard: bool) {
        self.games.dirty = true;
        self.games.revision += 1;
        if !from_scoreboard {
            self.push_score();
        }
        if self.live_updates() && self.can_send().is_ok() {
            self.games.live_at = Some(now() + LIVE_DELAY);
        }
        self.export_games();
    }

    /// The scoreboard's characters for a team: each player's, in order.
    pub fn scoreboard_characters(&self, team: usize) -> Vec<String> {
        self.teams[team - 1]
            .players
            .iter()
            .flat_map(|p| (0..self.characters).map(|c| p.picks.get(c).map(|k| k.character.clone()).unwrap_or_default()))
            .collect()
    }

    /// What a game without characters is shown with: the scoreboard's, else the last game's with
    /// some (and that game's index).
    pub fn carried_characters(&self, i: usize, team: usize) -> (Vec<String>, Option<usize>) {
        let chars = self.scoreboard_characters(team);
        if chars.iter().any(|c| !c.is_empty()) {
            return (chars, None);
        }
        (0..i.min(self.games.report.games.len()))
            .rev()
            .map(|j| (self.games.report.games[j].characters[team - 1].clone(), Some(j)))
            .find(|(c, _)| c.iter().any(|c| !c.is_empty()))
            .unwrap_or_default()
    }

    fn fill_characters(&mut self, i: usize) {
        for team in [1, 2] {
            if !self.games.report.games[i].characters[team - 1].iter().any(|c| !c.is_empty()) {
                let (chars, _) = self.carried_characters(i, team);
                if chars.iter().any(|c| !c.is_empty()) {
                    self.games.report.set_characters(i, team, chars);
                }
            }
        }
    }

    /// Ok, or why the set can't be sent to start.gg.
    pub fn can_send(&self) -> Result<(), &'static str> {
        let g = &self.games;
        if self.token().is_empty() {
            Err("Set a start.gg API token in Settings > API Keys to report sets")
        } else if g.set_id.is_none() {
            Err("Load a set from start.gg to report it")
        } else if !reportable(g.set_id.as_deref()) {
            Err("This set's bracket hasn't started on start.gg yet")
        } else if g.entrant_ids.len() < 2 {
            Err("Waiting for the set's players from start.gg")
        } else {
            Ok(())
        }
    }

    /// The reporter's status, if it's about the set loaded here.
    pub fn reporter_status(&self) -> Option<&'static str> {
        let s = &self.games.status;
        (s.set_id.is_none() || s.set_id == self.games.set_id).then_some(s.state)
    }

    pub fn sending(&self) -> bool {
        matches!(self.reporter_status(), Some(PENDING | SENDING | RETRYING))
    }

    pub fn can_retry(&self) -> bool {
        self.reporter_status() == Some(ERROR) && self.games.last.is_some()
    }

    fn variables(&self, last: bool) -> Value {
        let g = &self.games;
        let games = &self.ctx.games;
        let data = build_game_data(
            &g.report,
            &g.entrant_ids,
            self.swapped,
            |c| games.startgg_character_id(c),
            |s| games.startgg_stage_id(s),
        );
        let mut variables = json!({"gameData": data});
        if last {
            variables["winnerId"] = set_winner_entrant(&g.report, &g.entrant_ids, self.swapped).into();
        }
        variables
    }

    fn submit(&mut self, kind: &'static str, variables: Value) {
        let (Some(r), Some(id)) = (self.games.reporter.clone(), self.games.set_id.clone()) else {
            return;
        };
        self.games.last = Some(kind);
        if let Some(sent) = r.submit(self.number, kind, &id, variables, &self.token())
            && kind != RESET
        {
            self.games.sent = Some((sent, self.games.revision));
            self.games.last_sent = now();
        }
    }

    pub fn send_live_update(&mut self) {
        self.games.live_at = None;
        if self.can_send().is_err() || self.games.set_state == Some(3) || self.reporter_status() == Some(REPORTED) {
            return;
        }
        let variables = self.variables(false);
        if variables["gameData"].truthy() {
            self.submit(UPDATE, variables);
        }
    }

    /// Reports the set, its winner being the team ahead in games.
    pub fn report_set(&mut self) -> Result<(), String> {
        self.can_send()?;
        let variables = self.variables(true);
        if variables["winnerId"].is_null() {
            return Err("The set has no winner yet: the score is tied.".into());
        }
        self.games.live_at = None;
        self.submit(REPORT, variables);
        Ok(())
    }

    /// Resets the set on start.gg; the games here are kept.
    pub fn reset_set(&mut self) -> Result<(), String> {
        self.can_send()?;
        self.games.set_state = Some(1);
        let id = self.games.set_id.clone().unwrap_or_default();
        self.games.marked.remove(&id);
        self.submit(RESET, json!({}));
        Ok(())
    }

    pub fn retry_last(&mut self) {
        match self.games.last {
            Some(kind @ (UPDATE | REPORT)) => self.submit(kind, self.variables(kind == REPORT)),
            Some(kind) => self.submit(kind, json!({})),
            None => {}
        }
    }

    /// The reporter's news: a status, and the request start.gg took or gave up on. Whether this
    /// set was just reported.
    pub fn reporter_event(&mut self, status: Status, finished: Option<(&Request, bool)>) -> bool {
        let g = &mut self.games;
        g.status = status;
        let mut reported = false;
        if let Some((request, ok)) = finished {
            if g.sent.is_some_and(|(id, _)| id == request.id) {
                if ok && g.sent.is_some_and(|(_, rev)| rev == g.revision) {
                    g.dirty = false;
                    g.last_sent = now();
                }
                g.sent = None;
            }
            if ok && request.kind == REPORT && Some(&request.set_id) == g.set_id.as_ref() {
                g.set_state = Some(3);
                reported = true;
            }
        }
        self.export_games();
        reported
    }

    /// What's being sent, or why the set can't be: (text, "none" | "muted" | "ok" | "error").
    pub fn report_text(&self) -> (String, &'static str) {
        if let Err(why) = self.can_send() {
            return (why.into(), "muted");
        }
        let message = &self.games.status.message;
        let with = |t: &str| {
            if message.is_empty() {
                t.to_string()
            } else {
                format!("{t} {message}")
            }
        };
        match self.reporter_status() {
            Some(PENDING) => (with("Waiting to send..."), "none"),
            Some(SENDING) => (with("Sending to start.gg..."), "none"),
            Some(SYNCED) => (with("Games sent to start.gg"), "ok"),
            Some(REPORTED) => (with("Reported to start.gg"), "ok"),
            Some(RETRYING) => (with("Couldn't reach start.gg."), "error"),
            Some(ERROR) => (with("start.gg error:"), "error"),
            _ if self.games.set_state == Some(3) => ("This set is finished on start.gg".into(), "ok"),
            _ if !self.live_updates() && self.games.dirty => ("Games are sent when the set is reported".into(), "muted"),
            _ if self.live_updates() => ("Live on start.gg".into(), "ok"),
            _ => (message.clone(), "none"),
        }
    }

    /// A character as the layouts get it: names, codename and the default skin's assets.
    fn character_data(&self, key: &str) -> Value {
        let games = &self.ctx.games;
        let Some(c) = games.loaded().characters.get(key).cloned().map(Value::Object) else {
            return Value::Null;
        };
        let assets = games.skin_items(key).first().map_or(json!({}), |s| s.data["assets"].clone());
        json!({"name": c.at("export_name"), "en_name": key, "display_name": c.at("display_name"), "codename": c.at("codename"), "assets": assets})
    }

    /// `score.<n>.games` and `score.<n>.report`.
    pub fn export_games(&self) {
        let report = &self.games.report;
        let current = report.current();
        let games: serde_json::Map<String, Value> = report
            .games
            .iter()
            .enumerate()
            .map(|(i, g)| {
                let stage = g.stage.as_ref().and_then(|s| self.ctx.state.get(&format!("game.stages.{s}")));
                let chars = |t: usize| -> Vec<Value> {
                    g.characters[t]
                        .iter()
                        .map(|c| if c.is_empty() { Value::Null } else { c.as_str().into() })
                        .collect()
                };
                let data = |t: usize| -> Vec<Value> { g.characters[t].iter().map(|c| self.character_data(c)).collect() };
                let after = report.score_after(i).map(|[a, b]| json!({"1": a, "2": b}));
                let game = json!({
                    "game": i + 1, "winner": g.winner, "stage": g.stage, "stageData": stage,
                    "characters": {"1": chars(0), "2": chars(1)}, "characterData": {"1": data(0), "2": data(1)},
                    "scoreAfter": after, "current": i == current,
                });
                ((i + 1).to_string(), game)
            })
            .collect();
        let s = &self.games.status;
        let _block = self.ctx.state.save_block();
        self.ctx.state.set(&self.key("games"), games);
        self.ctx.state.set(
            &self.key("report"),
            json!({"setId": self.games.set_id, "status": s.state, "message": s.message, "liveUpdates": self.live_updates()}),
        );
    }
}
