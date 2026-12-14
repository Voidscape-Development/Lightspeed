//! A player's social media accounts, `{platform: handle}` under "socials".
//! "twitter" is also kept in the player's own "twitter" field.

use lightspeed_core::json::Object;
use serde_json::Value;

/// Platform key, label and profile URL (`{}` is the handle).
pub const PLATFORMS: [(&str, &str, Option<&str>); 10] = [
    ("twitter", "Twitter", Some("https://x.com/{}")),
    ("bluesky", "Bluesky", Some("https://bsky.app/profile/{}")),
    ("twitch", "Twitch", Some("https://twitch.tv/{}")),
    ("youtube", "YouTube", Some("https://youtube.com/@{}")),
    ("instagram", "Instagram", Some("https://instagram.com/{}")),
    ("tiktok", "TikTok", Some("https://tiktok.com/@{}")),
    ("kick", "Kick", Some("https://kick.com/{}")),
    ("discord", "Discord", None),
    ("xbox", "Xbox", None),
    ("steam", "Steam", None),
];

fn handle(value: Option<&Value>) -> String {
    match value {
        Some(Value::String(s)) => s.trim().to_owned(),
        Some(Value::Null) | None => String::new(),
        Some(v) => v.to_string().trim().to_owned(),
    }
}

pub fn label(platform: &str) -> String {
    PLATFORMS
        .iter()
        .find(|p| p.0 == platform)
        .map(|p| p.1.to_owned())
        .unwrap_or_else(|| {
            let mut c = platform.chars();
            c.next()
                .map(|f| f.to_uppercase().chain(c.flat_map(char::to_lowercase)).collect())
                .unwrap_or_default()
        })
}

/// The profile URL of a handle, or None when the platform has none.
pub fn url(platform: &str, handle: &str) -> Option<String> {
    let handle = handle.trim().trim_start_matches('@');
    let template = PLATFORMS.iter().find(|p| p.0 == platform)?.2?;
    (!handle.is_empty()).then(|| template.replace("{}", handle))
}

/// Without empty handles, the known platforms first in PLATFORMS order.
pub fn clean(socials: Option<&Value>) -> Object {
    let mut cleaned = Object::new();
    for (platform, h) in socials.and_then(Value::as_object).into_iter().flatten() {
        let (platform, h) = (platform.trim().to_lowercase(), handle(Some(h)));
        if !platform.is_empty() && !h.is_empty() {
            cleaned.insert(platform, h.into());
        }
    }
    let mut ordered: Object = PLATFORMS
        .iter()
        .filter_map(|p| cleaned.shift_remove(p.0).map(|h| (p.0.to_owned(), h)))
        .collect();
    ordered.extend(cleaned);
    ordered
}

/// From a start.gg user's authorizations (`[{type, externalUsername}]`).
pub fn from_startgg(authorizations: Option<&Value>) -> Object {
    let mut socials = Object::new();
    for auth in authorizations.and_then(Value::as_array).into_iter().flatten() {
        let platform = handle(auth.get("type")).to_lowercase();
        let h = handle(auth.get("externalUsername"));
        if !platform.is_empty() && !h.is_empty() && platform != "mixer" && !socials.contains_key(&platform) {
            socials.insert(platform, h.into());
        }
    }
    clean(Some(&Value::Object(socials)))
}

/// A player's socials; their twitter field, when present, wins.
pub fn get(player: &Object) -> Object {
    let mut socials = clean(player.get("socials"));
    if player.contains_key("twitter") {
        let twitter = handle(player.get("twitter"));
        if twitter.is_empty() {
            socials.shift_remove("twitter");
        } else {
            socials.insert("twitter".into(), twitter.into());
        }
    }
    clean(Some(&Value::Object(socials)))
}

/// Keeps "socials" and "twitter" in step, in place.
pub fn normalize(player: &mut Object) {
    if !player.contains_key("socials") && !player.contains_key("twitter") {
        return;
    }
    let socials = get(player);
    player.insert("twitter".into(), socials.get("twitter").cloned().unwrap_or_else(|| "".into()));
    player.insert("socials".into(), socials.into());
}

/// base updated with incoming, platform by platform.
pub fn merge(base: &Object, incoming: &Object) -> Object {
    let mut merged = clean(Some(&Value::Object(base.clone())));
    merged.extend(clean(Some(&Value::Object(incoming.clone()))));
    clean(Some(&Value::Object(merged)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn socials() {
        let s = from_startgg(Some(&json!([
            {"type": "DISCORD", "externalUsername": "beast#1"},
            {"type": "TWITCH", "externalUsername": "beasttv"},
            {"type": "TWITTER", "externalUsername": "beast"},
            {"type": "MIXER", "externalUsername": "old"},
            {"type": "TWITTER", "externalUsername": "second"},
        ])));
        assert_eq!(
            Value::Object(s),
            json!({"twitter": "beast", "twitch": "beasttv", "discord": "beast#1"})
        );
        let mut p = json!({"twitter": "", "socials": {"twitter": "x", "Kick": " k "}})
            .as_object()
            .unwrap()
            .clone();
        normalize(&mut p);
        assert_eq!(Value::Object(p), json!({"twitter": "", "socials": {"kick": "k"}}));
        assert_eq!(url("twitch", "@me").as_deref(), Some("https://twitch.tv/me"));
        assert_eq!(label("mastodon"), "Mastodon");
    }
}
