//! Player stats as the layouts get them (StatsUtil, HeadToHead): two players' lifetime head-to-head,
//! a player's last sets and past events.

use indexmap::IndexMap;
use lightspeed_core::json::{ValueExt, py_str};
use lightspeed_core::placement::seed_performance;
use serde_json::{Map, Value, json};

fn winner(v: &Value) -> Option<usize> {
    v.as_u64().filter(|w| *w < 2).map(|w| w as usize)
}

/// The head-to-head record of sets from team 1's side, most recent first (score.N.recent_sets.h2h);
/// None without sets. Game stats count only the sets with games reported.
pub fn head_to_head(sets: &[Value]) -> Value {
    let sets: Vec<&Value> = sets.iter().filter(|s| winner(&s["winner"]).is_some()).collect();
    if sets.is_empty() {
        return Value::Null;
    }
    let (mut wins, mut games, mut game1, mut deciders, mut comebacks, mut sweeps) =
        ([0i64; 2], [0i64; 2], [0i64; 2], [0i64; 2], [0i64; 2], [0i64; 2]);
    let mut chars: IndexMap<String, Value> = IndexMap::new();
    let mut matchups: IndexMap<(String, String), [i64; 2]> = IndexMap::new();
    let mut usage: [IndexMap<String, [i64; 2]>; 2] = Default::default();
    let mut stages: IndexMap<String, (Value, [i64; 2])> = IndexMap::new();
    for s in &sets {
        let won = winner(&s["winner"]).unwrap();
        wins[won] += 1;
        let score: Vec<i64> = s["score"]
            .as_array()
            .into_iter()
            .flatten()
            .map(|x| x.as_i64().filter(|x| *x > 0).unwrap_or(0))
            .collect();
        for (side, n) in score.iter().take(2).enumerate() {
            games[side] += n;
        }
        if score.len() == 2 {
            let (hi, lo) = (score[0].max(score[1]), score[0].min(score[1]));
            if hi >= 2 && lo == hi - 1 {
                deciders[won] += 1;
            }
        }
        for key in ["p1_char", "p2_char"] {
            for c in s[key]["character"].as_object().into_iter().flat_map(|c| c.values()) {
                chars.entry(py_str(&c["codename"])).or_insert(c.clone());
            }
        }
        let played: Vec<&Value> = s["games"].items();
        if let Some(first) = played.first().and_then(|g| winner(&g["winner"])) {
            game1[first] += 1;
            let lost = played.iter().filter(|g| winner(&g["winner"]) != Some(won)).count();
            comebacks[won] += (first != won) as i64;
            let lost_first = played.iter().position(|g| winner(&g["winner"]) == Some(won)).unwrap_or(0);
            sweeps[won] += (lost >= 2 && lost_first == lost && played.len() == 2 * lost + 1) as i64;
        }
        for g in played {
            let Some(w) = winner(&g["winner"]) else { continue };
            if g["p1"].truthy() && g["p2"].truthy() {
                matchups.entry((py_str(&g["p1"]), py_str(&g["p2"]))).or_default()[w] += 1;
            }
            for side in 0..2 {
                let c = &g[format!("p{}", side + 1)];
                if c.truthy() {
                    let u = usage[side].entry(py_str(c)).or_default();
                    u[0] += 1;
                    u[1] += (w == side) as i64;
                }
            }
            if g["stage"].truthy() {
                stages
                    .entry(py_str(&g["stage"]["codename"]))
                    .or_insert((g["stage"].clone(), [0, 0]))
                    .1[w] += 1;
            }
        }
    }
    let first = winner(&sets[0]["winner"]);
    let streak = sets.iter().position(|s| winner(&s["winner"]) != first).unwrap_or(sets.len());
    let mut times: Vec<&Value> = sets
        .iter()
        .map(|s| &s["timestamp"])
        .filter(|t| t.as_f64().is_some_and(|t| t != 0.))
        .collect();
    times.sort_by(|a, b| a.as_f64().unwrap().total_cmp(&b.as_f64().unwrap()));
    let (first_met, last_met) = (times.first().copied(), times.last().copied());
    let ch = |c: &str| json!({"character": {"1": chars.get(c).cloned().unwrap_or(json!({"codename": c, "name": c}))}});
    let mut matchups: Vec<_> = matchups.into_iter().collect();
    matchups.sort_by_key(|(_, w)| -(w[0] + w[1]));
    let usage: Vec<Vec<Value>> = usage
        .into_iter()
        .map(|side| {
            let mut side: Vec<_> = side.into_iter().collect();
            side.sort_by_key(|(_, u)| -u[0]);
            side.into_iter()
                .map(|(c, [n, w])| {
                    let mut v = ch(&c);
                    v["games"] = n.into();
                    v["won"] = w.into();
                    v
                })
                .collect()
        })
        .collect();
    let mut stages: Vec<_> = stages.into_values().collect();
    stages.sort_by_key(|(_, g)| -(g[0] + g[1]));
    json!({
        "sets": wins, "games": games, "streak": {"winner": first, "count": streak},
        "form": sets.iter().take(5).map(|s| s["winner"].clone()).collect::<Vec<_>>(),
        "first_met": first_met, "last_met": last_met, "game1": game1, "deciders": deciders, "comebacks": comebacks, "reverse_sweeps": sweeps,
        "matchups": matchups.into_iter().map(|((a, b), w)| json!({"p1": ch(&a), "p2": ch(&b), "games": w})).collect::<Vec<_>>(),
        "usage": usage,
        "stages": stages.into_iter().map(|(stage, games)| json!({"stage": stage, "games": games})).collect::<Vec<_>>(),
    })
}

