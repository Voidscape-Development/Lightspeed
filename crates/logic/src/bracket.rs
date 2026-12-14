//! Brackets of every format as matches and the links between them (BracketModel). A match's two
//! slots each say where their player comes from (a seed, the winner or loser of another match, a
//! bye...), so the same code places players, works out results, names rounds and ranks players,
//! whether the bracket was generated here or loaded from start.gg.

use indexmap::IndexMap;
use lightspeed_core::json::{ValueExt, py_str};
use serde_json::{Map, Value, json};
use std::collections::{BTreeMap, HashMap, HashSet};

/// Player ids are 1-based indexes in the bracket's player list
pub const BYE: i64 = -1;
/// Not known yet, e.g. the winner of a match that hasn't been played
pub const PENDING: i64 = -2;

pub const SINGLE: &str = "SINGLE_ELIMINATION";
pub const DOUBLE: &str = "DOUBLE_ELIMINATION";
pub const ROUND_ROBIN: &str = "ROUND_ROBIN";
pub const SWISS: &str = "SWISS";
pub const TYPES: [&str; 4] = [SINGLE, DOUBLE, ROUND_ROBIN, SWISS];

pub const WINNERS: &str = "winners";
pub const LOSERS: &str = "losers";
pub const GRAND_FINAL: &str = "grand_final";
pub const THIRD_PLACE: &str = "third_place";
pub const POOL: &str = "pool";
/// The order sides are laid out and played in
pub const SIDES: [&str; 5] = [WINNERS, GRAND_FINAL, THIRD_PLACE, LOSERS, POOL];

/// Standings points per set result, for round robin and swiss
const POINTS_WIN: i64 = 3;
const POINTS_DRAW: i64 = 1;

pub fn is_pool_type(t: &str) -> bool {
    t == ROUND_ROBIN || t == SWISS
}

fn side_index(side: &str) -> usize {
    SIDES.iter().position(|s| *s == side).unwrap_or(99)
}

pub fn next_power_of_2(x: usize) -> usize {
    x.max(1).next_power_of_two()
}

/// Seeds in bracket position order for `size` (a power of 2) slots, so 1 and 2 can only meet in the final.
pub fn seeding_order(size: usize) -> Vec<usize> {
    let mut order = vec![1];
    while order.len() < size {
        let total = order.len() * 2 + 1;
        order = order.iter().flat_map(|&s| [s, total - s]).collect();
    }
    order
}

/// A, B, ..., Z, AA, AB, ... like start.gg
fn identifier(index: usize) -> String {
    let (mut index, mut result) = (index + 1, String::new());
    while index > 0 {
        let rem = (index - 1) % 26;
        index = (index - 1) / 26;
        result.insert(0, (b'A' + rem as u8) as char);
    }
    result
}

pub fn seed_source(seed: i64) -> Value {
    json!({"type": "seed", "seed": seed})
}
pub fn winner_source(id: &str) -> Value {
    json!({"type": "winner", "match": id})
}
pub fn loser_source(id: &str) -> Value {
    json!({"type": "loser", "match": id})
}
/// The same player as a slot of another match (grand final reset)
pub fn slot_source(id: &str, slot: usize) -> Value {
    json!({"type": "slot", "match": id, "slot": slot})
}
pub fn bye_source() -> Value {
    json!({"type": "bye"})
}
pub fn pending_source() -> Value {
    json!({"type": "pending"})
}

fn kind(src: &Value) -> &str {
    src["type"].as_str().unwrap_or("")
}

fn src_match(src: &Value) -> Option<&str> {
    src["match"].as_str()
}

#[derive(Clone, Debug, PartialEq)]
pub struct Match {
    pub id: String,
    pub side: String,
    /// Round for pools; worked out from the links for elimination
    pub round: i64,
    pub identifier: String,
    /// Round name the provider gave it
    pub name: String,
    pub sources: [Value; 2],
    /// Players set by hand, replacing what the sources give
    pub overrides: [Option<i64>; 2],
    /// -1 is a DQ
    pub score: [i64; 2],
    pub finished: bool,
    /// Winner set by hand, or reported by the provider without a score
    pub winner_override: Option<usize>,
    pub provider_id: Option<String>,
    pub is_grand_final: bool,
    pub is_reset: bool,
    /// Round the provider put it in, for its column
    pub provider_round: Option<i64>,
    /// Where the provider said its slots come from, to spot it changing
    pub provider_slots: Value,
    // Worked out by Bracket::resolve
    pub players: [i64; 2],
    pub winner_slot: Option<usize>,
    pub winner: i64,
    pub loser: i64,
    /// Has a bye: it isn't played, and isn't shown
    pub is_bye: bool,
    /// A grand final reset that isn't needed
    pub not_needed: bool,
    /// Undecided, its winner projected by seed
    pub projected: bool,
    /// Where its winner and loser go: (match id, slot)
    pub next_win: Option<(String, usize)>,
    pub next_lose: Option<(String, usize)>,
    /// The placement its loser gets, when losing it ends their run
    pub loser_placement: Option<i64>,
    /// Layout: column in its side (from 1) and row in that column
    pub column: i64,
    pub row: usize,
}

impl Match {
    pub fn new(id: impl Into<String>, side: &str, sources: [Value; 2]) -> Self {
        Self {
            id: id.into(),
            side: side.into(),
            round: 0,
            identifier: String::new(),
            name: String::new(),
            sources,
            overrides: [None, None],
            score: [0, 0],
            finished: false,
            winner_override: None,
            provider_id: None,
            is_grand_final: false,
            is_reset: false,
            provider_round: None,
            provider_slots: Value::Null,
            players: [PENDING, PENDING],
            winner_slot: None,
            winner: PENDING,
            loser: PENDING,
            is_bye: false,
            not_needed: false,
            projected: false,
            next_win: None,
            next_lose: None,
            loser_placement: None,
            column: 0,
            row: 0,
        }
    }

    pub fn is_draw(&self) -> bool {
        self.finished && self.winner_slot.is_none() && self.score[0] == self.score[1] && self.players.iter().all(|p| *p > 0)
    }

    /// 0 or 1 for the slot that won, None if undecided or a draw.
    pub fn decide_winner(&self) -> Option<usize> {
        if !self.finished {
            return None;
        }
        if self.winner_override.is_some() {
            return self.winner_override;
        }
        match self.score {
            [-1, s2] if s2 != -1 => Some(1),
            [s1, -1] if s1 != -1 => Some(0),
            [s1, s2] if s1 != s2 => Some(if s1 > s2 { 0 } else { 1 }),
            _ => None,
        }
    }

    pub fn to_json(&self) -> Value {
        json!({
            "id": self.id, "side": self.side, "round": self.round, "identifier": self.identifier, "name": self.name,
            "sources": self.sources, "override": self.overrides, "score": self.score, "finished": self.finished,
            "winnerOverride": self.winner_override, "providerId": self.provider_id, "isGrandFinal": self.is_grand_final,
            "isReset": self.is_reset, "providerRound": self.provider_round, "providerSlots": self.provider_slots,
        })
    }

    pub fn from_json(d: &Value) -> Self {
        let pair = |v: &Value| [v[0].clone(), v[1].clone()];
        let sources = if d["sources"].truthy() {
            pair(&d["sources"])
        } else {
            [pending_source(), pending_source()]
        };
        let sources = sources.map(|s| if s.is_null() { pending_source() } else { s });
        let mut m = Match::new(py_str(&d["id"]), d["side"].as_str().unwrap_or(""), sources);
        m.round = crate::int(d.get("round"));
        m.identifier = d["identifier"].as_str().unwrap_or("").into();
        m.name = d["name"].as_str().unwrap_or("").into();
        m.overrides = [0, 1].map(|i| d["override"][i].as_i64());
        m.score = [0, 1].map(|i| crate::int(d["score"].get(i)));
        m.finished = d["finished"].truthy();
        m.winner_override = d["winnerOverride"].as_u64().filter(|w| *w < 2).map(|w| w as usize);
        m.provider_id = d["providerId"]
            .as_str()
            .map(String::from)
            .or(d["providerId"].as_i64().map(|i| i.to_string()));
        m.is_grand_final = d["isGrandFinal"].truthy();
        m.is_reset = d["isReset"].truthy();
        m.provider_round = d["providerRound"].as_i64();
        m.provider_slots = d["providerSlots"].clone();
        m
    }
}

/// A row of a pool's standings.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Standing {
    pub rank: usize,
    pub player: i64,
    pub played: i64,
    pub wins: i64,
    pub draws: i64,
    pub losses: i64,
    pub points: i64,
    pub game_wins: i64,
    pub game_losses: i64,
    pub game_diff: i64,
    pub buchholz: i64,
    pub byes: i64,
}

