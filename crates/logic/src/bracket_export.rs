//! A bracket as the layouts get it (BracketExport: bracket.channels.<channel>.bracket), and where
//! the bracket focus layouts place it (BracketPlacement: bracket.channels.<channel>.placement).

use crate::bracket::*;
use lightspeed_core::StateManager;
use lightspeed_core::json::{ValueExt, py_str};
use serde_json::{Map, Value, json};
use std::collections::{HashMap, HashSet};

/// Where a player list is in the state: "local" for the phases built here, a start.gg phase group's id for its entrants.
pub fn roster_path(key: &str) -> String {
    format!("bracket.rosters.{key}")
}

/// A player slot's name, from the player list at `players`.
pub fn team_name(state: &StateManager, player: i64, players: &str) -> String {
    if player <= 0 {
        return String::new();
    }
    let team = state.get(&format!("{players}.slot.{player}")).unwrap_or_default();
    if team["name"].truthy() {
        return py_str(&team["name"]);
    }
    team["player"]
        .as_object()
        .into_iter()
        .flatten()
        .filter_map(|(_, p)| p["name"].as_str().filter(|n| !n.is_empty()))
        .collect::<Vec<_>>()
        .join(" / ")
}

/// What a slot waiting for its player says, like start.gg.
pub fn source_text(b: &Bracket, src: &Value) -> String {
    let other = src["match"].as_str().and_then(|id| b.matches.get(id));
    match (src["type"].as_str(), other) {
        // The same player as in the grand final
        (Some("slot"), Some(o)) => source_text(b, &o.sources[(crate::int(src.get("slot")) as usize).min(1)]),
        (Some("winner"), Some(o)) => format!("Winner of {}", o.identifier),
        (Some("loser"), Some(o)) => format!("Loser of {}", o.identifier),
        (Some("seed"), _) => format!("Seed {}", py_str(&src["seed"])),
        _ => "TBD".into(),
    }
}

fn player_export(b: &Bracket, m: &Match, slot: usize, name: &dyn Fn(i64) -> String, projected: Option<i64>) -> Value {
    let real = m.players[slot];
    let projected = projected.filter(|p| real == PENDING && *p > 0);
    let p = projected.unwrap_or(real);
    let seed = b.seed_of(p);
    json!({
        "id": (p > 0).then_some(p), "seed": (p > 0 && seed != 9999).then_some(seed), "name": name(p), "bye": p == BYE,
        "pending": p == PENDING, "source": if p == PENDING { source_text(b, &m.sources[slot]) } else { String::new() },
        "manual": m.overrides[slot].is_some(), "projected": projected.is_some(),
    })
}

