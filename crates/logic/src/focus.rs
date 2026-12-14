//! What the bracket focus layouts zoom to (BracketFocusHelper, BracketFocus): sets of a channel's
//! bracket (bracket.channels.<channel>.bracket) picked by hand, whole rounds, one side, a player's
//! run, the set on a scoreboard or a tour of every round, as bracket.focus.<channel>.

use indexmap::IndexMap;
use lightspeed_core::json::{ValueExt, py_str};
use lightspeed_core::{Settings, StateManager};
use serde_json::{Map, Value, json};
use std::collections::HashSet;
use std::time::Instant;

pub const MODE_ALL: &str = "all";
pub const MODE_SETS: &str = "sets";
pub const MODE_ROUNDS: &str = "rounds";
pub const MODE_PLAYER: &str = "player";
pub const MODE_FOLLOW: &str = "follow";
pub const MODE_TOUR: &str = "tour";
pub const MODE_SIDE: &str = "side";
pub const MODES: [&str; 7] = [MODE_ALL, MODE_SETS, MODE_ROUNDS, MODE_SIDE, MODE_PLAYER, MODE_FOLLOW, MODE_TOUR];
pub const SIDE_WINNERS: &str = "winners";
pub const SIDE_LOSERS: &str = "losers";
/// The bracket sides each focus side shows: the grand final goes with the winners side.
fn focus_sides(side: &str) -> &'static [&'static str] {
    match side {
        SIDE_WINNERS => &["winners", "grand_final"],
        SIDE_LOSERS => &["losers"],
        _ => &[],
    }
}
pub const TOUR_SIDES: [&str; 5] = ["pool", "winners", "losers", "third_place", "grand_final"];
pub const MAIN_CHANNEL: &str = "main";
pub const MAX_CHANNEL_NAME: usize = 40;
pub const DEFAULT_INTERVAL: i64 = 8;
pub const MIN_INTERVAL: i64 = 2;
pub const MAX_INTERVAL: i64 = 300;

/// Python's `int(value)`: None when it isn't one.
fn py_int(v: &Value) -> Option<i64> {
    match v {
        Value::Number(n) => n.as_i64().or_else(|| n.as_f64().map(|f| f as i64)),
        Value::String(s) => s.trim().parse().ok(),
        Value::Bool(b) => Some(*b as i64),
        _ => None,
    }
}

fn strs(v: &Value) -> Vec<String> {
    v.items().into_iter().filter(|s| s.as_str() != Some("")).map(py_str).collect()
}

/// A channel's name as it's kept: no dots (they separate state keys) or extra spaces.
pub fn normalize_channel_name(name: &str) -> String {
    let name = name.replace('.', " ").split_whitespace().collect::<Vec<_>>().join(" ");
    name.chars().take(MAX_CHANNEL_NAME).collect::<String>().trim().into()
}

/// "Only show the top N": None (everything) or 2 and up.
pub fn normalize_limit(limit: &Value) -> Option<i64> {
    py_int(limit).filter(|l| *l >= 2)
}

/// A focus request with only the keys its mode uses and sane values.
pub fn normalize_request(request: &Value) -> Value {
    let mode = request["mode"].as_str().filter(|m| MODES.contains(m)).unwrap_or(MODE_ALL);
    let mut r = json!({"mode": mode});
    match mode {
        MODE_SETS | MODE_ROUNDS => {
            r["sets"] = json!(strs(&request["sets"]));
            r["rounds"] = json!(strs(&request["rounds"]));
        }
        MODE_SIDE => {
            r["side"] = json!(
                request["side"]
                    .as_str()
                    .filter(|s| !focus_sides(s).is_empty())
                    .unwrap_or(SIDE_WINNERS)
            )
        }
        MODE_PLAYER => r["player"] = json!(py_int(&request["player"])),
        MODE_FOLLOW => {
            r["scoreboard"] = json!(if request["scoreboard"].truthy() {
                py_int(&request["scoreboard"]).map_or(1, |n| n.max(1))
            } else {
                1
            })
        }
        MODE_TOUR => {
            let i = if request["interval"].truthy() {
                py_int(&request["interval"]).unwrap_or(DEFAULT_INTERVAL)
            } else {
                DEFAULT_INTERVAL
            };
            r["interval"] = json!(i.clamp(MIN_INTERVAL, MAX_INTERVAL));
        }
        _ => {}
    }
    r
}