impl Standing {
    pub fn to_json(&self) -> Value {
        json!({"rank": self.rank, "playerId": self.player, "played": self.played, "wins": self.wins, "draws": self.draws,
            "losses": self.losses, "points": self.points, "gameWins": self.game_wins, "gameLosses": self.game_losses,
            "gameDiff": self.game_diff, "buchholz": self.buchholz, "byes": self.byes})
    }
}

/// A pool match's result: the slot that won, or a draw.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Outcome {
    Won(usize),
    Draw,
}

#[derive(Clone, Debug)]
pub struct Bracket {
    pub kind: String,
    /// The player ids of its seeds, best first: a player (> 0), BYE or PENDING
    pub seeds: Vec<i64>,
    pub matches: IndexMap<String, Match>,
    /// Names typed in for rounds, by round_key
    pub round_names: Map<String, Value>,
    /// Loaded from the provider: results come from it
    pub from_provider: bool,
    /// Players come out of it to another bracket instead of it having a champion
    pub progressions_out: usize,
    /// Swiss: how many rounds are played
    pub total_rounds: usize,
    /// Round robin and swiss: players sitting out each round
    pub byes: IndexMap<String, Vec<i64>>,
    /// The provider's entrant id -> seed
    pub entrant_index: IndexMap<String, i64>,
    /// Play order, worked out by build
    pub order: Vec<String>,
    next_id: usize,
}

impl Bracket {
    pub fn new(kind: &str, seeds: Vec<i64>) -> Self {
        Self {
            kind: kind.into(),
            seeds,
            matches: IndexMap::new(),
            round_names: Map::new(),
            from_provider: false,
            progressions_out: 0,
            total_rounds: 0,
            byes: IndexMap::new(),
            entrant_index: IndexMap::new(),
            order: vec![],
            next_id: 1,
        }
    }

    pub fn is_pool(&self) -> bool {
        is_pool_type(&self.kind)
    }

    pub fn m(&self, id: &str) -> &Match {
        &self.matches[id]
    }

    fn get(&self, id: Option<&str>) -> Option<&Match> {
        id.and_then(|id| self.matches.get(id))
    }

    pub fn new_match(&mut self, side: &str, sources: [Value; 2]) -> String {
        let id = format!("m{}", self.next_id);
        self.next_id += 1;
        self.matches.insert(id.clone(), Match::new(id.clone(), side, sources));
        id
    }

    /// The links between matches, the play order and the layout, once the matches are all there.
    pub fn build(&mut self) -> Result<(), String> {
        let mut links = vec![];
        for m in self.matches.values() {
            for (slot, src) in m.sources.iter().enumerate() {
                if let Some(target) = src_match(src).filter(|t| self.matches.contains_key(*t)) {
                    links.push((target.to_string(), kind(src).to_string(), (m.id.clone(), slot)));
                }
            }
        }
        for m in self.matches.values_mut() {
            (m.next_win, m.next_lose) = (None, None);
        }
        for (target, kind, to) in links {
            let t = self.matches.get_mut(&target).unwrap();
            match kind.as_str() {
                "winner" => t.next_win = Some(to),
                "loser" => t.next_lose = Some(to),
                // Grand final into its reset
                "slot" if t.next_win.is_none() => t.next_win = Some(to),
                _ => {}
            }
        }

        // Play order: every match after the ones feeding it
        let mut incoming: HashMap<String, usize> = self.matches.keys().map(|k| (k.clone(), 0)).collect();
        let mut consumers: HashMap<String, Vec<String>> = HashMap::new();
        for m in self.matches.values() {
            for p in self.prereqs(m) {
                *incoming.get_mut(&m.id).unwrap() += 1;
                consumers.entry(p).or_default().push(m.id.clone());
            }
        }
        let key = |b: &Bracket, id: &String| {
            let m = b.m(id);
            (side_index(&m.side), if b.is_pool() { m.round } else { 0 }, id.len(), id.clone())
        };
        let mut ready: Vec<String> = self.matches.keys().filter(|k| incoming[*k] == 0).cloned().collect();
        ready.sort_by_key(|id| key(self, id));
        let mut order = vec![];
        while !ready.is_empty() {
            let id = ready.remove(0);
            for c in consumers.get(&id).cloned().unwrap_or_default() {
                let n = incoming.get_mut(&c).unwrap();
                *n -= 1;
                if *n == 0 {
                    ready.push(c);
                }
            }
            order.push(id);
            ready.sort_by_key(|id| key(self, id));
        }
        if order.len() != self.matches.len() {
            return Err("Bracket has a cycle".into());
        }
        self.order = order;

        if self.is_pool() {
            let rounds = self.pool_rounds();
            for r in &rounds {
                let ids: Vec<String> = self.order.iter().filter(|id| self.m(id).round == *r).cloned().collect();
                for (row, id) in ids.iter().enumerate() {
                    let m = self.matches.get_mut(id).unwrap();
                    m.column = rounds.iter().position(|x| x == r).unwrap() as i64 + 1;
                    m.row = row;
                }
            }
        } else {
            self.lay_out();
        }
        self.resolve(false);
        Ok(())
    }

    fn prereqs(&self, m: &Match) -> Vec<String> {
        m.sources
            .iter()
            .filter(|s| matches!(kind(s), "winner" | "loser" | "slot"))
            .filter_map(|s| src_match(s).filter(|id| self.matches.contains_key(*id)).map(String::from))
            .collect()
    }

    fn lay_out(&mut self) {
        // Column: after the matches of the same side that feed it
        let mut depth: HashMap<String, i64> = HashMap::new();
        for id in &self.order {
            let m = self.m(id);
            let d = self
                .prereqs(m)
                .iter()
                .filter(|p| self.m(p).side == m.side)
                .map(|p| depth[p] + 1)
                .max()
                .unwrap_or(1);
            depth.insert(id.clone(), d.max(1));
        }
        for side in SIDES {
            let ids: Vec<String> = self.order.iter().filter(|id| self.m(id).side == side).cloned().collect();
            let key = |id: &String| {
                // start.gg's own rounds, so each column is one of its rounds
                if self.from_provider && (side == WINNERS || side == LOSERS) {
                    self.m(id).provider_round.filter(|r| *r != 0).unwrap_or(depth[id])
                } else {
                    depth[id]
                }
            };
            let keys: Vec<i64> = ids.iter().map(key).collect();
            let mut used = keys.clone();
            used.sort();
            used.dedup();
            for (id, k) in ids.iter().zip(keys) {
                self.matches.get_mut(id).unwrap().column = used.iter().position(|u| *u == k).unwrap() as i64 + 1;
            }
        }

        // Rows: walk back from each side's last column, so matches feeding a match are next to it
        for side in SIDES {
            let side_ids: Vec<String> = self.order.iter().filter(|id| self.m(id).side == side).cloned().collect();
            let mut columns: BTreeMap<i64, Vec<String>> = BTreeMap::new();
            for id in &side_ids {
                columns.entry(self.m(id).column).or_default().push(id.clone());
            }
            let Some(&last) = columns.keys().last() else { continue };
            let by_identifier = |ids: Vec<String>| {
                let mut ids = ids;
                ids.sort_by_key(|id| (self.m(id).identifier.len(), self.m(id).identifier.clone(), id.clone()));
                ids
            };
            let mut ordered: BTreeMap<i64, Vec<String>> = BTreeMap::from([(last, by_identifier(columns[&last].clone()))]);
            for &k in columns.keys().rev().skip(1) {
                let mut result: Vec<String> = vec![];
                for consumer in ordered.get(&(k + 1)).cloned().unwrap_or_default() {
                    for p in self.prereqs(self.m(&consumer)) {
                        let pm = self.m(&p);
                        if pm.side == side && pm.column == k && !result.contains(&p) {
                            result.push(p);
                        }
                    }
                }
                let rest = columns[&k].iter().filter(|id| !result.contains(id)).cloned().collect();
                result.extend(by_identifier(rest));
                ordered.insert(k, result);
            }
            for ids in ordered.values() {
                for (row, id) in ids.iter().enumerate() {
                    self.matches.get_mut(id).unwrap().row = row;
                }
            }
            for id in side_ids {
                let m = self.matches.get_mut(&id).unwrap();
                m.round = m.column;
            }
        }
    }

    /// Letters in play order, like start.gg.
    pub fn assign_identifiers(&mut self) {
        let mut ids: Vec<String> = self.order.iter().filter(|id| !self.m(id).is_bye).cloned().collect();
        ids.sort_by_key(|id| {
            let m = self.m(id);
            let end = if m.side == GRAND_FINAL || m.side == THIRD_PLACE { 1000 } else { 0 };
            (m.column + end, if m.side == WINNERS || m.side == POOL { 0 } else { 1 }, m.row)
        });
        for m in self.matches.values_mut() {
            m.identifier.clear();
        }
        for (i, id) in ids.iter().enumerate() {
            self.matches.get_mut(id).unwrap().identifier = identifier(i);
        }
    }

