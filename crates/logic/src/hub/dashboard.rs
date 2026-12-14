//! The web dashboard's API (/dashboard-api, WebDashboard) and the reporting pages' (WebReporting).
//! The dashboard can be locked with a PIN, traded for a token sent in X-Dashboard-Token; reporting
//! stations have their own PIN and X-Station-Token.

use super::Hub;
use crate::alt_text;
use crate::battle::Mode;
use crate::reporting::{self, DASHBOARD, PinAttempts, Res, STATION, fail, token_valid};
use lightspeed_core::json::{ValueExt, py_str};
use lightspeed_server::actions::by_name;
use lightspeed_server::{ApiCall as Call, Reply};
use lightspeed_tournament::{AppContext, Manager};
use serde_json::{Value, json};
use std::sync::Arc;

/// What reporting needs from the program.
pub struct HubEnv {
    pub ctx: Arc<AppContext>,
    pub manager: Option<Arc<Manager>>,
}

impl reporting::Env for HubEnv {
    fn event_slug(&self) -> Result<String, (Value, u16)> {
        let p = self
            .manager
            .as_ref()
            .and_then(|m| m.provider())
            .ok_or_else(|| fail("NO_TOURNAMENT", "No tournament is loaded in HyperDrive", 409))?;
        Ok(p.url().split_once("start.gg/").map_or(String::new(), |(_, s)| s.into()))
    }
    fn token(&self) -> String {
        self.ctx.settings.get_str("api_keys.startgg").unwrap_or_default().trim().into()
    }
    fn setting(&self, key: &str) -> Option<Value> {
        self.ctx.settings.get(key)
    }
    fn character_id(&self, key: &str) -> Option<i64> {
        self.ctx.games.startgg_character_id(key)
    }
    fn stage_id(&self, codename: &str) -> Option<Value> {
        self.ctx.games.startgg_stage_id(codename)
    }
    fn stage_codename(&self, id: &Value) -> Option<String> {
        self.ctx
            .games
            .stage_from_startgg_id(id)
            .map(|(_, s)| s.get("codename").map(py_str).unwrap_or_default())
    }
    fn character_name(&self, id: &Value) -> Option<String> {
        self.ctx.games.character_from_startgg_id(id).map(|(k, _)| k)
    }
}

#[derive(Default)]
pub struct Pins {
    dashboard: PinAttempts,
    station: PinAttempts,
}

fn res(r: Res) -> Reply {
    match r {
        Ok(v) => v.into(),
        Err((v, s)) => Reply::status(v, s),
    }
}

fn status(text: &str, code: u16) -> Reply {
    Reply::status(text, code)
}

fn number(v: &Value) -> Option<i64> {
    v.as_i64().or_else(|| v.as_str()?.trim().parse().ok())
}

/// A color between two "#rrggbb" ones.
fn blend(a: &str, b: &str, t: f64) -> String {
    let rgb = |c: &str| {
        (0..3)
            .map(|i| u8::from_str_radix(&c[1 + i * 2..3 + i * 2], 16).unwrap_or(0) as f64)
            .collect::<Vec<_>>()
    };
    let (a, b) = (rgb(a), rgb(b));
    format!(
        "#{}",
        (0..3)
            .map(|i| format!("{:02x}", (a[i] + (b[i] - a[i]) * t).round() as u8))
            .collect::<String>()
    )
}

impl Hub {
    fn pin(&self, key: &str) -> String {
        self.ctx
            .settings
            .get(key)
            .map(|v| py_str(&v))
            .filter(|p| p != "None")
            .unwrap_or_default()
            .trim()
            .into()
    }

    fn unlock(&self, c: &Call, key: &str, purpose: &str, attempts: &PinAttempts) -> Reply {
        let address = if c.address.is_empty() { "?" } else { &c.address };
        let wait = attempts.locked_for(address);
        if wait > 0. {
            return Reply::status(json!({"error": "TOO_MANY_ATTEMPTS", "retryAfter": wait.round()}), 429);
        }
        let pin = self.pin(key);
        let given = py_str(&c.body["pin"]);
        if !pin.is_empty() && !reporting::constant_eq(given.trim().as_bytes(), pin.as_bytes()) {
            attempts.failed(address);
            log::warn!("Wrong {purpose} PIN from {address}");
            return Reply::status(json!({"error": "WRONG_PIN"}), 401);
        }
        attempts.succeeded(address);
        json!({"token": if pin.is_empty() { String::new() } else { reporting::token_for(&pin, purpose) }}).into()
    }

