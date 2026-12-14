//! Reporting sets to start.gg from the web pages (ReportingStore, WebReporting): the event's sets
//! as start.gg has them, results players submit from a reporting station until an admin approves
//! or rejects them, the Admin page's actions, and a log, kept in user_data/web_reporting.json.
//!
//! A set's teams are its start.gg slots: team 1 is the first slot.

use crate::report::{GameReport, SendError, Sender, build_game_data, set_winner_entrant};
use base64::Engine;
use hmac::{KeyInit, Mac};
use lightspeed_core::json::{ValueExt, py_str};
use parking_lot::Mutex;
use serde_json::{Map, Value, json};
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;

pub const NOT_STARTED: i64 = 1;
pub const IN_PROGRESS: i64 = 2;
pub const COMPLETED: i64 = 3;
pub const CALLED: i64 = 6;

pub const PENDING: &str = "pending";
pub const APPROVED: &str = "approved";
pub const REJECTED: &str = "rejected";
pub const SUPERSEDED: &str = "superseded";

pub const CONFLICT_COMPLETED: &str = "completed";
pub const CONFLICT_ENTRANTS: &str = "entrants_changed";
pub const CONFLICT_DUPLICATE: &str = "duplicate";
pub const CONFLICT_UPDATED: &str = "updated";
pub const CONFLICT_MISSING: &str = "missing";

const MAX_GAMES: usize = 15;
const MAX_CHARACTERS: usize = 8;
const MAX_TEXT: usize = 64;
const MAX_RESOLVED: usize = 500;
const MAX_LOG: usize = 1000;

pub const DEFAULT_REFRESH_SECS: f64 = 30.;
const MIN_REFRESH_SECS: f64 = 10.;
const FULL_REFRESH_SECS: f64 = 600.;
pub const UPDATED_MARGIN_SECS: i64 = 120;
const SETS_PER_PAGE: i64 = 80;
pub const LOCAL_CHANGE_SECS: f64 = 90.;
const SEND_DELAYS: [u64; 2] = [2, 5];
const MAX_PENDING_PER_SET: usize = 5;

pub const REPORT_DQ: &str = "mutation ReportBracketSetDQ($setId: ID!, $winnerId: ID!) { reportBracketSet(setId: $setId, winnerId: $winnerId, isDQ: true) { id state } }";
pub const MARK_SET_CALLED: &str = "mutation MarkSetCalled($setId: ID!) { markSetCalled(setId: $setId) { id state } }";
pub const ASSIGN_STREAM: &str =
    "mutation AssignStream($setId: ID!, $streamId: ID!) { assignStream(setId: $setId, streamId: $streamId) { id state } }";
pub const ASSIGN_STATION: &str =
    "mutation AssignStation($setId: ID!, $stationId: ID!) { assignStation(setId: $setId, stationId: $stationId) { id state } }";
use crate::report::{MARK_IN_PROGRESS, REPORT_SET, RESET_SET, UPDATE_SET};

/// What a request answers: a JSON body, or (body, HTTP status) when it failed.
pub type Res = Result<Value, (Value, u16)>;

pub fn fail(code: &str, message: impl Into<String>, status: u16) -> (Value, u16) {
    (json!({"error": code, "message": message.into()}), status)
}

fn id(v: &Value) -> Value {
    if v.is_null() { Value::Null } else { py_str(v).into() }
}

// ---------------------------------------------------- sets and games

/// A start.gg set (ReportingSet(s)Query) as the pages use it.
pub fn parse_set(node: &Value) -> Value {
    let mut entrants: Vec<Value> = node["slots"]
        .items()
        .into_iter()
        .take(2)
        .map(|s| json!({"id": id(&s["entrant"]["id"]), "name": s["entrant"]["name"].as_str().unwrap_or("")}))
        .collect();
    entrants.resize(2, json!({"id": null, "name": ""}));
    let (station, stream, group) = (&node["station"], &node["stream"], &node["phaseGroup"]);
    let place = |v: &Value, f: &dyn Fn() -> Value| if v["id"].is_null() { Value::Null } else { f() };
    json!({
        "id": id(&node["id"]), "identifier": node["identifier"].as_str().unwrap_or(""), "round": node["round"],
        "roundText": node["fullRoundText"].as_str().unwrap_or(""), "phase": group["phase"]["name"].as_str().unwrap_or(""),
        "phaseId": id(&group["phase"]["id"]), "phaseGroup": group["displayIdentifier"].as_str().unwrap_or(""),
        "phaseGroupId": id(&group["id"]), "state": node["state"].as_i64().filter(|s| *s != 0).unwrap_or(NOT_STARTED),
        "bestOf": node["totalGames"], "entrants": entrants, "scores": [node["entrant1Score"], node["entrant2Score"]],
        "winnerId": id(&node["winnerId"]),
        "station": place(station, &|| json!({"id": id(&station["id"]), "number": station["number"]})),
        "stream": place(stream, &|| json!({"id": id(&stream["id"]), "name": stream["streamName"].as_str().unwrap_or("")})),
        "startedAt": node["startedAt"], "completedAt": node["completedAt"], "updatedAt": node["updatedAt"],
    })
}

pub fn entrant_ids(set: &Value) -> Vec<Value> {
    set["entrants"].items().into_iter().map(|e| e["id"].clone()).collect()
}

fn entrant_strs(set: &Value) -> Vec<String> {
    entrant_ids(set).iter().map(|e| e.text().to_string()).collect()
}

