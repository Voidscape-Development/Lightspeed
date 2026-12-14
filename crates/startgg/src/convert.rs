//! Turns start.gg's answers into HyperDrive's data: round names, players,
//! a set's games, the older API's set data, and the bracket's sets.

use crate::context::Context;
use lightspeed_core::json::{Object, ValueExt, most_common};
use lightspeed_core::socials;
use serde_json::{Value, json};

/// "tournament/<slug>" from a league's start.gg link or slug.
pub fn league_slug(link: &str) -> String {
    let path = link.rsplit("start.gg/").next().unwrap_or("").split('?').next().unwrap_or("");
    let mut parts: Vec<&str> = path.split('/').filter(|p| !p.is_empty()).collect();
    if parts.first().is_some_and(|p| *p == "tournament" || *p == "league") {
        parts.remove(0);
    }
    parts.first().map(|p| format!("tournament/{p}")).unwrap_or_default()
}

/// URL of the first image of that type ("profile", "banner"), or "".
pub fn image_url(images: &Value, kind: &str) -> String {
    images
        .items()
        .into_iter()
        .find(|i| i["type"] == kind && i["url"].truthy())
        .map(|i| i["url"].text().to_owned())
        .unwrap_or_default()
}

pub fn translate_round_name(ctx: &dyn Context, name: &Value) -> String {
    let Some(name) = name.as_str() else { return String::new() };
    let key = match name {
        "Grand Final Reset" => "grand_final_reset",
        "Grand Final" => "grand_final",
        "Winners Final" => "winners_final",
        "Winners Semi-Final" => "winners_semi_final",
        "Winners Quarter-Final" => "winners_quarter_final",
        "Losers Final" => "losers_final",
        "Losers Semi-Final" => "losers_semi_final",
        "Losers Quarter-Final" => "losers_quarter_final",
        "Final" => "single_elim_final",
        "Semi-Final" => "single_elim_semi_final",
        "Quarter-Final" => "single_elim_quarter_final",
        _ => "",
    };
    let mapped = ctx.term("match", key, &[]);
    if !key.is_empty() && !mapped.is_empty() {
        return mapped;
    }
    let number = name.rsplit(' ').next().unwrap_or("");
    let key = if name.contains("Winners") {
        "winners_round"
    } else if name.contains("Losers") {
        "losers_round"
    } else if name.starts_with("Round ") {
        "round"
    } else {
        return name.to_owned();
    };
    ctx.term("match", key, &[number])
}

fn stage_codename(ctx: &dyn Context, id: &Value) -> Option<Value> {
    ctx.stage_from_startgg_id(id)
        .map(|(_, s)| s.get("codename").cloned().unwrap_or(Value::Null))
}

/// The index of `id` (as text) among the entrant ids.
fn slot_of(entrant_ids: &[Value], id: &Value) -> Option<usize> {
    let id = Value::String(id.id_str());
    entrant_ids.iter().position(|e| *e == id)
}

/// The set's games reported on start.gg, in slot order.
pub fn parse_set_games(ctx: &dyn Context, set: &Value, entrant_ids: &[Value]) -> Vec<Value> {
    let mut games: Vec<&Value> = set["games"].as_array().map(|g| g.iter().collect()).unwrap_or_default();
    games.sort_by_key(|g| g["orderNum"].as_i64().unwrap_or(0));
    games
        .into_iter()
        .map(|game| {
            let winner = if game["winnerId"].is_null() {
                None
            } else {
                slot_of(entrant_ids, &game["winnerId"])
            };
            let stage = if game.at("stage.id").is_null() {
                None
            } else {
                stage_codename(ctx, game.at("stage.id"))
            };
            let mut characters = [vec![], vec![]];
            for selection in game["selections"].as_array().into_iter().flatten() {
                let Some(slot) = slot_of(entrant_ids, selection.at("entrant.id")) else {
                    continue;
                };
                if selection["selectionValue"].is_null() {
                    continue;
                }
                if let Some((key, _)) = ctx.character_from_startgg_id(&selection["selectionValue"]) {
                    characters[slot].push(key);
                }
            }
            json!({"winner": winner, "stage": stage, "characters": characters})
        })
        .collect()
}

