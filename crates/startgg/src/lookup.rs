//! Lets a tournament link (a start.gg short link, or a bare slug) be used
//! where an event link is expected, and lists a tournament's events.

use crate::{
    client::{Client, GQL_URL, Request},
    query,
};
use lightspeed_core::json::ValueExt;
use regex::Regex;
use serde_json::{Value, json};
use std::{sync::LazyLock, time::Duration};

pub const STARTGG_URL: &str = "https://www.start.gg/";

macro_rules! re {
    ($name:ident, $pattern:literal) => {
        static $name: LazyLock<Regex> = LazyLock::new(|| Regex::new($pattern).unwrap());
    };
}
re!(EVENT, r"^(.*start\.gg/tournament/[^/?#]*/events?/[^/?#]*)");
re!(ADMIN_EVENT, r"^.*start\.gg/admin/tournament/[^/?#]+/brackets/[^/?#]+");
re!(TOURNAMENT, r"^.*start\.gg/(?:admin/)?tournament/([^/?#]+)");
re!(SHORT, r"^.*start\.gg/([^/?#]+)/?(?:[?#].*)?$");
re!(BARE_SLUG, r"^[A-Za-z0-9_-]+$");
re!(BARE_EVENT_PATH, r"^tournament/[^/?#]+/events?/[^/?#]+$");
re!(BARE_TOURNAMENT_PATH, r"^tournament/([^/?#]+)/?$");

#[derive(Clone, Debug, PartialEq)]
pub enum Parsed {
    /// An event that can be loaded directly.
    Event { url: String },
    /// Pick one of its events first. `startgg` false for a bare slug.
    Tournament {
        startgg: bool,
        slug: String,
        short: bool,
        event_url: Option<String>,
    },
}

#[derive(Debug, PartialEq, Eq)]
pub enum LookupError {
    NotFound(String),
    NoEvents(String),
}

/// Any supported event URL in the form the provider loads.
pub fn normalize_event_url(url: &str) -> String {
    if url.contains("start.gg")
        && let Some(m) = EVENT.captures(url)
    {
        return m[1].replace("/events/", "/event/");
    }
    url.to_owned()
}

fn tournament(slug: &str, short: bool) -> Option<Parsed> {
    Some(Parsed::Tournament {
        startgg: true,
        slug: slug.to_owned(),
        short,
        event_url: None,
    })
}

/// What the pasted text points to, None if nothing loadable.
pub fn parse_tournament_input(text: &str) -> Option<Parsed> {
    let text = text.trim();
    if text.is_empty() {
        return None;
    }
    if text.contains("start.gg") {
        if EVENT.is_match(text) || ADMIN_EVENT.is_match(text) {
            return Some(Parsed::Event {
                url: normalize_event_url(text),
            });
        }
        if let Some(m) = TOURNAMENT.captures(text) {
            return tournament(&m[1], false);
        }
        return SHORT
            .captures(text)
            .filter(|m| !["tournament", "admin"].contains(&&m[1]))
            .and_then(|m| tournament(&m[1], true));
    }
    let text = text.trim_matches('/');
    if BARE_EVENT_PATH.is_match(text) {
        return Some(Parsed::Event {
            url: normalize_event_url(&format!("{STARTGG_URL}{text}")),
        });
    }
    if let Some(m) = BARE_TOURNAMENT_PATH.captures(text) {
        return tournament(&m[1], false);
    }
    BARE_SLUG.is_match(text).then(|| Parsed::Tournament {
        startgg: false,
        slug: text.to_owned(),
        short: false,
        event_url: None,
    })
}

/// Like parse_tournament_input, but always a tournament: an event link
/// gives its tournament, keeping the event as `event_url`.
pub fn parse_tournament_link(text: &str) -> Option<Parsed> {
    match parse_tournament_input(text)? {
        Parsed::Event { url } => {
            let slug = TOURNAMENT.captures(&url)?[1].to_owned();
            Some(Parsed::Tournament {
                startgg: true,
                slug,
                short: false,
                event_url: Some(url),
            })
        }
        t => Some(t),
    }
}