/// A sets or rounds request with these taken out of it, the whole bracket once nothing is left,
/// or None if they weren't in it or it isn't one.
pub fn without_picks(request: &Value, sets: &[&str], rounds: &[&str]) -> Option<Value> {
    let r = normalize_request(request);
    if !matches!(r["mode"].as_str(), Some(MODE_SETS | MODE_ROUNDS)) {
        return None;
    }
    let keep = |key: &str, out: &[&str]| strs(&r[key]).into_iter().filter(|s| !out.contains(&s.as_str())).collect::<Vec<_>>();
    let (ks, kr) = (keep("sets", sets), keep("rounds", rounds));
    if ks == strs(&r["sets"]) && kr == strs(&r["rounds"]) {
        return None;
    }
    Some(if ks.is_empty() && kr.is_empty() {
        json!({"mode": MODE_ALL})
    } else {
        json!({"mode": r["mode"], "sets": ks, "rounds": kr})
    })
}

/// Every column of the bracket, in tour order.
pub fn columns(bracket: &Value) -> Vec<&Value> {
    TOUR_SIDES
        .iter()
        .flat_map(|s| bracket.at("sides").get(*s).map(|c| c.items()).unwrap_or_default())
        .collect()
}

fn col_sets(c: &Value) -> Vec<String> {
    strs(&c["sets"])
}

/// The columns with sets of a focus side, in tour order.
pub fn side_columns<'a>(bracket: &'a Value, side: &str) -> Vec<&'a Value> {
    let sides = focus_sides(side);
    TOUR_SIDES
        .iter()
        .filter(|s| sides.contains(s))
        .flat_map(|s| bracket.at("sides").get(*s).map(|c| c.items()).unwrap_or_default())
        .filter(|c| c["sets"].truthy())
        .collect()
}

pub fn has_side(bracket: &Value, side: &str) -> bool {
    !side_columns(bracket, side).is_empty()
}

pub fn side_name(side: &str, names: &Map<String, Value>) -> String {
    names.get(side).filter(|n| n.truthy()).map(py_str).unwrap_or_else(|| match side {
        SIDE_WINNERS => "Winners Side".into(),
        SIDE_LOSERS => "Losers Side".into(),
        _ => String::new(),
    })
}

/// The sets of the rounds with these keys, and the keys that exist.
pub fn round_sets(bracket: &Value, keys: &[String]) -> (Vec<String>, Vec<String>) {
    let (mut sets, mut found) = (vec![], vec![]);
    for c in columns(bracket) {
        if keys.contains(&py_str(&c["key"])) {
            found.push(py_str(&c["key"]));
            sets.extend(col_sets(c));
        }
    }
    (sets, found)
}

fn set_players(bracket: &Value, id: &str) -> Vec<Value> {
    bracket
        .at("sets")
        .get(id)
        .map(|s| s["players"].items().into_iter().cloned().collect())
        .unwrap_or_default()
}

/// The sets a player slot plays in, by side then column.
pub fn player_sets(bracket: &Value, player: Option<i64>) -> Vec<String> {
    let Some(player) = player.filter(|p| *p != 0) else { return vec![] };
    columns(bracket)
        .into_iter()
        .flat_map(col_sets)
        .filter(|id| set_players(bracket, id).iter().any(|p| p["id"].as_i64() == Some(player)))
        .collect()
}

pub fn player_name(bracket: &Value, player: Option<i64>) -> String {
    let all = bracket
        .at("sets")
        .as_object()
        .into_iter()
        .flat_map(|s| s.values())
        .flat_map(|s| s["players"].items());
    all.into_iter()
        .find(|p| p["id"].as_i64().is_some() && p["id"].as_i64() == player && p["name"].truthy())
        .map_or(String::new(), |p| py_str(&p["name"]))
}

fn norm(name: &Value) -> String {
    py_str(name).split_whitespace().collect::<Vec<_>>().join(" ").to_lowercase()
}