    // ---------------------------------------------------- results

    fn source_player(&self, src: &Value) -> i64 {
        match kind(src) {
            "seed" => {
                let seed = crate::int(src.get("seed"));
                if seed >= 1 && seed as usize <= self.seeds.len() {
                    self.seeds[seed as usize - 1]
                } else {
                    BYE
                }
            }
            "player" => src["player"].as_i64().filter(|p| *p != 0).unwrap_or(PENDING),
            "bye" => BYE,
            k => match (self.get(src_match(src)), k) {
                (Some(m), "winner") => m.winner,
                (Some(m), "loser") => m.loser,
                (Some(m), "slot") => m.players[(crate::int(src.get("slot")) as usize).min(1)],
                _ => PENDING,
            },
        }
    }

    /// Places players and works out every result. `project`: like start.gg's projected bracket,
    /// undecided matches go to the better seed (elimination only).
    pub fn resolve(&mut self, project: bool) {
        let project = project && !self.is_pool();
        for id in self.order.clone() {
            let m = self.m(&id);
            let players = [0, 1].map(|s| m.overrides[s].unwrap_or_else(|| self.source_player(&m.sources[s])));
            let [p1, p2] = players;
            let (mut not_needed, mut projected, mut winner_slot) = (false, false, None);
            let (winner, loser) = if p1 == BYE && p2 == BYE {
                (BYE, BYE)
            } else if p2 == BYE {
                winner_slot = Some(0);
                (p1, BYE)
            } else if p1 == BYE {
                winner_slot = Some(1);
                (p2, BYE)
            } else {
                if m.is_reset
                    && let Some(gf) = self.reset_grand_final(m)
                {
                    not_needed = gf.winner_slot.is_some() && gf.winner_slot == Some(self.winners_side_slot(gf));
                }
                let both = p1 > 0 && p2 > 0;
                let mut decided = if both { m.decide_winner() } else { None };
                if decided.is_none() && project && both && !not_needed {
                    projected = true;
                    decided = Some(if self.seed_of(p1) <= self.seed_of(p2) { 0 } else { 1 });
                }
                match decided.filter(|_| !not_needed) {
                    Some(w) => {
                        winner_slot = Some(w);
                        (players[w], players[1 - w])
                    }
                    None => (PENDING, PENDING),
                }
            };
            let m = self.matches.get_mut(&id).unwrap();
            m.players = players;
            m.is_bye = players.contains(&BYE);
            (m.not_needed, m.projected, m.winner_slot, m.winner, m.loser) = (not_needed, projected, winner_slot, winner, loser);
        }
        if !self.is_pool() {
            self.placements();
        }
    }

    pub fn reset_grand_final(&self, m: &Match) -> Option<&Match> {
        m.sources.iter().find_map(|s| self.get(src_match(s)))
    }

    /// The slot of the grand final's player from the winners side.
    fn winners_side_slot(&self, gf: &Match) -> usize {
        gf.sources
            .iter()
            .position(|s| kind(s) == "winner" && self.get(src_match(s)).is_some_and(|p| p.side == WINNERS))
            .unwrap_or(0)
    }

    /// The match deciding the champion, None with progressions out.
    pub fn main_final(&self) -> Option<&Match> {
        if self.is_pool() || self.progressions_out > 0 {
            return None;
        }
        if let Some(reset) = self.matches.values().find(|m| m.is_reset) {
            return Some(reset);
        }
        let candidates: Vec<&Match> = self
            .order
            .iter()
            .map(|id| self.m(id))
            .filter(|m| m.next_win.is_none() && m.side != THIRD_PLACE)
            .collect();
        (candidates.len() == 1).then(|| candidates[0])
    }

    pub fn champion(&self) -> i64 {
        match self.main_final() {
            None => PENDING,
            Some(f) if f.is_reset && f.not_needed => self.reset_grand_final(f).map_or(PENDING, |gf| gf.winner),
            Some(f) => f.winner,
        }
    }

    // ---------------------------------------------------- placements

    /// Matches whose loser is out, grouped by round, from the last round played to the first.
    fn elimination_groups(&self) -> Vec<Vec<String>> {
        let mut distance: HashMap<&str, i64> = HashMap::new();
        for id in self.order.iter().rev() {
            let m = self.m(id);
            let d = [&m.next_win, &m.next_lose]
                .iter()
                .filter_map(|n| n.as_ref())
                .map(|n| distance[n.0.as_str()] + 1)
                .max();
            distance.insert(id, d.unwrap_or(0));
        }
        let has_reset = self.matches.values().any(|m| m.is_reset);
        let mut groups: BTreeMap<(i64, usize, i64), Vec<String>> = BTreeMap::new();
        for id in &self.order {
            let m = self.m(id);
            // A grand final's loser goes to the reset (or comes 2nd without one)
            if m.next_lose.is_some() || m.side == THIRD_PLACE || (m.is_grand_final && has_reset) {
                continue;
            }
            groups
                .entry((distance[id.as_str()], side_index(&m.side), -m.column))
                .or_default()
                .push(id.clone());
        }
        groups.into_values().collect()
    }

    fn placements(&mut self) {
        let groups = self.elimination_groups();
        for m in self.matches.values_mut() {
            m.loser_placement = None;
        }
        // With progressions out, the winners of the last matches go on and rank above everyone here
        let mut ahead = self.progressions_out.max(1) as i64;
        let third: Vec<String> = self
            .matches
            .values()
            .filter(|m| m.side == THIRD_PLACE)
            .map(|m| m.id.clone())
            .collect();
        for (i, group) in groups.iter().enumerate() {
            let real = group.iter().filter(|id| !self.m(id).is_bye).count() as i64;
            for id in group {
                self.matches.get_mut(id).unwrap().loser_placement = Some(ahead + 1);
            }
            if i == 0 && !third.is_empty() && self.progressions_out == 0 {
                // Final, then 3rd and 4th from the third place match
                ahead += real + 2;
                for id in &third {
                    self.matches.get_mut(id).unwrap().loser_placement = Some(4);
                }
            } else {
                ahead += real;
            }
        }
        // A grand final without a reset needed: its loser comes 2nd
        for m in self
            .matches
            .values_mut()
            .filter(|m| m.is_grand_final && m.loser_placement.is_none())
        {
            m.loser_placement = Some(2);
        }
    }

    /// The placement the match's loser gets if they lose their next match.
    pub fn loser_placement_of(&self, m: &Match) -> Option<i64> {
        let mut seen = HashSet::new();
        let mut m = Some(m);
        while let Some(cur) = m.filter(|c| seen.insert(c.id.clone())) {
            if cur.next_lose.is_none() || cur.is_grand_final {
                return cur.loser_placement;
            }
            m = self.matches.get(&cur.next_lose.as_ref().unwrap().0);
            while let Some(b) = m.filter(|b| b.is_bye && !seen.contains(&b.id)) {
                seen.insert(b.id.clone());
                m = b.next_win.as_ref().and_then(|n| self.matches.get(&n.0));
            }
        }
        None
    }

    /// The match's loser can still place in the top n (all with None).
    pub fn in_top_n(&self, m: &Match, n: Option<i64>) -> bool {
        let Some(n) = n.filter(|n| *n > 0) else { return true };
        m.is_grand_final || m.is_reset || self.loser_placement_of(m).is_some_and(|p| p <= n)
    }

    /// With progressions out, the matches whose winners go on, winners side first.
    pub fn progression_matches(&self) -> Vec<&Match> {
        if self.is_pool() || self.progressions_out == 0 {
            return vec![];
        }
        let mut outs: Vec<&Match> = self
            .order
            .iter()
            .map(|id| self.m(id))
            .filter(|m| m.next_win.is_none() && !m.is_bye && m.side != THIRD_PLACE)
            .collect();
        outs.sort_by_key(|m| (side_index(&m.side), m.row));
        outs
    }

    /// The players in finishing order (PENDING where not decided); with progressions out, those going on.
    pub fn results(&self) -> Vec<i64> {
        if self.is_pool() {
            let done = self.pool_finished();
            return self.standings().iter().map(|r| if done { r.player } else { PENDING }).collect();
        }
        if self.progressions_out > 0 {
            return self.progression_matches().iter().map(|m| m.winner).collect();
        }
        let mut results = vec![self.champion()];
        let last = self.main_final();
        if let Some(f) = last {
            results.push(if f.is_reset && f.not_needed {
                self.reset_grand_final(f).map_or(PENDING, |gf| gf.loser)
            } else {
                f.loser
            });
        }
        for m in self.matches.values().filter(|m| m.side == THIRD_PLACE) {
            results.extend([m.winner, m.loser]);
        }
        // Everyone else by the round they were knocked out in, then by seed
        let mut placed: Vec<(i64, usize, i64)> = self
            .matches
            .values()
            .filter(|m| m.side != THIRD_PLACE && !m.is_bye && Some(m.id.as_str()) != last.map(|f| f.id.as_str()))
            .filter(|m| m.next_lose.is_none() && !m.is_grand_final && !m.is_reset)
            .map(|m| (m.loser_placement.unwrap_or(9999), self.seed_of(m.loser), m.loser))
            .collect();
        placed.sort();
        results.extend(placed.into_iter().map(|p| p.2));
        results
    }

