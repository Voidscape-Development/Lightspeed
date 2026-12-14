//! The app's scoreboards and stage strikes, and the web server's actions over them (WebServerActions).

mod brackets;
mod dashboard;
mod report;
mod stats;
mod tracking;

use crate::battle::TeamBattle;
use crate::comms::Commentary;
use crate::display::Display;
use crate::queue::{self, AFTER_SET_ASK, AFTER_SET_LOAD_NEXT, Entry, QueueState, SOURCE_CUSTOM, StreamQueue};
use crate::report::{Event, Reporter};
use crate::scoreboard::Scoreboard;
use crate::strike::{Picks, Ruleset, StageStrike};
pub use brackets::Brackets;
pub use dashboard::HubEnv;
use lightspeed_core::json::{ValueExt, py_str};
use lightspeed_server::actions::Action;
use lightspeed_server::{ActionError, Host, Reply};
use lightspeed_startgg::client::Client;
use lightspeed_startgg::lookup::{self, LookupError, Parsed};
use lightspeed_tournament::{AppContext, Manager};
use parking_lot::Mutex;
use serde_json::{Map, Value, json};
use std::sync::mpsc::Receiver;
use std::sync::{Arc, OnceLock, Weak};
pub use tracking::Tracking;

pub struct Board {
    pub sb: Scoreboard,
    pub strike: StageStrike,
    /// The set loaded on it, None without one
    pub set_id: Option<Value>,
    /// Sets seen finished on it, so each is reported once
    pub finished: Vec<Value>,
    /// The players and seeds the stats were fetched for
    pub stats_seen: stats::Seen,
    /// The tab's name, "" for "Scoreboard <n>"
    pub name: String,
    /// The set, stream or station it follows
    pub track: Tracking,
    /// Whether it strikes with a ruleset of its own, not the shared one
    pub own_ruleset: bool,
}

/// Gives a scoreboard its ruleset; its striking restarts only if the rules changed.
fn strike_with(b: &mut Board, ruleset: Ruleset) {
    let same = Ruleset {
        name: b.strike.ruleset.name.clone(),
        videogame: b.strike.ruleset.videogame.clone(),
        ..ruleset.clone()
    } == b.strike.ruleset;
    if same {
        b.strike.ruleset = ruleset;
    } else {
        b.strike.set_ruleset(ruleset);
    }
}

impl Board {
    pub fn label(&self, n: usize) -> String {
        if self.name.is_empty() {
            format!("Scoreboard {n}")
        } else {
            self.name.clone()
        }
    }
}

pub struct Hub {
    me: Weak<Hub>,
    pub ctx: Arc<AppContext>,
    pub manager: Option<Arc<Manager>>,
    pub boards: Mutex<Vec<Board>>,
    /// The ruleset every scoreboard strikes with
    pub ruleset: Mutex<Ruleset>,
    pub display: Mutex<Display>,
    pub battle: Mutex<TeamBattle>,
    pub comms: Mutex<Commentary>,
    pub queue: Mutex<QueueState>,
    pub brackets: Mutex<Brackets>,
    /// Sends the scoreboards' games to start.gg
    pub reporter: Arc<Reporter>,
    /// The web reporting pages' sets, results and log
    pub reporting: crate::reporting::Reporting,
    pins: dashboard::Pins,
    pub info: Mutex<crate::info::TournamentInfo>,
    /// When the completed sets were last pulled
    pub last_pull: Mutex<f64>,
    pub players: Mutex<crate::player_list::PlayerList>,
    /// Tells the web clients what's shown, after a display change
    pub on_display: OnceLock<Box<dyn Fn(Value) + Send + Sync>>,
    /// Opens the window's set list for a scoreboard (open_sets)
    pub on_open_sets: OnceLock<Box<dyn Fn(i64) + Send + Sync>>,
}

type Res = Result<Reply, ActionError>;

fn team_number(v: &Value) -> Option<u8> {
    match py_str(v).trim() {
        "1" => Some(1),
        "2" => Some(2),
        _ => None,
    }
}

fn int(v: &Value) -> i64 {
    crate::int(Some(v))
}

fn not_available(what: &str, status: u16) -> Res {
    Ok(Reply::status(what, status))
}

impl Hub {
    pub fn new(ctx: Arc<AppContext>, manager: Option<Arc<Manager>>) -> Arc<Self> {
        let reporter = Reporter::new(Box::new(crate::report::send), crate::report::RETRY_DELAYS.to_vec());
        Self::with_reporter(ctx, manager, reporter)
    }