/// Both players are known.
pub fn is_ready(set: &Value) -> bool {
    entrant_ids(set).iter().all(Value::truthy)
}

/// A set players can report: both players known, not finished.
pub fn is_open(set: &Value) -> bool {
    is_ready(set) && matches!(set["state"].as_i64(), Some(NOT_STARTED | IN_PROGRESS | CALLED))
}

pub fn set_name(set: &Value) -> String {
    let names: Vec<&str> = set["entrants"]
        .items()
        .into_iter()
        .map(|e| e["name"].as_str().filter(|n| !n.is_empty()).unwrap_or("?"))
        .collect();
    if names.is_empty() { py_str(&set["id"]) } else { names.join(" vs ") }
}

fn text(v: &Value) -> Option<String> {
    match v {
        Value::Null => None,
        Value::String(s) if s.is_empty() => None,
        v => Some(py_str(v).chars().take(MAX_TEXT).collect()),
    }
}

/// Games sent by a page, checked: [{winner: 1, 2 or null, stage, characters: {"1": [..], "2": [..]}}].
pub fn normalize_games(games: &Value) -> Result<Vec<Value>, String> {
    let games = games.as_array().ok_or("games must be a list")?;
    let mut result: Vec<Value> = games
        .iter()
        .take(MAX_GAMES)
        .map(|g| {
            let winner = g["winner"]
                .as_i64()
                .or_else(|| g["winner"].as_str()?.trim().parse().ok())
                .filter(|w| *w == 1 || *w == 2);
            let characters = |t: &str| -> Vec<String> {
                g["characters"][t]
                    .items()
                    .into_iter()
                    .take(MAX_CHARACTERS)
                    .filter_map(text)
                    .collect()
            };
            json!({"winner": winner, "stage": text(&g["stage"]), "characters": {"1": characters("1"), "2": characters("2")}})
        })
        .collect();
    while result.last().is_some_and(|g| g["winner"].is_null()) {
        result.pop();
    }
    Ok(result)
}

/// A start.gg set's games in the pages' format; stages and characters the game doesn't know are left out.
pub fn provider_games(
    node: &Value,
    entrants: &[Value],
    stage: impl Fn(&Value) -> Option<String>,
    character: impl Fn(&Value) -> Option<String>,
) -> Vec<Value> {
    let ids: Vec<String> = entrants.iter().map(py_str).collect();
    let team = |v: &Value| ids.iter().position(|i| !v.is_null() && *i == py_str(v)).map(|i| i + 1);
    let mut games = node["games"].items();
    games.sort_by_key(|g| g["orderNum"].as_i64().unwrap_or(0));
    games
        .into_iter()
        .map(|g| {
            let mut characters = json!({"1": [], "2": []});
            for s in g["selections"].items() {
                if let (Some(t), Some(name)) = (
                    team(&s["entrant"]["id"]),
                    (!s["selectionValue"].is_null()).then(|| character(&s["selectionValue"])).flatten(),
                ) {
                    characters[t.to_string()].as_array_mut().unwrap().push(name.into());
                }
            }
            let stage = (!g["stage"]["id"].is_null()).then(|| stage(&g["stage"]["id"])).flatten();
            json!({"winner": team(&g["winnerId"]), "stage": stage, "characters": characters})
        })
        .collect()
}

fn report(games: &[Value]) -> GameReport {
    GameReport::from_value(&json!({"games": games}))
}

pub fn score(games: &[Value]) -> [i64; 2] {
    report(games).score()
}

pub fn winner_team(games: &[Value]) -> Option<i64> {
    report(games).winner_team()
}

/// start.gg's variables to report (`last`) or update the set's games.
pub fn variables(
    set: &Value,
    games: &[Value],
    last: bool,
    character: impl Fn(&str) -> Option<i64>,
    stage: impl Fn(&str) -> Option<Value>,
) -> Value {
    let (r, e) = (report(games), entrant_strs(set));
    let mut v = json!({"gameData": build_game_data(&r, &e, false, character, stage)});
    if last {
        v["winnerId"] = set_winner_entrant(&r, &e, false).into();
    }
    v
}

pub fn dq_variables(set: &Value, team: i64) -> Value {
    json!({"winnerId": entrant_ids(set)[team as usize - 1]})
}

/// Why a pending submission may not be right anymore, from the set as start.gg has it now.
pub fn conflicts(submission: &Value, current: Option<&Value>, pending: usize) -> Vec<&'static str> {
    let Some(current) = current else { return vec![CONFLICT_MISSING] };
    let mut c = vec![];
    let completed = current["state"] == COMPLETED;
    if completed {
        c.push(CONFLICT_COMPLETED);
    }
    if entrant_ids(current) != entrant_ids(&submission["set"]) {
        c.push(CONFLICT_ENTRANTS);
    }
    if pending > 1 {
        c.push(CONFLICT_DUPLICATE);
    }
    let updated = current["updatedAt"].as_f64().unwrap_or(0.);
    if !completed
        && updated > 0.
        && updated > submission["createdAt"].as_f64().unwrap_or(0.)
        && current["state"] != submission["set"]["state"]
    {
        c.push(CONFLICT_UPDATED);
    }
    c
}

// ---------------------------------------------------- the store

pub type Clock = Arc<dyn Fn() -> f64 + Send + Sync>;

#[derive(Default)]
struct Saved {
    submissions: Vec<Value>,
    log: Vec<Value>,
    loaded: bool,
}

