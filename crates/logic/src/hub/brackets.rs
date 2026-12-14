//! The bracket widget's logic (BracketWidget, BracketFocus): the phases built here or loaded from
//! start.gg, their player lists, the focus channels, what the layouts get, and saving.

use super::{Hub, Res, not_available};
use crate::bracket::{self, Bracket, DOUBLE, Phase, Tournament, from_provider_sets};
use crate::bracket_export::{self, roster_path};
use crate::focus::{Focus, MAIN_CHANNEL, MODE_FOLLOW, MODE_TOUR};
use crate::scoreboard::{Pick, Player, export_player_at, fill_player, merge_mains};
use indexmap::IndexMap;
use lightspeed_core::json::{ValueExt, atomic_write, py_str};
use lightspeed_server::Reply;
use lightspeed_tournament::Event;
use serde_json::{Map, Value, json};
use std::collections::HashMap;
use std::path::PathBuf;

pub const AUTO_UPDATE_DEFAULT_SECS: f64 = 30.;
pub const AUTO_UPDATE_MIN_SECS: f64 = 15.;
const LOCAL: &str = "local";

pub struct Brackets {
    pub tournament: Tournament,
    /// Player lists, as start.gg standings ({name, players: [...]}): "local" for the phases built
    /// here, a phase group's id for its entrants
    pub rosters: IndexMap<String, Vec<Value>>,
    pub focus: Focus,
    /// start.gg's phases, with their groups
    pub provider_phases: Vec<Value>,
    /// Names and type of the phase groups asked for, by id
    pub group_info: HashMap<String, Value>,
    /// A phase group loaded from here: shown on the current channel once it's in
    pub user_load: Option<String>,
    pub fetching: usize,
    path: PathBuf,
}

impl Brackets {
    pub fn load(settings: &lightspeed_core::Settings) -> Self {
        let path = settings.path().with_file_name("bracket_tournament.json");
        let data: Value = std::fs::read(&path)
            .ok()
            .and_then(|b| serde_json::from_slice(&b).ok())
            .unwrap_or_default();
        let mut b = Brackets {
            tournament: Tournament::from_json(&data["tournament"]),
            rosters: IndexMap::new(),
            focus: Focus::load(settings),
            provider_phases: vec![],
            group_info: HashMap::new(),
            user_load: None,
            fetching: 0,
            path,
        };
        for (key, roster) in data["rosters"].as_object().into_iter().flatten() {
            if key == LOCAL || b.provider_phase(key).is_some() {
                b.rosters.insert(key.clone(), roster.items().into_iter().cloned().collect());
            }
        }
        if b.tournament.phases.is_empty() {
            b.new_phase(DOUBLE, None);
        }
        b.fix_channel_phases();
        b
    }

    pub fn save(&self) {
        let data = json!({"tournament": self.tournament.to_json(), "rosters": self.rosters});
        if let Err(e) = atomic_write(&self.path, &serde_json::to_vec(&data).unwrap()) {
            log::error!("Couldn't save {}: {e}", self.path.display());
        }
    }

    pub fn local(&mut self) -> &mut Vec<Value> {
        self.rosters
            .entry(LOCAL.into())
            .or_insert_with(|| vec![json!({"name": "", "players": []}); 8])
    }

    /// Phases built here share one player list, each start.gg phase group has its own.
    pub fn roster_key(phase: Option<&Phase>) -> String {
        phase
            .filter(|p| !p.provider_phase_group_id.is_null())
            .map_or(LOCAL.into(), |p| py_str(&p.provider_phase_group_id))
    }

    pub fn provider_phase(&self, id: &str) -> Option<&Phase> {
        self.tournament
            .phases
            .iter()
            .find(|p| !p.provider_phase_group_id.is_null() && py_str(&p.provider_phase_group_id) == id)
    }

    pub fn current_phase(&self) -> Option<&Phase> {
        self.focus.channels[&self.focus.current]
            .phase
            .as_deref()
            .and_then(|id| self.tournament.phase(id))
    }