    /// A hub sending to start.gg with `reporter` (tests fake start.gg with it).
    pub fn with_reporter(
        ctx: Arc<AppContext>,
        manager: Option<Arc<Manager>>,
        (reporter, events): (Arc<Reporter>, Receiver<Event>),
    ) -> Arc<Self> {
        use crate::reporting::{Reporting, StartGGFetcher, Store};
        let path = ctx
            .settings
            .path()
            .parent()
            .map(|p| p.join("web_reporting.json"))
            .unwrap_or_default();
        let clock: crate::reporting::Clock = Arc::new(queue::now);
        let env = Box::new(HubEnv {
            ctx: ctx.clone(),
            manager: manager.clone(),
        });
        let fetcher = Box::new(StartGGFetcher(Client::default()));
        let reporting = Reporting::new(Store::new(path, clock.clone()), env, fetcher, Box::new(crate::report::send), clock);
        let hub = Arc::new_cyclic(|me| Hub {
            me: me.clone(),
            boards: Mutex::default(),
            ruleset: Mutex::default(),
            display: Mutex::new(Display::new(ctx.games.path("layout"), ctx.settings.clone())),
            battle: Mutex::new(TeamBattle::new(ctx.clone())),
            comms: Mutex::new(Commentary::new(ctx.clone(), manager.clone())),
            queue: Mutex::new(QueueState {
                model: StreamQueue::from_json(&ctx.settings.get("stream_queue").unwrap_or_default()),
                ..Default::default()
            }),
            brackets: Mutex::new(Brackets::load(&ctx.settings)),
            on_display: OnceLock::new(),
            on_open_sets: OnceLock::new(),
            reporter,
            reporting,
            pins: Default::default(),
            last_pull: Mutex::new(queue::now()),
            info: Mutex::new(crate::info::TournamentInfo::new(ctx.clone())),
            players: Mutex::new(crate::player_list::PlayerList::new(ctx.clone(), manager.clone())),
            ctx,
            manager,
        });
        hub.follow_reporter(events);
        hub.export_rosters();
        hub.export_brackets();
        hub
    }

    /// Follows the tournament manager's events.
    pub fn tournament_event(&self, e: &lightspeed_tournament::Event) {
        if let lightspeed_tournament::Event::TournamentData(data) = e {
            self.info.lock().update(data);
        }
        self.bracket_event(e);
    }

    /// A game loaded: the player list takes its players per team and characters per player.
    fn game_tick(&self, last: &mut Option<String>) {
        let game = self.ctx.game_codename().unwrap_or_default();
        if last.as_ref() != Some(&game) {
            *last = Some(game);
            let size = |k: &str| {
                self.ctx
                    .state
                    .get(&format!("game.defaults.{k}"))
                    .and_then(|v| v.as_u64())
                    .unwrap_or(1) as usize
            };
            let mut l = self.players.lock();
            l.set_players(size("players_per_team"));
            l.set_characters(size("characters_per_player"));
        }
    }

    /// Fills the player list from the event's standings, as many as it has slots. False without a tournament.
    pub fn load_standings(&self) -> bool {
        let Some(m) = self.manager.as_ref().filter(|m| m.provider().is_some()) else {
            return false;
        };
        let count = self.players.lock().slots.len();
        self.players.lock().loading = Some((0, count));
        let (a, b) = (self.me.clone(), self.me.clone());
        let progress = move |done, total| {
            if let Some(h) = a.upgrade() {
                h.players.lock().loading = Some((done, total));
            }
        };
        m.get_standings(count as u64, progress, move |data| {
            if let Some(h) = b.upgrade() {
                let mut l = h.players.lock();
                l.loading = None;
                l.load_standings(&data.unwrap_or_default());
            }
        });
        true
    }

    /// The player list's results as text.
    pub fn results_text(&self, options: &Map<String, Value>, link: &str) -> String {
        let data: Value = serde_json::from_slice(&self.ctx.state.program_state_json()).unwrap_or_default();
        crate::alt_text::generate(&data["state"], options, link)
    }

    /// Runs a display change, then exports what's shown and tells the clients.
    pub fn display_do<T>(&self, f: impl FnOnce(&mut Display) -> T) -> T {
        let mut d = self.display.lock();
        let result = f(&mut d);
        self.ctx.state.set("display", d.state());
        if let Some(emit) = self.on_display.get() {
            emit(d.action("all", "", None).0);
        }
        result
    }

    /// The game's stages, as the ruleset refers to them.
    pub fn stages(&self) -> Vec<Value> {
        self.ctx.games.stage_items().into_iter().map(|s| s.data).collect()
    }

    pub fn add_scoreboard(&self) -> usize {
        let mut boards = self.boards.lock();
        let n = boards.len() as i64 + 1;
        let mut strike = StageStrike::new(n, self.ctx.state.clone());
        strike.set_ruleset(self.ruleset.lock().clone());
        let mut sb = Scoreboard::new(n, self.ctx.clone(), self.manager.clone());
        sb.games.reporter = Some(self.reporter.clone());
        boards.push(Board {
            sb,
            strike,
            set_id: None,
            finished: vec![],
            stats_seen: Default::default(),
            name: String::new(),
            track: Default::default(),
            own_ruleset: false,
        });
        drop(boards);
        self.export_ruleset();
        n as usize
    }

    pub fn remove_scoreboard(&self) {
        let mut boards = self.boards.lock();
        if boards.len() > 1 {
            let n = boards.len();
            boards.pop();
            self.ctx.state.unset(&format!("score.{n}"));
            drop(boards);
            let mut q = self.queue.lock();
            q.model
                .streams
                .iter_mut()
                .filter(|s| s.scoreboard == Some(n as i64))
                .for_each(|s| s.scoreboard = None);
            drop(q);
            self.queue_changed(true);
        }
    }

    /// Sets the shared ruleset, for the scoreboards without one of their own.
    pub fn set_ruleset(&self, ruleset: Ruleset) {
        *self.ruleset.lock() = ruleset.clone();
        for b in self.boards.lock().iter_mut().filter(|b| !b.own_ruleset) {
            strike_with(b, ruleset.clone());
        }
        self.export_ruleset();
    }