    fn by(c: &Call) -> String {
        if c.address.is_empty() {
            "Admin".into()
        } else {
            format!("Admin ({})", c.address)
        }
    }

    /// /reporting-api/...: the player reporting station.
    pub fn reporting_api(&self, c: &Call) -> Reply {
        let seg: Vec<&str> = c.path.iter().map(String::as_str).collect();
        let pin = self.pin("web_reporting.station_pin");
        match (c.method.as_str(), &seg[..]) {
            ("GET", ["session"]) => {
                let enabled = self.ctx.settings.get("web_reporting.stations_enabled") != Some(false.into());
                return json!({"pinRequired": !pin.is_empty(), "unlocked": token_valid(&pin, STATION, c.token.as_deref()), "enabled": enabled}).into();
            }
            ("POST", ["unlock"]) => return self.unlock(c, "web_reporting.station_pin", STATION, &self.pins.station),
            _ => {}
        }
        if !token_valid(&pin, STATION, c.token.as_deref()) {
            return Reply::status(json!({"detail": "STATION_PIN_REQUIRED"}), 401);
        }
        match (c.method.as_str(), &seg[..]) {
            ("GET", ["sets"]) => res(self.reporting.station_sets()),
            ("POST", ["submissions"]) => res(self.reporting.submit(&c.body, &c.address)),
            _ => Reply::status(json!({"detail": "Not Found"}), 404),
        }
    }