/// Names a scoreboard team can go by in the bracket: its team name, its players' names, and those together.
pub fn team_names(team: &Value) -> HashSet<String> {
    let mut names = HashSet::new();
    let text = |v: &Value| if v.is_null() { String::new() } else { norm(v) };
    for k in ["teamName", "mergedTeamName"] {
        names.insert(text(&team[k]));
    }
    let players: Vec<&Value> = team["player"]
        .as_object()
        .into_iter()
        .flat_map(|p| p.values())
        .filter(|p| p.is_object())
        .collect();
    for p in &players {
        names.insert(text(&p["name"]));
        names.insert(text(&p["mergedName"]));
    }
    let together: Vec<String> = players.iter().filter(|p| p["name"].truthy()).map(|p| py_str(&p["name"])).collect();
    names.insert(norm(&json!(together.join(" / "))));
    names.remove("");
    names
}

/// The set a scoreboard (score.N) shows: by start.gg set id, else the one between its two teams
/// (an unfinished one first, else the last).
pub fn follow_set(bracket: &Value, score: &Value) -> Option<String> {
    let sets = bracket.at("sets");
    let set_id = &score["set_id"];
    if set_id.truthy() || set_id.as_i64() == Some(0) {
        let found = sets
            .as_object()
            .into_iter()
            .flatten()
            .find(|(_, s)| s["startggId"].truthy() && py_str(&s["startggId"]) == py_str(set_id));
        if let Some((id, _)) = found {
            return Some(id.clone());
        }
    }
    let (n1, n2) = (team_names(score.at("team.1")), team_names(score.at("team.2")));
    if n1.is_empty() || n2.is_empty() {
        return None;
    }
    let mut found = vec![];
    for id in columns(bracket).into_iter().flat_map(col_sets) {
        let players = set_players(bracket, &id);
        if players.len() < 2 || !players.iter().all(|p| p["id"].truthy()) {
            continue;
        }
        let (a, b) = (norm(&players[0]["name"]), norm(&players[1]["name"]));
        if (n1.contains(&a) && n2.contains(&b)) || (n2.contains(&a) && n1.contains(&b)) {
            found.push((sets[&id]["completed"].truthy(), id));
        }
    }
    found.iter().find(|(c, _)| !c).or(found.last()).map(|(_, id)| id.clone())
}

/// The tour's steps: the whole bracket, then each round. (label, rounds, sets)
pub fn tour_steps(bracket: &Value) -> Vec<(String, Vec<String>, Vec<String>)> {
    let rounds = columns(bracket)
        .into_iter()
        .filter(|c| c["sets"].truthy())
        .map(|c| (py_str(c["name"].or(&json!(""))), vec![py_str(&c["key"])], col_sets(c)));
    std::iter::once((String::new(), vec![], vec![])).chain(rounds).collect()
}

/// What the layouts show for a request (bracket.focus): `sets` to zoom to and highlight (none:
/// everything), `rounds` to highlight, and a `label`.
pub fn resolve(bracket: &Value, request: &Value, score: &Value, step: i64, names: &Map<String, Value>) -> Value {
    let request = normalize_request(request);
    let all = bracket.at("sets");
    let has = |id: &String| all.get(id).is_some();
    let mut focus = request.clone();
    let (mut sets, mut rounds, mut label) = (vec![], vec![], String::new());
    let round_name = |id: &str| py_str(all[id]["roundName"].or(&json!("")));
    match request["mode"].as_str().unwrap() {
        MODE_SETS | MODE_ROUNDS => {
            let (rs, found) = round_sets(bracket, &strs(&request["rounds"]));
            let picked: HashSet<String> = rs.iter().cloned().chain(strs(&request["sets"])).collect();
            sets = columns(bracket)
                .into_iter()
                .flat_map(col_sets)
                .filter(|id| picked.contains(id) && has(id))
                .collect();
            if !found.is_empty() && sets.iter().all(|s| rs.contains(s)) {
                label = columns(bracket)
                    .into_iter()
                    .filter(|c| found.contains(&py_str(&c["key"])))
                    .map(|c| py_str(c["name"].or(&json!(""))))
                    .collect::<Vec<_>>()
                    .join(", ");
            } else if !sets.is_empty()
                && sets
                    .iter()
                    .map(|id| all[id]["roundName"].clone())
                    .collect::<Vec<_>>()
                    .windows(2)
                    .all(|w| w[0] == w[1])
            {
                label = round_name(&sets[0]);
            }
            rounds = found;
        }
        MODE_SIDE => {
            let side = request["side"].as_str().unwrap();
            let cols = side_columns(bracket, side);
            sets = cols.iter().flat_map(|c| col_sets(c)).filter(has).collect();
            if !sets.is_empty() {
                rounds = cols.iter().map(|c| py_str(&c["key"])).collect();
                label = side_name(side, names);
            }
        }
        MODE_PLAYER => {
            let player = request["player"].as_i64();
            sets = player_sets(bracket, player).into_iter().filter(has).collect();
            if !sets.is_empty() {
                label = player_name(bracket, player);
            }
        }
        MODE_FOLLOW => {
            if let Some(id) = follow_set(bracket, score) {
                label = round_name(&id);
                sets = vec![id];
            }
        }
        MODE_TOUR => {
            let steps = tour_steps(bracket);
            let step = step.rem_euclid(steps.len() as i64);
            let (l, r, s) = steps[step as usize].clone();
            focus["step"] = json!(step);
            focus["steps"] = json!(steps.len());
            (label, rounds, sets) = (l, r, s.into_iter().filter(has).collect());
        }
        _ => {}
    }
    focus["sets"] = json!(sets);
    focus["rounds"] = json!(rounds);
    focus["label"] = json!(label);
    focus
}