/// The bracket's export. `limit`: only its top N (elimination); `players`: its player list in the
/// state; `progressions`: where the player going on in each place goes; `projected`: pending slots
/// show who the seeding projects there.
pub fn export(
    b: &mut Bracket,
    name: &str,
    limit: Option<i64>,
    players: &str,
    progressions: &HashMap<usize, String>,
    projected: bool,
    state: &StateManager,
) -> Value {
    let pool = b.is_pool();
    let projection: HashMap<String, ([i64; 2], bool, bool, Option<usize>)> = if projected && !pool {
        b.resolve(true);
        let p = b
            .matches
            .values()
            .map(|m| (m.id.clone(), (m.players, m.projected, m.not_needed, m.winner_slot)))
            .collect();
        b.resolve(false);
        p
    } else {
        HashMap::new()
    };
    let name_of = |p: i64| team_name(state, p, players);
    let limit = limit.filter(|_| !pool);
    let included: HashSet<&str> = b
        .matches
        .values()
        .filter(|m| !m.is_bye && b.in_top_n(m, limit))
        .map(|m| m.id.as_str())
        .collect();
    let next = |link: &Option<(String, usize)>| match link {
        Some((id, slot)) if included.contains(id.as_str()) => json!({"set": id, "slot": slot}),
        _ => Value::Null,
    };
    let mut sets = Map::new();
    for m in b.matches.values().filter(|m| included.contains(m.id.as_str())) {
        let winner = match m.winner_slot {
            Some(w) if m.finished => json!(w),
            _ if m.is_draw() => json!("draw"),
            _ => Value::Null,
        };
        let (shown, is_projected, not_needed, projected_winner) =
            projection.get(&m.id).copied().unwrap_or(([PENDING; 2], false, false, None));
        let players: Vec<Value> = (0..2)
            .map(|s| player_export(b, m, s, &name_of, projection.get(&m.id).map(|_| shown[s])))
            .collect();
        sets.insert(
            m.id.clone(),
            json!({
                "id": m.id, "identifier": m.identifier, "side": m.side, "column": m.column, "row": m.row,
                "roundName": b.round_name(&m.side, m.column), "players": players, "score": m.score, "completed": m.finished,
                "projected": is_projected, "projectedWinner": if is_projected { json!(projected_winner) } else { Value::Null },
                "winner": winner, "nextWin": next(&m.next_win), "nextLose": next(&m.next_lose),
                "loserPlacement": if pool { None } else { b.loser_placement_of(m) }, "isGrandFinal": m.is_grand_final,
                "isReset": m.is_reset, "resetNeeded": !(m.not_needed || not_needed), "startggId": m.provider_id,
            }),
        );
    }
    // Where each set's winner goes on to, out of the phase
    for (place, m) in b.progression_matches().iter().enumerate() {
        if let Some(s) = sets.get_mut(&m.id) {
            s["progressesTo"] = progressions.get(&(place + 1)).cloned().unwrap_or_default().into();
        }
    }
    let mut sides = Map::new();
    for side in SIDES {
        let columns: Vec<Value> = b
            .columns(side, side == GRAND_FINAL)
            .iter()
            .filter_map(|c| {
                let ids: Vec<&str> = c.iter().map(|m| m.id.as_str()).filter(|id| included.contains(id)).collect();
                (!ids.is_empty())
                    .then(|| json!({"key": Bracket::round_key(side, c[0].column), "name": b.round_name(side, c[0].column), "sets": ids}))
            })
            .collect();
        if !columns.is_empty() {
            sides.insert(side.into(), columns.into());
        }
    }
    let mut data = json!({
        "type": b.kind, "name": name, "fromStartgg": b.from_provider, "progressionsOut": b.progressions_out,
        "limitExportNumber": limit, "sides": sides, "sets": sets,
    });
    if pool {
        data["standings"] = b
            .standings()
            .iter()
            .map(|r| {
                let mut row = r.to_json();
                row["name"] = name_of(r.player).into();
                row
            })
            .collect();
        data["totalRounds"] = b.total_rounds.into();
        data["byes"] = b
            .byes
            .iter()
            .map(|(r, out)| {
                (
                    Bracket::round_key(POOL, r.parse().unwrap_or(0)),
                    out.iter().map(|p| json!({"id": p, "name": name_of(*p)})).collect(),
                )
            })
            .collect::<Map<_, _>>()
            .into();
    } else {
        data["results"] = b
            .results()
            .iter()
            .enumerate()
            .filter(|(_, p)| **p > 0)
            .map(|(i, p)| json!({"order": i + 1, "id": p, "name": name_of(*p)}))
            .collect();
    }
    data
}

// ---------------------------------------------------- placement, in world pixels before zooming

const PLAYER_H: f64 = 40.;
const SET_GAP: f64 = 2.;
const SET_W: f64 = 380.;
const SET_H: f64 = PLAYER_H * 2. + SET_GAP;
const COLUMN_GAP: f64 = 100.;
const ROW_GAP: f64 = 24.;
const HEADER_H: f64 = 56.;
const SECTION_GAP: f64 = 90.;
const MARGIN: f64 = 40.;
/// Between an arrow out of the phase and where it goes
const LABEL_GAP: f64 = 10.;
const STANDINGS_W: f64 = 800.;

fn bx(x: f64, y: f64, w: f64, h: Option<f64>) -> Value {
    match h {
        Some(h) => json!({"x": x, "y": y, "w": w, "h": h}),
        None => json!({"x": x, "y": y, "w": w}),
    }
}

fn f(v: &Value) -> f64 {
    v.as_f64().unwrap_or(0.)
}

fn side_columns(bracket: &Value, side: &str) -> Vec<Value> {
    bracket["sides"][side]
        .items()
        .into_iter()
        .map(|c| {
            let mut c = c.clone();
            c["side"] = side.into();
            c
        })
        .collect()
}

/// The columns of the upper part (winners, grand finals) and the lower (losers, then the 3rd place
/// match, which goes on top without losers).
fn areas(bracket: &Value) -> (Vec<Value>, Vec<Value>) {
    let mut upper = [side_columns(bracket, WINNERS), side_columns(bracket, GRAND_FINAL)].concat();
    let (losers, third) = (side_columns(bracket, LOSERS), side_columns(bracket, THIRD_PLACE));
    if losers.is_empty() {
        upper.extend(third);
        (upper, vec![])
    } else {
        (upper, [losers, third].concat())
    }
}