    /// The ruleset scoreboard `n` strikes with: its own, else (and for 0) the shared one.
    pub fn ruleset_for(&self, n: i64) -> Ruleset {
        let own = self
            .boards
            .lock()
            .get((n - 1).max(0) as usize)
            .filter(|b| n > 0 && b.own_ruleset)
            .map(|b| b.strike.ruleset.clone());
        own.unwrap_or_else(|| self.ruleset.lock().clone())
    }

    /// Gives scoreboard `n` a ruleset of its own (a copy of the shared one), or takes it back.
    pub fn set_own_ruleset(&self, n: i64, own: bool) {
        let shared = self.ruleset.lock().clone();
        if let Some(b) = self.boards.lock().get_mut((n - 1).max(0) as usize).filter(|_| n > 0) {
            b.own_ruleset = own;
            strike_with(b, shared);
        }
        self.export_ruleset();
    }

    /// Changes the ruleset of scoreboard `n` if it has its own, else (and for 0) the shared one.
    pub fn edit_ruleset(&self, n: i64, f: impl FnOnce(&mut Ruleset)) {
        let mut ruleset = self.ruleset_for(n);
        f(&mut ruleset);
        // (the lock is let go before the shared ruleset is set, which takes it again)
        let own = self
            .boards
            .lock()
            .get((n - 1).max(0) as usize)
            .is_some_and(|b| n > 0 && b.own_ruleset);
        if !own {
            return self.set_ruleset(ruleset);
        }
        strike_with(&mut self.boards.lock()[n as usize - 1], ruleset);
        self.export_ruleset();
    }

    fn export_ruleset(&self) {
        let stages = self.stages();
        self.ctx.state.set("score.ruleset", self.ruleset.lock().to_json(&stages, false));
        for b in self.boards.lock().iter() {
            self.ctx.state.set(&b.sb.key("ruleset"), b.strike.ruleset.to_json(&stages, false));
        }
    }

    /// Runs `f` on a scoreboard (by number, from 1).
    pub fn with<T>(&self, n: i64, f: impl FnOnce(&mut Board) -> T) -> Result<T, ActionError> {
        let mut boards = self.boards.lock();
        let b = boards
            .get_mut((n - 1) as usize)
            .ok_or_else(|| ActionError::new(format!("Scoreboard {n} not found"), 404))?;
        Ok(f(b))
    }

    // ---------------------------------------------------- stream queue

    /// Saves the queue (when edited by hand) and exports it.
    pub fn queue_changed(&self, save: bool) {
        if save {
            self.ctx.settings.set("stream_queue", self.queue.lock().model.to_json());
        }
        self.export_queue();
    }

    pub fn export_queue(&self) {
        let q = self.queue.lock();
        let on_stream: Vec<(String, Value)> = q
            .model
            .streams
            .iter()
            .filter_map(|s| {
                let id = self.ctx.state.get(&format!("score.{}.set_id", s.scoreboard?))?;
                (!id.is_null()).then(|| (s.name.clone(), id))
            })
            .collect();
        let mut data = q.model.export(&on_stream, &q.durations, queue::now());
        data["currentStream"] = self.ctx.settings.get("twitch_username").unwrap_or_default();
        // The last update failed: the queues are the last ones loaded
        data["stale"] = q.last_error.is_some().into();
        self.ctx.state.set("stream_queue", data);
    }

    /// Fetches start.gg's queues, the sets added by hand and, now and then, how long sets take.
    /// A failed update keeps the queues as they were.
    pub fn refresh_queue(&self) {
        let Some(manager) = &self.manager else { return };
        let (ids, durations_due) = {
            let mut q = self.queue.lock();
            q.updating = true;
            (q.model.added_set_ids(), queue::now() - q.durations_updated >= 120.)
        };
        let (me, done) = (self.me.clone(), self.me.clone());
        let work = move |job: &lightspeed_tournament::Job| {
            let queues = job.provider.get_stream_queue()?;
            let durations = durations_due.then(|| job.provider.get_set_durations(40).ok()).flatten();
            let added: Map<String, Value> = ids
                .into_iter()
                .filter_map(|id| {
                    job.provider
                        .get_future_match(&id.clone().into())
                        .ok()
                        .filter(|d| !d.is_empty())
                        .map(|d| (id, d.into()))
                })
                .collect();
            Ok((Value::from(queues), durations, Value::from(added)))
        };
        let started = manager.run(Some("stream_queue".into()), None, work, move |_, result| {
            let Some(hub) = me.upgrade() else { return };
            let mut q = hub.queue.lock();
            q.updating = false;
            match result {
                Some(Ok((queues, durations, added))) => {
                    q.last_error = None;
                    q.model.set_provider_queues(&queues);
                    q.model.set_added_set_data(&added);
                    if let Some(d) = durations {
                        q.durations = queue::durations(&d);
                        q.durations_updated = queue::now();
                    }
                }
                Some(Err(e)) => {
                    log::error!("Stream queue not updated: {}", e.message);
                    q.last_error = Some(e.message);
                }
                None => {}
            }
            drop(q);
            hub.export_queue();
        });
        if !started && let Some(hub) = done.upgrade() {
            hub.queue.lock().updating = false;
        }
    }