/// Stage strike, ruleset and characters from the older API's set tasks.
pub fn parse_match_data_old_api(ctx: &dyn Context, resp: &Value) -> Object {
    let sets = resp.at("entities.sets");
    let tasks: Vec<Value> = resp
        .at("entities.setTask")
        .items()
        .into_iter()
        .map(|t| {
            let mut t = t.as_object().cloned().unwrap_or_default();
            let metadata = t.get("metadata").filter(|m| m.is_object()).cloned().unwrap_or(json!({}));
            t.insert("metadata".into(), metadata);
            Value::Object(t)
        })
        .collect();
    let (e1, e2) = (sets["entrant1Id"].id_str(), sets["entrant2Id"].id_str());
    let slot = |id: &str| {
        if id == e1 {
            Some(0)
        } else if id == e2 {
            Some(1)
        } else {
            None
        }
    };
    let stage = |id: &Value| -> Option<Value> {
        let id = id
            .as_str()
            .and_then(|s| s.parse::<i64>().ok())
            .map(Value::from)
            .unwrap_or(id.clone());
        stage_codename(ctx, &id)
    };

    let mut char_map = Object::new();
    for task in tasks.iter().rev() {
        let action = task["action"].text();
        if ["setup_character", "setup_strike", "setup_ban"].contains(&action) {
            char_map = task.at("metadata.charSelections").as_object().cloned().unwrap_or_default();
            if !char_map.is_empty() {
                break;
            }
        } else if action == "report"
            && let Some(all) = task.at("metadata.report.selections").as_array()
        {
            for s in all.iter().filter(|s| s["selectionType"] == "character") {
                char_map.insert(s["entrantId"].id_str(), json!([s["selectionValue"]]));
            }
            if !char_map.is_empty() {
                break;
            }
        }
    }
    let mut selected_chars = [Value::Array(vec![]), Value::Array(vec![])];
    for (entrant, chars) in &char_map {
        if let Some(s) = slot(entrant) {
            selected_chars[s] = chars.clone();
        }
    }

    let latest_winner = tasks
        .iter()
        .rev()
        .filter(|t| t["metadata"].truthy() && !t["active"].truthy())
        .map(|t| t.at("metadata.report.winnerId"))
        .find(|w| !w.is_null())
        .and_then(|w| w.as_i64().or_else(|| w.as_str()?.parse().ok()));
    let latest_winner = latest_winner.map(|w| w.to_string());
    let last_winner_slot = latest_winner.as_deref().filter(|w| *w != "0").and_then(slot);

    let (mut all_stages, mut striked_stages, mut selected_stage) = (Value::Null, Value::Null, Value::Null);
    let mut striked_by: [Vec<Value>; 2] = [vec![], vec![]];
    let mut stage_wins: [Vec<Value>; 2] = [vec![], vec![]];
    let (mut curr_player, mut dsr, mut mdsr) = (0, false, false);
    for task in tasks.iter().rev() {
        let action = task["action"].text();
        if !["setup_strike", "setup_stage", "setup_character", "setup_ban", "report"].contains(&action) || !task["metadata"].truthy() {
            continue;
        }
        let base = if action == "report" {
            task.at("metadata.report")
        } else {
            &task["metadata"]
        };
        let pick = |a: &str, b: &str| {
            if !base[a].is_null() {
                Some(base[a].clone())
            } else if !base[b].is_null() {
                Some(base[b].clone())
            } else {
                None
            }
        };
        if let Some(v) = pick("strikeStages", "banStages") {
            all_stages = v;
        }
        if let Some(v) = pick("strikeList", "banList") {
            striked_stages = v;
        }
        if let Some(v) = pick("stageSelection", "stageId") {
            selected_stage = v;
        }
        stage_wins = [vec![], vec![]];
        if base["stageWins"].truthy() {
            for (entrant, codes) in base["stageWins"].as_object().into_iter().flatten() {
                let stages: Vec<Value> = codes.items().into_iter().filter_map(&stage).collect();
                if let Some(s) = slot(entrant) {
                    stage_wins[s] = stages;
                }
            }
        }
        mdsr |= base["useMDSR"].truthy();
        dsr |= base["useDSR"].truthy();
        if base["strikeList"].truthy() {
            for (code, entrant) in base["strikeList"].as_object().into_iter().flatten() {
                if let (Some(codename), Some(s)) = (stage(&Value::String(code.clone())), slot(&entrant.id_str())) {
                    striked_by[s].push(codename);
                }
            }
        } else if let Some(list) = base["banList"].as_array() {
            let ban_player = latest_winner.as_deref().and_then(slot).unwrap_or(0);
            striked_by[ban_player].extend(list.iter().filter(|c| !c.is_null()).filter_map(&stage));
        }
        if latest_winner.as_deref().is_some_and(|w| w != "0") {
            curr_player = if latest_winner.as_deref() == Some(e1.as_str()) { 1 } else { 0 };
        } else if base["turn"].truthy() {
            for (entrant, turn) in base["turn"].as_object().into_iter().flatten() {
                if *turn == Value::Bool(true) {
                    match slot(entrant) {
                        Some(0) => curr_player = 1,
                        Some(1) => curr_player = 0,
                        _ => {}
                    }
                }
            }
        }
        if all_stages.is_null() {
            continue;
        }
        break;
    }

    let (stage_strike, ruleset) = match all_stages.as_array() {
        Some(all) => {
            let neutral: Vec<Value> = all
                .iter()
                .filter_map(|s| ctx.stage_from_startgg_id(s).map(|(_, info)| Value::Object(info)))
                .collect();
            let striked: Vec<Value> = striked_stages
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|s| stage_codename(ctx, s))
                .collect();
            let selected = if selected_stage.is_null() { None } else { stage(&selected_stage) };
            let curr_game = sets["entrant1Score"].as_i64().unwrap_or(0) + sets["entrant2Score"].as_i64().unwrap_or(0);
            (
                json!({"strikedBy": striked_by, "strikedStages": [striked], "stagesWon": stage_wins,
                    "selectedStage": selected.unwrap_or("".into()), "currPlayer": curr_player,
                    "lastWinner": last_winner_slot, "currGame": curr_game}),
                json!({"neutralStages": neutral, "useDSR": dsr, "useMDSR": mdsr}),
            )
        }
        None => {
            striked_by = [vec![], vec![]];
            curr_player = 0;
            (json!({}), json!({}))
        }
    };

    let mut entrants: [Vec<Value>; 2] = [vec![], vec![]];
    for (i, chars) in selected_chars.iter().enumerate() {
        for c in chars.items() {
            if let Some((key, _)) = ctx.character_from_startgg_id(c) {
                entrants[i].push(json!({"mains": [key, 0]}));
            }
        }
    }
    // Without selection data, the characterIds attribute
    for (i, team) in entrants.iter_mut().enumerate() {
        if team.is_empty() {
            for c in sets[format!("entrant{}CharacterIds", i + 1)].as_array().into_iter().flatten() {
                if let Some((key, _)) = ctx.character_from_startgg_id(c) {
                    *team = vec![json!({"mains": [key, 0]})];
                }
            }
        }
    }
    let (t1, t2) = if sets["isGF"].truthy() {
        (sets["fullRoundText"].text().contains("Reset"), true)
    } else {
        (false, false)
    };
    let or0 = |k: &str| sets.get(k).cloned().unwrap_or(json!(0));
    json!({
        "stage_strike": stage_strike, "ruleset": ruleset, "strikedBy": striked_by, "entrants": entrants,
        "team1score": or0("entrant1Score"), "team2score": or0("entrant2Score"),
        "bestOf": sets["bestOf"], "roundDivision": sets["roundDivision"],
        "team1losers": t1, "team2losers": t2, "currPlayer": curr_player,
        "winnerProgression": sets["wProgressingName"], "loserProgression": sets["lProgressingName"],
    })
    .as_object()
    .unwrap()
    .clone()
}

