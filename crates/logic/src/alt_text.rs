//! The descriptive (alt) text for results (HyperDrive's AltTextHelper): the player list's standings
//! as text, in the simple mode's layout or from the user's templates.

use lightspeed_core::Settings;
use lightspeed_core::json::{ValueExt, py_str};
use lightspeed_core::placement::{DOUBLE_ELIMINATION, placement_rounds};
use serde_json::{Map, Value, json};
use std::collections::HashMap;

/// Where the options are kept in the settings
pub const OPTIONS_KEY: &str = "alt_text";
pub const FOOTER: &str = "Stream powered by HyperDrive";
pub const PARTS: [&str; 4] = ["header", "entry", "player", "footer"];

type Values = HashMap<&'static str, String>;

pub fn default_templates() -> [(&'static str, String); 4] {
    [
        (
            "header",
            "{TOURNAMENT}\n{event}[[ - {date}]]\n[[Game: {game}]]\n\nSTANDINGS:".into(),
        ),
        ("entry", "{placement}/ [[{team}: ]]{players}".into()),
        ("player", "{name}[[ ({country})]][[ ({characters_variants})]]".into()),
        ("footer", format!("[[Commentators: {{commentators}}]]\n{FOOTER}")),
    ]
}

/// The options, the saved ones over the defaults.
pub fn load_options(settings: &Settings) -> Map<String, Value> {
    let mut options = json!({
        "mode": "simple", "show_date": true, "show_game": true, "show_country": true, "show_characters": true,
        "show_variants": true, "show_seed": false, "show_twitter": false, "show_pronoun": false,
        "show_bracket_link": false, "show_commentators": true, "header_text": "", "footer_text": FOOTER,
    });
    for (part, text) in default_templates() {
        options[format!("template_{part}")] = text.into();
    }
    let mut options = options.as_object().cloned().unwrap();
    for (k, v) in settings.get(OPTIONS_KEY).as_ref().and_then(Value::as_object).into_iter().flatten() {
        if options.contains_key(k) {
            options.insert(k.clone(), v.clone());
        }
    }
    options
}

/// Replaces each {name} found in `values`, the others are kept so a typo shows.
fn substitute(text: &str, value: &dyn Fn(&str) -> Option<String>) -> String {
    let mut out = String::new();
    let mut rest = text;
    while let Some(i) = rest.find('{') {
        out.push_str(&rest[..i]);
        let after = &rest[i + 1..];
        let end = after.find(|c: char| !(c.is_alphanumeric() || c == '_')).unwrap_or(after.len());
        match (after[end..].starts_with('}') && end > 0).then(|| value(&after[..end])).flatten() {
            Some(v) => {
                out.push_str(&v);
                rest = &after[end + 1..];
            }
            None => {
                out.push('{');
                rest = after;
            }
        }
    }
    out + rest
}

/// {name} becomes values[name]; a part in [[ ]] is left out when any value in it is empty.
pub fn fill_template(template: &str, values: &HashMap<&str, String>) -> String {
    let value = |k: &str| values.get(k).cloned();
    let mut out = String::new();
    let mut rest = template;
    while let Some(i) = rest.find("[[") {
        let Some(end) = rest[i + 2..].find("]]") else { break };
        out.push_str(&rest[..i]);
        let section = &rest[i + 2..i + 2 + end];
        let empty = std::cell::Cell::new(false);
        substitute(section, &|k| {
            empty.set(empty.get() || values.get(k).is_some_and(|v| v.is_empty()));
            None
        });
        if !empty.get() {
            out.push_str(&substitute(section, &value));
        }
        rest = &rest[i + 4 + end..];
    }
    substitute(&(out + rest), &value)
}

/// The place shown for a slot (1, 2, 3, 4, 5, 5, 7, 7, 9...).
pub fn placement(x: i64, bracket_type: &str) -> i64 {
    if x <= 4 {
        return x;
    }
    let rounds = placement_rounds(bracket_type, x);
    let mut change = x;
    while change > 1 && placement_rounds(bracket_type, change) == rounds {
        change -= 1;
    }
    change + 1
}

fn s(v: &Value) -> String {
    if v.truthy() { py_str(v) } else { String::new() }
}

/// The text's values from the program state: the general ones and each slot's.
pub fn collect(data: &Value, bracket_link: &str, bracket_type: &str) -> (Values, Vec<(Values, Vec<Values>)>) {
    let info = &data["tournamentInfo"];
    let commentators: Vec<String> = data["commentary"]
        .as_object()
        .into_iter()
        .flatten()
        .map(|(_, c)| s(&c["mergedName"]))
        .filter(|n| !n.is_empty())
        .collect();
    let tournament = s(&info["tournamentName"]);
    let link = match (bracket_link, s(&info["shortLink"])) {
        ("", short) if !short.is_empty() => format!("https://start.gg/{short}"),
        (link, _) => link.to_string(),
    };
    let general = HashMap::from([
        ("TOURNAMENT", tournament.to_uppercase()),
        ("tournament", tournament),
        ("event", s(&info["eventName"])),
        ("date", s(&info["startAt"])),
        ("game", s(data.at("game.name"))),
        ("entrants", s(&info["numEntrants"])),
        ("bracket_link", link),
        ("commentators", commentators.join(" / ")),
    ]);
    let mut entries = vec![];
    for (id, slot) in data.at("player_list.slot").as_object().into_iter().flatten() {
        let players: Vec<Values> = slot["player"]
            .as_object()
            .into_iter()
            .flatten()
            .map(|(_, p)| p)
            .filter(|p| p["mergedName"].truthy())
            .map(|p| {
                let chars: Vec<(String, String)> = p["character"]
                    .as_object()
                    .into_iter()
                    .flatten()
                    .map(|(_, c)| (s(&c["name"]), s(c.at("variant.name"))))
                    .filter(|(n, _)| !n.is_empty())
                    .collect();
                let with_variants: Vec<String> = chars
                    .iter()
                    .map(|(n, v)| if v.is_empty() { n.clone() } else { format!("{n} - {v}") })
                    .collect();
                let twitter = s(&p["twitter"]).trim().trim_start_matches('@').to_string();
                let seed = p["seed"].as_i64().or_else(|| s(&p["seed"]).parse().ok()).filter(|s| *s > 0);
                HashMap::from([
                    ("name", s(&p["mergedName"])),
                    ("gamertag", s(&p["name"])),
                    ("prefix", s(&p["team"])),
                    ("real_name", s(&p["real_name"])),
                    ("twitter", if twitter.is_empty() { twitter } else { format!("@{twitter}") }),
                    ("pronoun", s(&p["pronoun"])),
                    ("country", s(p.at("country.code"))),
                    ("state", s(p.at("state.code"))),
                    ("characters", chars.iter().map(|c| c.0.as_str()).collect::<Vec<_>>().join(" / ")),
                    ("characters_variants", with_variants.join(" / ")),
                    ("seed", seed.map(|s| s.to_string()).unwrap_or_default()),
                ])
            })
            .collect();
        if players.is_empty() && !slot["name"].truthy() {
            continue;
        }
        let place = id.parse().map_or(id.clone(), |n| placement(n, bracket_type).to_string());
        let seed = players
            .iter()
            .map(|p| p["seed"].clone())
            .find(|s| !s.is_empty())
            .unwrap_or_default();
        let entry = HashMap::from([("placement", place), ("team", s(&slot["name"])), ("seed", seed)]);
        entries.push((entry, players));
    }
    (general, entries)
}

fn render_simple(general: &Values, entries: &[(Values, Vec<Values>)], o: &Map<String, Value>) -> String {
    let on = |k: &str| o.get(k).is_some_and(|v| v.truthy());
    let text = |k: &str| o.get(k).map(s).unwrap_or_default();
    let mut lines: Vec<String> = vec![];
    if !text("header_text").is_empty() {
        lines.push(text("header_text"));
    }
    if !general["TOURNAMENT"].is_empty() {
        lines.push(general["TOURNAMENT"].clone());
    }
    let mut event = general["event"].clone();
    if on("show_date") && !general["date"].is_empty() {
        event = if event.is_empty() {
            general["date"].clone()
        } else {
            format!("{event} - {}", general["date"])
        };
    }
    if !event.is_empty() {
        lines.push(event);
    }
    if on("show_game") && !general["game"].is_empty() {
        lines.push(format!("Game: {}", general["game"]));
    }
    if on("show_bracket_link") && !general["bracket_link"].is_empty() {
        lines.push(format!("Bracket: {}", general["bracket_link"]));
    }
    lines.extend(["".into(), "STANDINGS:".into()]);
    for (entry, players) in entries {
        let players: Vec<String> = players
            .iter()
            .map(|p| {
                let mut t = p["name"].clone();
                if on("show_twitter") && !p["twitter"].is_empty() {
                    t += &format!(" {}", p["twitter"]);
                }
                if on("show_pronoun") && !p["pronoun"].is_empty() {
                    t += &format!(" ({})", p["pronoun"]);
                }
                let mut details = vec![];
                if on("show_country") && !p["country"].is_empty() {
                    details.push(p["country"].clone());
                }
                let chars = &p[if on("show_variants") { "characters_variants" } else { "characters" }];
                if on("show_characters") && !chars.is_empty() {
                    details.push(chars.clone());
                }
                if !details.is_empty() {
                    t += &format!(" ({})", details.join(", "));
                }
                t
            })
            .collect();
        let players = players.join(" / ");
        let mut line = match entry["team"].as_str() {
            "" => format!("{}/ {players}", entry["placement"]),
            team => format!("{}/ {team} [{players}]", entry["placement"]),
        };
        if on("show_seed") && !entry["seed"].is_empty() {
            line += &format!(" - Seed {}", entry["seed"]);
        }
        lines.push(line);
    }
    let mut footer = vec![];
    if on("show_commentators") && !general["commentators"].is_empty() {
        footer.push(format!("Commentators: {}", general["commentators"]));
    }
    if !text("footer_text").is_empty() {
        footer.push(text("footer_text"));
    }
    if !footer.is_empty() {
        lines.extend(["".into(), "".into()]);
        lines.extend(footer);
    }
    lines.join("\n")
}

fn render_template(general: &Values, entries: &[(Values, Vec<Values>)], o: &Map<String, Value>) -> String {
    let t: HashMap<&str, String> = default_templates()
        .into_iter()
        .map(|(part, d)| {
            (
                part,
                o.get(&format!("template_{part}")).and_then(Value::as_str).map_or(d, str::to_string),
            )
        })
        .collect();
    let lines: Vec<String> = entries
        .iter()
        .map(|(entry, players)| {
            let mut values = entry.clone();
            let players: Vec<String> = players.iter().map(|p| fill_template(&t["player"], p)).collect();
            values.insert("players", players.join(" / "));
            fill_template(&t["entry"], &values)
        })
        .collect();
    [
        fill_template(&t["header"], general),
        lines.join("\n"),
        fill_template(&t["footer"], general),
    ]
    .iter()
    .filter(|p| !p.trim().is_empty())
    .map(|p| p.trim_matches('\n'))
    .collect::<Vec<_>>()
    .join("\n\n")
}

/// The text for the program state `data`.
pub fn generate(data: &Value, options: &Map<String, Value>, bracket_link: &str) -> String {
    let (general, entries) = collect(data, bracket_link, DOUBLE_ELIMINATION);
    let text = if options.get("mode").and_then(Value::as_str) == Some("template") {
        render_template(&general, &entries, options)
    } else {
        render_simple(&general, &entries, options)
    };
    text.trim_matches('\n').to_string()
}