    /// /dashboard-api/...
    pub fn dashboard_api(&self, c: &Call) -> Reply {
        let seg: Vec<&str> = c.path.iter().map(String::as_str).collect();
        let pin = self.pin("general.dashboard_pin");
        match (c.method.as_str(), &seg[..]) {
            ("GET", ["session"]) => {
                return json!({"pinRequired": !pin.is_empty(), "unlocked": token_valid(&pin, DASHBOARD, c.token.as_deref())}).into();
            }
            ("POST", ["unlock"]) => return self.unlock(c, "general.dashboard_pin", DASHBOARD, &self.pins.dashboard),
            ("GET", ["theme"]) => return self.theme(),
            _ => {}
        }
        if !token_valid(&pin, DASHBOARD, c.token.as_deref()) {
            return Reply::status(json!({"detail": "PIN_REQUIRED"}), 401);
        }
        let b = &c.body;
        let ok = Reply::ok;
        let run = |name: &str, args: Vec<Value>| match lightspeed_server::Host::run(self, by_name(name), args) {
            Ok(r) => r,
            Err(e) => Reply::status(e.message, e.status),
        };
        let provider = self.manager.as_ref().and_then(|m| m.provider());
        match (c.method.as_str(), &seg[..]) {
            ("GET", ["status"]) => self.dashboard_status(!pin.is_empty()),
            // Tournament and game
            ("POST", ["tournament", "load"]) => run("load_tournament", vec![b["url"].clone()]),
            ("GET", ["tournament", "events"]) => {
                let url = c.query.get("url").map(py_str).filter(|u| !u.is_empty());
                let url = url
                    .or_else(|| provider.as_ref().map(|p| p.url()))
                    .or_else(|| self.ctx.settings.get_str("TOURNAMENT_URL"));
                let Some(parsed) = url.as_deref().and_then(lightspeed_startgg::lookup::parse_tournament_link) else {
                    return json!({"error": "invalid_url", "message": "Not a tournament or event link"}).into();
                };
                let selected = match &parsed {
                    lightspeed_startgg::lookup::Parsed::Event { url } => json!(url),
                    _ => Value::Null,
                };
                let mut events = run("get_tournament_events", vec![url.unwrap_or_default().into()]).body;
                if let lightspeed_startgg::lookup::Parsed::Event { .. } = parsed {
                    // An event's link: its tournament's events
                    let slug = py_str(&selected)
                        .split("/event/")
                        .next()
                        .unwrap_or("")
                        .replace("https://www.start.gg/", "")
                        .replace("https://start.gg/", "");
                    events = run("get_tournament_events", vec![format!("https://www.start.gg/{slug}").into()]).body;
                }
                if events.is_object() && events.get("error").is_none() {
                    events["selectedEventUrl"] = selected;
                }
                events.into()
            }
            ("POST", ["tournament", "unload"]) => run("load_tournament", vec![Value::Null]),
            ("POST", ["tournament", "repull"]) => match (&self.manager, provider) {
                (Some(m), Some(_)) => {
                    m.load_entrants();
                    ok()
                }
                _ => status("NO_TOURNAMENT", 409),
            },
            ("POST", ["game"]) => run("set_game", vec![b.clone()]),
            // Completed sets
            ("POST", ["completed-sets", "pull"]) if self.pull_completed_sets() => ok(),
            ("POST", ["completed-sets", "pull"]) => status("NO_TOURNAMENT", 409),
            ("POST", ["completed-sets", "auto"]) => {
                self.ctx
                    .settings
                    .set("general.completed_sets_auto_pull", b["enabled"].truthy().into());
                ok()
            }
            // Scoreboards
            ("POST", ["scoreboards", add @ ("add" | "remove")]) => {
                if *add == "add" {
                    self.add_scoreboard();
                } else {
                    self.remove_scoreboard();
                }
                json!({"amount": self.boards.lock().len()}).into()
            }
            ("POST", ["scoreboards", n, "name"]) => {
                let name = py_str(&b["name"]).trim().to_string();
                match number(&json!(n)).and_then(|n| self.with(n, |board| board.name = name).ok()) {
                    Some(()) => {
                        self.export_queue();
                        ok()
                    }
                    None => status("NO_SCOREBOARD", 404),
                }
            }
            ("POST", ["scoreboards", n, "stop-tracking"]) => match number(&json!(n)).filter(|n| self.with(*n, |_| ()).is_ok()) {
                Some(n) => {
                    self.stop_tracking(n, false);
                    ok()
                }
                None => status("NO_SCOREBOARD", 404),
            },
            // Display controls
            ("POST", ["display", "groups"]) => {
                self.display_do(|d| d.add_groups(&[b["name"].clone()]));
                ok()
            }
            ("DELETE", ["display", "groups", name]) => {
                self.display_do(|d| d.remove_group(name));
                ok()
            }
            ("POST", ["display", "refresh-folders"]) => {
                self.display_do(|d| d.refresh_folders());
                ok()
            }
            // Stream queue
            ("GET", ["stream-queue", "options"]) => {
                let s = &self.ctx.settings;
                let q = self.queue.lock();
                json!({
                    "afterSet": q.model.after_set, "autoAdd": q.model.auto_add,
                    "autoRefresh": s.get("stream_queue_options.auto_refresh") != Some(false.into()),
                    "interval": s.get("stream_queue_options.interval").and_then(|v| v.as_i64()).unwrap_or(15), "lastUpdated": q.model.last_updated,
                })
                .into()
            }
            ("POST", ["stream-queue", "options"]) => {
                {
                    let mut q = self.queue.lock();
                    if let Some(after) = b["afterSet"].as_str().filter(|a| ["nothing", "ask", "load_next"].contains(a)) {
                        q.model.after_set = after.into();
                    }
                    if b.get("autoAdd").is_some() {
                        q.model.auto_add = b["autoAdd"].truthy();
                    }
                }
                if b.get("autoRefresh").is_some() {
                    self.ctx
                        .settings
                        .set("stream_queue_options.auto_refresh", b["autoRefresh"].truthy().into());
                }
                if let Some(i) = number(&b["interval"]) {
                    self.ctx.settings.set("stream_queue_options.interval", i.into());
                }
                self.queue_changed(true);
                ok()
            }
            ("POST", ["stream-queue", "refresh"]) => {
                self.refresh_queue();
                ok()
            }
            ("POST", ["stream-queue", "streams"]) => {
                let name = py_str(&b["name"]).trim().to_string();
                if b["name"].is_null() || name.is_empty() {
                    return status("NO_NAME", 400);
                }
                self.queue.lock().model.add_stream(&name, true);
                self.queue_changed(true);
                ok()
            }
            ("DELETE", ["stream-queue", "streams", name]) => self.queue_edit(name, |q| {
                q.remove_stream(name);
                None
            }),
            ("POST", ["stream-queue", "streams", name, "scoreboard"]) => self.queue_edit(name, |q| {
                q.set_scoreboard(name, number(&b["scoreboard"]));
                None
            }),
            ("POST", ["stream-queue", "streams", name, action]) => self.stream_edit(name, action, b),
            // Tournament info
            ("POST", ["tournament-info"]) => {
                let mut info = self.info.lock();
                b.as_object().into_iter().flatten().for_each(|(k, v)| {
                    info.set(k, v);
                });
                ok()
            }
            ("POST", ["tournament-info", action]) => match (*action, &self.manager, &provider) {
                ("load", Some(m), Some(_)) => {
                    m.get_tournament_data(false);
                    ok()
                }
                ("clear", ..) => {
                    self.info.lock().clear();
                    ok()
                }
                ("download-icon", _, Some(p)) => match p.get_icon_url().map(|url| crate::info::download_logo(&self.ctx, &url)) {
                    Some(Ok(())) => ok(),
                    _ => status("NO_ICON", 502),
                },
                ("default-icon", ..) => match crate::info::default_logo(&self.ctx) {
                    Ok(()) => ok(),
                    Err(_) => status("NO_ICON", 500),
                },
                ("load" | "download-icon", ..) => status("NO_TOURNAMENT", 409),
                _ => status("UNKNOWN_ACTION", 400),
            },
            // Player list
            ("GET", ["player-list", "options"]) => {
                let l = self.players.lock();
                json!({"slots": l.slots.len(), "playersPerSlot": l.players, "charactersPerPlayer": l.characters, "showScores": l.show_scores}).into()
            }
            ("POST", ["player-list", "options"]) => {
                let mut l = self.players.lock();
                if let Some(n) = number(&b["slots"]) {
                    l.set_slots(n.max(0) as usize);
                }
                if let Some(n) = number(&b["playersPerSlot"]) {
                    l.set_players(n.max(0) as usize);
                }
                if let Some(n) = number(&b["charactersPerPlayer"]) {
                    l.set_characters(n.max(0) as usize);
                }
                if b.get("showScores").is_some() {
                    l.show_scores = b["showScores"].truthy();
                }
                ok()
            }
            ("POST", ["player-list", "load-standings"]) if self.load_standings() => ok(),
            ("POST", ["player-list", "load-standings"]) => status("NO_TOURNAMENT", 409),
            ("POST", ["player-list", "slots", n, rest @ ..]) => {
                let mut l = self.players.lock();
                let Some(s) = number(&json!(n))
                    .filter(|n| *n >= 1 && *n as usize <= l.slots.len())
                    .map(|n| n as usize - 1)
                else {
                    return status("NO_SLOT", 404);
                };
                match rest {
                    [] => l.set_slot(s, b.get("name").map(|n| py_str(n).replace("None", "")), number(&b["score"])),
                    ["players", p] => match number(&json!(p)).filter(|p| *p >= 1 && *p as usize <= l.slots[s].players.len()) {
                        Some(p) => l.set_player_data(s, p as usize - 1, b),
                        None => return status("NO_PLAYER", 404),
                    },
                    _ => return status("Not Found", 404),
                }
                ok()
            }
            ("GET", ["player-list", "results"]) => {
                let mut options = alt_text::load_options(&self.ctx.settings);
                if let Some(mode) = c
                    .query
                    .get("mode")
                    .and_then(Value::as_str)
                    .filter(|m| ["simple", "template"].contains(m))
                {
                    options.insert("mode".into(), mode.into());
                }
                let link = self.ctx.settings.get_str("TOURNAMENT_URL").unwrap_or_default();
                json!({"text": self.results_text(&options, &link), "options": options}).into()
            }
            ("POST", ["player-list", "results"]) => {
                let mut options = alt_text::load_options(&self.ctx.settings);
                if b["resetTemplates"].truthy() {
                    for (part, text) in alt_text::default_templates() {
                        options.insert(format!("template_{part}"), text.into());
                    }
                }
                for (k, v) in b["options"].as_object().into_iter().flatten() {
                    if options.contains_key(k) || k.starts_with("template_") || k.starts_with("show_") {
                        options.insert(k.clone(), v.clone());
                    }
                }
                self.ctx.settings.set(alt_text::OPTIONS_KEY, options.into());
                ok()
            }
            // Commentary
            ("GET", ["commentary", "options"]) => {
                let c = self.comms.lock();
                json!({"commentators": c.players.len(), "characters": c.characters}).into()
            }
            ("POST", ["commentary", "options"]) => {
                let mut c = self.comms.lock();
                if let Some(n) = number(&b["commentators"]) {
                    c.set_count(n.max(1) as usize);
                }
                if let Some(n) = number(&b["characters"]) {
                    c.set_characters(n.max(0) as usize);
                }
                ok()
            }
            // Team battle
            ("GET", ["team-battle", "options"]) => {
                let t = self.battle.lock();
                let mode = if t.mode == Mode::StockPool { "STOCK_POOL" } else { "FIRST_TO" };
                json!({"mode": mode, "limited": t.limited, "plays": t.plays(), "players": t.teams[0].players.len(),
                    "characters": t.characters, "battleValue": t.value, "autoAdvance": t.auto_advance})
                .into()
            }
            ("POST", ["team-battle", "options"]) => {
                let mut t = self.battle.lock();
                let mode = match b["mode"].as_str() {
                    Some("STOCK_POOL") => Mode::StockPool,
                    Some("FIRST_TO") => Mode::FirstTo,
                    _ => t.mode,
                };
                let limited = if b.get("limited").is_some() {
                    b["limited"].truthy()
                } else {
                    t.limited
                };
                t.switch_mode(mode, limited);
                if let Some(n) = number(&b["players"]) {
                    t.set_players(n.max(1) as usize);
                }
                if let Some(n) = number(&b["plays"]) {
                    t.set_plays(n.max(1) as usize);
                }
                if let Some(n) = number(&b["characters"]) {
                    t.set_characters(n.max(0) as usize);
                }
                if let Some(n) = number(&b["battleValue"]) {
                    t.set_battle_value(n.max(1));
                }
                if b.get("autoAdvance").is_some() {
                    t.set_auto_advance(b["autoAdvance"].truthy());
                }
                ok()
            }
            ("POST", ["team-battle", "teams", team, rest @ ..]) => {
                let mut t = self.battle.lock();
                let Some(team) = number(&json!(team)).filter(|t| *t == 1 || *t == 2).map(|t| t as usize - 1) else {
                    return status("NO_TEAM", 404);
                };
                match rest {
                    [] => {
                        if b.get("name").is_some() {
                            t.edit_team(team, |tm| tm.name = py_str(&b["name"]).replace("None", ""));
                        }
                        ok()
                    }
                    ["players", p] => match number(&json!(p)).filter(|p| *p >= 1 && (*p as usize) <= t.teams[team].players.len()) {
                        Some(p) => {
                            let who = (team, p as usize - 1);
                            t.edit(who, |pl| crate::scoreboard::fill_player(pl, b));
                            t.export_player(who);
                            ok()
                        }
                        None => status("NO_PLAYER", 404),
                    },
                    _ => status("Not Found", 404),
                }
            }
            // Bracket
            ("GET", ["bracket", "options"]) => self.bracket_options(),
            ("POST", ["bracket", "channels", name]) => {
                if !self.brackets.lock().focus.channels.contains_key(*name) {
                    return status("NO_CHANNEL", 404);
                }
                if let Some(phase) = b.get("phase")
                    && !self
                        .brackets
                        .lock()
                        .tournament
                        .phases
                        .iter()
                        .any(|p| phase.as_str() == Some(p.id.as_str()))
                {
                    return status("NO_PHASE", 404);
                }
                self.brackets_do(|br| {
                    let c = &mut br.focus.channels[*name];
                    if let Some(phase) = b.get("phase") {
                        c.set_phase(phase);
                    }
                    if b.get("limit").is_some() {
                        c.limit = number(&b["limit"]).filter(|l| *l > 0);
                    }
                    if let Some(p) = b.get("projected") {
                        c.projected = p.truthy();
                    }
                });
                ok()
            }
            ("POST", ["bracket", "update-sets"]) => self.refresh_bracket_sets().into(),
            ("POST", ["bracket", "auto-update"]) => {
                self.ctx.settings.set("general.bracket_auto_update", b["enabled"].truthy().into());
                ok()
            }
            ("POST", ["bracket", "load"]) => {
                if provider.is_none() {
                    return status("NO_TOURNAMENT", 409);
                }
                let phases = self.brackets.lock().provider_phases.clone();
                let Some(phase) = number(&b["phase"]).filter(|p| *p >= 1).and_then(|p| phases.get(p as usize - 1)) else {
                    return status("NO_PHASE", 404);
                };
                let Some(group) = number(&b["group"])
                    .filter(|g| *g >= 0)
                    .and_then(|g| phase["groups"].items().get(g as usize).map(|g| (*g).clone()))
                else {
                    return status("NO_PHASE_GROUP", 404);
                };
                self.load_phase_group(phase, &group);
                ok()
            }
            // Reporting
            ("GET", ["reporting", "sets"]) => res(self.reporting.sets(c.query.get("refresh").is_some_and(|r| py_str(r) == "1"))),
            ("GET", ["reporting", "sets", id]) => res(self.reporting.set_detail(id)),
            ("POST", ["reporting", "sets", id, action]) => res(self.reporting.action(id, &action.replace('-', "_"), b, &Self::by(c))),
            ("GET", ["reporting", "submissions"]) => {
                let status = c.query.get("status").map(py_str).unwrap_or_else(|| reporting::PENDING.into());
                res(self
                    .reporting
                    .submissions((status != "all").then_some(status.as_str()))
                    .map(|s| json!({"submissions": s})))
            }
            ("POST", ["reporting", "submissions", id, "approve"]) => res(self.reporting.approve(id, b, &Self::by(c))),
            ("POST", ["reporting", "submissions", id, "reject"]) => res(self.reporting.reject(id, &b["reason"], &Self::by(c))),
            ("GET", ["reporting", "log"]) => json!({"log": self.reporting.store.log(200)}).into(),
            ("GET", ["reporting", "station", "sets"]) => res(self.reporting.station_sets()),
            ("POST", ["reporting", "station", "submissions"]) => res(self.reporting.submit(b, &c.address)),
            _ => Reply::status(json!({"detail": "Not Found"}), 404),
        }
    }