    pub fn seed_of(&self, player: i64) -> usize {
        self.seeds.iter().position(|s| *s == player).map_or(9999, |i| i + 1)
    }

    // ---------------------------------------------------- editing by hand

    fn edit(&mut self, id: &str, f: impl FnOnce(&mut Match)) {
        if let Some(m) = self.matches.get_mut(id) {
            f(m);
            self.resolve(false);
        }
    }

    pub fn set_score(&mut self, id: &str, slot: usize, value: i64) {
        self.edit(id, |m| m.score[slot.min(1)] = value);
    }

    pub fn set_finished(&mut self, id: &str, finished: bool) {
        self.edit(id, |m| m.finished = finished);
    }

    /// Who won, set by hand (None: by the score again).
    pub fn set_winner(&mut self, id: &str, slot: Option<usize>) {
        self.edit(id, |m| {
            m.winner_override = slot;
            m.finished |= slot.is_some();
        });
    }

    pub fn clear_result(&mut self, id: &str) {
        self.edit(id, |m| (m.score, m.finished, m.winner_override) = ([0, 0], false, None));
    }

    /// A player put in a slot by hand (None: whoever the bracket gives it).
    pub fn set_slot_player(&mut self, id: &str, slot: usize, player: Option<i64>) {
        self.edit(id, |m| m.overrides[slot.min(1)] = player);
    }

    pub fn swap_slots(&mut self, a: &str, slot_a: usize, b: &str, slot_b: usize) {
        let (pa, pb) = (self.m(a).players[slot_a], self.m(b).players[slot_b]);
        self.matches.get_mut(a).unwrap().overrides[slot_a] = Some(pb);
        self.matches.get_mut(b).unwrap().overrides[slot_b] = Some(pa);
        self.resolve(false);
    }

    pub fn clear_overrides(&mut self) {
        self.matches.values_mut().for_each(|m| m.overrides = [None, None]);
        self.resolve(false);
    }

    pub fn has_overrides(&self) -> bool {
        self.matches.values().any(|m| m.overrides.iter().any(Option::is_some))
    }

    // ---------------------------------------------------- rounds

    /// The side's columns, each top to bottom; byes (and columns left empty) only with `hidden`.
    pub fn columns(&self, side: &str, hidden: bool) -> Vec<Vec<&Match>> {
        let mut columns: BTreeMap<i64, Vec<&Match>> = BTreeMap::new();
        for m in self.matches.values().filter(|m| m.side == side) {
            columns.entry(m.column).or_default().push(m);
        }
        columns
            .into_values()
            .filter_map(|mut ms| {
                ms.sort_by_key(|m| m.row);
                ms.retain(|m| hidden || !m.is_bye);
                (!ms.is_empty()).then_some(ms)
            })
            .collect()
    }

    pub fn round_key(side: &str, column: i64) -> String {
        format!("{side}:{column}")
    }

    /// The name typed in, then the provider's, then a default one.
    pub fn round_name(&self, side: &str, column: i64) -> String {
        if let Some(typed) = self
            .round_names
            .get(&Self::round_key(side, column))
            .and_then(Value::as_str)
            .filter(|t| !t.is_empty())
        {
            return typed.into();
        }
        match self
            .matches
            .values()
            .find(|m| m.side == side && m.column == column && !m.name.is_empty())
        {
            Some(m) => m.name.clone(),
            None => self.default_round_name(side, column),
        }
    }

    pub fn default_round_name(&self, side: &str, column: i64) -> String {
        match side {
            POOL => return format!("Round {column}"),
            THIRD_PLACE => return "3rd Place Match".into(),
            GRAND_FINAL => {
                let reset = self.matches.values().any(|m| m.side == side && m.column == column && m.is_reset);
                return if reset { "Grand Final Reset" } else { "Grand Final" }.into();
            }
            _ => {}
        }
        let visible: Vec<i64> = self.columns(side, false).iter().map(|c| c[0].column).collect();
        let (number, from_end) = match visible.iter().position(|c| *c == column) {
            Some(i) => (i as i64 + 1, Some(visible.len() - i)),
            None => (column, None),
        };
        let from_end = from_end.filter(|_| self.progressions_out == 0);
        let names = |prefix: &str, round: &str| match from_end {
            Some(1) => format!("{prefix}Final"),
            Some(2) => format!("{prefix}Semi-Final"),
            Some(3) => format!("{prefix}Quarter-Final"),
            _ => format!("{round} {number}"),
        };
        match side {
            WINNERS if self.kind == SINGLE => names("", "Round"),
            WINNERS => names("Winners ", "Winners Round"),
            LOSERS => names("Losers ", "Losers Round"),
            _ => format!("Round {column}"),
        }
    }

    // ---------------------------------------------------- pools

    pub fn pool_rounds(&self) -> Vec<i64> {
        let mut rounds: Vec<i64> = self.matches.values().map(|m| m.round).collect();
        rounds.sort();
        rounds.dedup();
        rounds
    }

    pub fn pool_outcome(&self, m: &Match) -> Option<Outcome> {
        if m.players.iter().any(|p| *p <= 0) || !m.finished {
            return None;
        }
        Some(m.decide_winner().map_or(Outcome::Draw, Outcome::Won))
    }

    pub fn pool_finished(&self) -> bool {
        if self.matches.is_empty() || (self.kind == SWISS && self.pool_rounds().len() < self.total_rounds) {
            return false;
        }
        self.matches.values().all(|m| self.pool_outcome(m).is_some())
    }

    fn pool_round_finished(&self, round: i64) -> bool {
        self.matches
            .values()
            .filter(|m| m.round == round)
            .all(|m| self.pool_outcome(m).is_some())
    }

    /// The players ranked, best first.
    pub fn standings(&self) -> Vec<Standing> {
        let mut rows: IndexMap<i64, Standing> = self
            .seeds
            .iter()
            .filter(|p| **p > 0)
            .map(|&p| {
                (
                    p,
                    Standing {
                        player: p,
                        ..Default::default()
                    },
                )
            })
            .collect();
        let mut opponents: HashMap<i64, Vec<i64>> = HashMap::new();
        let mut results = vec![];
        for m in self.matches.values() {
            let Some(outcome) = self.pool_outcome(m) else { continue };
            let [p1, p2] = m.players;
            if !rows.contains_key(&p1) || !rows.contains_key(&p2) {
                continue;
            }
            opponents.entry(p1).or_default().push(p2);
            opponents.entry(p2).or_default().push(p1);
            for (slot, p) in [p1, p2].into_iter().enumerate() {
                let r = rows.get_mut(&p).unwrap();
                r.played += 1;
                r.game_wins += m.score[slot].max(0);
                r.game_losses += m.score[1 - slot].max(0);
                match outcome {
                    Outcome::Draw => r.draws += 1,
                    Outcome::Won(w) if w == slot => r.wins += 1,
                    Outcome::Won(_) => r.losses += 1,
                }
            }
            if let Outcome::Won(w) = outcome {
                results.push((m.players[w], m.players[1 - w]));
            }
        }
        // A bye counts as a win in swiss, so the player isn't penalized for it
        if self.kind == SWISS {
            for (round, byes) in &self.byes {
                for p in byes {
                    if rows.contains_key(p) && self.pool_round_finished(round.parse().unwrap_or(0)) {
                        let r = rows.get_mut(p).unwrap();
                        r.byes += 1;
                        r.wins += 1;
                    }
                }
            }
        }
        for r in rows.values_mut() {
            r.points = r.wins * POINTS_WIN + r.draws * POINTS_DRAW;
            r.game_diff = r.game_wins - r.game_losses;
        }
        let points: HashMap<i64, i64> = rows.values().map(|r| (r.player, r.points)).collect();
        for r in rows.values_mut() {
            r.buchholz = opponents.get(&r.player).map_or(0, |o| o.iter().map(|o| points[o]).sum());
        }
        let swiss = self.kind == SWISS;
        let key = |r: &Standing| {
            let seed = self.seed_of(r.player) as i64;
            if swiss {
                (-r.points, -r.buchholz, -r.game_diff, -r.game_wins, seed)
            } else {
                (-r.points, -r.game_diff, -r.game_wins, seed, 0)
            }
        };
        let mut ranked: Vec<Standing> = rows.into_values().collect();
        ranked.sort_by_key(key);

        // Round robin: players tied on points are split by the sets they played against each other
        if self.kind == ROUND_ROBIN {
            let mut grouped: Vec<Vec<Standing>> = vec![];
            for r in ranked {
                match grouped.last_mut() {
                    Some(g) if g[0].points == r.points => g.push(r),
                    _ => grouped.push(vec![r]),
                }
            }
            ranked = vec![];
            for mut g in grouped {
                let tied: Vec<i64> = g.iter().map(|r| r.player).collect();
                let h2h = |p: i64| results.iter().filter(|(w, l)| *w == p && tied.contains(l)).count() as i64;
                g.sort_by_key(|r| (-h2h(r.player), key(r)));
                ranked.extend(g);
            }
        }
        for i in 0..ranked.len() {
            let (a, b) = (if i > 0 { ranked.get(i - 1) } else { None }, &ranked[i]);
            let same = a.is_some_and(|a| {
                (a.points, a.game_diff, a.game_wins, a.played) == (b.points, b.game_diff, b.game_wins, b.played)
                    && (!swiss || a.buchholz == b.buchholz)
            });
            ranked[i].rank = if same { ranked[i - 1].rank } else { i + 1 };
        }
        ranked
    }

