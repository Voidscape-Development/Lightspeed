//! The Player List (HyperDrive's PlayerListWidget): slots of players, e.g. a top 8, exported as
//! `player_list.slot.<n>` and filled by hand or from the event's standings.

use crate::scoreboard::{Pick, Player, apply_player_data, export_characters_at, export_player_at};
use lightspeed_tournament::{AppContext, Manager};
use serde_json::{Value, json};
use std::sync::Arc;

const BASE: &str = "player_list";

#[derive(Clone, Debug, Default)]
pub struct Slot {
    pub name: String,
    pub score: i64,
    pub players: Vec<Player>,
}

pub struct PlayerList {
    pub ctx: Arc<AppContext>,
    pub manager: Option<Arc<Manager>>,
    pub slots: Vec<Slot>,
    pub players: usize,
    pub characters: usize,
    pub show_scores: bool,
    /// Standings being loaded: (done, total)
    pub loading: Option<(usize, usize)>,
}

impl PlayerList {
    pub fn new(ctx: Arc<AppContext>, manager: Option<Arc<Manager>>) -> Self {
        ctx.state.set(BASE, json!({}));
        let mut l = Self {
            ctx,
            manager,
            slots: vec![],
            players: 1,
            characters: 1,
            show_scores: false,
            loading: None,
        };
        l.set_slots(8);
        l
    }

    fn path(s: usize) -> String {
        format!("{BASE}.slot.{}", s + 1)
    }

    fn player_path(s: usize, p: usize) -> String {
        format!("{}.player.{}", Self::path(s), p + 1)
    }

    fn empty_player(&self) -> Player {
        Player {
            picks: vec![Pick::default(); self.characters],
            ..Default::default()
        }
    }

    pub fn set_slots(&mut self, n: usize) {
        while self.slots.len() > n {
            self.slots.pop();
            self.ctx.state.unset(&Self::path(self.slots.len()));
        }
        while self.slots.len() < n {
            let s = self.slots.len();
            self.slots.push(Slot {
                players: vec![self.empty_player(); self.players],
                ..Default::default()
            });
            self.set_slot(s, Some(String::new()), Some(0));
            (0..self.players).for_each(|p| self.export_player(s, p));
        }
    }

    pub fn set_players(&mut self, n: usize) {
        self.players = n;
        for s in 0..self.slots.len() {
            let old = self.slots[s].players.len();
            let empty = self.empty_player();
            self.slots[s].players.resize(n, empty);
            (n..old).for_each(|p| self.ctx.state.unset(&Self::player_path(s, p)));
            (old..n).for_each(|p| self.export_player(s, p));
        }
    }

    pub fn set_characters(&mut self, n: usize) {
        self.characters = n;
        for (s, slot) in self.slots.iter_mut().enumerate() {
            for (p, pl) in slot.players.iter_mut().enumerate() {
                pl.picks.resize_with(n, Pick::default);
                export_characters_at(&self.ctx, &Self::player_path(s, p), &pl.picks, false);
            }
        }
    }

    /// Changes a slot's name and score, each when given.
    pub fn set_slot(&mut self, s: usize, name: Option<String>, score: Option<i64>) {
        let Some(slot) = self.slots.get_mut(s) else { return };
        if let Some(name) = name {
            self.ctx.state.set(&format!("{}.name", Self::path(s)), name.as_str());
            slot.name = name;
        }
        if let Some(score) = score {
            slot.score = score;
            self.ctx.state.set(&format!("{}.score", Self::path(s)), score);
        }
    }

    pub fn export_player(&self, s: usize, p: usize) {
        export_player_at(&self.ctx, &Self::player_path(s, p), &self.slots[s].players[p], false);
    }

    /// Changes a player and exports them.
    pub fn edit(&mut self, s: usize, p: usize, f: impl FnOnce(&mut Player)) {
        if let Some(pl) = self.slots.get_mut(s).and_then(|slot| slot.players.get_mut(p)) {
            f(pl);
            self.export_player(s, p);
        }
    }

    pub fn clear_player(&mut self, s: usize, p: usize) {
        let empty = self.empty_player();
        self.edit(s, p, |pl| *pl = empty);
        for key in ["online_avatar", "wins", "losses", "winPercentage"] {
            self.ctx.state.unset(&format!("{}.{key}", Self::player_path(s, p)));
        }
    }

    /// Fills a player from a page's, the database's or the standings' data.
    pub fn set_player_data(&mut self, s: usize, p: usize, data: &Value) {
        if self.slots.get(s).is_none_or(|slot| p >= slot.players.len()) {
            return;
        }
        self.clear_player(s, p);
        let pl = &mut self.slots[s].players[p];
        let d = apply_player_data(&self.ctx, self.manager.as_ref(), pl, data, false, false, false);
        for key in ["wins", "losses", "winPercentage"].into_iter().filter(|k| !d[k].is_null()) {
            self.ctx.state.set(&format!("{}.{key}", Self::player_path(s, p)), d[key].clone());
        }
        self.export_player(s, p);
    }

    /// Fills the list from the standings: [{name, players, wins, losses, winPercentage}, ...].
    pub fn load_standings(&mut self, data: &[Value]) {
        let Some(first) = data.first() else { return };
        let _block = self.ctx.state.save_block();
        self.set_players(first["players"].as_array().map_or(0, Vec::len));
        self.set_slots(data.len());
        for (s, team) in data.iter().enumerate() {
            self.set_slot(s, Some(team["name"].as_str().unwrap_or("").to_string()), None);
            for (key, value) in [("wins", "wins"), ("loses", "losses"), ("winPercentage", "winPercentage")] {
                self.ctx.state.set(&format!("{}.{key}", Self::path(s)), team[value].clone());
            }
            for p in 0..self.players {
                match team["players"].get(p) {
                    Some(player) => {
                        let mut player = player.clone();
                        for key in ["wins", "losses", "winPercentage"] {
                            player[key] = team[key].clone();
                        }
                        self.set_player_data(s, p, &player);
                    }
                    None => self.clear_player(s, p),
                }
            }
        }
    }

    /// The slot's players' tags, shown when it has no name.
    pub fn placeholder(&self, s: usize) -> String {
        let tags: Vec<String> = self.slots[s].players.iter().map(Player::tag).filter(|t| !t.is_empty()).collect();
        if tags.is_empty() { "Team Name".into() } else { tags.join(" / ") }
    }
}
