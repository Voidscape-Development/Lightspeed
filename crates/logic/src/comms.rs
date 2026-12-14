//! The commentators, exported as `commentary.<n>` (CommentaryWidget).

use crate::scoreboard::{Pick, Player, export_player_at, fill_player, merge_mains};
use lightspeed_core::json::ValueExt;
use lightspeed_db::make_tag;
use lightspeed_tournament::{AppContext, Manager};
use serde_json::{Value, json};
use std::sync::Arc;

pub struct Commentary {
    pub ctx: Arc<AppContext>,
    pub manager: Option<Arc<Manager>>,
    pub players: Vec<Player>,
    pub characters: usize,
}

impl Commentary {
    pub fn new(ctx: Arc<AppContext>, manager: Option<Arc<Manager>>) -> Self {
        ctx.state.set("commentary", json!({}));
        let mut c = Self {
            ctx,
            manager,
            players: vec![],
            characters: 1,
        };
        c.set_count(2);
        c
    }

    pub fn set_count(&mut self, n: usize) {
        while self.players.len() < n {
            self.players.push(Player {
                picks: vec![Pick::default(); self.characters],
                ..Default::default()
            });
            self.export(self.players.len() - 1);
        }
        self.players.truncate(n);
        let keys = self
            .ctx
            .state
            .get("commentary")
            .and_then(|c| c.as_object().map(|o| o.keys().cloned().collect::<Vec<_>>()));
        for k in keys.unwrap_or_default() {
            if k.parse::<usize>().map_or(true, |i| i > n) {
                self.ctx.state.unset(&format!("commentary.{k}"));
            }
        }
    }

    pub fn set_characters(&mut self, n: usize) {
        self.characters = n.max(1);
        for i in 0..self.players.len() {
            self.players[i].picks.resize_with(self.characters, Pick::default);
            self.export(i);
        }
    }

    pub fn export(&self, i: usize) {
        export_player_at(&self.ctx, &format!("commentary.{}", i + 1), &self.players[i], false);
    }

    pub fn edit(&mut self, i: usize, f: impl FnOnce(&mut Player)) {
        if let Some(p) = self.players.get_mut(i) {
            f(p);
            self.export(i);
        }
    }

    /// Fills commentator `i` (from 0, added when missing) from `data`, merged over their database entry.
    pub fn set_data(&mut self, i: usize, data: &Value, from_db: bool, clear: bool, no_mains: bool) {
        if i >= self.players.len() {
            self.set_count(i + 1);
        }
        if clear {
            let picks = if no_mains {
                std::mem::take(&mut self.players[i].picks)
            } else {
                vec![Pick::default(); self.characters]
            };
            self.players[i] = Player {
                picks,
                ..Default::default()
            };
        }
        let mut data = data.as_object().cloned().unwrap_or_default();
        if !from_db {
            let tag = make_tag(
                data.get("prefix").and_then(Value::as_str),
                data.get("gamerTag").and_then(Value::as_str),
            );
            if let Some(saved) = self.ctx.db.get(&tag) {
                self.set_data(i, &saved.clone().into(), true, false, no_mains);
                if self.ctx.settings.get_bool("general.disable_overwrite") {
                    data.extend(saved);
                }
            }
        }
        if let Some(m) = &self.manager {
            m.enrich_player(&mut data, true);
        }
        let d = Value::Object(data);
        fill_player(&mut self.players[i], &d);
        if d["mains"].truthy() && !no_mains {
            merge_mains(&self.ctx, &mut self.players[i].picks, &d["mains"]);
        }
        self.export(i);
    }

    /// Loads commentator `i` from the database by tag; false when nobody has it.
    pub fn load_from_tag(&mut self, i: usize, tag: &str, no_mains: bool) -> bool {
        if i >= self.players.len() {
            self.set_count(i + 1);
        }
        let Some(player) = self.ctx.db.get(tag).or_else(|| self.ctx.db.get_by_gamer_tag(tag)) else {
            return false;
        };
        self.set_data(i, &player.into(), false, true, no_mains);
        true
    }

    pub fn swap(&mut self, a: usize, b: usize) {
        if a < self.players.len() && b < self.players.len() {
            self.players.swap(a, b);
            self.export(a);
            self.export(b);
        }
    }
}