    fn theme(&self) -> Reply {
        let (window, surface, raised, border, text, muted, accent) =
            ("#f2f3f7", "#ffffff", "#e7e9f0", "#c9cdd9", "#1b1d27", "#5c6275", "#f0a500");
        json!({"dark": false, "radius": 6, "colors": {
            "window": window, "surface": surface, "raised": raised, "border": border, "text": text, "muted": muted, "accent": accent,
            "raisedHover": blend(raised, text, 0.08), "disabled": blend(muted, window, 0.45), "accentHover": blend(accent, "#ffffff", 0.15),
            "onAccent": "#111111", "accentSoft": blend(surface, accent, 0.22), "accentText": blend(accent, text, 0.25),
        }})
        .into()
    }

    fn dashboard_status(&self, pin_set: bool) -> Reply {
        let provider = self.manager.as_ref().and_then(|m| m.provider());
        let loaded = provider.is_some();
        let auto = self.pull_remaining();
        let scoreboards: Vec<Value> = self
            .boards
            .lock()
            .iter()
            .enumerate()
            .map(|(i, b)| json!({"number": i + 1, "name": b.label(i + 1)}))
            .collect();
        json!({
            "tournament": {"loaded": loaded, "url": provider.as_ref().map(|p| p.url()), "host": loaded.then_some("start.gg"), "provider": loaded.then_some("StartGG")},
            "completedSets": {"enabled": auto.is_some(), "running": false, "remainingMs": auto.map(|r| (r.max(0.) * 1000.) as i64),
                "supported": loaded, "autoPull": auto.is_some()},
            "scoreboards": scoreboards, "pinSet": pin_set, "reporting": {"pending": self.reporting.store.pending_count()},
        })
        .into()
    }