    pub fn current_phase_mut(&mut self) -> Option<&mut Phase> {
        let id = self.focus.channels[&self.focus.current].phase.clone()?;
        self.tournament.phase_mut(&id)
    }

    /// A phase seeded with the local player list, shown on the current channel.
    pub fn new_phase(&mut self, kind: &str, name: Option<&str>) -> String {
        let count = self.local().len() as i64;
        let id = self.tournament.new_phase_id();
        let name = name.map_or_else(|| format!("Phase {}", self.tournament.phases.len() + 1), str::to_string);
        let mut phase = Phase::new(&id, &name, kind);
        phase.seed_sources = (1..=count).map(|p| json!({"type": "player", "player": p})).collect();
        phase.generate(self.tournament.seed_players(&phase));
        self.tournament.phases.push(phase);
        let current = self.focus.current.clone();
        self.focus.channels[&current].set_phase(&json!(id));
        id
    }

    /// Builds the current phase's bracket again from its options and seeds, keeping its round names.
    pub fn rebuild(&mut self) {
        let Some(id) = self.current_phase().map(|p| p.id.clone()) else {
            return;
        };
        let seeds = self.tournament.seed_players(self.tournament.phase(&id).unwrap());
        let phase = self.tournament.phase_mut(&id).unwrap();
        let names = phase.bracket.as_ref().map(|b| b.round_names.clone());
        phase.generate(seeds);
        if let (Some(b), Some(names)) = (phase.bracket.as_mut(), names) {
            b.round_names = names;
        }
    }

    pub fn remove_phase(&mut self, id: &str) {
        if let Some(group) = self
            .tournament
            .phase(id)
            .map(|p| p.provider_phase_group_id.clone())
            .filter(|g| !g.is_null())
        {
            self.rosters.shift_remove(&py_str(&group));
        }
        self.tournament.remove_phase(id);
        if self.tournament.phases.is_empty() {
            self.new_phase(DOUBLE, None);
        }
        self.fix_channel_phases();
    }

    /// Channels showing a phase that isn't there show the first one.
    pub fn fix_channel_phases(&mut self) {
        let first = self.tournament.phases.first().map(|p| json!(p.id)).unwrap_or_default();
        for c in self.focus.channels.values_mut() {
            if c.phase.as_deref().is_none_or(|id| self.tournament.phase(id).is_none()) {
                c.set_phase(&first);
            }
        }
    }

    /// {place: the name of the phase taking the phase's player going on in that place}
    fn progression_targets(&self, phase: &Phase) -> HashMap<usize, String> {
        let mut targets = HashMap::new();
        for other in &self.tournament.phases {
            for s in &other.seed_sources {
                if s["type"] == "result" && py_str(&s["phase"]) == phase.id && !other.name.is_empty() {
                    targets
                        .entry(crate::int(s.get("place")).max(0) as usize)
                        .or_insert(other.name.clone());
                }
            }
        }
        let names = &phase.provider_info["progressions"];
        if let (Some(names), Some(b)) = (names.as_object().filter(|n| !n.is_empty()), &phase.bracket) {
            for (place, m) in b.progression_matches().into_iter().enumerate() {
                if let Some(name) = m.provider_id.as_ref().and_then(|id| names.get(id)).filter(|n| n.truthy()) {
                    targets.entry(place + 1).or_insert(py_str(name));
                }
            }
        }
        targets
    }