/// The round after (or before) the one in focus, as a rounds request. From the whole bracket,
/// the first round (or the last going back).
pub fn next_round(bracket: &Value, focus: &Value, offset: i64) -> Value {
    let cols: Vec<&Value> = columns(bracket).into_iter().filter(|c| c["sets"].truthy()).collect();
    let keys: Vec<String> = cols.iter().map(|c| py_str(&c["key"])).collect();
    if keys.is_empty() {
        return json!({"mode": MODE_ALL});
    }
    let current = if let Some(r) = focus["rounds"].as_array().and_then(|r| r.first()) {
        keys.iter().position(|k| *k == py_str(r))
    } else if let Some(s) = focus["sets"].as_array().and_then(|s| s.first()) {
        cols.iter().position(|c| col_sets(c).contains(&py_str(s)))
    } else {
        None
    };
    let n = keys.len() as i64;
    let index = current.map_or(if offset > 0 { 0 } else { n - 1 }, |c| (c as i64 + offset).rem_euclid(n));
    json!({"mode": MODE_ROUNDS, "rounds": [keys[index as usize]]})
}

// ---------------------------------------------------------------------------
// Channels

/// One channel: its phase, its top N, its focus request and the tour's step.
pub struct Channel {
    pub name: String,
    pub request: Value,
    pub phase: Option<String>,
    pub limit: Option<i64>,
    pub projected: bool,
    pub step: i64,
    pub focus: Option<Value>,
    tour_at: Instant,
}

fn phase_id(phase: &Value) -> Option<String> {
    (!phase.is_null() && phase.as_str() != Some("")).then(|| py_str(phase))
}

impl Channel {
    pub fn new(name: &str, request: &Value, phase: &Value, limit: &Value) -> Self {
        let (request, phase, limit) = (normalize_request(request), phase_id(phase), normalize_limit(limit));
        Self {
            name: name.into(),
            request,
            phase,
            limit,
            projected: false,
            step: 0,
            focus: None,
            tour_at: Instant::now(),
        }
    }

    pub fn mode(&self) -> &str {
        self.request["mode"].as_str().unwrap_or(MODE_ALL)
    }

    pub fn bracket(&self, state: &StateManager) -> Value {
        state
            .get(&format!("bracket.channels.{}.bracket", self.name))
            .filter(|b| b.is_object())
            .unwrap_or(json!({}))
    }

    /// Shows another phase: sets, rounds and players picked were the old bracket's. True if it changed.
    pub fn set_phase(&mut self, phase: &Value) -> bool {
        let phase = phase_id(phase);
        if phase == self.phase {
            return false;
        }
        self.phase = phase;
        if matches!(self.mode(), MODE_SETS | MODE_ROUNDS | MODE_PLAYER) {
            self.request = json!({"mode": MODE_ALL});
        }
        self.step = 0;
        true
    }