/// Every set, but a grand final reset only when it's needed.
fn shown(set: &Value) -> bool {
    set.truthy() && !(set["isReset"].truthy() && set["resetNeeded"] == false)
}

fn ids(column: &Value) -> Vec<String> {
    column["sets"].items().into_iter().map(py_str).collect()
}

struct Placed {
    sets: Map<String, Value>,
    headers: Map<String, Value>,
    byes: Map<String, Value>,
}

/// Places one part's columns from `top`, each set level with the sets feeding it; returns its bottom.
fn place_area(columns: &[Value], sets: &Value, top: f64, r: &mut Placed) -> f64 {
    let mut bottom = top;
    let mut last_x = MARGIN;
    let mut feeders: HashMap<String, Vec<String>> = HashMap::new();
    for i in columns.iter().flat_map(ids) {
        if let Some(n) = sets[&i]["nextWin"]["set"].as_str() {
            feeders.entry(n.into()).or_default().push(i);
        }
    }
    let (mut placed_columns, mut third) = (vec![], vec![]);
    for column in columns {
        if column["side"] == THIRD_PLACE {
            third.push(column);
            continue;
        }
        let ids: Vec<String> = ids(column).into_iter().filter(|i| shown(&sets[i])).collect();
        if !ids.is_empty() {
            last_x = MARGIN + placed_columns.len() as f64 * (SET_W + COLUMN_GAP);
            placed_columns.push((column, ids, last_x));
        }
    }
    // Play-in rounds (fewer sets than the round after them) are placed last, each set level with
    // the slot its winner goes to
    let mut play_ins = 0;
    while play_ins + 1 < placed_columns.len()
        && placed_columns[play_ins].0["side"] == placed_columns[play_ins + 1].0["side"]
        && placed_columns[play_ins].1.len() < placed_columns[play_ins + 1].1.len()
    {
        play_ins += 1;
    }
    let count = placed_columns.len();
    let order: Vec<_> = placed_columns[play_ins..]
        .iter()
        .chain(placed_columns[..play_ins].iter().rev())
        .collect();
    let mut last_grand_final: Option<f64> = None;
    for (n, (column, ids, x)) in order.into_iter().enumerate() {
        let play_in = n >= count - play_ins;
        let grand_final = column["side"] == GRAND_FINAL;
        let mut cursor = top + HEADER_H;
        let mut first_y = None;
        for i in ids {
            let fed: Vec<f64> = feeders
                .get(i)
                .into_iter()
                .flatten()
                .filter_map(|f| r.sets.get(f))
                .map(|b| f(&b["y"]))
                .collect();
            let nxt = &sets[i]["nextWin"];
            let target = nxt["set"].as_str().filter(|_| play_in).and_then(|t| r.sets.get(t));
            let mut y = cursor;
            if let Some(t) = target {
                // Centered on the slot's row, the top or bottom half of the set
                y = cursor.max(f(&t["y"]) + (f(&nxt["slot"]) * 2. - 1.) * SET_H / 4.);
            } else if !fed.is_empty() {
                y = cursor.max(fed.iter().sum::<f64>() / fed.len() as f64);
            } else if let Some(gf) = last_grand_final.filter(|_| grand_final) {
                // The reset, level with the grand final
                y = cursor.max(gf);
            }
            if grand_final {
                last_grand_final = Some(y);
            }
            first_y.get_or_insert(y);
            r.sets.insert(i.clone(), bx(*x, y, SET_W, Some(SET_H)));
            cursor = y + SET_H + ROW_GAP;
            bottom = bottom.max(cursor);
        }
        // Grand finals have their name just above them
        let header_y = if grand_final { first_y.unwrap() - HEADER_H } else { top };
        r.headers
            .insert(py_str(&column["key"]), bx(*x, header_y, SET_W, Some(HEADER_H - 12.)));
    }
    // The 3rd place match under the last column
    for column in third {
        let ids: Vec<String> = ids(column).into_iter().filter(|i| shown(&sets[i])).collect();
        if ids.is_empty() {
            continue;
        }
        let mut y = bottom + ROW_GAP;
        r.headers.insert(py_str(&column["key"]), bx(last_x, y, SET_W, Some(HEADER_H - 12.)));
        y += HEADER_H;
        for i in ids {
            r.sets.insert(i, bx(last_x, y, SET_W, Some(SET_H)));
            y += SET_H + ROW_GAP;
        }
        bottom = y;
    }
    bottom
}