/// A head-to-head set from the other side, for when the teams swap.
pub fn mirror_set(s: &Value) -> Value {
    let mut s = s.clone();
    let Some(o) = s.as_object_mut() else { return s };
    if let Some(Value::Array(score)) = o.get_mut("score") {
        score.reverse();
    }
    if let Some(w) = o.get("winner").and_then(winner) {
        o.insert("winner".into(), (1 - w).into());
    }
    if o.contains_key("p1_char") || o.contains_key("p2_char") {
        let (a, b) = (
            o.get("p1_char").cloned().unwrap_or_default(),
            o.get("p2_char").cloned().unwrap_or_default(),
        );
        o.insert("p1_char".into(), b);
        o.insert("p2_char".into(), a);
    }
    if let Some(Value::Array(games)) = o.get_mut("games").filter(|g| g.truthy()) {
        for g in games.iter_mut().filter_map(Value::as_object_mut) {
            if let Some(w) = g.get("winner").and_then(winner) {
                g.insert("winner".into(), (1 - w).into());
            }
            let (a, b) = (g.get("p1").cloned().unwrap_or_default(), g.get("p2").cloned().unwrap_or_default());
            g.insert("p1".into(), b);
            g.insert("p2".into(), a);
        }
    }
    s
}

/// A set of a player's last sets, as in score.N.last_sets.
pub fn last_set_entry(s: &Value) -> Value {
    let char = |k: &str| s.get(k).cloned().unwrap_or(json!({}));
    json!({
        "phase_id": s["phase_id"], "phase_name": s["phase_name"], "round_name": s["round_name"],
        "player_score": s["player1_score"], "player_seed": s["player1_seed"], "player_team": s["player1_team"], "player_name": s["player1_name"], "player_char": char("player_char"),
        "oponent_score": s["player2_score"], "oponent_seed": s["player2_seed"], "oponent_team": s["player2_team"], "oponent_name": s["player2_name"], "oponent_char": char("oponent_char"),
    })
}

const MONTHS: [&str; 12] = [
    "January",
    "February",
    "March",
    "April",
    "May",
    "June",
    "July",
    "August",
    "September",
    "October",
    "November",
    "December",
];

/// (year, month, day) of a Unix time, in UTC.
pub fn date(secs: i64) -> (i64, u32, u32) {
    let z = secs.div_euclid(86_400) + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    (yoe + era * 400 + (m <= 2) as i64, m, d)
}

/// A placement of a player's past events, as in score.N.history_sets.
pub fn history_set_entry(s: &Value) -> Value {
    let num = |v: &Value| v.as_i64().or_else(|| v.as_str().and_then(|s| s.trim().parse().ok()));
    let spr = match (num(&s["seed"]), num(&s["placement"])) {
        (Some(seed), Some(place)) => seed_performance(s["bracket_type"].as_str().unwrap_or(""), seed, place),
        _ => None,
    };
    let (y, m, d) = date(s["event_date"].as_f64().unwrap_or(0.) as i64);
    json!({
        "placement": s["placement"], "event_name": s["event_name"], "tournament_name": s["tournament_name"], "tournament_picture": s["tournament_picture"],
        "entrants": s["entrants"], "seed": s["seed"], "bracket_type": s["bracket_type"], "spr": spr,
        "event_date_month": MONTHS[m as usize - 1], "event_date_day": format!("{d:02}"), "event_date_year": y.to_string(),
    })
}

/// Keeps the head-to-head from team 1's side when the teams swap.
pub fn mirror_recent_sets(state: &lightspeed_core::StateManager, n: i64) {
    let key = format!("score.{n}.recent_sets");
    let Some(recent) = state.get(&key).filter(|r| r["state"] == "done") else {
        return;
    };
    let sets: Vec<Value> = recent["sets"].items().into_iter().map(mirror_set).collect();
    let mut recent: Map<String, Value> = recent.as_object().cloned().unwrap_or_default();
    recent.insert("h2h".into(), head_to_head(&sets));
    recent.insert("sets".into(), sets.into());
    state.unset(&key);
    state.set(&key, recent);
}