    /// Every second: refreshes the queue every `stream_queue_options.interval` seconds (15) while
    /// auto refresh is on, and runs the bracket's auto update and focus tours.
    pub fn start_timers(&self) {
        let me = self.me.clone();
        std::thread::spawn(move || {
            let (mut last, mut bracket, mut game) = (0., queue::now(), None);
            while let Some(hub) = me.upgrade() {
                hub.game_tick(&mut game);
                hub.bracket_tick(&mut bracket);
                hub.tracking_tick();
                hub.stats_tick();
                hub.report_tick();
                crate::media::refresh(&hub.ctx, false);
                let s = &hub.ctx.settings;
                let interval = s.get("stream_queue_options.interval").and_then(|v| v.as_f64()).unwrap_or(15.);
                let auto = s.get("stream_queue_options.auto_refresh") != Some(false.into());
                if auto && queue::now() - last >= interval && hub.manager.as_ref().is_some_and(|m| m.provider().is_some()) {
                    last = queue::now();
                    hub.refresh_queue();
                }
                drop(hub);
                std::thread::sleep(std::time::Duration::from_secs(1));
            }
        });
    }

    /// Loads a queue entry on a scoreboard: a start.gg set, or only the names of one typed in.
    pub fn load_entry(&self, entry: &Entry, n: i64) {
        let id = &entry.set["id"];
        if !id.is_null() && entry.source != SOURCE_CUSTOM {
            self.load_set(n, id.clone(), false);
            return;
        }
        let _ = self.with(n, |b| {
            b.sb.clear_all(false);
            b.sb.clear_score();
            b.clear_set();
            for t in 0..2 {
                let players = entry.set["team"][(t + 1).to_string()]["player"]
                    .as_object()
                    .cloned()
                    .unwrap_or_default();
                for (p, player) in players.values().enumerate() {
                    b.sb.change_set_data(
                        &json!({"team": t + 1, "player": p + 1, "data": {"gamerTag": player["name"].as_str().unwrap_or("")}}),
                    );
                }
            }
            if entry.set["match"].truthy() {
                b.sb.change_set_data(&json!({"round_name": entry.set["match"]}));
            }
        });
        self.export_queue();
    }

    /// Loads the stream's next set on its scoreboard; with `ask`, waits for the window to confirm.
    pub fn load_next(&self, stream: &str, ask: bool) {
        let mut q = self.queue.lock();
        let Some(n) = q.model.stream(stream).and_then(|s| s.scoreboard) else {
            return;
        };
        let current = self.ctx.state.get(&format!("score.{n}.set_id"));
        let Some(entry) = q.model.next_entry(stream, current.as_ref().filter(|c| !c.is_null())) else {
            return;
        };
        if ask {
            q.ask = Some(stream.into());
            drop(q);
            // The window shows the question when the state changes
            self.export_queue();
            return;
        }
        q.ask = None;
        drop(q);
        self.load_entry(&entry, n);
    }

    /// The set on a scoreboard is over: it leaves the queues, and the stream moves on.
    pub fn set_over(&self, n: i64, id: &Value) {
        let (stream, after) = {
            let mut q = self.queue.lock();
            q.model.set_finished(id);
            (q.model.stream_of_scoreboard(n).map(|s| s.name.clone()), q.model.after_set.clone())
        };
        self.queue_changed(true);
        match (stream, after.as_str()) {
            (Some(s), AFTER_SET_LOAD_NEXT) => self.load_next(&s, false),
            (Some(s), AFTER_SET_ASK) => self.load_next(&s, true),
            _ => {}
        }
    }

    fn update_score(&self, b: &mut Board) {
        b.sync_stages();
        if self.ctx.settings.get("general.control_score_from_stage_strike") != Some(false.into()) {
            let won = &b.strike.current().won;
            b.sb.change_set_data(&json!({"team1score": won[0].len(), "team2score": won[1].len()}));
        }
    }

    /// Character keys for codenames in mains, which pages may send instead.
    fn resolve_mains(&self, mains: &Value) -> Value {
        let characters = self.ctx.games.loaded().characters.clone();
        let resolve = |list: &Value| -> Value {
            list.as_array()
                .map(|l| {
                    l.iter()
                        .map(|e| {
                            let mut e = e.clone();
                            if let Some(name) = e.get(0).and_then(Value::as_str)
                                && let Some((key, _)) = characters
                                    .iter()
                                    .find(|(_, c)| c.get("codename").and_then(Value::as_str) == Some(name))
                            {
                                e[0] = key.clone().into();
                            }
                            e
                        })
                        .collect::<Vec<_>>()
                        .into()
                })
                .unwrap_or(list.clone())
        };
        match mains {
            Value::Object(m) => m.iter().map(|(k, v)| (k.clone(), resolve(v))).collect::<Map<_, _>>().into(),
            v => resolve(v),
        }
    }

    fn set_team_data(&self, b: &mut Board, team: i64, player: i64, mut data: Value) {
        if !data["mains"].is_null() {
            data["mains"] = self.resolve_mains(&data["mains"]);
        }
        b.sb.change_set_data(&json!({"team": team, "player": player, "data": data}));
    }

    fn apply_characters(&self, b: &mut Board, ready: Option<Picks>) {
        let Some(ready) = ready else { return };
        let game = self.ctx.game_codename().unwrap_or_default();
        for (t, players) in ready {
            for (p, characters) in players.as_object().cloned().unwrap_or_default() {
                let picks: Vec<Value> = characters
                    .as_array()
                    .cloned()
                    .unwrap_or_default()
                    .into_iter()
                    .filter(|c| c.truthy())
                    .collect();
                self.set_team_data(b, t as i64, p.parse().unwrap_or(0), json!({"mains": { game.clone(): picks }}));
            }
        }
        b.strike.export();
    }

