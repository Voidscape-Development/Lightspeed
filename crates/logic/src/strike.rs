//! Stage striking for one scoreboard, with undo/redo and the teams' pages' character picks.

use crate::{Store, int};
use serde_json::{Map, Value, json};
use std::collections::BTreeMap;
use std::sync::Arc;

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Ruleset {
    pub name: String,
    pub neutral: Vec<String>,
    pub counterpick: Vec<String>,
    pub ban_by_max_games: Map<String, Value>,
    pub use_dsr: bool,
    pub use_mdsr: bool,
    pub ban_count: usize,
    pub strike_order: Vec<usize>,
    pub videogame: String,
}

impl Ruleset {
    /// From user_data/rulesets.json (stages by en_name) or the state (stage data), given the game's stages.
    pub fn from_json(v: &Value, stages: &[Value]) -> Self {
        let codenames = |key: &str| -> Vec<String> {
            let list = v[key].as_array().cloned().unwrap_or_default();
            list.iter()
                .filter_map(|s| match s {
                    Value::String(name) => stages.iter().find(|st| st["en_name"] == *name || st["codename"] == *name)?["codename"]
                        .as_str()
                        .map(String::from),
                    s => s["codename"].as_str().map(String::from),
                })
                .collect()
        };
        Self {
            name: v["name"].as_str().unwrap_or("").into(),
            neutral: codenames("neutralStages"),
            counterpick: codenames("counterpickStages"),
            ban_by_max_games: v["banByMaxGames"].as_object().cloned().unwrap_or_default(),
            use_dsr: v["useDSR"] == true,
            use_mdsr: v["useMDSR"] == true,
            ban_count: int(Some(&v["banCount"])).max(0) as usize,
            strike_order: v["strikeOrder"]
                .as_array()
                .map(|o| o.iter().map(|n| int(Some(n)).max(0) as usize).collect())
                .unwrap_or_default(),
            videogame: v["videogame"].as_str().unwrap_or("").into(),
        }
    }

