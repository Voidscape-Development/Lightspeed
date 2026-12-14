//! Crew/Team Battle: Stock Pool or First To, optionally with limited plays, exported as `team_battle`.
//! HyperDrive drives it through Qt signals; here the same cascade is explicit method calls.

use crate::scoreboard::{Pick, Player, export_player_at};
use lightspeed_tournament::AppContext;
use serde_json::{Value, json};
use std::sync::Arc;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
    /// The other team's active player loses a stock; no stocks left is out
    StockPool,
    /// The team's active player wins a game; reaching the amount eliminates the opponent
    FirstTo,
}

#[derive(Clone, Debug, Default)]
pub struct BattlePlayer {
    pub info: Player,
    /// Stocks left, or games won
    pub spinner: i64,
    pub active: bool,
    pub dead: bool,
}

#[derive(Clone, Debug, Default)]
pub struct BattleTeam {
    pub name: String,
    pub short_name: String,
    pub color: String,
    pub score: i64,
    pub players: Vec<BattlePlayer>,
    pub active: Option<usize>,
}

/// A player: (team 0 or 1, index)
type Who = (usize, usize);

pub struct TeamBattle {
    pub ctx: Arc<AppContext>,
    pub mode: Mode,
    pub limited: bool,
    /// The stocks or First To amount every player starts from
    pub value: i64,
    plays: usize,
    pub first_starts: bool,
    pub auto_advance: bool,
    pub characters: usize,
    pub phase: String,
    pub round: String,
    pub teams: [BattleTeam; 2],
    /// Players replaced after being eliminated, so an undo brings them back
    history: [Vec<usize>; 2],
    /// First To: who eliminated whom
    victims: Vec<(Who, Who)>,
    /// The order the players came in to play
    order: [Vec<usize>; 2],
    bulk: bool,
    swapping: bool,
}

impl TeamBattle {
    pub fn new(ctx: Arc<AppContext>) -> Self {
        let s = &ctx.settings;
        let flag = |k: &str, default: bool| s.get(k).and_then(|v| v.as_bool()).unwrap_or(default);
        let color = |k: &str, default: &str| s.get_str(k).unwrap_or(default.into());
        let teams = [
            color("general.team_1_default_color", "#fe3636"),
            color("general.team_2_default_color", "#2e89ff"),
        ]
        .map(|color| BattleTeam {
            color,
            ..Default::default()
        });
        ctx.state.unset("team_battle");
        let mut b = Self {
            auto_advance: flag("team_battle.auto_advance", true),
            first_starts: flag("team_battle.first_player_starts", false),
            ctx,
            mode: Mode::StockPool,
            limited: false,
            value: 0,
            plays: 1,
            characters: 1,
            phase: String::new(),
            round: String::new(),
            teams,
            history: Default::default(),
            victims: vec![],
            order: Default::default(),
            bulk: false,
            swapping: false,
        };
        b.switch_mode(Mode::StockPool, false);
        b.set_players(1);
        (0..2).for_each(|t| b.export_team(t));
        b
    }

    fn set(&self, key: &str, value: impl Into<Value>) {
        self.ctx.state.set(&format!("team_battle.{key}"), value);
    }

    fn path(&self, (t, i): Who) -> String {
        format!("team_battle.team.{}.player.{}", t + 1, i + 1)
    }

    fn p(&self, (t, i): Who) -> &BattlePlayer {
        &self.teams[t].players[i]
    }

    fn pm(&mut self, (t, i): Who) -> &mut BattlePlayer {
        &mut self.teams[t].players[i]
    }

    // ---------------------------------------------------- settings

    pub fn default_value(&self, mode: Mode) -> i64 {
        let (key, default) = match mode {
            Mode::FirstTo => ("general.team_battle_default_first_to", 2),
            Mode::StockPool => ("general.team_battle_default_stocks", 3),
        };
        self.ctx.settings.get(key).and_then(|v| v.as_i64()).unwrap_or(default)
    }