    fn bracket_options(&self) -> Reply {
        let b = self.brackets.lock();
        let channels: Vec<Value> = b
            .focus
            .channels
            .values()
            .map(|c| json!({"name": c.name, "phase": c.phase, "limit": c.limit, "projected": c.projected}))
            .collect();
        let phases: Vec<Value> = b
            .tournament
            .phases
            .iter()
            .map(|p| json!({"id": p.id, "name": p.name, "type": p.kind, "fromProvider": !p.provider_phase_group_id.is_null()}))
            .collect();
        let sources: Vec<Value> = b
            .provider_phases
            .iter()
            .enumerate()
            .map(|(i, p)| {
                let groups: Vec<Value> = p["groups"]
                    .items()
                    .into_iter()
                    .enumerate()
                    .map(|(g, gr)| json!({"index": g, "name": gr["name"].or(&json!("")), "bracketType": gr["bracketType"]}))
                    .collect();
                json!({"index": i + 1, "name": p["name"].or(&json!("")), "groups": groups})
            })
            .collect();
        let auto = self.ctx.settings.get_bool("general.bracket_auto_update");
        json!({"channels": channels, "phases": phases, "sources": sources, "loaded": !b.provider_phases.is_empty(), "fetching": b.fetching > 0,
            "autoUpdate": {"enabled": auto, "running": false, "remainingMs": null}})
        .into()
    }