    /// A start.gg phase group's bracket and entrants (Event::PhaseGroup). Loaded again, it keeps
    /// its round names. Returns false when it's left as it is.
    pub fn update_phase_group(&mut self, data: &Map<String, Value>) -> bool {
        let id = py_str(&data["phaseGroupId"]);
        let entrants: Vec<Value> = data
            .get("entrants")
            .map(|e| e.items().into_iter().cloned().collect())
            .unwrap_or_default();
        let sets: Vec<Value> = data
            .get("sets")
            .map(|s| s.items().into_iter().cloned().collect())
            .unwrap_or_default();
        if entrants.is_empty() || sets.is_empty() {
            log::warn!("Phase group fetch looks partial (no entrants or no sets); bracket left as is");
            return false;
        }
        let existing = self.provider_phase(&id);
        let mut info = existing.map_or(json!({}), |p| p.provider_info.clone());
        for (k, v) in self.group_info.get(&id).and_then(Value::as_object).into_iter().flatten() {
            info[k] = v.clone();
        }
        info["progressions"] = data.get("progressions").filter(|p| p.is_object()).cloned().unwrap_or(json!({}));
        let kind = info["bracketType"]
            .as_str()
            .map(str::to_string)
            .or(existing.map(|p| p.kind.clone()))
            .unwrap_or(DOUBLE.into());
        let ids: Vec<Value> = data
            .get("entrantIds")
            .map(|e| e.as_array().cloned().unwrap_or_default())
            .unwrap_or_default();
        let out = data.get("progressionsOut").and_then(Value::as_u64).unwrap_or(0) as usize;
        let mut bracket = match from_provider_sets(&kind, &sets, entrants.len(), &ids, out) {
            Ok(b) => b,
            Err(e) => {
                log::error!("Couldn't build the bracket from start.gg's sets: {e}");
                return false;
            }
        };
        if let Some(old) = existing.and_then(|p| p.bracket.as_ref()) {
            bracket.round_names = old.round_names.clone();
        }
        let phase_id = match existing.map(|p| p.id.clone()) {
            Some(pid) => pid,
            None => {
                let name: Vec<String> = [&info["phase"], &info["group"]]
                    .iter()
                    .filter(|n| n.truthy())
                    .map(|n| py_str(n))
                    .collect();
                let pid = self.tournament.new_phase_id();
                let mut phase = Phase::new(
                    &pid,
                    &if name.is_empty() { "start.gg".into() } else { name.join(" - ") },
                    &bracket.kind,
                );
                phase.provider_phase_group_id = json!(id);
                self.tournament.phases.push(phase);
                pid
            }
        };
        self.rosters.insert(id.clone(), entrants.clone());
        let phase = self.tournament.phase_mut(&phase_id).unwrap();
        phase.kind = bracket.kind.clone();
        phase.bracket = Some(bracket);
        phase.provider_info = info;
        phase.seed_sources = (1..=entrants.len()).map(|p| json!({"type": "player", "player": p})).collect();
        if self.user_load.as_deref() == Some(id.as_str()) {
            self.user_load = None;
            let current = self.focus.current.clone();
            self.focus.channels[&current].set_phase(&json!(phase_id));
        }
        true
    }

    /// New results of a phase group (Event::PhaseGroupSets). False when its sets changed since it
    /// was loaded: it has to be loaded again.
    pub fn apply_sets_update(&mut self, id: &str, data: &Map<String, Value>) -> bool {
        let sets: Vec<Value> = data
            .get("sets")
            .map(|s| s.items().into_iter().cloned().collect())
            .unwrap_or_default();
        let Some(pid) = self.provider_phase(id).map(|p| p.id.clone()) else {
            return true;
        };
        let Some(b) = self.tournament.phase_mut(&pid).and_then(|p| p.bracket.as_mut()) else {
            return true;
        };
        if sets.is_empty() {
            log::warn!("Got no sets for the phase group; bracket left as is");
            return true;
        }
        bracket::apply_provider_update(b, &sets)
    }
}

fn channel_export(
    b: &Brackets,
    phase: Option<&Phase>,
    limit: Option<i64>,
    projected: bool,
    cache: &mut HashMap<(String, Option<i64>, bool), (Value, Value)>,
    hub: &Hub,
) -> Value {
    let Some(phase) = phase else {
        return json!({"bracket": {}, "phase": "", "phaseGroup": "", "phaseId": null, "playersPath": roster_path(""), "placement": null});
    };
    let path = roster_path(&Brackets::roster_key(Some(phase)));
    let key = (phase.id.clone(), limit, projected);
    if !cache.contains_key(&key) {
        let bracket = phase.bracket.clone().map_or(json!({}), |mut br: Bracket| {
            bracket_export::export(
                &mut br,
                &phase.name,
                limit,
                &path,
                &b.progression_targets(phase),
                projected,
                &hub.ctx.state,
            )
        });
        let placement = bracket_export::place(&bracket);
        cache.insert(key.clone(), (bracket, placement));
    }
    let provider = !phase.provider_phase_group_id.is_null();
    let info = &phase.provider_info;
    let (name, group) = if provider {
        (py_str(info["phase"].or(&json!(phase.name))), py_str(info["group"].or(&json!(""))))
    } else {
        (phase.name.clone(), String::new())
    };
    json!({"bracket": cache[&key].0, "phase": name, "phaseGroup": group, "phaseId": phase.id, "playersPath": path, "placement": cache[&key].1})
}