/// Submissions and the log, in user_data/web_reporting.json.
pub struct Store {
    pub path: PathBuf,
    clock: Clock,
    data: Mutex<Saved>,
}

impl Store {
    pub fn new(path: impl Into<PathBuf>, clock: Clock) -> Self {
        Self {
            path: path.into(),
            clock,
            data: Mutex::default(),
        }
    }

    fn with<T>(&self, f: impl FnOnce(&mut Saved) -> T) -> T {
        let mut d = self.data.lock();
        if !d.loaded {
            d.loaded = true;
            match std::fs::read(&self.path).map(|b| serde_json::from_slice::<Value>(&b)) {
                Ok(Ok(v)) => {
                    let objects = |k: &str| v[k].items().into_iter().filter(|s| s.is_object()).cloned().collect();
                    (d.submissions, d.log) = (objects("submissions"), objects("log"));
                }
                // A broken file is kept aside rather than overwritten
                Ok(Err(_)) => drop(std::fs::rename(&self.path, self.path.with_extension("json.broken"))),
                Err(_) => {}
            }
        }
        f(&mut d)
    }

    fn save(&self, d: &Saved) {
        let temp = self.path.with_extension("json.tmp");
        let _ = self.path.parent().map(std::fs::create_dir_all);
        let body = serde_json::to_vec_pretty(&json!({"submissions": d.submissions, "log": d.log})).unwrap_or_default();
        if std::fs::write(&temp, body).is_ok() {
            let _ = std::fs::rename(&temp, &self.path);
        }
    }

    /// A result submitted from a reporting station, waiting for approval.
    pub fn add(
        &self,
        set: &Value,
        games: &Value,
        station: &Value,
        number: &Value,
        submitter: &Value,
        address: &str,
    ) -> Result<Value, String> {
        let games = normalize_games(games)?;
        let submission = json!({
            "id": uuid::Uuid::new_v4().simple().to_string()[..12], "setId": set["id"], "set": set, "games": games,
            "score": score(&games), "winner": winner_team(&games), "station": text(station).unwrap_or_default(),
            "stationNumber": number, "submitter": text(submitter).unwrap_or_default(), "address": address,
            "createdAt": (self.clock)(), "status": PENDING, "resolvedAt": null, "resolvedBy": "", "message": "",
        });
        self.with(|d| d.submissions.push(submission.clone()));
        self.add_log(
            "submitted",
            set,
            &station_name(&submission),
            true,
            "",
            submission["score"].clone(),
            "",
        );
        Ok(submission)
    }

    pub fn get(&self, id: &str) -> Option<Value> {
        self.with(|d| d.submissions.iter().find(|s| s["id"] == id).cloned())
    }

    /// Oldest first.
    pub fn submissions(&self, status: Option<&str>) -> Vec<Value> {
        self.with(|d| {
            d.submissions
                .iter()
                .filter(|s| status.is_none_or(|st| s["status"] == st))
                .cloned()
                .collect()
        })
    }

    pub fn pending_count(&self) -> usize {
        self.submissions(Some(PENDING)).len()
    }

    pub fn pending_by_set(&self) -> HashMap<String, usize> {
        let mut counts = HashMap::new();
        for s in self.submissions(Some(PENDING)) {
            *counts.entry(py_str(&s["setId"])).or_default() += 1;
        }
        counts
    }

    /// Approves or rejects a pending submission; approving one supersedes the set's others.
    pub fn resolve(&self, id: &str, status: &str, by: &str, message: &str, games: Option<Vec<Value>>) -> Option<Value> {
        let now = (self.clock)();
        let submission = self.with(|d| {
            let i = d.submissions.iter().position(|s| s["id"] == id && s["status"] == PENDING)?;
            let s = &mut d.submissions[i];
            if let Some(games) = games.filter(|g| Value::from(g.clone()) != s["games"]) {
                s["originalGames"] = s["games"].take();
                (s["score"], s["winner"]) = (json!(score(&games)), json!(winner_team(&games)));
                s["games"] = games.into();
            }
            for (k, v) in [
                ("status", json!(status)),
                ("resolvedAt", json!(now)),
                ("resolvedBy", json!(by)),
                ("message", json!(message)),
            ] {
                s[k] = v;
            }
            let s = s.clone();
            if status == APPROVED {
                for o in d
                    .submissions
                    .iter_mut()
                    .filter(|o| o["setId"] == s["setId"] && o["status"] == PENDING)
                {
                    let update =
                        json!({"status": SUPERSEDED, "resolvedAt": now, "resolvedBy": by, "message": "Another result was approved"});
                    o.as_object_mut().unwrap().extend(update.as_object().unwrap().clone());
                }
            }
            Some(s)
        })?;
        let action = if status == APPROVED { "approved" } else { "rejected" };
        self.add_log(
            action,
            &submission["set"],
            by,
            true,
            message,
            submission["score"].clone(),
            &station_name(&submission),
        );
        Some(submission)
    }

    /// The set was reported another way: its pending submissions are dropped. How many.
    pub fn supersede_pending(&self, set_id: &Value, by: &str) -> usize {
        let now = (self.clock)();
        self.with(|d| {
            let mut count = 0;
            for s in d.submissions.iter_mut().filter(|s| s["setId"] == *set_id && s["status"] == PENDING) {
                let update = json!({"status": SUPERSEDED, "resolvedAt": now, "resolvedBy": by, "message": "The set was reported from the Admin page"});
                s.as_object_mut().unwrap().extend(update.as_object().unwrap().clone());
                count += 1;
            }
            if count > 0 {
                self.save(d);
            }
            count
        })
    }