    pub fn switch_mode(&mut self, mode: Mode, limited: bool) {
        if limited && !self.limited {
            // Starts with one player sitting out
            self.plays = self.teams[0].players.len().saturating_sub(1).max(1);
        }
        (self.mode, self.limited) = (mode, limited);
        self.set("battle_mode", if mode == Mode::StockPool { "STOCK_POOL" } else { "FIRST_TO" });
        self.set("limited", limited);
        self.set_battle_value(self.default_value(mode));
    }

    /// Sets the stocks or First To amount and resets every player to it.
    pub fn set_battle_value(&mut self, value: i64) {
        self.value = value.max(0);
        self.bulk = true;
        for w in self.all() {
            self.reset_spinner(w);
        }
        self.clear_tracking();
        self.bulk = false;
        self.total_export();
    }

    pub fn plays(&self) -> usize {
        if self.limited { self.plays } else { self.teams[0].players.len() }
    }

    pub fn set_plays(&mut self, plays: usize) {
        self.plays = plays.clamp(1, self.teams[0].players.len().max(1));
        self.total_export();
    }

    pub fn set_first_starts(&mut self, on: bool) {
        self.first_starts = on;
        self.ctx.settings.set("team_battle.first_player_starts", on.into());
    }

    pub fn set_auto_advance(&mut self, on: bool) {
        self.auto_advance = on;
        self.ctx.settings.set("team_battle.auto_advance", on.into());
    }

    fn first_player_starts(&self) -> bool {
        self.limited && self.first_starts
    }

    fn all(&self) -> Vec<Who> {
        (0..2).flat_map(|t| (0..self.teams[t].players.len()).map(move |i| (t, i))).collect()
    }

    fn clear_tracking(&mut self) {
        self.history = Default::default();
        self.victims.clear();
        self.order = Default::default();
    }

    // ---------------------------------------------------- players

    pub fn set_players(&mut self, n: usize) {
        let n = n.max(1);
        self.plays = self.plays.min(n);
        while self.teams[0].players.len() < n {
            self.add_player(0);
            self.add_player(1);
        }
        while self.teams[0].players.len() > n {
            self.remove_last(0);
            self.remove_last(1);
        }
        self.total_export();
    }

    fn add_player(&mut self, t: usize) {
        let i = self.teams[t].players.len();
        let picks = vec![Pick::default(); self.characters];
        self.teams[t].players.push(BattlePlayer {
            info: Player {
                picks,
                ..Default::default()
            },
            ..Default::default()
        });
        self.export_player((t, i));
        self.bulk = true;
        self.reset_spinner((t, i));
        if i == 0 && self.first_player_starts() {
            self.set_active((t, 0), true);
        }
        self.bulk = false;
    }

    fn remove_last(&mut self, t: usize) {
        let i = self.teams[t].players.len() - 1;
        if self.teams[t].active == Some(i) {
            self.set_active_index(t, None);
        }
        self.ctx.state.unset(&self.path((t, i)));
        self.teams[t].players.pop();
        self.history[t].retain(|&p| p != i);
        self.order[t].retain(|&p| p != i);
        self.victims.retain(|(a, b)| *a != (t, i) && *b != (t, i));
    }

    pub fn set_characters(&mut self, n: usize) {
        self.characters = n.max(1);
        for w in self.all() {
            self.pm(w).info.picks.resize_with(n.max(1), Pick::default);
            self.export_player(w);
        }
    }

    /// Changes a player's details and exports them.
    pub fn edit(&mut self, w: Who, f: impl FnOnce(&mut Player)) {
        if self.teams.get(w.0).is_some_and(|t| w.1 < t.players.len()) {
            f(&mut self.pm(w).info);
            self.export_player(w);
        }
    }

    pub fn export_player(&self, w: Who) {
        let p = self.p(w);
        let path = self.path(w);
        export_player_at(&self.ctx, &path, &p.info, false);
        for (key, value) in [
            ("active", json!(p.active)),
            ("dead", json!(p.dead)),
            ("dynamic_spinner", json!(p.spinner)),
        ] {
            self.ctx.state.set(&format!("{path}.{key}"), value);
        }
    }

    pub fn clear_player(&mut self, w: Who) {
        self.pm(w).info = Player {
            picks: vec![Pick::default(); self.characters],
            ..Default::default()
        };
        self.export_player(w);
    }