    pub fn set(&mut self, request: &Value) {
        let request = normalize_request(request);
        if request["mode"] != self.request["mode"] || request["mode"] != MODE_TOUR {
            self.step = 0;
        }
        self.request = request;
        self.tour_at = Instant::now();
    }

    pub fn interval(&self) -> i64 {
        self.request["interval"].as_i64().unwrap_or(DEFAULT_INTERVAL)
    }

    /// The next (or previous) round; in a tour, its next step.
    pub fn move_round(&mut self, offset: i64, state: &StateManager) {
        if self.mode() == MODE_TOUR {
            self.step += offset;
            self.tour_at = Instant::now();
        } else {
            let next = next_round(&self.bracket(state), self.focus.as_ref().unwrap_or(&Value::Null), offset);
            self.set(&next);
        }
    }

    /// Works out the focus again and sends it to the layouts if it changed (or `force`).
    pub fn refresh(&mut self, state: &StateManager, force: bool) {
        if self.mode() == MODE_TOUR && self.tour_at.elapsed().as_secs() as i64 >= self.interval() {
            self.step += 1;
            self.tour_at = Instant::now();
        }
        let score = if self.mode() == MODE_FOLLOW {
            state.get(&format!("score.{}", self.request["scoreboard"])).unwrap_or_default()
        } else {
            Value::Null
        };
        let mut focus = resolve(&self.bracket(state), &self.request, &score, self.step, &Map::new());
        if let Some(s) = focus["step"].as_i64() {
            self.step = s;
        }
        focus["phase"] = json!(self.phase);
        focus["projected"] = json!(self.projected);
        if force || self.focus.as_ref() != Some(&focus) {
            state.set(&format!("bracket.focus.{}", self.name), focus.clone());
            self.focus = Some(focus);
        }
    }
}

/// The channels, and the one the app shows.
pub struct Focus {
    pub channels: IndexMap<String, Channel>,
    pub current: String,
}

impl Focus {
    pub fn load(settings: &Settings) -> Self {
        let mut channels = IndexMap::new();
        if let Some(Value::Object(saved)) = settings.get("bracket_focus_channels") {
            for (name, data) in saved {
                let name = normalize_channel_name(&name);
                let data = if data.is_object() { data } else { json!({}) };
                if !name.is_empty() && !channels.contains_key(&name) {
                    let mut c = Channel::new(&name, &data, &data["phase"], &data["limit"]);
                    c.projected = data["projected"].truthy();
                    channels.insert(name, c);
                }
            }
        }
        if !channels.contains_key(MAIN_CHANNEL) {
            channels.shift_insert(
                0,
                MAIN_CHANNEL.into(),
                Channel::new(MAIN_CHANNEL, &Value::Null, &Value::Null, &Value::Null),
            );
        }
        let current = settings
            .get_str("bracket_focus_current")
            .filter(|c| channels.contains_key(c))
            .unwrap_or(MAIN_CHANNEL.into());
        Self { channels, current }
    }

    pub fn save(&self, settings: &Settings) {
        let channels: Map<String, Value> = self
            .channels
            .iter()
            .map(|(n, c)| {
                let mut v = c.request.clone();
                v["phase"] = json!(c.phase);
                v["limit"] = json!(c.limit);
                v["projected"] = json!(c.projected);
                (n.clone(), v)
            })
            .collect();
        settings.set("bracket_focus_channels", channels.into());
        settings.set("bracket_focus_current", json!(self.current));
    }

    /// A channel's key by name (the current one without a name).
    pub fn key(&self, name: Option<&str>) -> Option<String> {
        match name.filter(|n| !n.is_empty()) {
            None => Some(self.current.clone()),
            Some(n) => Some(normalize_channel_name(n)).filter(|n| self.channels.contains_key(n)),
        }
    }

    fn taken(&self, name: &str, besides: Option<&str>) -> bool {
        self.channels
            .keys()
            .map(String::as_str)
            .chain([MAIN_CHANNEL])
            .any(|n| Some(n) != besides && n.to_lowercase() == name.to_lowercase())
    }