    /// Saves the store, with what happened.
    #[allow(clippy::too_many_arguments)]
    pub fn add_log(&self, action: &str, set: &Value, by: &str, ok: bool, message: &str, score: Value, submitter: &str) {
        let entry = json!({
            "time": (self.clock)(), "action": action, "setId": set["id"], "setName": set_name(set),
            "round": set["roundText"].as_str().unwrap_or(""), "by": by, "submitter": submitter, "ok": ok, "message": message, "score": score,
        });
        self.with(|d| {
            d.log.push(entry);
            let resolved: Vec<usize> = (0..d.submissions.len())
                .filter(|i| d.submissions[*i]["status"] != PENDING)
                .collect();
            if resolved.len() > MAX_RESOLVED {
                let drop: Vec<usize> = resolved[..resolved.len() - MAX_RESOLVED].to_vec();
                let mut i = 0;
                d.submissions.retain(|_| {
                    i += 1;
                    !drop.contains(&(i - 1))
                });
            }
            let extra = d.log.len().saturating_sub(MAX_LOG);
            d.log.drain(..extra);
            self.save(d);
        });
    }

    /// Newest first.
    pub fn log(&self, limit: usize) -> Vec<Value> {
        self.with(|d| d.log.iter().rev().take(limit).cloned().collect())
    }
}

fn station_name(s: &Value) -> String {
    s["station"]
        .as_str()
        .filter(|s| !s.is_empty())
        .unwrap_or("Reporting station")
        .into()
}

// ---------------------------------------------------- start.gg's sets

/// Reads sets, stations and streams from start.gg's site API; None when it couldn't be reached.
pub trait Fetcher: Send + Sync {
    fn sets(&self, slug: &str, updated_after: Option<i64>) -> Option<Vec<Value>>;
    /// The set with its games, null if there's no such set.
    fn set(&self, id: &str) -> Option<Value>;
    fn stations_and_streams(&self, slug: &str) -> Option<Value>;
}

pub struct StartGGFetcher(pub lightspeed_startgg::Client);

impl StartGGFetcher {
    fn query(&self, name: &str, variables: Value) -> Option<Value> {
        let data = self
            .0
            .gql(&format!("{name}Query"), lightspeed_startgg::query(name), variables)
            .ok()?;
        data.get("data").cloned().filter(Value::is_object)
    }
}

impl Fetcher for StartGGFetcher {
    fn sets(&self, slug: &str, updated_after: Option<i64>) -> Option<Vec<Value>> {
        let mut filters = json!({"hideEmpty": true});
        if let Some(after) = updated_after.filter(|a| *a > 0) {
            filters["updatedAfter"] = after.into();
        }
        let page = |n: u64| {
            let vars = json!({"eventSlug": slug, "page": n, "perPage": SETS_PER_PAGE, "filters": filters});
            let data = self.query("ReportingSets", vars).ok_or(())?;
            Ok::<_, ()>(data.as_object().cloned().unwrap_or_default())
        };
        let first = page(1).ok()?;
        let total = first
            .get("event")
            .map(|e| e.at("sets.pageInfo.totalPages"))
            .and_then(|t| t.as_u64())
            .unwrap_or(1);
        let mut nodes = vec![];
        for data in std::iter::once(Ok(first)).chain((2..=total).map(page)) {
            let data = Value::Object(data.ok()?);
            let sets = data.at("event.sets");
            if sets.is_null() {
                return None;
            }
            nodes.extend(sets["nodes"].items().into_iter().filter(|n| n.truthy()).cloned());
        }
        Some(nodes)
    }

    fn set(&self, id: &str) -> Option<Value> {
        Some(self.query("ReportingSet", json!({"id": id}))?["set"].clone())
    }

    fn stations_and_streams(&self, slug: &str) -> Option<Value> {
        let event = self.query("StreamsStations", json!({"eventSlug": slug}))?["event"].clone();
        let enabled = |s: &&Value| s.truthy() && !s["id"].is_null() && s["enabled"] != false;
        let streams: Vec<Value> = event
            .at("tournament.streams")
            .items()
            .into_iter()
            .filter(enabled)
            .map(|s| json!({"id": py_str(&s["id"]), "name": s["streamName"].as_str().unwrap_or("")}))
            .collect();
        let name = |id: &Value| {
            streams
                .iter()
                .find(|s| s["id"] == py_str(id))
                .map_or("".into(), |s| s["name"].clone())
        };
        let mut stations: Vec<Value> = event
            .at("stations.nodes")
            .items()
            .into_iter()
            .filter(enabled)
            .map(|s| json!({"id": py_str(&s["id"]), "number": s["number"], "stream": name(&s["streamId"])}))
            .collect();
        stations.sort_by_key(|s| s["number"].as_i64().unwrap_or(0));
        Some(json!({"stations": stations, "streams": streams}))
    }
}

#[derive(Default)]
struct Cached {
    slug: Option<String>,
    sets: indexmap::IndexMap<String, Value>,
    stations: Vec<Value>,
    streams: Vec<Value>,
    fetched_at: f64,
    full_at: f64,
    last_updated: i64,
    error: String,
    /// set id -> when it was changed from here
    local: HashMap<String, f64>,
}

impl Cached {
    fn local(&self, id: &str, now: f64) -> bool {
        self.local.get(id).is_some_and(|t| now - t < LOCAL_CHANGE_SECS)
    }
}