    pub fn pool_opponents(&self) -> HashSet<(i64, i64)> {
        self.matches
            .values()
            .filter(|m| m.players.iter().all(|p| *p > 0))
            .map(|m| (m.players[0].min(m.players[1]), m.players[0].max(m.players[1])))
            .collect()
    }

    // ---------------------------------------------------- swiss

    /// Swiss only: there are rounds left and the last one is done.
    pub fn can_pair_next_round(&self) -> bool {
        if self.kind != SWISS || self.from_provider {
            return false;
        }
        let last = self.pool_rounds().last().copied().unwrap_or(0);
        last < self.total_rounds as i64 && (last == 0 || self.pool_round_finished(last))
    }

    fn add_pool_round(&mut self, round: i64, pairs: Vec<(i64, i64)>, bye: Option<i64>) {
        for (a, b) in pairs {
            let id = self.new_match(
                POOL,
                [json!({"type": "player", "player": a}), json!({"type": "player", "player": b})],
            );
            self.matches.get_mut(&id).unwrap().round = round;
        }
        self.byes.insert(round.to_string(), bye.into_iter().collect());
    }

    /// Swiss: pairs the next round from the standings, players on the same score where possible,
    /// never with someone they already played unless there's no other way.
    pub fn pair_next_round(&mut self) -> bool {
        if self.kind != SWISS {
            return false;
        }
        let round = self.pool_rounds().last().copied().unwrap_or(0) + 1;
        let mut players: Vec<i64> = self.seeds.iter().copied().filter(|p| *p > 0).collect();
        if round == 1 {
            // Top half against bottom half by seed: 1 v n/2+1, 2 v n/2+2...
            let bye = if players.len() % 2 == 1 { players.pop() } else { None };
            let half = players.len() / 2;
            self.add_pool_round(round, (0..half).map(|i| (players[i], players[i + half])).collect(), bye);
        } else {
            let mut order: Vec<i64> = self.standings().iter().map(|r| r.player).collect();
            let mut bye = None;
            if order.len() % 2 == 1 {
                let had: HashSet<i64> = self.byes.values().flatten().copied().collect();
                let b = order
                    .iter()
                    .rev()
                    .find(|p| !had.contains(p))
                    .copied()
                    .unwrap_or(*order.last().unwrap());
                order.retain(|p| *p != b);
                bye = Some(b);
            }
            let pairs =
                pair_avoiding_rematches(&order, &self.pool_opponents()).unwrap_or_else(|| order.chunks(2).map(|c| (c[0], c[1])).collect());
            self.add_pool_round(round, pairs, bye);
        }
        let _ = self.build();
        self.assign_identifiers();
        true
    }

    /// Swiss: removes the last round so it can be paired again, unless it's the only one.
    pub fn unpair_last_round(&mut self) -> bool {
        let rounds = self.pool_rounds();
        if self.kind != SWISS || self.from_provider || rounds.len() <= 1 {
            return false;
        }
        let last = *rounds.last().unwrap();
        self.matches.retain(|_, m| m.round != last);
        self.byes.shift_remove(&last.to_string());
        self.round_names.remove(&Self::round_key(POOL, rounds.len() as i64));
        let _ = self.build();
        true
    }

    // ---------------------------------------------------- saving

    pub fn to_json(&self) -> Value {
        json!({
            "type": self.kind, "seeds": self.seeds, "matches": self.matches.values().map(Match::to_json).collect::<Vec<_>>(),
            "roundNames": self.round_names, "fromProvider": self.from_provider, "progressionsOut": self.progressions_out,
            "totalRounds": self.total_rounds, "byes": self.byes, "nextId": self.next_id, "entrantIndex": self.entrant_index,
        })
    }

    pub fn from_json(d: &Value) -> Result<Self, String> {
        let kind = d["type"].as_str().unwrap_or(DOUBLE);
        if !TYPES.contains(&kind) {
            return Err(format!("Unknown bracket type: {kind}"));
        }
        let seeds = d["seeds"].items().iter().map(|s| s.as_i64().unwrap_or(BYE)).collect();
        let mut b = Bracket::new(kind, seeds);
        for m in d["matches"].items() {
            let m = Match::from_json(m);
            b.matches.insert(m.id.clone(), m);
        }
        b.round_names = d["roundNames"].as_object().cloned().unwrap_or_default();
        b.from_provider = d["fromProvider"].truthy();
        b.progressions_out = crate::int(d.get("progressionsOut")).max(0) as usize;
        b.total_rounds = crate::int(d.get("totalRounds")).max(0) as usize;
        b.byes = d["byes"]
            .as_object()
            .into_iter()
            .flatten()
            .map(|(k, v)| (k.clone(), v.items().iter().filter_map(|p| p.as_i64()).collect()))
            .collect();
        b.next_id = d["nextId"].as_u64().map_or(b.matches.len() + 1, |n| n as usize);
        b.entrant_index = d["entrantIndex"]
            .as_object()
            .into_iter()
            .flatten()
            .filter_map(|(k, v)| Some((k.clone(), v.as_i64()?)))
            .collect();
        b.build()?;
        Ok(b)
    }
}

// ---------------------------------------------------- generating brackets

/// Pairs players in standings order, each with the next best they haven't played, backtracking
/// when that leaves someone with nobody. None when a rematch can't be avoided (or it takes too long).
fn pair_avoiding_rematches(order: &[i64], played: &HashSet<(i64, i64)>) -> Option<Vec<(i64, i64)>> {
    fn pair(remaining: &[i64], played: &HashSet<(i64, i64)>, steps: &mut usize) -> Option<Vec<(i64, i64)>> {
        let Some(&first) = remaining.first() else { return Some(vec![]) };
        *steps += 1;
        if *steps > 20000 {
            return None;
        }
        for i in 1..remaining.len() {
            let other = remaining[i];
            if played.contains(&(first.min(other), first.max(other))) {
                continue;
            }
            let rest: Vec<i64> = remaining[1..i].iter().chain(&remaining[i + 1..]).copied().collect();
            if let Some(mut rest) = pair(&rest, played, steps) {
                rest.insert(0, (first, other));
                return Some(rest);
            }
        }
        None
    }
    pair(order, played, &mut 0)
}

pub type Schedule = (Vec<Vec<(usize, usize)>>, Vec<Option<usize>>);

/// All play all, by the circle method: rounds of (a, b) seeds, and each round's bye.
pub fn round_robin_schedule(count: usize) -> Schedule {
    let mut players: Vec<Option<usize>> = (1..=count).map(Some).collect();
    if count % 2 == 1 {
        players.push(None);
    }
    let n = players.len();
    let (mut rounds, mut byes) = (vec![], vec![]);
    for r in 0..n.saturating_sub(1) {
        let (mut pairs, mut bye) = (vec![], None);
        for i in 0..n / 2 {
            match (players[i], players[n - 1 - i]) {
                (Some(a), Some(b)) => pairs.push(if i == 0 && r % 2 == 1 { (b, a) } else { (a, b) }),
                (a, b) => bye = a.or(b),
            }
        }
        pairs.sort_by_key(|p| p.0.min(p.1));
        rounds.push(pairs);
        byes.push(bye);
        let last = players.pop().unwrap();
        players.insert(1, last);
    }
    (rounds, byes)
}

pub fn swiss_rounds_for(count: usize) -> usize {
    (count.max(2) as f64).log2().ceil().max(1.) as usize
}