/// The slot of the set's winner, if start.gg has one.
pub fn set_winner_slot(s: &Value) -> Option<usize> {
    if s["winnerId"].is_null() {
        return None;
    }
    s["slots"]
        .as_array()?
        .iter()
        .position(|slot| !slot.at("entrant.id").is_null() && slot.at("entrant.id").id_str() == s["winnerId"].id_str())
}

fn opt_str(v: &Value) -> Value {
    if v.is_null() { Value::Null } else { v.id_str().into() }
}

/// A slot of a bracket set, without who's in it.
pub fn slot_result(slot: &Value) -> Object {
    json!({"prereqType": slot["prereqType"], "prereqId": opt_str(&slot["prereqId"]),
        "placement": slot["prereqPlacement"], "entrantId": opt_str(slot.at("entrant.id"))})
    .as_object()
    .unwrap()
    .clone()
}

/// The phase group's sets in the bracket model's format, players as their
/// 1-based entrant index (by seed).
pub fn build_graph_sets(seeds: &[Value], sets: &[Value]) -> Vec<Value> {
    let mut seed_index = std::collections::HashMap::new();
    let mut entrant_index = std::collections::HashMap::new();
    for (i, seed) in seeds.iter().enumerate() {
        if !seed["id"].is_null() {
            seed_index.insert(seed["id"].id_str(), i + 1);
        }
        if !seed.at("entrant.id").is_null() {
            entrant_index.insert(seed.at("entrant.id").id_str(), i + 1);
        }
    }
    sets.iter()
        .map(|s| {
            let slots: Vec<Value> = s["slots"]
                .as_array()
                .into_iter()
                .flatten()
                .map(|slot| {
                    let mut seed_id = slot.at("seed.id");
                    if seed_id.is_null() && slot["prereqType"] == "seed" {
                        seed_id = &slot["prereqId"];
                    }
                    let entrant = slot.at("entrant.id");
                    let player = (!seed_id.is_null()).then(|| seed_index.get(&seed_id.id_str())).flatten();
                    let player = player.or_else(|| (!entrant.is_null()).then(|| entrant_index.get(&entrant.id_str())).flatten());
                    let mut r = slot_result(slot);
                    r.insert("player".into(), json!(player));
                    Value::Object(r)
                })
                .collect();
            json!({"id": s["id"].id_str(), "round": s["round"].as_i64().unwrap_or(0), "identifier": s["identifier"],
                "name": s["fullRoundText"], "score": [s["entrant1Score"], s["entrant2Score"]],
                "finished": s["state"] == 3, "winnerSlot": set_winner_slot(s), "slots": slots})
        })
        .collect()
}