/// Compares event slugs only, as a tournament can have more than one slug.
pub fn is_same_event(a: &str, b: &str) -> bool {
    let slug = |u: &str| {
        u.split(['?', '#'])
            .next()
            .unwrap_or("")
            .trim_end_matches('/')
            .rsplit('/')
            .next()
            .unwrap_or("")
            .to_lowercase()
    };
    !a.is_empty() && !b.is_empty() && slug(a) == slug(b)
}

/// The events of a tournament: {provider, tournamentName, tournamentUrl, events}.
pub fn fetch_tournament_events(client: &Client, slug: &str, short: bool) -> Result<Value, LookupError> {
    let real = short.then(|| short_link_slug(slug)).flatten();
    let found = real
        .and_then(|s| query_tournament(client, &s))
        .or_else(|| query_tournament(client, slug));
    let result = map_tournament(&found.ok_or_else(|| LookupError::NotFound(format!("Tournament '{slug}' was not found")))?);
    if !result["events"].truthy() {
        return Err(LookupError::NoEvents(format!(
            "Tournament '{}' has no events",
            result["tournamentName"].text()
        )));
    }
    Ok(result)
}

/// A short link (start.gg/gx2) redirects to its tournament's page.
fn short_link_slug(short: &str) -> Option<String> {
    let client = reqwest::blocking::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(Duration::from_secs(20))
        .build()
        .ok()?;
    let response = client
        .get(format!("{STARTGG_URL}{short}"))
        .send()
        .map_err(|e| log::error!("start.gg short link {short}: {e}"))
        .ok()?;
    let location = response.headers().get("Location")?.to_str().ok()?;
    let slug = Regex::new(r"/tournament/([^/?#]+)").unwrap().captures(location)?[1].to_owned();
    response.status().is_redirection().then_some(slug)
}

fn query_tournament(client: &Client, slug: &str) -> Option<Value> {
    let body = json!({"operationName": "TournamentEventsQuery", "variables": {"slug": slug}, "query": query("TournamentEvents")});
    match client.query(Request::post(GQL_URL).json(body).retries(2)) {
        Ok(data) => Some(data.get("data")?.get("tournament")?.clone()).filter(|t| !t.is_null()),
        Err(e) => {
            log::error!("start.gg TournamentEventsQuery: {e}");
            None
        }
    }
}

pub fn map_tournament(t: &Value) -> Value {
    let events: Vec<Value> = t["events"]
        .items()
        .into_iter()
        .map(|e| {
            let game = &e["videogame"];
            let state = match e["state"].text() {
                "ACTIVE" => "active",
                "COMPLETED" => "completed",
                _ => "upcoming",
            };
            json!({"name": e.get("name").cloned().unwrap_or("".into()), "url": normalize_event_url(&format!("{STARTGG_URL}{}", e["slug"].text())),
                "numEntrants": e["numEntrants"].or(&json!(0)), "game": game["displayName"].or(&game["name"]).or(&json!("")),
                "gameId": game["id"], "startAt": e["startAt"], "state": state, "location": if e["isOnline"].truthy() { "online" } else { "offline" }})
        })
        .collect();
    json!({"provider": "startgg", "tournamentName": t.get("name").cloned().unwrap_or("".into()), "tournamentUrl": format!("{STARTGG_URL}{}", t["slug"].text()), "events": events})
}