/// A new bracket for `seeds` (player ids, best first). Elimination brackets are the next power of 2
/// in size, the missing seeds byes. `progressions_out`: players going on to another bracket (half
/// from each side in double elimination). `losers_seeds`: double elimination players starting on
/// the losers side.
pub fn generate(
    kind: &str,
    seeds: Vec<i64>,
    reset: bool,
    third_place: bool,
    progressions_out: usize,
    losers_seeds: Vec<i64>,
    swiss_rounds: Option<usize>,
) -> Bracket {
    match kind {
        SINGLE => generate_single(seeds, third_place, progressions_out),
        ROUND_ROBIN => {
            let mut b = Bracket::new(kind, seeds.clone());
            let (schedule, byes) = round_robin_schedule(seeds.len());
            for (r, pairs) in schedule.iter().enumerate() {
                for &(a, c) in pairs {
                    let id = b.new_match(POOL, [seed_source(a as i64), seed_source(c as i64)]);
                    b.matches.get_mut(&id).unwrap().round = r as i64 + 1;
                }
                b.byes
                    .insert((r + 1).to_string(), byes[r].map(|s| seeds[s - 1]).into_iter().collect());
            }
            b.total_rounds = schedule.len();
            let _ = b.build();
            b.assign_identifiers();
            b
        }
        SWISS => {
            let mut b = Bracket::new(kind, seeds.clone());
            b.total_rounds = swiss_rounds.filter(|r| *r > 0).unwrap_or(swiss_rounds_for(seeds.len()));
            let _ = b.build();
            b.pair_next_round();
            b
        }
        _ => generate_double(seeds, reset, progressions_out, losers_seeds),
    }
}

/// Pairs `size` (a power of 2) positions by seeding order.
fn first_round(b: &mut Bracket, side: &str, size: usize, source: impl Fn(usize) -> Value) -> Vec<String> {
    let order = seeding_order(size);
    (0..size / 2)
        .map(|j| b.new_match(side, [source(order[2 * j]), source(order[2 * j + 1])]))
        .collect()
}

fn next_round(b: &mut Bracket, side: &str, last: &[String]) -> Vec<String> {
    (0..last.len() / 2)
        .map(|j| b.new_match(side, [winner_source(&last[2 * j]), winner_source(&last[2 * j + 1])]))
        .collect()
}

fn valid_progressions(out: usize, size: usize, double: bool) -> usize {
    match (out, double) {
        (0, _) => 0,
        (_, true) => next_power_of_2((out / 2).max(1)).min(size / 2) * 2,
        _ => next_power_of_2(out).min(size / 2),
    }
}

fn generate_single(seeds: Vec<i64>, third_place: bool, out: usize) -> Bracket {
    let count = seeds.len();
    let mut b = Bracket::new(SINGLE, seeds);
    let size = next_power_of_2(count).max(2);
    let out = valid_progressions(out, size, false);
    b.progressions_out = out;
    let mut round = first_round(
        &mut b,
        WINNERS,
        size,
        |s| if s <= count { seed_source(s as i64) } else { bye_source() },
    );
    let mut semis = None;
    while round.len() > 1 && (out == 0 || round.len() > out) {
        if round.len() == 2 {
            semis = Some(round.clone());
        }
        round = next_round(&mut b, WINNERS, &round);
    }
    if let Some(s) = semis.filter(|_| third_place && out == 0) {
        b.new_match(THIRD_PLACE, [loser_source(&s[0]), loser_source(&s[1])]);
    }
    let _ = b.build();
    b.assign_identifiers();
    b
}

/// Seeds that can end up in a match, weighted by the winners round they dropped from on the losers side.
type Possible = HashMap<String, BTreeMap<i64, i64>>;

fn possible(p: &Possible, src: &Value) -> BTreeMap<i64, i64> {
    match kind(src) {
        "seed" => BTreeMap::from([(crate::int(src.get("seed")), 1)]),
        "winner" | "loser" => src_match(src).and_then(|m| p.get(m)).cloned().unwrap_or_default(),
        _ => BTreeMap::new(),
    }
}

fn track(b: &Bracket, p: &mut Possible, ids: &[String], drop_round: Option<i64>) {
    for id in ids {
        let mut merged = BTreeMap::new();
        for src in &b.m(id).sources {
            for (seed, w) in possible(p, src) {
                let w = if kind(src) == "loser" { drop_round.unwrap_or(w) } else { w };
                let e = merged.entry(seed).or_insert(0);
                *e = (*e).max(w);
            }
        }
        p.insert(id.clone(), merged);
    }
}

fn generate_double(seeds: Vec<i64>, reset: bool, out: usize, losers_seeds: Vec<i64>) -> Bracket {
    let (count, losers_count) = (seeds.len(), losers_seeds.len());
    let mut b = Bracket::new(DOUBLE, seeds.into_iter().chain(losers_seeds).collect());
    let size = next_power_of_2(count.max(losers_count)).max(2);
    let out = valid_progressions(out, size, true);
    b.progressions_out = out;
    let per_side = out / 2;

    let mut winners = vec![first_round(&mut b, WINNERS, size, |s| {
        if s <= count { seed_source(s as i64) } else { bye_source() }
    })];
    while winners.last().unwrap().len() > 1 && (per_side == 0 || winners.last().unwrap().len() > per_side) {
        let next = next_round(&mut b, WINNERS, winners.last().unwrap());
        winners.push(next);
    }
    let mut p = Possible::new();
    for round in &winners {
        track(&b, &mut p, round, None);
    }
    let pair = |b: &mut Bracket, p: &mut Possible, survivors: &[Value], drop_round: Option<i64>| {
        let ids: Vec<String> = (0..survivors.len() / 2)
            .map(|j| b.new_match(LOSERS, [survivors[2 * j].clone(), survivors[2 * j + 1].clone()]))
            .collect();
        track(b, p, &ids, drop_round);
        ids.iter().map(|id| winner_source(id)).collect::<Vec<_>>()
    };

    // Losers side: players still in it, waiting for their next match
    let (mut survivors, drops): (Vec<Value>, Vec<Vec<String>>) = if losers_count > 0 {
        let ids = first_round(&mut b, LOSERS, size, |s| {
            if s <= losers_count {
                seed_source((count + s) as i64)
            } else {
                bye_source()
            }
        });
        track(&b, &mut p, &ids, None);
        (ids.iter().map(|id| winner_source(id)).collect(), winners.clone())
    } else {
        let survivors: Vec<Value> = winners[0].iter().map(|id| loser_source(id)).collect();
        let survivors = if survivors.len() >= 2 {
            pair(&mut b, &mut p, &survivors, Some(1))
        } else {
            survivors
        };
        (survivors, winners[1..].to_vec())
    };
    for round in &drops {
        let drop_round = winners.iter().position(|r| r == round).unwrap() as i64 + 1;
        let dropped: Vec<Value> = round.iter().map(|id| loser_source(id)).collect();
        while survivors.len() > dropped.len() {
            survivors = pair(&mut b, &mut p, &survivors, None);
        }
        if survivors.is_empty() {
            survivors = dropped;
            continue;
        }
        let dropped = drop_order(&p, dropped, &survivors);
        let ids: Vec<String> = (0..dropped.len())
            .map(|j| b.new_match(LOSERS, [dropped[j].clone(), survivors[j].clone()]))
            .collect();
        track(&b, &mut p, &ids, Some(drop_round));
        survivors = ids.iter().map(|id| winner_source(id)).collect();
    }

    if out == 0 {
        let final_id = winners.last().unwrap()[0].clone();
        let losers_champion = survivors.first().cloned().unwrap_or_else(|| loser_source(&final_id));
        let gf = b.new_match(GRAND_FINAL, [winner_source(&final_id), losers_champion]);
        b.matches.get_mut(&gf).unwrap().is_grand_final = true;
        if reset {
            let r = b.new_match(GRAND_FINAL, [slot_source(&gf, 0), slot_source(&gf, 1)]);
            b.matches.get_mut(&r).unwrap().is_reset = true;
        }
    }
    let _ = b.build();
    b.assign_identifiers();
    b
}

/// The order to drop the winners side's losers in, facing the survivors they're least likely to have played.
fn drop_order(p: &Possible, dropped: Vec<Value>, survivors: &[Value]) -> Vec<Value> {
    let n = dropped.len();
    if n <= 1 || n != survivors.len() {
        return dropped;
    }
    let cost = |order: &[Value]| -> i64 {
        (0..n)
            .map(|j| {
                let theirs = possible(p, &survivors[j]);
                possible(p, &order[j])
                    .keys()
                    .filter_map(|s| theirs.get(s))
                    .map(|w| 16i64.pow(*w as u32))
                    .sum::<i64>()
            })
            .sum()
    };
    let mut best: Option<(i64, Vec<Value>)> = None;
    for mask in 0..n {
        let permuted: Vec<Value> = (0..n).map(|j| dropped[j ^ mask].clone()).collect();
        for candidate in [permuted.iter().rev().cloned().collect(), permuted] {
            let c = cost(&candidate);
            if best.as_ref().is_none_or(|(b, _)| c < *b) {
                best = Some((c, candidate));
            }
        }
    }
    best.unwrap().1
}