/// Where a set's winner goes on to, out of its phase group ("Top 64", "R2 Pools - B2").
pub fn progression_name(s: &Value) -> String {
    let group = s.at("winnerProgressionSeed.phaseGroup");
    let mut name = group.at("phase.name").text().to_owned();
    if !name.is_empty() && group.at("phase.groupCount").as_i64().unwrap_or(1) > 1 && group["displayIdentifier"].truthy() {
        name += &format!(" - {}", group["displayIdentifier"].id_str());
    }
    name
}

/// The slot player 1 is in if the set is the two players one on one.
pub fn recent_set_player1_slot(set: &Value, pid1: &str, pid2: &str) -> Option<usize> {
    let mut players = vec![];
    for slot in set["slots"].as_array().into_iter().flatten() {
        let participants = slot.at("entrant.participants").as_array().filter(|p| p.len() == 1)?;
        players.push(participants[0].at("player.id").id_str());
    }
    let mut sorted = players.clone();
    sorted.sort();
    sorted.dedup();
    let mut want = vec![pid1.to_owned(), pid2.to_owned()];
    want.sort();
    want.dedup();
    (players.len() == 2 && sorted == want)
        .then(|| players.iter().position(|p| p == pid1))
        .flatten()
}

/// A start.gg entrant (participant) as a player; mains from `set_data`
/// (or the player's own sets) when given.
pub fn process_entrant_data(ctx: &dyn Context, entrant: &Value, set_data: &Value) -> Object {
    let player = if entrant["player"].is_object() {
        &entrant["player"]
    } else {
        &Value::Null
    };
    let user = &entrant["user"];
    let mut data = Object::new();
    if player.truthy() {
        for k in ["prefix", "gamerTag", "name"] {
            data.insert(k.into(), player[k].clone());
        }
        let sets = if set_data.truthy() {
            set_data.items()
        } else {
            player.at("sets.nodes").items()
        };
        let player_id = &player["id"];
        let picks = sets
            .into_iter()
            .flat_map(|s| s["games"].items())
            .flat_map(|g| g["selections"].items())
            .filter_map(|sel| {
                let participants = sel.at("entrant.participants").items();
                let id = participants.first()?.at("player.id");
                (id.truthy() && id == player_id).then(|| sel["selectionValue"].clone())
            });
        let mains: Vec<Value> = most_common(picks).into_iter().map(|(v, n)| json!([v, n])).collect();
        if !mains.is_empty() {
            data.insert("startggMains".into(), mains.into());
        }
    }
    if user.truthy() {
        data.insert("id".into(), json!([player["id"], user["id"]]));
        if user["slug"].truthy() {
            data.insert("startgg_user_slug".into(), user["slug"].clone());
        }
        parse_user_socials(user, &mut data);
        if user["genderPronoun"].truthy() {
            data.insert("pronoun".into(), user["genderPronoun"].clone());
        }
        if let Some(first) = user["images"].items().first() {
            data.insert("avatar".into(), first["url"].clone());
        }
        let location = &user["location"];
        if location.truthy() {
            if location["country"].truthy()
                && let Some(code) = ctx.countries().code_by_name(location["country"].text())
            {
                data.insert("country_code".into(), code.into());
            }
            if location["state"].truthy() {
                data.insert("state_code".into(), location["state"].clone());
            } else if location["city"].truthy()
                && let Some(state) = ctx
                    .countries()
                    .find_state(data.get("country_code").and_then(Value::as_str), location["city"].text())
            {
                data.insert("state_code".into(), state.into());
            }
        }
        if data.get("startggMains").is_some_and(Value::truthy) {
            let mains = match ctx.selected_game().filter(|g| !g.is_empty()) {
                Some(game) => Value::Object(Object::from_iter([(
                    game["codename"].id_str(),
                    mains_from_startgg(ctx, &data["startggMains"]).into(),
                )])),
                None => json!({}),
            };
            data.insert("mains".into(), mains);
        }
    }
    if !data.contains_key("id") {
        data.insert("id".into(), json!([player["id"], 0]));
    }
    data
}