impl Hub {
    /// Exports a player list as bracket.rosters.<key>.slot.<n>, like the bracket widget's.
    pub fn export_roster(&self, key: &str, roster: &[Value]) {
        let ctx = &self.ctx;
        let path = roster_path(key);
        let chars = ctx
            .state
            .get("game.defaults.characters_per_player")
            .and_then(|c| c.as_u64())
            .unwrap_or(1)
            .max(1) as usize;
        ctx.state.unset(&path);
        ctx.state.set(&path, json!({"slot": {}}));
        for (i, team) in roster.iter().enumerate() {
            let slot = format!("{path}.slot.{}", i + 1);
            ctx.state.set(&format!("{slot}.name"), team["name"].or(&json!("")).clone());
            for k in ["wins", "losses", "winPercentage"] {
                ctx.state
                    .set(&format!("{slot}.{}", if k == "losses" { "loses" } else { k }), team[k].clone());
            }
            for (j, d) in team["players"].items().into_iter().enumerate() {
                let mut pl = Player {
                    picks: vec![Pick::default(); chars],
                    ..Default::default()
                };
                fill_player(&mut pl, d);
                if d["mains"].truthy() {
                    merge_mains(ctx, &mut pl.picks, &d["mains"]);
                }
                export_player_at(ctx, &format!("{slot}.player.{}", j + 1), &pl, false);
            }
        }
    }

    pub fn export_rosters(&self) {
        let rosters = self.brackets.lock().rosters.clone();
        for (key, roster) in &rosters {
            self.export_roster(key, roster);
        }
    }

    /// Everything the layouts get of the brackets (ExportBracketState), then the focus.
    pub fn export_brackets(&self) {
        let mut guard = self.brackets.lock();
        let b = &mut *guard;
        let state = &self.ctx.state;
        let main = b.focus.channels[MAIN_CHANNEL].phase.clone();
        let phases: Vec<Value> = b
            .tournament
            .phases
            .iter()
            .map(|p| {
                let provider = !p.provider_phase_group_id.is_null();
                json!({"id": p.id, "name": p.name, "type": p.kind, "source": if provider { "startgg" } else { "local" },
                       "phaseGroupId": p.provider_phase_group_id, "channels": b.focus.channels_on(&p.id), "current": main.as_deref() == Some(p.id.as_str())})
            })
            .collect();
        state.set("bracket.phases", phases);
        let mut cache = HashMap::new();
        let channels: Map<String, Value> = b
            .focus
            .channels
            .iter()
            .map(|(n, c)| {
                (
                    n.clone(),
                    channel_export(
                        b,
                        c.phase.as_deref().and_then(|id| b.tournament.phase(id)),
                        c.limit,
                        c.projected,
                        &mut cache,
                        self,
                    ),
                )
            })
            .collect();
        let m = &channels[MAIN_CHANNEL];
        state.set("bracket.bracket", m["bracket"].clone());
        state.set("bracket.phase", m["phase"].clone());
        state.set("bracket.phaseGroup", m["phaseGroup"].clone());
        let players = state.get(&py_str(&m["playersPath"])).unwrap_or(json!({}));
        if state.get("bracket.players") != Some(players.clone()) {
            state.set("bracket.players", players);
        }
        state.unset("bracket.channels");
        state.set("bracket.channels", channels);
        b.focus.refresh(state, false);
    }