// ---------------------------------------------------- provider brackets

/// Where each slot comes from; seeded slots also by who's in them.
fn provider_slots(s: &Value) -> Value {
    s["slots"]
        .items()
        .iter()
        .take(2)
        .map(|slot| {
            let entrant = if slot["prereqType"] == "seed" {
                slot["entrantId"].clone()
            } else {
                Value::Null
            };
            json!([slot["prereqType"], slot["prereqId"], slot["placement"], entrant])
        })
        .collect()
}

fn apply_provider_result(m: &mut Match, s: &Value) {
    m.score = [0, 1].map(|i| s["score"][i].as_i64().unwrap_or(0));
    m.finished = s["finished"].truthy();
    m.winner_override = s["winnerSlot"].as_u64().filter(|w| *w < 2).map(|w| w as usize);
}

/// The bracket from the provider's sets: [{id, round (> 0 winners, < 0 losers), identifier, name,
/// score, finished, winnerSlot, slots: [{prereqType, prereqId, placement, player, entrantId}]}].
pub fn from_provider_sets(
    kind: &str,
    sets: &[Value],
    seed_count: usize,
    entrant_ids: &[Value],
    progressions_out: usize,
) -> Result<Bracket, String> {
    if sets.is_empty() {
        return Err("The bracket has no sets".into());
    }
    let kind = if TYPES.contains(&kind) { kind } else { DOUBLE };
    let pool = is_pool_type(kind);
    let mut b = Bracket::new(kind, (1..=seed_count as i64).collect());
    b.from_provider = true;
    // Players going on to another phase group: no champion
    b.progressions_out = if pool { 0 } else { progressions_out };
    b.entrant_index = entrant_ids
        .iter()
        .enumerate()
        .filter(|(_, id)| !id.is_null())
        .map(|(i, id)| (py_str(id), i as i64 + 1))
        .collect();
    let ids: HashSet<String> = sets.iter().map(|s| py_str(&s["id"])).collect();

    let source_for = |slot: &Value| -> Value {
        let prereq = &slot["prereqId"];
        let player = slot["player"].as_i64().filter(|p| *p != 0).or_else(|| {
            b.entrant_index
                .get(&py_str(&slot["entrantId"]))
                .copied()
                .filter(|_| !slot["entrantId"].is_null())
        });
        let set = slot["prereqType"] == "set";
        let loser = crate::int(slot.get("placement")) == 2;
        if set && !prereq.is_null() && ids.contains(&py_str(prereq)) {
            let id = format!("p{}", py_str(prereq));
            return if loser { loser_source(&id) } else { winner_source(&id) };
        }
        match player {
            Some(p) => seed_source(p),
            None if slot["prereqType"] == "bye" => bye_source(),
            // The winner of a set we don't have is still to be decided; its loser never comes here
            None if set && !(loser && !pool) => pending_source(),
            None if pool => pending_source(),
            None => bye_source(),
        }
    };
    let mut matches = vec![];
    for s in sets {
        let round = crate::int(s.get("round"));
        if round == 0 {
            return Err(format!("Set {} has no round", py_str(&s["id"])));
        }
        let side = if pool {
            POOL
        } else if round > 0 {
            WINNERS
        } else {
            LOSERS
        };
        let slots = [0, 1].map(|i| source_for(s["slots"].get(i).unwrap_or(&json!({}))));
        let mut m = Match::new(format!("p{}", py_str(&s["id"])), side, slots);
        m.round = round.abs();
        m.provider_round = Some(round.abs());
        m.identifier = s["identifier"].as_str().unwrap_or("").into();
        m.name = s["name"].as_str().unwrap_or("").into();
        m.provider_id = Some(py_str(&s["id"]));
        m.provider_slots = provider_slots(s);
        apply_provider_result(&mut m, s);
        matches.push(m);
    }
    for m in matches {
        b.matches.insert(m.id.clone(), m);
    }
    if pool {
        // Sets against a bye only say who sits out
        let byes: Vec<Match> = b
            .matches
            .values()
            .filter(|m| m.sources.iter().any(|s| kind_of(s) == "bye"))
            .cloned()
            .collect();
        for m in byes {
            for s in m.sources.iter().filter(|s| kind_of(s) == "seed") {
                b.byes.entry(m.round.to_string()).or_default().push(crate::int(s.get("seed")));
            }
            b.matches.shift_remove(&m.id);
        }
        let rounds = b.pool_rounds();
        let index = |r: i64| rounds.iter().position(|x| *x == r).map(|i| i as i64 + 1);
        for m in b.matches.values_mut() {
            m.round = index(m.round).unwrap();
        }
        b.byes = b
            .byes
            .iter()
            .filter_map(|(r, v)| Some((index(r.parse().ok()?)?.to_string(), v.clone())))
            .collect();
        b.total_rounds = rounds.len();
    } else {
        mark_grand_finals(&mut b);
    }
    b.build()?;
    Ok(b)
}

fn kind_of(src: &Value) -> &str {
    kind(src)
}

/// start.gg puts grand finals in the winners side's last round: the grand final is the winners side
/// match fed by the losers side, its reset the match fed only by the grand final.
fn mark_grand_finals(b: &mut Bracket) {
    let side_of = |b: &Bracket, s: &Value| b.get(src_match(s)).map(|m| m.side.clone());
    let gfs: Vec<String> = b
        .matches
        .values()
        .filter(|m| m.side == WINNERS && m.sources.iter().any(|s| side_of(b, s).as_deref() == Some(LOSERS)))
        .map(|m| m.id.clone())
        .collect();
    for id in &gfs {
        let m = b.matches.get_mut(id).unwrap();
        (m.is_grand_final, m.side) = (true, GRAND_FINAL.into());
    }
    let resets: Vec<(String, String)> = b
        .matches
        .values()
        .filter_map(|m| {
            let prereqs: HashSet<&str> = m
                .sources
                .iter()
                .filter_map(|s| src_match(s).filter(|id| b.matches.contains_key(*id)))
                .collect();
            let gf = *prereqs.iter().next()?;
            (prereqs.len() == 1 && b.m(gf).is_grand_final && m.sources.iter().all(|s| matches!(kind(s), "winner" | "loser")))
                .then(|| (m.id.clone(), gf.to_string()))
        })
        .collect();
    for (id, gf) in resets {
        let m = b.matches.get_mut(&id).unwrap();
        (m.is_reset, m.side) = (true, GRAND_FINAL.into());
        // Each player stays on the side they were on in the grand final
        m.sources = [slot_source(&gf, 0), slot_source(&gf, 1)];
    }
    // Single elimination third place match: both players lost a semi final
    let single = b.kind == SINGLE;
    for m in b.matches.values_mut() {
        if single && m.side == WINNERS && m.sources.iter().all(|s| kind(s) == "loser") {
            m.side = THIRD_PLACE.into();
        }
    }
}

/// Refreshes results from the provider; false when its sets changed (added, removed, rewired,
/// reseeded or new entrants), so the bracket has to be loaded again.
pub fn apply_provider_update(b: &mut Bracket, sets: &[Value]) -> bool {
    let incoming: HashSet<String> = sets.iter().map(|s| py_str(&s["id"])).collect();
    if !b
        .matches
        .values()
        .filter_map(|m| m.provider_id.as_ref())
        .all(|id| incoming.contains(id))
    {
        return false;
    }
    let pool = b.is_pool();
    for s in sets {
        let id = py_str(&s["id"]);
        let slots = s["slots"].items();
        let Some(mid) = b
            .matches
            .values()
            .find(|m| m.provider_id.as_deref() == Some(id.as_str()))
            .map(|m| m.id.clone())
        else {
            if pool && slots.iter().any(|slot| slot["prereqType"] == "bye") {
                continue;
            }
            return false;
        };
        if !b.entrant_index.is_empty()
            && slots
                .iter()
                .any(|slot| slot["entrantId"].truthy() && !b.entrant_index.contains_key(&py_str(&slot["entrantId"])))
        {
            return false;
        }
        let m = b.matches.get_mut(&mid).unwrap();
        // Swiss rounds get paired after loading, so only elimination slots are fixed
        if !pool && !slots.is_empty() && !m.provider_slots.is_null() && m.provider_slots != provider_slots(s) {
            return false;
        }
        apply_provider_result(m, s);
        if pool {
            for (slot, data) in slots.iter().take(2).enumerate() {
                let player = data["player"]
                    .as_i64()
                    .filter(|p| *p != 0)
                    .or_else(|| b.entrant_index.get(&py_str(&data["entrantId"])).copied());
                if let Some(p) = player {
                    b.matches.get_mut(&mid).unwrap().sources[slot] = seed_source(p);
                }
            }
        }
    }
    b.resolve(false);
    true
}