    /// As HyperDrive exports it: stage data in the state, en_names when `saved`.
    pub fn to_json(&self, stages: &[Value], saved: bool) -> Value {
        let list = |codenames: &[String]| -> Vec<Value> {
            codenames
                .iter()
                .filter_map(|c| stages.iter().find(|s| s["codename"] == c.as_str()))
                .map(|s| if saved { s["en_name"].clone() } else { s.clone() })
                .collect()
        };
        json!({
            "name": self.name, "neutralStages": list(&self.neutral), "counterpickStages": list(&self.counterpick),
            "banByMaxGames": self.ban_by_max_games, "useDSR": self.use_dsr, "useMDSR": self.use_mdsr,
            "banCount": self.ban_count, "strikeOrder": self.strike_order, "videogame": self.videogame, "errors": [],
        })
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Strike {
    pub game: usize,
    pub player: i8,
    pub step: usize,
    pub striked: Vec<Vec<String>>,
    pub striked_by: [Vec<String>; 2],
    pub won: [Vec<Option<String>>; 2],
    pub picked: Vec<Option<String>>,
    pub selected: Option<String>,
    pub last_winner: i8,
    pub gentlemans: bool,
    /// Team (1 or 2) whose page made this state, None for HyperDrive or a page for both teams.
    pub actor: Option<u8>,
}

impl Default for Strike {
    fn default() -> Self {
        Self {
            game: 0,
            player: -1,
            step: 0,
            striked: vec![vec![]],
            striked_by: Default::default(),
            won: Default::default(),
            picked: vec![],
            selected: None,
            last_winner: -1,
            gentlemans: false,
            actor: None,
        }
    }
}

impl Strike {
    fn reset(&mut self) {
        self.striked = vec![vec![]];
        self.selected = None;
        self.striked_by = Default::default();
        self.gentlemans = false;
    }
}

/// Characters picked for the next game, applied once both teams sent theirs.
#[derive(Clone, Debug, PartialEq)]
pub struct CharacterSelect {
    pub game: usize,
    pub teams: [Option<Value>; 2],
    pub score: Option<[i64; 2]>,
}

/// Picks ready for the scoreboard, by team number.
pub type Picks = BTreeMap<u8, Value>;

pub struct StageStrike {
    pub number: i64,
    pub ruleset: Ruleset,
    store: Arc<dyn Store>,
    history: Vec<Strike>,
    index: usize,
    pub character_select: Option<CharacterSelect>,
    /// Team acting right now, stamped on the states it makes.
    pub actor: Option<u8>,
    /// A game result one team reported, waiting for the other: (winner, team).
    pub pending: Option<(u8, u8)>,
    character_lock: Option<([i64; 2], [bool; 2])>,
}

impl StageStrike {
    pub fn new(number: i64, store: Arc<dyn Store>) -> Self {
        Self {
            number,
            ruleset: Ruleset::default(),
            store,
            history: vec![Strike::default()],
            index: 0,
            character_select: None,
            actor: None,
            pending: None,
            character_lock: None,
        }
    }

    pub fn current(&self) -> &Strike {
        &self.history[self.index]
    }

    pub fn history_len(&self) -> usize {
        self.history.len()
    }

    fn add(&mut self, mut state: Strike, overwrite: bool) {
        self.history.truncate(self.index + 1);
        state.actor = self.actor;
        self.pending = None;
        if overwrite {
            self.history[self.index] = state;
        } else {
            self.history.push(state);
            self.index += 1;
        }
        if self.history.len() > 10 {
            self.history.remove(0);
            self.index -= 1;
        }
        self.export();
    }

    pub fn can_undo(&self, team: Option<u8>) -> bool {
        self.index > 0 && (team.is_none() || self.current().actor == team)
    }

    pub fn can_redo(&self, team: Option<u8>) -> bool {
        self.history.get(self.index + 1).is_some_and(|s| team.is_none() || s.actor == team)
    }

    pub fn undo(&mut self) {
        self.pending = None;
        self.index = self.index.saturating_sub(1);
        self.export();
    }

    pub fn redo(&mut self) {
        self.pending = None;
        self.index = (self.index + 1).min(self.history.len() - 1);
        self.export();
    }

    pub fn initialize(&mut self) {
        self.character_select = None;
        self.add(Strike::default(), false);
    }

    pub fn set_ruleset(&mut self, ruleset: Ruleset) {
        self.ruleset = ruleset;
        self.initialize();
    }

    pub fn export(&mut self) {
        let s = self.current().clone();
        if self.character_select.as_ref().is_some_and(|c| c.game > s.game) {
            self.character_select = None;
        }
        if s.selected.is_none() {
            self.pending = None;
        }
        let next = self.history.get(self.index + 1).map(|n| n.actor);
        let data = s.selected.as_ref().and_then(|c| self.store.get(&format!("game.stages.{c}")));
        let value = json!({
            "currGame": s.game,
            "currPlayer": s.player,
            "currStep": s.step,
            "strikedStages": s.striked,
            "strikedBy": s.striked_by,
            "stagesWon": s.won,
            "stagesPicked": s.picked,
            "selectedStage": s.selected,
            "selectedStageData": data,
            "lastWinner": s.last_winner,
            "gentlemans": s.gentlemans,
            "characterSelect": self.character_select_state(),
            "characterLock": self.character_lock_state(self.score()),
            "pendingWinner": self.pending.map(|(winner, team)| json!({"winner": winner, "team": team})),
            "lastActor": s.actor,
            "nextActor": next.flatten(),
            "canUndo": self.index > 0,
            "canRedo": next.is_some(),
        });
        self.store.set(&format!("score.{}.stage_strike", self.number), value);
    }

    /// The stage of each game for the scoreboard's game report, from the latest state.
    pub fn report_stages(&self) -> Vec<(usize, String)> {
        let last = self.history.last().unwrap();
        let mut out: Vec<_> = last.picked.iter().enumerate().filter_map(|(i, s)| Some((i, s.clone()?))).collect();
        out.extend(last.selected.clone().map(|s| (last.game, s)));
        out
    }

    pub fn rps_result(&mut self, player: i8) {
        if self.current().player != -1 {
            return;
        }
        let mut s = self.current().clone();
        s.last_winner = player;
        s.player = player;
        self.add(s, false);
    }

    pub fn is_striked(&self, stage: &str, previously: bool) -> bool {
        let rounds = &self.current().striked;
        let rounds = if previously { &rounds[..rounds.len() - 1] } else { &rounds[..] };
        rounds.iter().any(|r| r.iter().any(|s| s == stage))
    }

    pub fn banned(&self) -> Vec<Option<String>> {
        let s = self.current();
        if self.ruleset.use_dsr {
            s.picked.clone()
        } else if self.ruleset.use_mdsr && s.last_winner != -1 {
            s.won[(s.last_winner as usize + 1) % 2].clone()
        } else {
            vec![]
        }
    }

    pub fn is_banned(&self, stage: &str) -> bool {
        self.banned().iter().any(|s| s.as_deref() == Some(stage))
    }

    pub fn strike_number(&self) -> usize {
        let s = self.current();
        if s.game == 0 {
            return self.ruleset.strike_order.get(s.step).copied().unwrap_or(0);
        }
        if self.ruleset.ban_count != 0 {
            return self.ruleset.ban_count;
        }
        let best_of = int(self.store.get(&format!("score.{}.best_of", self.number)).as_ref());
        int(self.ruleset.ban_by_max_games.get(&best_of.to_string())).max(0) as usize
    }

    pub fn is_picking(&self) -> bool {
        let s = self.current();
        s.gentlemans
            || if s.game > 0 {
                s.step > 0
            } else {
                s.step >= self.ruleset.strike_order.len()
            }
    }

    pub fn stage_clicked(&mut self, stage: &str) {
        let s = self.current();
        if s.player == -1 && !s.gentlemans {
            return;
        }
        let mut new = s.clone();
        if self.is_picking() {
            if !s.gentlemans
                && (self.is_banned(stage)
                    || self.is_striked(stage, false)
                    || s.game == 0 && !self.ruleset.neutral.iter().any(|n| n == stage))
            {
                return;
            }
            new.selected = Some(stage.into());
        } else if !self.is_striked(stage, true) && !self.is_banned(stage) {
            let round = &mut new.striked[s.step];
            if let Some(i) = round.iter().position(|x| x == stage) {
                round.remove(i);
                if let Some(by) = new.striked_by.iter_mut().find(|by| by.iter().any(|x| x == stage)) {
                    by.retain(|x| x != stage);
                }
            } else if round.len() < self.strike_number() {
                round.push(stage.into());
                new.striked_by[s.player as usize].push(stage.into());
            } else {
                return;
            }
        } else {
            return;
        }
        self.add(new, false);
    }

    pub fn confirm_clicked(&mut self, overwrite: bool) {
        let s = self.current();
        if s.player == -1 || s.selected.is_some() || self.is_picking() || s.striked[s.step].len() != self.strike_number() {
            return;
        }
        let mut new = s.clone();
        new.step += 1;
        new.player = (new.player + 1) % 2;
        new.striked.push(vec![]);
        if new.game == 0 && new.step >= self.ruleset.strike_order.len() {
            let left: Vec<_> = self
                .ruleset
                .neutral
                .iter()
                .filter(|n| !new.striked.iter().flatten().any(|x| x == *n))
                .collect();
            if let [only] = left[..] {
                new.selected = Some(only.clone());
            }
        }
        self.add(new, overwrite);
    }

    pub fn set_gentlemans(&mut self, value: bool) {
        let mut new = self.current().clone();
        new.reset();
        new.gentlemans = value;
        new.player = new.last_winner;
        new.step = 0;
        let game = new.game;
        self.add(new, false);
        if !value && game > 0 && self.strike_number() == 0 {
            self.confirm_clicked(true);
        }
    }

    pub fn match_winner(&mut self, id: u8) {
        let mut new = self.current().clone();
        new.game += 1;
        new.step = 0;
        new.won[id as usize].push(new.selected.clone());
        new.picked.push(new.selected.clone());
        new.player = id as i8;
        new.reset();
        new.last_winner = id as i8;
        self.character_select = Some(CharacterSelect {
            game: new.game,
            teams: [None, None],
            score: None,
        });
        self.add(new, false);
        if self.strike_number() == 0 {
            self.confirm_clicked(true);
        }
    }

    /// A game's winner (0 or 1) reported by a team's page, or by HyperDrive with team None.
    /// A team's report waits for the other team's; -1 takes it back. Returns whether it was applied.
    pub fn report_winner(&mut self, winner: i64, team: Option<u8>) -> bool {
        let Some(team) = team else {
            if matches!(winner, 0 | 1) {
                self.match_winner(winner as u8);
                return true;
            }
            return false;
        };
        match winner {
            -1 => {
                if self.pending.is_some_and(|(_, t)| t == team) {
                    self.pending = None;
                    self.export();
                }
                false
            }
            0 | 1 if self.current().selected.is_some() => {
                if self.pending.is_some_and(|(w, t)| t != team && w as i64 == winner) {
                    self.actor = None;
                    self.match_winner(winner as u8);
                    return true;
                }
                self.pending = Some((winner as u8, team));
                self.export();
                false
            }
            _ => false,
        }
    }

    pub fn score(&self) -> [i64; 2] {
        [1, 2].map(|t| int(self.store.get(&format!("score.{}.team.{t}.score", self.number)).as_ref()))
    }

    pub fn character_select_state(&self) -> Value {
        match &self.character_select {
            None => json!({"active": false, "game": null, "submitted": {"1": false, "2": false}}),
            Some(c) => json!({"active": true, "game": c.game, "submitted": {"1": c.teams[0].is_some(), "2": c.teams[1].is_some()}}),
        }
    }

    fn locked(&self, score: [i64; 2]) -> [bool; 2] {
        self.character_lock.filter(|(s, _)| *s == score).map_or([false; 2], |(_, l)| l)
    }

    pub fn character_lock_state(&self, score: [i64; 2]) -> Value {
        let [a, b] = self.locked(score);
        json!({"score": score, "locked": {"1": a, "2": b}})
    }

    pub fn characters_locked(&self, score: [i64; 2], team: u8) -> bool {
        matches!(team, 1 | 2) && self.locked(score)[team as usize - 1]
    }

    /// Characters picked on the character select page, once per team per score.
    /// Returns (accepted, picks ready for the scoreboard).
    pub fn select_characters(&mut self, picks: &Value, team: Option<u8>) -> (bool, Option<Picks>) {
        let score = self.score();
        let teams = team.map_or(vec![1, 2], |t| vec![t]);
        if teams.iter().any(|&t| self.characters_locked(score, t)) {
            return (false, None);
        }
        if self.character_select.as_ref().is_some_and(|c| c.score.is_some_and(|s| s != score)) {
            self.character_select = None;
        }
        let mut locked = self.locked(score);
        teams
            .iter()
            .filter(|t| matches!(t, 1 | 2))
            .for_each(|&t| locked[t as usize - 1] = true);
        self.character_lock = Some((score, locked));
        let ready = self.report_characters(picks, team);
        if let Some(c) = &mut self.character_select {
            c.score = Some(score);
        }
        self.export();
        (true, ready)
    }

    /// Takes the characters picked by a team, or by both with team None: `{team: {player: [[character, skin], ...]}}`.
    /// A team's picks wait for the other team's; returns them all once every team sent theirs.
    pub fn report_characters(&mut self, picks: &Value, team: Option<u8>) -> Option<Picks> {
        let empty = Map::new();
        let picks = picks.as_object().unwrap_or(&empty);
        let teams: Vec<u8> = team.map_or_else(|| picks.keys().filter_map(|k| k.parse().ok()).collect(), |t| vec![t]);
        if team.is_none() && self.character_select.is_none() {
            return Some(picks.iter().filter_map(|(k, v)| Some((k.parse().ok()?, v.clone()))).collect());
        }
        let game = self.current().game;
        let select = self.character_select.get_or_insert(CharacterSelect {
            game,
            teams: [None, None],
            score: None,
        });
        for t in teams.into_iter().filter(|t| matches!(t, 1 | 2)) {
            let p = picks.get(&t.to_string()).filter(|p| !p.is_null()).cloned().unwrap_or(json!({}));
            select.teams[t as usize - 1] = Some(p);
        }
        let ready = match &select.teams {
            [Some(a), Some(b)] => Some(Picks::from([(1, a.clone()), (2, b.clone())])),
            _ => None,
        };
        if ready.is_some() {
            self.character_select = None;
        }
        self.export();
        ready
    }
}