    pub fn move_player(&mut self, (t, i): Who, offset: isize) {
        let j = (i as isize + offset).clamp(0, self.teams[t].players.len() as isize - 1) as usize;
        self.swap_players(t, i, j);
    }

    /// Swaps two players, with their stocks and statuses: the tracking follows them.
    pub fn swap_players(&mut self, t: usize, a: usize, b: usize) {
        if a == b {
            return;
        }
        let swapped = |p: usize| {
            if p == a {
                b
            } else if p == b {
                a
            } else {
                p
            }
        };
        self.teams[t].players.swap(a, b);
        self.teams[t].active = self.teams[t].active.map(swapped);
        self.history[t].iter_mut().for_each(|p| *p = swapped(*p));
        self.order[t].iter_mut().for_each(|p| *p = swapped(*p));
        for (x, y) in self.victims.iter_mut() {
            for w in [x, y] {
                if w.0 == t {
                    w.1 = swapped(w.1);
                }
            }
        }
        let active = self.teams[t].active;
        self.set_active_index(t, active);
        self.export_player((t, a));
        self.export_player((t, b));
        self.total_export();
    }

    // ---------------------------------------------------- spinner, active, eliminated

    fn reset_spinner(&mut self, w: Who) {
        self.set_spinner(w, if self.mode == Mode::StockPool { self.value } else { 0 });
        self.set_dead(w, false);
    }

    pub fn set_spinner(&mut self, w: Who, value: i64) {
        let value = value.clamp(0, self.value);
        if self.p(w).spinner == value {
            return;
        }
        self.pm(w).spinner = value;
        self.ctx.state.set(&format!("{}.dynamic_spinner", self.path(w)), value);
        match self.mode {
            Mode::StockPool => self.set_dead(w, value <= 0),
            Mode::FirstTo => self.reached(w, self.value > 0 && value >= self.value),
        }
        self.total_export();
    }

    pub fn set_dead(&mut self, w: Who, dead: bool) {
        let changed = self.p(w).dead != dead;
        self.pm(w).dead = dead;
        self.ctx.state.set(&format!("{}.dead", self.path(w)), dead);
        if changed {
            self.eliminated_changed(w, dead);
            self.team_export(w.0);
        }
    }

    pub fn set_active(&mut self, w: Who, active: bool) {
        let changed = self.p(w).active != active;
        self.pm(w).active = active;
        self.ctx.state.set(&format!("{}.active", self.path(w)), active);
        if changed {
            self.active_changed(w, active);
            self.team_export(w.0);
        }
    }

    fn set_active_index(&mut self, t: usize, index: Option<usize>) {
        self.teams[t].active = index;
        self.ctx
            .state
            .set(&format!("team_battle.team.{}.active_player", t + 1), index.map(|i| i + 1));
    }

    fn active_changed(&mut self, (t, i): Who, active: bool) {
        if !active {
            if self.teams[t].active == Some(i) {
                self.set_active_index(t, None);
            }
            return;
        }
        let previous = self.teams[t].active;
        let new_player = previous != Some(i);
        self.set_active_index(t, Some(i));
        if let Some(prev) = previous.filter(|&p| new_player && self.p((t, p)).dead && self.limited && !self.swapping && !self.bulk) {
            self.history[t].push(prev);
        }
        for other in 0..self.teams[t].players.len() {
            if other != i && self.teams[t].players[other].active {
                self.set_active((t, other), false);
            }
        }
        if new_player && !self.swapping && !self.bulk && self.mode == Mode::FirstTo {
            self.reset_first_to_winners(1 - t);
        }
    }

    /// The team's player (from 0) plays.
    pub fn set_active_player(&mut self, t: usize, index: usize) {
        if index < self.teams[t].players.len() {
            self.set_active((t, index), true);
        }
    }