    /// Changes the stream queue when it has the stream, then saves it.
    fn queue_edit(&self, name: &str, f: impl FnOnce(&mut crate::queue::StreamQueue) -> Option<Reply>) -> Reply {
        let reply = {
            let mut q = self.queue.lock();
            if q.model.stream(name).is_none() {
                return status("NO_STREAM", 404);
            }
            f(&mut q.model)
        };
        reply.unwrap_or_else(|| {
            self.queue_changed(true);
            Reply::ok()
        })
    }

    /// move, move-to, remove, reset, add-set, add-custom, load or load-next on a stream's queue.
    fn stream_edit(&self, name: &str, action: &str, b: &Value) -> Reply {
        let key = b["key"].as_str().unwrap_or("").to_string();
        let mut load = None;
        let reply = self.queue_edit(name, |q| {
            match action {
                "move" => q.move_by(name, &key, if number(&b["offset"]).unwrap_or(1) >= 0 { 1 } else { -1 }),
                "move-to" => q.move_to(name, &key, number(&b["index"]).unwrap_or(0).max(0) as usize),
                "remove" => q.remove(name, &key),
                "reset" => q.reset_order(name),
                "add-set" if b["setId"].is_null() => return Some(status("NO_SET", 400)),
                "add-set" => drop(q.add_startgg_set(name, &b["setId"], None, None)),
                "add-custom" => {
                    let (t1, t2) = (py_str(&b["team1"]).trim().to_string(), py_str(&b["team2"]).trim().to_string());
                    let (t1, t2) = (t1.replace("None", ""), t2.replace("None", ""));
                    if t1.is_empty() && t2.is_empty() {
                        return Some(status("NO_PLAYERS", 400));
                    }
                    q.add_custom_set(name, &t1, &t2, py_str(&b["match"]).replace("None", "").trim(), "");
                }
                "load" => {
                    let entry = q.queue(name).into_iter().find(|e| e.key == key);
                    let Some(entry) = entry else { return Some(status("NO_SET", 404)) };
                    let Some(n) = number(&b["scoreboard"]).or(q.stream(name).and_then(|s| s.scoreboard)) else {
                        return Some(status("NO_SCOREBOARD", 409));
                    };
                    load = Some((Some(entry), n));
                    return Some(Reply::ok());
                }
                "load-next" => {
                    let Some(n) = q.stream(name).and_then(|s| s.scoreboard) else {
                        return Some(status("NO_SCOREBOARD", 409));
                    };
                    load = Some((None, n));
                    return Some(Reply::ok());
                }
                _ => return Some(status("UNKNOWN_ACTION", 400)),
            }
            None
        });
        match load {
            Some((Some(entry), n)) => self.load_entry(&entry, n),
            Some((None, _)) => self.load_next(name, false),
            None if action == "add-set" && reply.status.is_none() => self.refresh_queue(),
            None => {}
        }
        reply
    }
}