    /// Runs a change to the brackets, then works the seeds out again, saves and exports.
    pub fn brackets_do<T>(&self, f: impl FnOnce(&mut Brackets) -> T) -> T {
        let result = {
            let mut b = self.brackets.lock();
            let r = f(&mut b);
            b.tournament.resolve();
            b.fix_channel_phases();
            b.save();
            b.focus.save(&self.ctx.settings);
            r
        };
        self.export_brackets();
        result
    }

    /// Tournament events the brackets use: start.gg's phases, a phase group, new results.
    pub fn bracket_event(&self, e: &Event) {
        match e {
            Event::Phases(phases) => self.brackets.lock().provider_phases = phases.clone(),
            Event::PhaseGroup(data) if !data.is_empty() => {
                if self.brackets_do(|b| b.update_phase_group(data)) {
                    let key = py_str(&data["phaseGroupId"]);
                    let roster = self.brackets.lock().rosters.get(&key).cloned().unwrap_or_default();
                    self.export_roster(&key, &roster);
                    self.export_brackets();
                }
            }
            Event::PhaseGroupSets { id, data } if !self.brackets_do(|b| b.apply_sets_update(&id.id_str(), data)) => {
                log::info!("The phase group's sets changed since it was loaded; reloading it");
                if let Some(m) = &self.manager {
                    m.get_tournament_phase_group(id.clone());
                }
            }
            _ => {}
        }
    }

    /// Loads a start.gg phase group (of `phase`, from start.gg's phases) and shows it on the current channel.
    pub fn load_phase_group(&self, phase: &Value, group: &Value) {
        let Some(m) = &self.manager else { return };
        let id = group["id"].id_str();
        {
            let mut b = self.brackets.lock();
            let several = phase["groups"].items().len() > 1;
            let info = json!({"phase": phase["name"].or(&json!("")), "group": if several { group["name"].or(&json!("")).clone() } else { json!("") }, "bracketType": group["bracketType"]});
            b.group_info.insert(id.clone(), info);
            b.user_load = Some(id);
        }
        m.get_tournament_phase_group(group["id"].clone());
    }