// ---------------------------------------------------- reporting

/// What reporting needs from the program (and tests replace).
pub trait Env: Send + Sync {
    /// The loaded start.gg event's slug.
    fn event_slug(&self) -> Result<String, (Value, u16)>;
    fn token(&self) -> String;
    fn setting(&self, key: &str) -> Option<Value>;
    fn character_id(&self, key: &str) -> Option<i64>;
    fn stage_id(&self, codename: &str) -> Option<Value>;
    fn stage_codename(&self, id: &Value) -> Option<String>;
    fn character_name(&self, id: &Value) -> Option<String>;
}

pub struct Reporting {
    pub store: Store,
    pub env: Box<dyn Env>,
    fetcher: Box<dyn Fetcher>,
    sender: Box<Sender>,
    delays: Vec<u64>,
    clock: Clock,
    cache: Mutex<Cached>,
    fetching: Mutex<()>,
    set_locks: Mutex<HashMap<String, Arc<Mutex<()>>>>,
}

/// What stations get of a set.
const STATION_FIELDS: [&str; 11] = [
    "id",
    "identifier",
    "roundText",
    "phase",
    "phaseGroup",
    "state",
    "bestOf",
    "entrants",
    "station",
    "stream",
    "pending",
];

impl Reporting {
    pub fn new(store: Store, env: Box<dyn Env>, fetcher: Box<dyn Fetcher>, sender: Box<Sender>, clock: Clock) -> Self {
        Self {
            store,
            env,
            fetcher,
            sender,
            delays: SEND_DELAYS.to_vec(),
            clock,
            cache: Mutex::default(),
            fetching: Mutex::new(()),
            set_locks: Mutex::default(),
        }
    }

    /// Without retries (tests).
    pub fn no_retries(mut self) -> Self {
        self.delays.clear();
        self
    }

    pub fn has_token(&self) -> bool {
        !self.env.token().is_empty()
    }

    fn refresh_secs(&self) -> f64 {
        self.env
            .setting("web_reporting.refresh_interval")
            .and_then(|v| v.as_f64())
            .unwrap_or(DEFAULT_REFRESH_SECS)
            .max(MIN_REFRESH_SECS)
    }

    fn stations_enabled(&self) -> Result<(), (Value, u16)> {
        match self.env.setting("web_reporting.stations_enabled") {
            Some(v) if !v.truthy() => Err(fail("STATIONS_DISABLED", "Reporting stations are turned off", 403)),
            _ => Ok(()),
        }
    }

    // ------------------------------------------ the sets' cache

    fn cached(&self, slug: &str, max_age: f64, force: bool) -> Value {
        let now = (self.clock)();
        let stale = |c: &Cached| force || now - c.fetched_at >= max_age;
        {
            let mut c = self.cache.lock();
            if c.slug.as_deref() != Some(slug) {
                *c = Cached {
                    slug: Some(slug.into()),
                    ..Default::default()
                };
            }
        }
        if stale(&self.cache.lock()) {
            let _one = self.fetching.lock();
            // Someone else may have fetched them while this waited
            if stale(&self.cache.lock()) {
                self.fetch(slug, force);
            }
        }
        let c = self.cache.lock();
        let at = if c.fetched_at > 0. { json!(c.fetched_at) } else { Value::Null };
        json!({"sets": c.sets.values().collect::<Vec<_>>(), "stations": c.stations, "streams": c.streams, "updatedAt": at, "error": c.error})
    }

    fn fetch(&self, slug: &str, force: bool) {
        let now = (self.clock)();
        let (full, after) = {
            let c = self.cache.lock();
            let full = force || c.full_at == 0. || now - c.full_at > FULL_REFRESH_SECS;
            (full, (!full).then(|| (c.last_updated - UPDATED_MARGIN_SECS).max(0)))
        };
        let nodes = self.fetcher.sets(slug, after);
        let places = full.then(|| self.fetcher.stations_and_streams(slug)).flatten();
        let mut c = self.cache.lock();
        if c.slug.as_deref() != Some(slug) {
            return;
        }
        c.fetched_at = now;
        let Some(nodes) = nodes else {
            c.error = "start.gg couldn't be reached".into();
            return;
        };
        c.error.clear();
        if full {
            let kept: indexmap::IndexMap<String, Value> = c
                .sets
                .iter()
                .filter(|(id, _)| c.local(id, now))
                .map(|(k, v)| (k.clone(), v.clone()))
                .collect();
            c.sets = kept;
            c.full_at = now;
        }
        for node in &nodes {
            let set = parse_set(node);
            let id = set["id"].text().to_string();
            // Sets of a bracket that hasn't started only have preview ids
            if id.is_empty() || !id.bytes().all(|b| b.is_ascii_digit()) {
                continue;
            }
            let updated = set["updatedAt"].as_i64().unwrap_or(0);
            c.last_updated = c.last_updated.max(updated);
            if c.local(&id, now) && c.sets.contains_key(&id) && (updated as f64) < c.local[&id] - 5. {
                continue;
            }
            c.sets.insert(id, set);
        }
        if let Some(p) = places {
            (c.stations, c.streams) = (
                p["stations"].items().into_iter().cloned().collect(),
                p["streams"].items().into_iter().cloned().collect(),
            );
        }
    }

    pub fn find(&self, id: &str) -> Option<Value> {
        self.cache.lock().sets.get(id).cloned()
    }