    /// What a stage strike page needs: the ruleset, the teams and the strike state.
    fn ruleset_page(&self, n: Value) -> Res {
        let mut data = json!({"basedir": std::env::current_dir().unwrap_or_default().display().to_string()});
        let count = self.boards.lock().len() as i64;
        if count < 1 {
            data["ruleset"] = self.ctx.state.get("score.ruleset").unwrap_or(json!({}));
            return Ok(data.into());
        }
        let n = int(&n).clamp(1, count);
        let state = |k: &str| self.ctx.state.get(&format!("score.{n}.{k}")).unwrap_or(Value::Null);
        data["scoreboard"] = n.into();
        data["scoreboards"] = (1..=count)
            .map(|i| json!({"number": i, "name": format!("Scoreboard {i}")}))
            .collect();
        data["ruleset"] = state("ruleset")
            .or(&self.ctx.state.get("score.ruleset").unwrap_or(json!({})))
            .clone();
        data["game"] = self.ctx.state.get("game.codename").unwrap_or(Value::Null);
        data["ask_characters"] = self.ctx.settings.get("general.stage_strike_ask_characters").unwrap_or(true.into());
        self.with(n, |b| {
            data["characters_per_player"] = b.sb.characters.into();
            data["players_per_team"] = b.sb.teams[0].players.len().into();
            let teams = if b.sb.swapped { [2, 1] } else { [1, 2] };
            data["teams"] = json!([null, null]);
            for (i, t) in teams.into_iter().enumerate() {
                let team = state(&format!("team.{}", i + 1));
                let players = team["player"].as_object().cloned().unwrap_or_default();
                let mut keys: Vec<_> = players.keys().cloned().collect();
                keys.sort_by_key(|k| k.parse::<i64>().unwrap_or(0));
                let name = team["teamName"].text().to_string();
                let names: Vec<&str> = keys.iter().map(|k| players[k]["name"].text()).filter(|n| !n.is_empty()).collect();
                data[format!("p{t}")] = if name.is_empty() { names.join(" / ") } else { name.clone() }.into();
                data[format!("p{t}_country")] = players.get("1").map_or(Value::Null, |p| p["country"]["code"].clone());
                let list: Vec<Value> = keys
                    .iter()
                    .map(|k| {
                        let p = &players[k];
                        let chars = p["character"].as_object().cloned().unwrap_or_default();
                        let mut ck: Vec<_> = chars.keys().cloned().collect();
                        ck.sort_by_key(|k| k.parse::<i64>().unwrap_or(0));
                        let characters: Vec<Value> = ck
                            .iter()
                            .map(|c| {
                                let c = &chars[c];
                                if c["codename"].truthy() || c["en_name"].truthy() {
                                    json!({"codename": c["codename"], "en_name": c["en_name"], "skin": c["skin"].as_i64().filter(|s| *s >= 0).unwrap_or(0)})
                                } else {
                                    Value::Null
                                }
                            })
                            .collect();
                        json!({"player": k.parse::<i64>().map_or(json!(k), Value::from), "name": p["name"].text(), "team": p["team"].text(), "characters": characters})
                    })
                    .collect();
                data["teams"][t - 1] = json!({"team": i + 1, "name": name, "color": team["color"], "players": list});
            }
            for key in ["best_of", "match", "phase"] {
                data[key] = state(key);
            }
            data["state"] = state("stage_strike").or(&json!({})).clone();
            let score = b.strike.score();
            data["score"] = json!(score);
            data["character_lock"] = b.strike.character_lock_state(score);
        })?;
        Ok(data.into())
    }

    /// A stage strike action, recording which team's page did it.
    fn act<T>(&self, n: &Value, team: &Value, f: impl FnOnce(&mut StageStrike) -> T) -> Result<T, ActionError> {
        self.with(int(n), |b| {
            b.strike.actor = team_number(team);
            let r = f(&mut b.strike);
            b.strike.actor = None;
            b.sync_stages();
            r
        })
    }

    fn not_your_turn(&self, n: &Value, team: &Value) -> Result<bool, ActionError> {
        let Some(t) = team_number(team) else { return Ok(false) };
        self.with(int(n), |b| {
            b.strike.current().player != if b.sb.swapped { 2 - t as i8 } else { t as i8 - 1 }
        })
    }
}