// ---------------------------------------------------- phases and tournaments

/// One bracket of a tournament built here, e.g. pools or the top cut. Its seeds can be players or
/// results of another phase.
#[derive(Clone, Debug)]
pub struct Phase {
    pub id: String,
    pub name: String,
    pub kind: String,
    /// One per seed, best first: {"type": "player", "player": id}, {"type": "result", "phase": id,
    /// "place": n} or null for a bye; double elimination's losers side seeds come last
    pub seed_sources: Vec<Value>,
    pub losers_seed_count: usize,
    pub reset: bool,
    pub third_place: bool,
    pub progressions_out: usize,
    pub swiss_rounds: usize,
    pub bracket: Option<Bracket>,
    /// The provider's phase group this was loaded from, and its names and type there
    pub provider_phase_group_id: Value,
    pub provider_info: Value,
}

impl Phase {
    pub fn new(id: &str, name: &str, kind: &str) -> Self {
        Self {
            id: id.into(),
            name: name.into(),
            kind: kind.into(),
            seed_sources: vec![],
            losers_seed_count: 0,
            reset: true,
            third_place: false,
            progressions_out: 0,
            swiss_rounds: 0,
            bracket: None,
            provider_phase_group_id: Value::Null,
            provider_info: json!({}),
        }
    }

    pub fn winners_seed_count(&self) -> usize {
        self.seed_sources.len().saturating_sub(self.losers_seed_count)
    }

    /// A new bracket for these seeds, losing its results.
    pub fn generate(&mut self, seeds: Vec<i64>) {
        let (winners, losers) = if self.kind == DOUBLE {
            let n = self.winners_seed_count().min(seeds.len());
            (seeds[..n].to_vec(), seeds[n..].to_vec())
        } else {
            (seeds, vec![])
        };
        let rounds = Some(self.swiss_rounds).filter(|r| *r > 0);
        self.bracket = Some(generate(
            &self.kind,
            winners,
            self.reset,
            self.third_place,
            self.progressions_out,
            losers,
            rounds,
        ));
    }

    pub fn to_json(&self) -> Value {
        json!({
            "id": self.id, "name": self.name, "type": self.kind, "seedSources": self.seed_sources, "losersSeedCount": self.losers_seed_count,
            "grandFinalReset": self.reset, "thirdPlace": self.third_place, "progressionsOut": self.progressions_out,
            "swissRounds": self.swiss_rounds, "bracket": self.bracket.as_ref().map(Bracket::to_json),
            "providerPhaseGroupId": self.provider_phase_group_id, "providerInfo": self.provider_info,
        })
    }

    pub fn from_json(d: &Value) -> Result<Self, String> {
        let mut p = Phase::new(
            &py_str(&d["id"]),
            d["name"].as_str().unwrap_or(""),
            d["type"].as_str().filter(|t| !t.is_empty()).unwrap_or(DOUBLE),
        );
        p.seed_sources = d["seedSources"].items().into_iter().cloned().collect();
        p.losers_seed_count = crate::int(d.get("losersSeedCount")).max(0) as usize;
        p.reset = d.get("grandFinalReset").is_none_or(Value::truthy);
        p.third_place = d["thirdPlace"].truthy();
        p.progressions_out = crate::int(d.get("progressionsOut")).max(0) as usize;
        p.swiss_rounds = crate::int(d.get("swissRounds")).max(0) as usize;
        p.provider_phase_group_id = d["providerPhaseGroupId"].clone();
        p.provider_info = if d["providerInfo"].is_object() {
            d["providerInfo"].clone()
        } else {
            json!({})
        };
        if d["bracket"].truthy() {
            p.bracket = Some(Bracket::from_json(&d["bracket"])?);
        }
        Ok(p)
    }
}

/// The phases of a tournament built here, linked by their seeds.
#[derive(Clone, Debug, Default)]
pub struct Tournament {
    pub phases: Vec<Phase>,
    next_id: usize,
}

fn result_phase(s: &Value) -> Option<String> {
    (s["type"] == "result").then(|| py_str(&s["phase"]))
}

impl Tournament {
    pub fn new_phase_id(&mut self) -> String {
        self.next_id = self.next_id.max(1);
        let id = format!("phase{}", self.next_id);
        self.next_id += 1;
        id
    }

    pub fn phase(&self, id: &str) -> Option<&Phase> {
        self.phases.iter().find(|p| p.id == id)
    }

    pub fn phase_mut(&mut self, id: &str) -> Option<&mut Phase> {
        self.phases.iter_mut().find(|p| p.id == id)
    }

    pub fn remove_phase(&mut self, id: &str) {
        self.phases.retain(|p| p.id != id);
        // Seeds taken from it are left empty
        for p in &mut self.phases {
            for s in &mut p.seed_sources {
                if result_phase(s).as_deref() == Some(id) {
                    *s = Value::Null;
                }
            }
        }
    }

    /// The phase takes seeds from `other`, directly or not.
    pub fn depends_on(&self, phase: &str, other: &str) -> bool {
        let (mut seen, mut stack) = (HashSet::new(), vec![phase.to_string()]);
        while let Some(p) = stack.pop() {
            for s in self.phase(&p).map_or(&[][..], |p| &p.seed_sources) {
                let Some(source) = result_phase(s).filter(|id| self.phase(id).is_some()) else {
                    continue;
                };
                if source == other {
                    return true;
                }
                if seen.insert(source.clone()) {
                    stack.push(source);
                }
            }
        }
        false
    }

    fn phase_order(&self) -> Vec<String> {
        fn visit(t: &Tournament, id: &str, order: &mut Vec<String>, visiting: &mut HashSet<String>) {
            if order.iter().any(|o| o == id) || !visiting.insert(id.to_string()) {
                return;
            }
            for s in &t.phase(id).unwrap().seed_sources {
                if let Some(source) = result_phase(s).filter(|s| t.phase(s).is_some()) {
                    visit(t, &source, order, visiting);
                }
            }
            visiting.remove(id);
            order.push(id.to_string());
        }
        let (mut order, mut visiting) = (vec![], HashSet::new());
        for p in &self.phases {
            visit(self, &p.id, &mut order, &mut visiting);
        }
        order
    }

    /// The player ids of the phase's seeds, from its seed sources.
    pub fn seed_players(&self, phase: &Phase) -> Vec<i64> {
        phase
            .seed_sources
            .iter()
            .map(|s| match s["type"].as_str() {
                Some("player") => crate::int(s.get("player")),
                Some("result") => {
                    let Some(results) = self
                        .phase(&py_str(&s["phase"]))
                        .and_then(|p| p.bracket.as_ref())
                        .map(Bracket::results)
                    else {
                        return PENDING;
                    };
                    let place = crate::int(s.get("place"));
                    if place >= 1 && place as usize <= results.len() {
                        results[place as usize - 1]
                    } else {
                        PENDING
                    }
                }
                _ => BYE,
            })
            .collect()
    }

    /// Fills in every phase's seeds from the phases they come from.
    pub fn resolve(&mut self) {
        for id in self.phase_order() {
            let phase = self.phase(&id).unwrap();
            if phase.bracket.as_ref().is_none_or(|b| b.from_provider) {
                continue;
            }
            let seeds = self.seed_players(phase);
            let b = self.phase_mut(&id).unwrap().bracket.as_mut().unwrap();
            if b.seeds != seeds {
                b.seeds = seeds;
                b.resolve(false);
            }
        }
    }

    pub fn to_json(&self) -> Value {
        json!({"phases": self.phases.iter().map(Phase::to_json).collect::<Vec<_>>(), "nextId": self.next_id.max(1)})
    }

    pub fn from_json(d: &Value) -> Self {
        let phases: Vec<Phase> = d["phases"].items().iter().filter_map(|p| Phase::from_json(p).ok()).collect();
        let next_id = d["nextId"].as_u64().map_or(phases.len() + 1, |n| n as usize);
        let mut t = Self { phases, next_id };
        t.resolve();
        t
    }
}

/// Seed sources taking the top `per_phase` of each phase in snake order (1st of A, 1st of B, 2nd of
/// B, 2nd of A...), so players from the same pool are spread out.
pub fn snake_seeding(phase_ids: &[String], per_phase: usize) -> Vec<Value> {
    (1..=per_phase)
        .flat_map(|place| {
            let mut ids = phase_ids.to_vec();
            if place % 2 == 0 {
                ids.reverse();
            }
            ids.into_iter()
                .map(move |id| json!({"type": "result", "phase": id, "place": place}))
        })
        .collect()
}