    /// A set changed from here, as start.gg will have it.
    pub fn put(&self, mut set: Value) {
        let now = (self.clock)();
        let id = set["id"].text().to_string();
        set["updatedAt"] = set["updatedAt"].as_i64().unwrap_or(0).max(now as i64).into();
        let mut c = self.cache.lock();
        c.local.insert(id.clone(), now);
        c.sets.insert(id, set);
    }

    // ------------------------------------------ sets

    pub fn sets(&self, force: bool) -> Res {
        let slug = self.env.event_slug()?;
        let mut data = self.cached(&slug, self.refresh_secs(), force);
        let pending = self.store.pending_by_set();
        for s in data["sets"].as_array_mut().unwrap() {
            s["pending"] = pending.get(s["id"].text()).copied().unwrap_or(0).into();
        }
        (data["eventSlug"], data["hasToken"], data["refreshSecs"]) =
            (slug.into(), self.has_token().into(), (self.refresh_secs() as i64).into());
        Ok(data)
    }

    /// The set as start.gg has it now, with its node (for its games).
    fn fresh_set(&self, id: &str) -> Result<(Value, Value), (Value, u16)> {
        let node = self
            .fetcher
            .set(id)
            .ok_or_else(|| fail("STARTGG_UNREACHABLE", "start.gg couldn't be reached", 504))?;
        if !node.truthy() {
            return Err(fail("NO_SET", "start.gg doesn't have this set", 404));
        }
        let slug = self.env.event_slug()?;
        if node["event"]["slug"].as_str().is_some_and(|e| !slug.starts_with(e)) {
            return Err(fail("OTHER_EVENT", "This set isn't in the loaded event", 404));
        }
        Ok((parse_set(&node), node))
    }

    pub fn set_detail(&self, id: &str) -> Res {
        let (mut set, node) = self.fresh_set(id)?;
        self.put(set.clone());
        let env = &self.env;
        set["games"] = provider_games(&node, &entrant_ids(&set), |i| env.stage_codename(i), |i| env.character_name(i)).into();
        set["pending"] = self.store.pending_by_set().get(set["id"].text()).copied().unwrap_or(0).into();
        Ok(set)
    }

    // ------------------------------------------ actions

    fn send(&self, query: &str, variables: Value) -> Result<(), (Value, u16)> {
        let token = self.env.token();
        for attempt in 0..=self.delays.len() {
            match (self.sender)(query, &variables, &token) {
                Ok(_) => return Ok(()),
                Err(SendError::Retry(e)) if attempt == self.delays.len() => {
                    return Err(fail("STARTGG_UNREACHABLE", format!("start.gg couldn't be reached: {e}"), 504));
                }
                Err(SendError::Retry(_)) => std::thread::sleep(std::time::Duration::from_secs(self.delays[attempt])),
                Err(SendError::Refused(e)) => return Err(fail("STARTGG_REFUSED", e, 502)),
            }
        }
        Ok(())
    }

    fn lock_set(&self, id: &str) -> Arc<Mutex<()>> {
        self.set_locks.lock().entry(id.into()).or_default().clone()
    }

    fn with_set(&self, set: &Value, with: Value) -> Value {
        let mut s = set.clone();
        s.as_object_mut().unwrap().extend(with.as_object().cloned().unwrap_or_default());
        s
    }

    /// Reports the set with its games, or as a DQ won by `dq`. A completed set is reset first when forced.
    fn report(&self, set: &Value, games: &[Value], dq: Option<i64>, force: bool) -> Res {
        let id = &set["id"];
        if set["state"] == COMPLETED {
            if !force {
                return Err(fail(
                    "SET_COMPLETED",
                    "The set is already completed on start.gg. Reset it to report it again.",
                    409,
                ));
            }
            self.send(RESET_SET, json!({"setId": id}))?;
        }
        let (mut vars, query, team, scores) = match dq {
            Some(t) => (dq_variables(set, t), REPORT_DQ, t, json!([null, null])),
            None => {
                let env = &self.env;
                let vars = variables(set, games, true, |c| env.character_id(c), |s| env.stage_id(s));
                let Some(t) = winner_team(games).filter(|_| !vars["winnerId"].is_null()) else {
                    return Err(fail("TIED", "The score is tied: the set has no winner yet", 400));
                };
                (vars, REPORT_SET, t, json!(score(games)))
            }
        };
        vars["setId"] = id.clone();
        self.send(query, vars)?;
        let winner = entrant_ids(set)[team as usize - 1].clone();
        Ok(self.with_set(
            set,
            json!({"state": COMPLETED, "winnerId": winner, "scores": scores, "completedAt": (self.clock)() as i64}),
        ))
    }