impl Host for Hub {
    fn scoreboard_number(&self, value: &Value) -> Result<i64, ActionError> {
        let count = self.boards.lock().len() as i64;
        if count < 1 {
            return Err(ActionError::new("No scoreboard available", 503));
        }
        let n = match value {
            Value::Number(n) => n.as_i64(),
            Value::String(s) if !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit()) => s.parse().ok(),
            _ => None,
        };
        n.filter(|n| (1..=count).contains(n))
            .ok_or_else(|| ActionError::new(format!("Scoreboard {} not found", py_str(value)), 404))
    }

    fn web_api(&self, api: &str, call: &lightspeed_server::ApiCall) -> Reply {
        if api == "dashboard" {
            self.dashboard_api(call)
        } else {
            self.reporting_api(call)
        }
    }

    fn run(&self, action: &Action, args: Vec<Value>) -> Res {
        let a = |i: usize| args.get(i).cloned().unwrap_or(Value::Null);
        let n = int(&a(0));
        let state = |key: &str| self.ctx.state.get(key).unwrap_or(Value::Null);
        let turn = |sb: Value, team: Value| -> Result<Option<Reply>, ActionError> {
            Ok(self.not_your_turn(&sb, &team)?.then(|| Reply::status("NOT_YOUR_TURN", 409)))
        };
        let ok = Ok(Reply::ok());
        match action.name {
            "ruleset" => self.ruleset_page(a(0)),
            "stage_clicked" => {
                if let Some(r) = turn(a(1), a(2))? {
                    return Ok(r);
                }
                let stage = match a(0) {
                    Value::String(s) => serde_json::from_str(&s).unwrap_or(Value::Null),
                    v => v,
                };
                self.act(&a(1), &a(2), |s| s.stage_clicked(stage["codename"].text()))?;
                ok
            }
            "confirm_clicked" => {
                if let Some(r) = turn(a(0), a(1))? {
                    return Ok(r);
                }
                self.act(&a(0), &a(1), |s| s.confirm_clicked(false))?;
                ok
            }
            "report_characters" | "character_select_report" => {
                let team = team_number(&a(2));
                let mut picks = a(0)["characters"].as_object().cloned().unwrap_or_default();
                if let Some(t) = team {
                    let own = picks.get(&t.to_string()).filter(|p| p.truthy()).cloned().unwrap_or(json!({}));
                    picks = Map::from_iter([(t.to_string(), own)]);
                }
                let picks = Value::Object(picks);
                self.with(int(&a(1)), |b| {
                    let ready = if action.name == "report_characters" {
                        b.strike.report_characters(&picks, team)
                    } else {
                        let (accepted, ready) = b.strike.select_characters(&picks, team);
                        if !accepted {
                            return Reply::status("ALREADY_PICKED", 409);
                        }
                        ready
                    };
                    self.apply_characters(b, ready);
                    Reply::ok()
                })
            }
            "rps_win" => {
                let winner = int(&a(0)) as i8;
                self.act(&a(1), &a(2), |s| s.rps_result(winner))?;
                ok
            }
            "match_win" => {
                let team = team_number(&a(2));
                self.with(int(&a(1)), |b| {
                    b.strike.actor = team;
                    let applied = b.strike.report_winner(int(&a(0)), team);
                    b.strike.actor = None;
                    if !applied {
                        return Reply::from("WAITING_FOR_OTHER_TEAM");
                    }
                    self.update_score(b);
                    Reply::ok()
                })
            }
            "set_gentlemans" => {
                if let Some(r) = turn(a(1), a(2))? {
                    return Ok(r);
                }
                let value = a(0).truthy();
                self.act(&a(1), &a(2), |s| s.set_gentlemans(value))?;
                ok
            }
            "stage_strike_undo" | "stage_strike_redo" => self.with(n, |b| {
                let team = team_number(&a(1));
                let undo = action.name == "stage_strike_undo";
                if !(if undo { b.strike.can_undo(team) } else { b.strike.can_redo(team) }) {
                    return Reply::status("NOT_YOUR_ACTION", 409);
                }
                if undo {
                    b.strike.undo()
                } else {
                    b.strike.redo()
                }
                self.update_score(b);
                Reply::ok()
            }),
            "reset" => {
                if team_number(&a(1)).is_some() {
                    return Ok(Reply::status("NOT_ALLOWED", 403));
                }
                self.with(n, |b| {
                    b.strike.initialize();
                    self.update_score(b);
                    b.sb.reset_all_stages();
                })?;
                ok
            }
            "post_score" => {
                let mut score = a(1);
                score["as_displayed"] = true.into();
                self.with(n, |b| b.sb.change_set_data(&score))?;
                ok
            }
            "team_scoreup" | "team_scoredown" => {
                let t = (int(&a(1)) - 1) as usize;
                let change = if action.name == "team_scoreup" { 1 } else { -1 };
                self.with(n, |b| b.sb.set_score(t, b.sb.score[t] + change))?;
                ok
            }
            "team_color" => {
                self.with(n, |b| b.sb.set_team_color((int(&a(1)) - 1) as usize, &a(2), false))?;
                ok
            }
            "team_info" => {
                if !a(2).is_object() {
                    return Ok("ERROR : team must be 1 or 2".into());
                }
                self.with(n, |b| b.sb.team_info((int(&a(1)) - 1) as usize, &a(2)))?;
                ok
            }
            "get_scoreboard" => Ok(state(&format!("score.{n}")).into()),
            "set_route" => {
                self.with(n, |b| {
                    if !a(1).is_null() {
                        b.sb.set_best_of(int(&a(1)));
                    }
                    match a(2) {
                        Value::Null => {}
                        v => b.sb.set_phase(&py_str(&v)),
                    }
                    match a(3) {
                        Value::Null => {}
                        v => b.sb.set_match(&py_str(&v)),
                    }
                    if !a(4).is_null() {
                        b.sb.set_players_per_team(int(&a(4)) as usize);
                    }
                    if !a(5).is_null() {
                        b.sb.set_characters_per_player(int(&a(5)) as usize);
                    }
                    if !a(6).is_null() {
                        b.sb.change_set_data(&json!({format!("team{}losers", py_str(&a(7))): a(6).truthy(), "as_displayed": true}));
                    }
                })?;
                ok
            }
            "set_team_data" => {
                self.with(n, |b| self.set_team_data(b, int(&a(1)), int(&a(2)), a(3)))?;
                ok
            }
            "set_game" => {
                let codename = a(0)["codename"].text().to_string();
                if !self.ctx.games.games().contains_key(&codename) {
                    return Ok(format!("Could not find game {codename}").into());
                }
                self.ctx.games.load_game(&codename, a(0)["mods_active"].truthy(), true);
                ok
            }
            "get_games" => Ok(self.ctx.games.web_games().into()),
            "get_current_game" => Ok(state("game").into()),
            "get_match_names" => {
                let t = self.ctx.terms.read();
                Ok(json!({"match": t.match_names, "phase": t.phase_names}).into())
            }
            "get_characters" => Ok(self.ctx.games.web_characters().into()),
            "get_variants" => Ok(self.ctx.games.web_variants().into()),
            "swap_teams" => {
                self.with(n, |b| b.sb.swap_teams())?;
                ok
            }
            "get_swap" => Ok(self.with(n, |b| if b.sb.swapped { "True" } else { "False" })?.into()),
            "reset_scores" => {
                self.with(n, |b| (0..2).for_each(|t| b.sb.set_score(t, 0)))?;
                ok
            }
            "reset_match" | "clear_all" => {
                self.with(n, |b| {
                    b.sb.clear_score();
                    b.sb.set_best_of(0);
                    if action.name == "clear_all" {
                        b.sb.set_players_per_team(1);
                        b.sb.set_characters_per_player(1);
                        (0..2).for_each(|t| (0..b.sb.teams[t].players.len()).for_each(|p| b.sb.clear_player(t, p, false)));
                        b.clear_set();
                    }
                })?;
                ok
            }
            "reset_players" => {
                self.with(n, |b| {
                    (0..2).for_each(|t| (0..b.sb.teams[t].players.len()).for_each(|p| b.sb.clear_player(t, p, false)));
                    b.clear_set();
                })?;
                ok
            }
            "load_set" => {
                let no_mains = a(2).truthy() || self.ctx.settings.get_bool("general.force_no_mains_on_new_set_loads");
                if !a(1).is_null() {
                    let id = if a(1).is_string() { a(1) } else { "0".into() };
                    self.with(n, |_| ())?;
                    self.load_set(n, id, no_mains);
                }
                ok
            }
            "get_set" => Ok(self.with(n, |b| b.set_id.as_ref().map_or("0".into(), py_str))?.into()),
            "get_sets" | "get_match" => {
                let Some(p) = self.manager.as_ref().and_then(|m| m.provider()) else {
                    return Ok(json!([]).into());
                };
                let result = if action.name == "get_sets" {
                    p.get_matches(a(0).truthy(), None, None)
                        .map(|m| Value::from(m.into_iter().map(Value::from).collect::<Vec<_>>()))
                } else {
                    p.get_match(&a(0)).map(Value::from)
                };
                result.map(Reply::from).map_err(|e| ActionError::new(e.to_string(), 500))
            }
            "get_comms" => Ok(state("commentary").into()),
            "get_playerdb" => Ok(Value::from(
                self.ctx
                    .db
                    .snapshot()
                    .into_iter()
                    .map(|(k, v)| (k, Value::from(v)))
                    .collect::<Map<_, _>>(),
            )
            .into()),
            "stream_queue" => Ok(state("stream_queue").or(&json!({})).clone().into()),
            "load_player_from_tag" => {
                let tag = py_str(&a(1));
                if a(1).is_null() {
                    return Ok("No tag provided".into());
                }
                let player = self.ctx.db.get(&tag).or_else(|| self.ctx.db.get_by_gamer_tag(&tag));
                let loaded = self.with(n, |b| {
                    let mut t = (int(&a(2)) - 1) as usize;
                    if b.sb.swapped && t < 2 {
                        t = 1 - t;
                    }
                    let p = (int(&a(3)) - 1) as usize;
                    let fits = t < 2 && p < b.sb.teams[t].players.len();
                    if let (true, Some(player)) = (fits, &player) {
                        b.sb.set_player_data(t, p, &player.clone().into(), false, true, a(4).truthy());
                    }
                    fits && player.is_some()
                })?;
                Ok(if loaded { "OK" } else { "ERROR" }.into())
            }
            "load_tournament" => {
                let url = py_str(&a(0));
                let Some(manager) = &self.manager else { return ok };
                if a(0).is_null() || url.is_empty() {
                    self.ctx.settings.set("TOURNAMENT_URL", Value::Null);
                    manager.set_tournament("", false);
                    return ok;
                }
                if matches!(lookup::parse_tournament_input(&url), Some(Parsed::Tournament { .. })) {
                    return Ok(
                        "ERROR: This is a tournament, not an event. Get its events from /tournament-events and load one of their URLs"
                            .into(),
                    );
                }
                let url = lookup::normalize_event_url(&url);
                self.ctx.settings.set("TOURNAMENT_URL", url.clone().into());
                manager.set_tournament(&url, false);
                ok
            }
            "get_tournament_events" => Ok(match lookup::parse_tournament_input(&py_str(&a(0))) {
                None => json!({"error": "invalid_url", "message": "Not a tournament or event URL"}),
                Some(Parsed::Event { url }) => {
                    json!({"error": "is_event", "message": "This is already an event URL; load it with /set-tournament", "url": url})
                }
                Some(Parsed::Tournament { slug, short, .. }) => match lookup::fetch_tournament_events(&Client::default(), &slug, short) {
                    Ok(v) => v,
                    Err(LookupError::NotFound(s)) => json!({"error": "not_found", "message": format!("Tournament '{s}' was not found")}),
                    Err(LookupError::NoEvents(s)) => json!({"error": "no_events", "message": format!("Tournament '{s}' has no events")}),
                },
            }
            .into()),
            "get_states" => {
                let code = py_str(&a(0));
                if a(0).is_null() || code.is_empty() {
                    return Ok(Reply::status("countryCode not specified", 400));
                }
                Ok(self
                    .ctx
                    .countries
                    .countries
                    .get(&code)
                    .map_or(Value::Null, |c| {
                        c.get("states").filter(|s| s.truthy()).cloned().unwrap_or(json!({}))
                    })
                    .into())
            }
            "set_current_stage" => {
                let codename = a(1);
                let data = codename
                    .as_str()
                    .filter(|c| !c.is_empty())
                    .and_then(|c| self.ctx.state.get(&format!("game.stages.{c}")));
                let _block = self.ctx.state.save_block();
                self.ctx
                    .state
                    .set(&format!("score.{n}.stage_strike.selectedStage"), codename.clone());
                self.ctx.state.set(&format!("score.{n}.stage_strike.selectedStageData"), data);
                self.with(n, |b| b.sb.set_game_stage(b.sb.games.report.current(), codename.as_str()))?;
                ok
            }
            "set_commentary_data" | "load_commentator_from_tag" => {
                let Some(i) = (n - 1).try_into().ok() else {
                    return Ok("ERROR : index can't be lower than 1".into());
                };
                if action.name == "set_commentary_data" {
                    self.comms.lock().set_data(i, &a(1), false, false, false);
                } else if a(1).is_null() {
                    return Ok("No tag provided".into());
                } else {
                    self.comms.lock().load_from_tag(i, &py_str(&a(1)), a(2).truthy());
                }
                ok
            }
            "get_team_battle" => Ok(state("team_battle").or(&json!({})).clone().into()),
            "team_battle_reset_stocks" => {
                self.battle.lock().reset_all_stocks();
                ok
            }
            "team_battle_reset" => {
                self.battle.lock().reset_everything();
                ok
            }
            name if name.starts_with("team_battle") => {
                let Some(t) = team_number(&a(0)).map(|t| t as usize - 1) else {
                    return Ok(Reply::status("ERROR : team must be 1 or 2", 400));
                };
                let mut b = self.battle.lock();
                match name {
                    "team_battle_scoreup" => b.team_scored(t),
                    "team_battle_scoredown" => b.undo_team_scored(t),
                    "team_battle_next_player" => {
                        b.next_active(t);
                    }
                    _ => {
                        let p = int(&a(1)) - 1;
                        if !(0..b.teams[t].players.len() as i64).contains(&p) {
                            return Ok(Reply::status("ERROR : no such player", 400));
                        }
                        b.set_active_player(t, p as usize);
                    }
                }
                ok
            }
            "display_register" => {
                if let Some(groups) = a(0).as_array() {
                    self.display_do(|d| d.add_groups(groups));
                }
                ok
            }
            name if name.starts_with("display") => {
                let (kind, name, act) = match name {
                    "display_state" => ("all".into(), String::new(), Value::Null),
                    "display_all" => ("all".into(), String::new(), a(0)),
                    _ => (py_str(&a(0)), py_str(&a(1)), a(2)),
                };
                let act = (!act.is_null()).then(|| py_str(&act));
                let (body, status) = if act.is_some() {
                    self.display_do(|d| d.action(&kind, &name, act.as_deref()))
                } else {
                    self.display.lock().action(&kind, &name, None)
                };
                Ok(match status {
                    Some(s) => Reply::status(body, s),
                    None => body.into(),
                })
            }
            "bracket_focus" => self.focus_action(action.name, Value::Null, a(0)),
            "bracket_focus_set" => self.focus_action(action.name, a(0), a(1)),
            "update_bracket_sets" => Ok(Value::from(self.refresh_bracket_sets()).into()),
            "update_bracket" => self.update_bracket(),
            "stats_recent_sets" => ok.inspect(|_| self.stats_recent_sets(n)),
            "stats_upset_factor" => ok.inspect(|_| self.stats_upset_factor(n)),
            "stats_refresh" => ok.inspect(|_| self.stats_refresh(n)),
            "stats_last_sets" | "stats_history_sets" => {
                let history = action.name == "stats_history_sets";
                match py_str(&a(1)).as_str() {
                    "both" => ["1", "2"].iter().for_each(|p| self.stats_player(n, p, history)),
                    p @ ("1" | "2") => self.stats_player(n, p, history),
                    _ => log::error!("[{}] Unable to find player defined. Allowed values are: 1, 2, or both", action.name),
                }
                ok
            }
            "open_sets" => ok.inspect(|_| {
                if let Some(open) = self.on_open_sets.get() {
                    open(n)
                }
            }),
            "commentary_preview" => Ok(self.commentary_preview(&a(0)["teams"]).into()),
            "stream_queue_refresh" => {
                self.refresh_queue();
                ok
            }
            "stream_queue_load_next" => {
                let q = self.queue.lock();
                let stream = if a(0).truthy() {
                    q.model.stream(&py_str(&a(0)))
                } else {
                    q.model.stream_of_scoreboard(if a(1).truthy() { int(&a(1)) } else { 1 })
                };
                let Some(stream) = stream.cloned() else {
                    return Ok(Reply::status("NO_STREAM", 404));
                };
                drop(q);
                if stream.scoreboard.is_none() {
                    return Ok(Reply::status("NO_SCOREBOARD", 409));
                }
                self.load_next(&stream.name, false);
                ok
            }
            _ => ok,
        }
    }
}