/// Round robin and swiss: a column per round, the standings after them.
fn place_pool(bracket: &Value, r: &mut Placed) -> (f64, Value) {
    let sets = &bracket["sets"];
    let (mut bottom, mut x) = (MARGIN, MARGIN);
    for column in side_columns(bracket, POOL) {
        let key = py_str(&column["key"]);
        r.headers.insert(key.clone(), bx(x, MARGIN, SET_W, Some(HEADER_H - 12.)));
        let mut y = MARGIN + HEADER_H;
        for i in ids(&column).into_iter().filter(|i| sets.get(i).is_some()) {
            r.sets.insert(i, bx(x, y, SET_W, Some(SET_H)));
            y += SET_H + ROW_GAP;
        }
        r.byes.insert(key, bx(x, y, SET_W, None));
        bottom = bottom.max(y + 40.);
        x += SET_W + COLUMN_GAP;
    }
    (bottom, bx(x, MARGIN, STANDINGS_W, None))
}

/// Each set's line to where its winner goes, and arrows out for players going on to another phase.
fn lines(bracket: &Value, areas: &[&[Value]], placed: &Map<String, Value>) -> Vec<Value> {
    let sets = &bracket["sets"];
    let mut lines = vec![];
    for columns in areas {
        let mut area: Vec<String> = vec![];
        for i in columns.iter().flat_map(ids) {
            if !area.contains(&i) {
                area.push(i);
            }
        }
        for i in &area {
            let (set, Some(a)) = (&sets[i], placed.get(i)) else { continue };
            if !set.truthy() {
                continue;
            }
            let start = [f(&a["x"]) + f(&a["w"]), f(&a["y"]) + f(&a["h"]) / 2.];
            let nxt = &set["nextWin"];
            let target = nxt["set"]
                .as_str()
                .filter(|t| area.iter().any(|a| a == t))
                .and_then(|t| placed.get(t));
            if let Some(b) = target {
                if f(&b["x"]) > f(&a["x"]) {
                    // To the middle of the set, so the two feeding it share one line in
                    let end = [f(&b["x"]), f(&b["y"]) + f(&b["h"]) / 2.];
                    let mid = start[0] + (end[0] - start[0]) / 2.;
                    lines.push(json!({"from": i, "to": nxt["set"], "points": [start, [mid, start[1]], [mid, end[1]], end]}));
                }
            } else if !nxt.truthy()
                && crate::int(bracket.get("progressionsOut")) > 0
                && matches!(set["side"].as_str(), Some(WINNERS | LOSERS))
            {
                let label = set["progressesTo"].as_str().unwrap_or("");
                lines.push(json!({"from": i, "to": null, "points": [start, [start[0] + 45., start[1]]], "arrow": true, "label": label}));
            }
        }
    }
    lines
}

/// The bracket's placement: {sets, headers, byes: {key: {x, y, w(, h)}}, standings, lines, width,
/// height}; null without a bracket.
pub fn place(bracket: &Value) -> Value {
    if !bracket["sides"].truthy() {
        return Value::Null;
    }
    let mut r = Placed {
        sets: Map::new(),
        headers: Map::new(),
        byes: Map::new(),
    };
    let sets = &bracket["sets"];
    let (bottom, standings, lines) = if is_pool_type(bracket["type"].as_str().unwrap_or("")) {
        let (bottom, standings) = place_pool(bracket, &mut r);
        (bottom, standings, vec![])
    } else {
        let (upper, lower) = areas(bracket);
        let mut bottom = place_area(&upper, sets, MARGIN, &mut r);
        if !lower.is_empty() {
            bottom = place_area(&lower, sets, bottom + SECTION_GAP, &mut r);
        }
        (bottom, Value::Null, lines(bracket, &[&upper, &lower], &r.sets))
    };
    let boxes: Vec<&Value> = r.sets.values().chain(r.headers.values()).collect();
    // Room for where the players going on go, after their arrows (20px text, about 12px a letter, in a chip)
    let labels = lines.iter().filter_map(|l| {
        let label = l["label"].as_str().filter(|l| !l.is_empty())?;
        Some(f(&l["points"][1][0]) + LABEL_GAP + label.chars().count() as f64 * 12. + 24.)
    });
    let width = boxes.iter().map(|b| f(&b["x"]) + f(&b["w"])).chain(labels).fold(0., f64::max) + MARGIN;
    let height = boxes.iter().map(|b| f(&b["y"]) + f(&b["h"])).fold(bottom, f64::max) + MARGIN;
    json!({"sets": r.sets, "headers": r.headers, "byes": r.byes, "standings": standings, "lines": lines, "width": width, "height": height})
}