    /// Fetches the results of every phase group loaded (RefreshSets).
    pub fn refresh_bracket_sets(&self) -> &'static str {
        let Some(m) = &self.manager else { return "NO_PHASE_GROUP" };
        let ids: Vec<Value> = {
            let mut b = self.brackets.lock();
            if b.fetching > 0 {
                return "ALREADY_UPDATING";
            }
            let ids: Vec<Value> = b
                .tournament
                .phases
                .iter()
                .map(|p| p.provider_phase_group_id.clone())
                .filter(|g| !g.is_null())
                .collect();
            b.fetching = ids.len();
            ids
        };
        if ids.is_empty() {
            return "NO_PHASE_GROUP";
        }
        for id in ids {
            let me = self.me.clone();
            m.get_tournament_phase_group_sets(id, move || {
                if let Some(hub) = me.upgrade() {
                    let mut b = hub.brackets.lock();
                    b.fetching = b.fetching.saturating_sub(1);
                }
            });
        }
        "OK"
    }

    /// The main channel's start.gg phase (by its names in bracket.phase and bracket.phaseGroup), loaded again.
    pub(super) fn update_bracket(&self) -> Res {
        let Some(m) = &self.manager else {
            return not_available("NO_PHASE_GROUP", 200);
        };
        let state = &self.ctx.state;
        let (phase_name, group_name) = (
            py_str(&state.get("bracket.phase").unwrap_or_default()),
            py_str(&state.get("bracket.phaseGroup").unwrap_or_default()),
        );
        let phases = m
            .provider()
            .map(|p| p.get_tournament_phases())
            .transpose()
            .map_err(|e| lightspeed_server::ActionError::new(e.message, 500))?
            .unwrap_or_default();
        let picked = if phase_name.is_empty() || phase_name == "None" {
            phases
                .first()
                .map(|p| (p.clone(), p["groups"].items().first().cloned().cloned().unwrap_or_default()))
        } else {
            phases.iter().find(|p| py_str(&p["name"]) == phase_name).and_then(|p| {
                let groups = p["groups"].items();
                let g = if groups.len() == 1 {
                    groups.first().copied()
                } else {
                    groups.into_iter().find(|g| py_str(&g["name"]) == group_name)
                };
                g.map(|g| (p.clone(), g.clone()))
            })
        };
        match picked {
            Some((p, g)) if !g.is_null() => {
                let id = g["id"].id_str();
                self.load_phase_group(&p, &g);
                // Not a load from the window: the channel stays on what it shows
                let mut b = self.brackets.lock();
                if b.user_load.as_deref() == Some(id.as_str()) {
                    b.user_load = None;
                }
                Ok(Reply::ok())
            }
            _ => Ok(Reply::from(Value::from("NO_PHASE_GROUP"))),
        }
    }

    /// Ticks the focus tours, follows and the bracket's auto update, every second.
    pub(super) fn bracket_tick(&self, last_update: &mut f64) {
        let s = &self.ctx.settings;
        let interval = s
            .get_f64("general.bracket_auto_update_interval", AUTO_UPDATE_DEFAULT_SECS)
            .max(AUTO_UPDATE_MIN_SECS);
        if s.get_bool("general.bracket_auto_update") && crate::queue::now() - *last_update >= interval {
            *last_update = crate::queue::now();
            self.refresh_bracket_sets();
        }
        let mut b = self.brackets.lock();
        for c in b
            .focus
            .channels
            .values_mut()
            .filter(|c| matches!(c.mode(), MODE_TOUR | MODE_FOLLOW))
        {
            c.refresh(&self.ctx.state, false);
        }
    }

    /// bracket_focus and bracket_focus_set.
    pub(super) fn focus_action(&self, name: &str, request: Value, channel: Value) -> Res {
        let channel = [&channel, &request["channel"]]
            .into_iter()
            .find(|c| c.truthy())
            .map_or(MAIN_CHANNEL.into(), py_str);
        let Some(key) = self.brackets.lock().focus.key(Some(&channel)) else {
            return not_available("NO_CHANNEL", 404);
        };
        let state = &self.ctx.state;
        if name == "bracket_focus_set" {
            let request = if request.is_object() { request } else { json!({}) };
            let o = request.as_object().unwrap();
            if o.contains_key("phase") {
                let phases = state.get("bracket.phases").unwrap_or_default();
                if !phases.items().iter().any(|p| py_str(&p["id"]) == py_str(&request["phase"])) {
                    return not_available("NO_PHASE", 404);
                }
                self.brackets_do(|b| b.focus.channels[&key].set_phase(&request["phase"]));
            } else if o.contains_key("projected") {
                let on = &request["projected"];
                self.brackets_do(|b| {
                    let c = &mut b.focus.channels[&key];
                    c.projected = if on.is_null() || on == "" || on == "toggle" {
                        !c.projected
                    } else {
                        matches!(py_str(on).to_lowercase().as_str(), "1" | "true" | "on")
                    };
                });
            } else if o.contains_key("move") {
                let step = match &request["move"] {
                    Value::Number(n) => n.as_f64().map(|f| f as i64),
                    Value::String(s) => s.trim().parse::<i64>().ok(),
                    Value::Bool(b) => Some(*b as i64),
                    _ => None,
                };
                let Some(step) = step else {
                    return not_available("BAD_MOVE", 400);
                };
                self.focus_do(&key, |c| c.move_round(if step >= 0 { 1 } else { -1 }, state));
            } else {
                self.focus_do(&key, |c| c.set(&request));
            }
        }
        Ok(self.brackets.lock().focus.state(&key, state).into())
    }

    /// Changes a channel's focus, then saves the channels and sends the focus.
    pub fn focus_do(&self, channel: &str, f: impl FnOnce(&mut crate::focus::Channel)) {
        let mut b = self.brackets.lock();
        if let Some(c) = b.focus.channels.get_mut(channel) {
            f(c);
            if c.mode() == MODE_TOUR {
                self.ctx.settings.set("bracket_focus_tour_interval", json!(c.interval()));
            }
            c.refresh(&self.ctx.state, false);
        }
        b.focus.save(&self.ctx.settings);
    }
}