    /// Changes a set on start.gg from the Admin page, right away.
    pub fn action(&self, id: &str, action: &str, data: &Value, by: &str) -> Res {
        let simple = match action {
            "call" => Some((MARK_SET_CALLED, CALLED)),
            "start" => Some((MARK_IN_PROGRESS, IN_PROGRESS)),
            "reset" => Some((RESET_SET, NOT_STARTED)),
            "report" | "update" | "dq" | "assign_station" | "assign_stream" => None,
            _ => return Err(fail("UNKNOWN_ACTION", format!("Unknown action {action}"), 400)),
        };
        if !self.has_token() {
            return Err(fail("NO_TOKEN", "Set a start.gg API token in Settings > API Keys", 409));
        }
        let lock = self.lock_set(id);
        let _one = lock.lock();
        let (set, _) = self.fresh_set(id)?;
        if matches!(action, "report" | "update" | "dq" | "start" | "call") && !is_ready(&set) {
            return Err(fail("NOT_READY", "The set's players aren't known yet", 409));
        }
        let games = || normalize_games(&data["games"]).unwrap_or_default();
        let mut logged = Value::Null;
        let result = match (action, simple) {
            ("report" | "dq", _) => {
                let winner = match py_str(&data["winner"]).as_str() {
                    "1" => Some(1),
                    "2" => Some(2),
                    _ => None,
                };
                let dq = (action == "dq")
                    .then(|| winner.ok_or_else(|| fail("NO_WINNER", "Pick who wins by DQ", 400)))
                    .transpose()?;
                let r = self.report(&set, &games(), dq, data["force"].truthy());
                logged = r.as_ref().map_or(json!(score(&games())), |s| s["scores"].clone());
                r
            }
            ("update", _) => {
                let games = games();
                if games.is_empty() {
                    return Err(fail("NO_GAMES", "Set at least one game's winner", 400));
                }
                if set["state"] == COMPLETED {
                    return Err(fail(
                        "SET_COMPLETED",
                        "The set is completed on start.gg: report it instead, which resets it first",
                        409,
                    ));
                }
                let env = &self.env;
                let mut vars = variables(&set, &games, false, |c| env.character_id(c), |s| env.stage_id(s));
                vars["setId"] = set["id"].clone();
                logged = json!(score(&games));
                self.send(UPDATE_SET, vars)
                    .map(|_| self.with_set(&set, json!({"state": IN_PROGRESS, "scores": logged})))
            }
            ("assign_station" | "assign_stream", _) => {
                let (field, list, missing, label) = if action == "assign_station" {
                    ("station", "stations", "NO_STATION", "Pick a station")
                } else {
                    ("stream", "streams", "NO_STREAM", "Pick a stream")
                };
                let place = data[format!("{field}Id")].clone();
                if !place.truthy() {
                    return Err(fail(missing, label, 400));
                }
                let place = py_str(&place);
                let query = if field == "station" { ASSIGN_STATION } else { ASSIGN_STREAM };
                self.send(query, json!({"setId": set["id"], format!("{field}Id"): place})).map(|_| {
                    let c = self.cache.lock();
                    let found = if list == "stations" { &c.stations } else { &c.streams }
                        .iter()
                        .find(|s| s["id"] == place);
                    let value = if field == "station" {
                        json!({"id": place, "number": found.map(|s| s["number"].clone())})
                    } else {
                        json!({"id": place, "name": found.map_or("".into(), |s| s["name"].clone())})
                    };
                    self.with_set(&set, json!({field: value}))
                })
            }
            (_, Some((query, state))) => self.send(query, json!({"setId": set["id"]})).map(|_| {
                let mut changed = self.with_set(&set, json!({"state": state}));
                if action == "reset" {
                    changed = self.with_set(&changed, json!({"scores": [null, null], "winnerId": null, "completedAt": null}));
                }
                changed
            }),
            _ => unreachable!(),
        };
        let message = result
            .as_ref()
            .err()
            .map_or(String::new(), |(e, _)| e["message"].text().to_string());
        self.store.add_log(action, &set, by, result.is_ok(), &message, logged, "");
        let changed = result?;
        self.put(changed.clone());
        if matches!(action, "report" | "dq") {
            self.store.supersede_pending(&set["id"], by);
        }
        Ok(json!({"ok": true, "set": changed}))
    }

    // ------------------------------------------ approval

    /// Pending ones oldest first, with what may be wrong with them; resolved ones newest first.
    pub fn submissions(&self, status: Option<&str>) -> Res {
        let submissions = self.store.submissions(status);
        if status != Some(PENDING) {
            return Ok(submissions.into_iter().rev().take(200).collect::<Vec<_>>().into());
        }
        let counts = self.store.pending_by_set();
        let available = self
            .env
            .event_slug()
            .map(|slug| self.cached(&slug, self.refresh_secs(), false))
            .is_ok();
        Ok(submissions
            .into_iter()
            .map(|mut s| {
                let current = if available {
                    self.find(s["setId"].text())
                } else {
                    Some(s["set"].clone())
                };
                let c = if available {
                    conflicts(&s, current.as_ref(), counts.get(s["setId"].text()).copied().unwrap_or(0))
                } else {
                    vec![]
                };
                (s["current"], s["conflicts"]) = (current.unwrap_or_default(), json!(c));
                s
            })
            .collect::<Vec<_>>()
            .into())
    }

    pub fn approve(&self, id: &str, data: &Value, by: &str) -> Res {
        if !self.has_token() {
            return Err(fail("NO_TOKEN", "Set a start.gg API token in Settings > API Keys", 409));
        }
        let submission = self
            .store
            .get(id)
            .ok_or_else(|| fail("NO_SUBMISSION", "There's no such result", 404))?;
        let lock = self.lock_set(submission["setId"].text());
        let _one = lock.lock();
        let submission = self.store.get(id).unwrap_or(submission);
        if submission["status"] != PENDING {
            return Err(fail(
                "RESOLVED",
                format!("This result was already {}", submission["status"].text()),
                409,
            ));
        }
        let (set, _) = self.fresh_set(submission["setId"].text())?;
        if entrant_ids(&set) != entrant_ids(&submission["set"]) {
            return Err(fail(
                "ENTRANTS_CHANGED",
                "The set's players changed on start.gg since this result was sent. Reject it.",
                409,
            ));
        }
        let games = if data["games"].is_null() {
            submission["games"].items().into_iter().cloned().collect()
        } else {
            normalize_games(&data["games"]).map_err(|e| fail("BAD_REQUEST", e, 400))?
        };
        let changed = self.report(&set, &games, None, data["force"].truthy()).inspect_err(|(e, _)| {
            if e["error"] != "SET_COMPLETED" {
                self.store.add_log(
                    "approved",
                    &set,
                    by,
                    false,
                    e["message"].text(),
                    json!(score(&games)),
                    submission["station"].text(),
                );
            }
        })?;
        self.store.resolve(id, APPROVED, by, "", Some(games));
        self.put(changed.clone());
        Ok(json!({"ok": true, "set": changed}))
    }