/// A stream link as shown: "Twitch: name", or a YouTube video's title or
/// channel's name (through a public Invidious server).
pub fn convert_stream_url(stream: &str) -> String {
    let mut stream = stream.to_owned();
    if let Some((_, name)) = stream.split_once("twitch.tv/") {
        stream = format!("Twitch: {}", name.replace('/', ""));
    }
    if !(stream.contains("youtube.com") || stream.contains("youtu.be")) {
        return stream;
    }
    if stream.contains("youtu.be") {
        let id = stream.split('?').next().unwrap_or("").rsplit('/').next().unwrap_or("").to_owned();
        stream = format!("https://youtube.com/watch?v={id}");
    }
    let http = reqwest::blocking::Client::new();
    let get = |url: &str| -> Option<Value> { http.get(url).send().ok().filter(|r| r.status().is_success())?.json().ok() };
    let Some(Value::Array(instances)) = get("https://api.invidious.io/instances.json?pretty=1&sort_by=health") else {
        return stream;
    };
    for server in instances
        .iter()
        .map(|i| &i[1])
        .filter(|i| i["api"].truthy() && i["monitor"].truthy() && !i["monitor"]["down"].truthy() && i["monitor"]["uptime"] == 100)
    {
        let server = server["uri"].text();
        let Some(info) = get(&format!("{server}/api/v1/resolveurl?url={}", urlencode(&stream))) else {
            continue;
        };
        if info["videoId"].truthy() {
            if let Some(video) = get(&format!("{server}/api/v1/videos/{}", info["videoId"].text())) {
                return format!("YouTube: \"{}\"", video["title"].text());
            }
        } else if info["ucid"].truthy()
            && let Some(channel) = get(&format!("{server}/api/v1/channels/{}", info["ucid"].text()))
        {
            return format!("YouTube: {}", channel["author"].text());
        }
    }
    stream
}

fn urlencode(s: &str) -> String {
    s.bytes()
        .map(|b| {
            if b.is_ascii_alphanumeric() || b"-_.~/".contains(&b) {
                (b as char).to_string()
            } else {
                format!("%{b:02X}")
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn t(slug: &str, short: bool) -> Option<Parsed> {
        tournament(slug, short)
    }

    #[test]
    fn parses_links() {
        let event = "https://www.start.gg/tournament/genesis-9/event/ultimate-singles";
        assert_eq!(
            parse_tournament_input(&format!("{event}/overview")),
            Some(Parsed::Event { url: event.into() })
        );
        assert_eq!(
            parse_tournament_input("https://www.start.gg/tournament/genesis-9/events/ultimate-singles"),
            Some(Parsed::Event { url: event.into() })
        );
        assert_eq!(
            parse_tournament_input("https://start.gg/tournament/genesis-9/details"),
            t("genesis-9", false)
        );
        assert_eq!(parse_tournament_input("https://start.gg/gx2"), t("gx2", true));
        assert_eq!(
            parse_tournament_input("tournament/genesis-9/event/ultimate-singles"),
            Some(Parsed::Event { url: event.into() })
        );
        assert_eq!(parse_tournament_input("/tournament/genesis-9/"), t("genesis-9", false));
        assert_eq!(
            parse_tournament_input("genesis-9"),
            Some(Parsed::Tournament {
                startgg: false,
                slug: "genesis-9".into(),
                short: false,
                event_url: None
            })
        );
        assert_eq!(parse_tournament_input("not a link"), None);
        assert_eq!(
            parse_tournament_link(event),
            Some(Parsed::Tournament {
                startgg: true,
                slug: "genesis-9".into(),
                short: false,
                event_url: Some(event.into())
            })
        );
        assert!(is_same_event(event, "https://start.gg/tournament/other/event/Ultimate-Singles/"));
        assert_eq!(convert_stream_url("https://twitch.tv/vgbootcamp/"), "Twitch: vgbootcamp");
    }

    #[test]
    fn maps_events() {
        let r = map_tournament(
            &json!({"name": "G", "slug": "tournament/g", "events": [{"name": "S", "slug": "tournament/g/events/s", "state": "ACTIVE", "videogame": {"name": "U", "id": 1}}]}),
        );
        assert_eq!(r["events"][0]["url"], "https://www.start.gg/tournament/g/event/s");
        assert_eq!(r["events"][0]["state"], "active");
        assert_eq!(r["events"][0]["game"], "U");
    }
}