    /// Adds a channel showing the phase (the current channel's by default) and picks it.
    pub fn add(&mut self, name: &str, phase: Option<Value>) -> Option<String> {
        let name = normalize_channel_name(name);
        if name.is_empty() || self.taken(&name, None) {
            return None;
        }
        let phase = phase.unwrap_or_else(|| json!(self.channels[&self.current].phase));
        self.channels
            .insert(name.clone(), Channel::new(&name, &Value::Null, &phase, &Value::Null));
        self.current = name.clone();
        Some(name)
    }

    pub fn remove(&mut self, name: &str, state: &StateManager) -> bool {
        if name == MAIN_CHANNEL || self.channels.shift_remove(name).is_none() {
            return false;
        }
        state.unset(&format!("bracket.focus.{name}"));
        state.unset(&format!("bracket.channels.{name}"));
        if self.current == name {
            self.current = MAIN_CHANNEL.into();
        }
        true
    }

    pub fn rename(&mut self, name: &str, new: &str, state: &StateManager) -> Option<String> {
        let new = normalize_channel_name(new);
        if name == MAIN_CHANNEL || !self.channels.contains_key(name) || new.is_empty() || self.taken(&new, Some(name)) {
            return None;
        }
        state.unset(&format!("bracket.focus.{name}"));
        state.unset(&format!("bracket.channels.{name}"));
        let i = self.channels.get_index_of(name).unwrap();
        let (_, mut c) = self.channels.shift_remove_index(i).unwrap();
        c.name = new.clone();
        c.focus = None;
        self.channels.shift_insert(i, new.clone(), c);
        if self.current == name {
            self.current = new.clone();
        }
        Some(new)
    }

    pub fn channels_on(&self, phase: &str) -> Vec<String> {
        self.channels
            .iter()
            .filter(|(_, c)| c.phase.as_deref() == Some(phase))
            .map(|(n, _)| n.clone())
            .collect()
    }

    pub fn refresh(&mut self, state: &StateManager, force: bool) {
        for c in self.channels.values_mut() {
            c.refresh(state, force);
        }
    }

    /// What's in focus on a channel and what can be picked (the /bracket-focus page).
    pub fn state(&self, name: &str, state: &StateManager) -> Value {
        let c = &self.channels[name];
        let bracket = c.bracket(state);
        let sets = bracket.at("sets");
        let mut players: IndexMap<String, Value> = IndexMap::new();
        for s in sets.as_object().into_iter().flat_map(|s| s.values()) {
            for p in s["players"].items() {
                if p["id"].truthy() && p["name"].truthy() {
                    players.insert(py_str(&p["id"]), json!({"id": p["id"], "name": p["name"], "seed": p["seed"]}));
                }
            }
        }
        let mut players: Vec<Value> = players.into_values().collect();
        players.sort_by_key(|p| (p["seed"].as_i64().filter(|s| *s != 0).unwrap_or(9999), py_str(&p["name"])));
        let phases = state.get("bracket.phases").unwrap_or_default();
        let rounds: Vec<Value> = columns(&bracket)
            .into_iter()
            .map(|col| {
                let list: Vec<Value> = col_sets(col)
                    .iter()
                    .filter_map(|id| sets.get(id).map(|s| (id, s)))
                    .map(|(id, s)| {
                        let names: Vec<String> = s["players"]
                            .as_array()
                            .into_iter()
                            .flatten()
                            .map(|p| py_str(p["name"].or(&json!(""))))
                            .collect();
                        json!({"id": id, "identifier": s["identifier"], "players": names, "completed": s["completed"]})
                    })
                    .collect();
                json!({"key": col["key"], "name": col["name"], "sets": list})
            })
            .collect();
        let focus = c
            .focus
            .clone()
            .unwrap_or_else(|| resolve(&bracket, &c.request, &Value::Null, 0, &Map::new()));
        json!({
            "channel": c.name, "channels": self.channels.keys().collect::<Vec<_>>(), "phase": c.phase, "projected": c.projected,
            "phases": phases.items().iter().map(|p| json!({"value": p["id"], "label": p["name"].or(&json!("")), "section": p["source"].or(&json!("local"))})).collect::<Vec<_>>(),
            "focus": focus, "name": bracket["name"].or(&json!("")), "rounds": rounds, "players": players,
        })
    }
}