    /// The next player in line who isn't out plays; returns whether it changed.
    pub fn next_active(&mut self, t: usize) -> bool {
        let n = self.teams[t].players.len() as isize;
        if self.team_is_out(t) || n == 0 {
            return false;
        }
        let start = self.teams[t].active.map_or(-1, |a| a as isize);
        for step in 1..=n {
            let index = (start + step).rem_euclid(n);
            if !self.teams[t].players[index as usize].dead {
                if index == start {
                    return false;
                }
                self.set_active((t, index as usize), true);
                return true;
            }
        }
        false
    }

    fn eliminated_changed(&mut self, (t, i): Who, dead: bool) {
        // With limited plays the team picks who's next
        if self.swapping || self.bulk || self.limited {
            return;
        }
        if dead && self.teams[t].active == Some(i) && self.auto_advance && self.next_active(t) {
            self.history[t].push(i);
        }
    }

    /// First To: reaching the amount eliminates the opponent; going back under it brings them back.
    fn reached(&mut self, w: Who, reached: bool) {
        if self.mode != Mode::FirstTo || self.swapping || self.bulk {
            return;
        }
        let o = 1 - w.0;
        if reached {
            if self.victims.iter().any(|(winner, _)| *winner == w) {
                return;
            }
            let Some(victim) = self.teams[o].active.filter(|&v| !self.teams[o].players[v].dead) else {
                return;
            };
            self.victims.push((w, (o, victim)));
            self.set_dead((o, victim), true);
        } else {
            let Some(pos) = self.victims.iter().position(|(winner, _)| *winner == w) else {
                return;
            };
            let (_, (_, victim)) = self.victims.remove(pos);
            if victim >= self.teams[o].players.len() {
                return;
            }
            if self.history[o].last() == Some(&victim) {
                self.history[o].pop();
                self.set_active((o, victim), true);
            }
            self.set_dead((o, victim), false);
        }
    }

    fn reset_first_to_winners(&mut self, t: usize) {
        for i in 0..self.teams[t].players.len() {
            if let Some(pos) = self.victims.iter().position(|(winner, _)| *winner == (t, i)) {
                self.victims.remove(pos);
                self.reset_spinner((t, i));
            }
        }
    }

    // ---------------------------------------------------- scoring

    /// The team scored: in Stock Pool the other team's active player loses a stock,
    /// in First To the team's active player wins a game.
    pub fn team_scored(&mut self, t: usize) {
        let target = match self.mode {
            Mode::StockPool => self.teams[1 - t].active.map(|i| (1 - t, i)),
            Mode::FirstTo => self.teams[t].active.map(|i| (t, i)),
        };
        if let Some(w) = target {
            let s = self.p(w).spinner;
            match self.mode {
                Mode::StockPool if s > 0 => self.set_spinner(w, s - 1),
                Mode::FirstTo if s < self.value => self.set_spinner(w, s + 1),
                _ => {}
            }
        }
    }

    pub fn undo_team_scored(&mut self, t: usize) {
        let target = match self.mode {
            Mode::StockPool => {
                let o = 1 - t;
                let mut target = self.teams[o].active;
                // No stock taken from the active player yet: the last was from the one auto advance replaced
                if !self.history[o].is_empty() && target.is_none_or(|a| self.teams[o].players[a].spinner >= self.value) {
                    let previous = self.history[o].pop().unwrap();
                    if previous < self.teams[o].players.len() {
                        self.set_active((o, previous), true);
                        target = Some(previous);
                    }
                }
                target.map(|i| (o, i))
            }
            Mode::FirstTo => self.teams[t].active.map(|i| (t, i)),
        };
        if let Some(w) = target {
            let s = self.p(w).spinner;
            match self.mode {
                Mode::StockPool if s < self.value => self.set_spinner(w, s + 1),
                Mode::FirstTo if s > 0 => self.set_spinner(w, s - 1),
                _ => {}
            }
        }
    }

    pub fn reset_all_stocks(&mut self) {
        self.bulk = true;
        for w in self.all() {
            self.reset_spinner(w);
        }
        self.clear_tracking();
        self.bulk = false;
    }

    pub fn reset_everything(&mut self) {
        self.bulk = true;
        for w in self.all() {
            self.clear_player(w);
            self.set_active(w, false);
        }
        self.clear_tracking();
        self.set_battle_value(self.default_value(self.mode));
        self.bulk = true;
        for t in 0..2 {
            if !self.teams[t].players.is_empty() && self.first_player_starts() {
                self.set_active((t, 0), true);
            }
        }
        self.bulk = false;
    }