/// `[[character key], ...]` of the game's characters among start.gg mains `[[id, count], ...]`.
pub fn mains_from_startgg(ctx: &dyn Context, startgg_mains: &Value) -> Vec<Value> {
    startgg_mains
        .items()
        .into_iter()
        .filter_map(|m| ctx.character_from_startgg_id(&m[0]).map(|(k, _)| json!([k])))
        .collect()
}

/// Sets the player's socials (and twitter) from the user's linked accounts.
pub fn parse_user_socials(user: &Value, data: &mut Object) {
    let socials = socials::from_startgg(Some(&user["authorizations"]));
    if !socials.is_empty() {
        if let Some(t) = socials.get("twitter").filter(|t| t.truthy()) {
            data.insert("twitter".into(), t.clone());
        }
        data.insert("socials".into(), socials.into());
    }
}

/// (country_code, state_code) of a start.gg user location.
pub fn location_codes(ctx: &dyn Context, location: &Value) -> (Option<String>, Option<String>) {
    if !location.truthy() {
        return (None, None);
    }
    let country = location["country"]
        .as_str()
        .filter(|c| !c.is_empty())
        .and_then(|c| ctx.countries().code_by_name(c));
    let mut state = location["state"].as_str().filter(|s| !s.is_empty()).map(String::from);
    if state.is_none() && location["city"].truthy() {
        state = ctx.countries().find_state(country.as_deref(), location["city"].text());
    }
    (country, state)
}