    pub fn reject(&self, id: &str, reason: &Value, by: &str) -> Res {
        let reason: String = reason.as_str().unwrap_or("").chars().take(200).collect();
        self.store
            .resolve(id, REJECTED, by, &reason, None)
            .map(|_| json!({"ok": true}))
            .ok_or_else(|| fail("RESOLVED", "This result was already approved or rejected", 409))
    }

    // ------------------------------------------ stations

    /// The sets players can report.
    pub fn station_sets(&self) -> Res {
        self.stations_enabled()?;
        let data = self.sets(false)?;
        let sets: Vec<Value> = data["sets"]
            .items()
            .into_iter()
            .filter(|s| is_open(s))
            .map(|s| {
                STATION_FIELDS
                    .iter()
                    .map(|k| (k.to_string(), s[*k].clone()))
                    .collect::<Map<_, _>>()
                    .into()
            })
            .collect();
        Ok(
            json!({"sets": sets, "stations": data["stations"], "updatedAt": data["updatedAt"], "error": data["error"], "refreshSecs": data["refreshSecs"]}),
        )
    }

    pub fn submit(&self, data: &Value, address: &str) -> Res {
        self.stations_enabled()?;
        let id = py_str(&data["setId"]);
        if !data["setId"].truthy() {
            return Err(fail("NO_SET", "Pick a set", 400));
        }
        let games = normalize_games(&data["games"]).map_err(|_| fail("NO_GAMES", "Set who won each game", 400))?;
        if winner_team(&games).is_none() {
            return Err(fail("TIED", "The score is tied: who won the set?", 400));
        }
        self.env.event_slug()?;
        let set = match self.find(&id) {
            Some(s) => s,
            None => self.fresh_set(&id)?.0,
        };
        if set["state"] == COMPLETED {
            return Err(fail("SET_COMPLETED", "This set is already reported", 409));
        }
        if !is_open(&set) {
            return Err(fail("NOT_READY", "This set's players aren't known yet", 409));
        }
        if self.store.pending_by_set().get(&id).copied().unwrap_or(0) >= MAX_PENDING_PER_SET {
            return Err(fail("TOO_MANY", "This set already has results waiting for approval", 429));
        }
        let mut set = set;
        set.as_object_mut().unwrap().remove("pending");
        let s = self
            .store
            .add(
                &set,
                &games.into(),
                &data["station"],
                &data["stationNumber"],
                &data["submitter"],
                address,
            )
            .map_err(|e| fail("BAD_REQUEST", e, 400))?;
        log::info!("Web reporting: result for set {id} submitted from {address}");
        Ok(json!({"ok": true, "id": s["id"], "score": s["score"]}))
    }
}

// ---------------------------------------------------- PINs

/// The token a browser keeps once it has the PIN; it changes with the PIN.
pub fn token_for(pin: &str, purpose: &str) -> String {
    let mut mac = hmac::Hmac::<sha2::Sha256>::new_from_slice(pin.as_bytes()).expect("any key length");
    mac.update(purpose.as_bytes());
    base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(mac.finalize().into_bytes())
}

/// Whether `token` unlocks what `pin` locks (anything when there's no PIN).
pub fn token_valid(pin: &str, purpose: &str, token: Option<&str>) -> bool {
    pin.is_empty() || token.is_some_and(|t| constant_eq(t.as_bytes(), token_for(pin, purpose).as_bytes()))
}

pub fn constant_eq(a: &[u8], b: &[u8]) -> bool {
    a.len() == b.len() && a.iter().zip(b).fold(0, |acc, (x, y)| acc | (x ^ y)) == 0
}

pub const DASHBOARD: &str = "hyperdrive-dashboard";
pub const STATION: &str = "hyperdrive-reporting-station";

/// Wrong PINs per address, so a PIN can't be guessed quickly.
#[derive(Default)]
pub struct PinAttempts(Mutex<HashMap<String, (u32, f64)>>);

const MAX_PIN_ATTEMPTS: u32 = 5;
const PIN_LOCKOUT_SECS: f64 = 30.;

impl PinAttempts {
    pub fn locked_for(&self, address: &str) -> f64 {
        match self.0.lock().get(address) {
            Some((count, last)) if *count >= MAX_PIN_ATTEMPTS => (PIN_LOCKOUT_SECS - (crate::queue::now() - last)).max(0.),
            _ => 0.,
        }
    }

    pub fn failed(&self, address: &str) {
        let now = crate::queue::now();
        let mut f = self.0.lock();
        let (count, last) = f.get(address).copied().unwrap_or((0, 0.));
        f.insert(address.into(), (if now - last > PIN_LOCKOUT_SECS { 1 } else { count + 1 }, now));
    }

    pub fn succeeded(&self, address: &str) {
        self.0.lock().remove(address);
    }
}