    // ---------------------------------------------------- plays and status

    pub fn eliminations(&self, t: usize) -> usize {
        self.teams[t].players.iter().filter(|p| p.dead).count()
    }

    pub fn plays_left(&self, t: usize) -> usize {
        self.plays().saturating_sub(self.eliminations(t))
    }

    pub fn team_is_out(&self, t: usize) -> bool {
        !self.teams[t].players.is_empty() && self.plays_left(t) == 0
    }

    fn has_played(&self, w: Who) -> bool {
        let p = self.p(w);
        let start = if self.mode == Mode::StockPool { self.value } else { 0 };
        p.active || p.dead || p.spinner != start
    }

    /// "playing", "out", "on_deck" or "unused" (the team is out without them playing).
    pub fn status(&self, w: Who) -> &'static str {
        let p = self.p(w);
        match () {
            _ if p.dead => "out",
            _ if p.active => "playing",
            _ if self.team_is_out(w.0) => "unused",
            _ => "on_deck",
        }
    }

    /// Every player's stocks added up; with limited plays only those who can still play.
    pub fn stocks_left(&self, t: usize) -> i64 {
        let players = &self.teams[t].players;
        if !self.limited {
            return players.iter().map(|p| p.spinner).sum();
        }
        let mut alive: Vec<usize> = (0..players.len()).filter(|&i| !players[i].dead).collect();
        alive.sort_by_key(|&i| !self.has_played((t, i)));
        alive.iter().take(self.plays_left(t)).map(|&i| players[i].spinner).sum()
    }

    fn team_export(&mut self, t: usize) {
        self.set(&format!("team{}_spinner-total", t + 1), self.stocks_left(t));
        self.set(&format!("team{}_total-score", t + 1), self.teams[t].score);
        if self.swapping {
            return;
        }
        let mut order: Vec<usize> = self.order[t]
            .iter()
            .copied()
            .filter(|&i| i < self.teams[t].players.len() && self.has_played((t, i)))
            .collect();
        for i in 0..self.teams[t].players.len() {
            if self.has_played((t, i)) && !order.contains(&i) {
                order.push(i);
            }
        }
        for i in 0..self.teams[t].players.len() {
            let path = self.path((t, i));
            self.ctx.state.set(&format!("{path}.status"), self.status((t, i)));
            self.ctx
                .state
                .set(&format!("{path}.play_order"), order.iter().position(|&o| o == i).map(|o| o + 1));
        }
        self.order[t] = order;
        self.set(&format!("team.{}.plays_left", t + 1), self.plays_left(t));
    }

    fn total_export(&mut self) {
        self.set("battle_value", self.value);
        self.set("plays", self.plays());
        self.team_export(0);
        self.team_export(1);
    }

    // ---------------------------------------------------- teams

    pub fn edit_team(&mut self, t: usize, f: impl FnOnce(&mut BattleTeam)) {
        f(&mut self.teams[t]);
        self.export_team(t);
        self.team_export(t);
    }

    pub fn export_team(&self, t: usize) {
        let team = &self.teams[t];
        let n = t + 1;
        self.set(&format!("team.{n}.sponsor"), team.name.clone());
        self.set(&format!("team.{n}.short_name"), team.short_name.trim());
        self.set(&format!("team.{n}.color"), team.color.clone());
        let logo = format!("./user_data/team_logo/{}.png", team.name.to_lowercase());
        let logo = (!team.name.is_empty() && self.ctx.games.path(&logo).exists()).then_some(logo);
        self.set(&format!("team.{n}.logo"), logo);
    }

    pub fn set_phase(&mut self, phase: &str) {
        self.phase = phase.into();
        self.set("phase", phase);
    }

    pub fn set_match(&mut self, round: &str) {
        self.round = round.into();
        self.set("match", round);
    }

    pub fn state(&self) -> Value {
        self.ctx.state.get("team_battle").unwrap_or(json!({}))
    }
}
