//! A person's files in user_data, exported to the layouts and again whenever they change
//! (MediaHelper, SponsorHelper, DynamicExport): their avatar, their sponsors' logos, and the files of
//! their folder in user_data/custom_player_export as `<path>.custom`.

use lightspeed_tournament::AppContext;
use parking_lot::Mutex;
use serde_json::{Map, Value, json};
use std::collections::HashMap;
use std::hash::{DefaultHasher, Hash, Hasher};
use std::path::{Path, PathBuf};
use std::sync::LazyLock;

pub const AVATAR_DIR: &str = "./user_data/player_avatar";
pub const SPONSOR_LOGO_DIR: &str = "./user_data/sponsor_logo";
pub const TEAM_LOGO_DIR: &str = "./user_data/team_logo";
pub const CUSTOM_PLAYER_DIR: &str = "./user_data/custom_player_export";
const TEXT_EXTENSIONS: [&str; 5] = ["txt", "csv", "xml", "html", "md"];
const IGNORED_FILES: [&str; 2] = ["desktop.ini", "thumbs.db"];
pub const SETTING: &str = "general.custom_player_export";

/// State path -> (tag, sponsor) exported there, and a signature of its files when exported
/// (keyed by the state's address too, so each state has its own)
type People = HashMap<(usize, String), (String, String, u64)>;
static PEOPLE: LazyLock<Mutex<People>> = LazyLock::new(Default::default);

/// Where user_data is: the folder relative paths ("./user_data/...") start from.
pub fn root(ctx: &AppContext) -> PathBuf {
    ctx.settings
        .path()
        .parent()
        .and_then(Path::parent)
        .map_or(PathBuf::from("."), Path::to_path_buf)
}

pub fn on_disk(root: &Path, path: &str) -> PathBuf {
    root.join(path.trim_start_matches("./"))
}

/// Characters that can't be in (Windows) file names become _.
pub fn sanitize(name: &str) -> String {
    name.chars().map(|c| if ",/|;:<>\\?*".contains(c) { '_' } else { c }).collect()
}

/// Looked for in order: sponsor and tag ("HD Azure.png"), then the tag alone.
pub fn avatar_paths(team: &str, name: &str) -> Vec<String> {
    let path = |merged: &str| format!("{AVATAR_DIR}/{}.png", sanitize(merged));
    let mut paths = vec![path(&if team.is_empty() {
        name.to_string()
    } else {
        format!("{team} {name}")
    })];
    if !team.is_empty() && !name.is_empty() {
        paths.push(path(name));
    }
    paths
}

pub fn find_avatar(root: &Path, team: &str, name: &str) -> Option<String> {
    avatar_paths(team, name).into_iter().find(|p| on_disk(root, p).is_file())
}

/// Where a person's avatar is saved: over the one they have, or as their tag alone, which works
/// with any sponsor.
pub fn new_avatar_path(root: &Path, team: &str, name: &str) -> String {
    find_avatar(root, team, name).unwrap_or_else(|| avatar_paths("", name).remove(0))
}

/// A person's custom data folder, or where it would be made.
pub fn custom_folder(root: &Path, name: &str, team: &str) -> String {
    find_folder(root, name, team).unwrap_or_else(|| format!("{CUSTOM_PLAYER_DIR}/{}", sanitize(name).trim()))
}

/// The names of the files in a custom data folder.
pub fn custom_files(root: &Path, folder: &str) -> Vec<String> {
    files(root, folder).into_iter().map(|f| f.0).collect()
}

/// Copies the image at `source` to `destination` as a PNG, converting it if it's in another format.
pub fn save_png(root: &Path, source: &Path, destination: &str) -> Result<(), String> {
    let to = on_disk(root, destination);
    std::fs::create_dir_all(to.parent().unwrap_or(root)).map_err(|e| e.to_string())?;
    // Written next to it then moved, so layouts never load half a file
    let temporary = to.with_extension("png.tmp");
    if source.extension().is_some_and(|e| e.eq_ignore_ascii_case("png")) {
        std::fs::copy(source, &temporary).map(|_| ()).map_err(|e| e.to_string())?;
    } else {
        let image = image::open(source).map_err(|e| e.to_string())?;
        image
            .save_with_format(&temporary, image::ImageFormat::Png)
            .map_err(|e| e.to_string())?;
    }
    std::fs::rename(temporary, to).map_err(|e| e.to_string())
}

pub fn team_logo_path(team: &str) -> String {
    format!("{TEAM_LOGO_DIR}/{}.png", team.to_lowercase())
}

/// The whole sponsor's logo ("HD | GG"), then each sponsor's in it.
pub fn sponsor_paths(sponsor: &str) -> Vec<String> {
    let path = |s: &str| format!("{SPONSOR_LOGO_DIR}/{}.png", sanitize(s).to_uppercase());
    let mut paths = vec![path(sponsor)];
    for s in sponsor.split(|c| ",/|;: <>\\?*".contains(c)).filter(|s| !s.is_empty()) {
        if !paths.contains(&path(s)) {
            paths.push(path(s));
        }
    }
    paths
}

/// (sponsor_logo, sponsor_logos): the whole sponsor's logo and no list, or the logos of the sponsors in it.
pub fn valid_sponsors(root: &Path, sponsor: &str) -> (Option<String>, Vec<String>) {
    if sponsor.is_empty() {
        return (None, vec![]);
    }
    let mut candidates = sponsor_paths(sponsor);
    if on_disk(root, &candidates[0]).exists() {
        return (Some(candidates.remove(0)), vec![]);
    }
    let logos: Vec<String> = candidates.into_iter().skip(1).filter(|p| on_disk(root, p).exists()).collect();
    (logos.first().cloned(), logos)
}

pub fn folder_key(name: &str) -> String {
    sanitize(name).trim().to_uppercase()
}

/// A person's custom data folder: their tag's, else their sponsor and tag's, in any case.
pub fn find_folder(root: &Path, name: &str, team: &str) -> Option<String> {
    if name.trim().is_empty() {
        return None;
    }
    let dirs: HashMap<String, String> = std::fs::read_dir(on_disk(root, CUSTOM_PLAYER_DIR))
        .into_iter()
        .flatten()
        .flatten()
        .filter(|e| e.path().is_dir())
        .map(|e| {
            let n = e.file_name().to_string_lossy().to_string();
            (folder_key(&n), format!("{CUSTOM_PLAYER_DIR}/{n}"))
        })
        .collect();
    let team_name = format!("{team} {name}");
    let candidates = if team.trim().is_empty() {
        vec![name]
    } else {
        vec![name, team_name.as_str()]
    };
    candidates.into_iter().find_map(|c| dirs.get(&folder_key(c)).cloned())
}

fn files(root: &Path, folder: &str) -> Vec<(String, std::fs::Metadata)> {
    let mut files: Vec<(String, std::fs::Metadata)> = std::fs::read_dir(on_disk(root, folder))
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|e| Some((e.file_name().to_string_lossy().to_string(), e.metadata().ok()?)))
        .filter(|(n, m)| m.is_file() && !n.starts_with('.') && !IGNORED_FILES.contains(&n.to_lowercase().as_str()))
        .collect();
    files.sort_by_key(|(n, _)| n.to_lowercase());
    files
}

/// A folder's files by name without extension: text as its contents, JSON as what it holds,
/// anything else as its path.
pub fn custom(root: &Path, folder: &str) -> Map<String, Value> {
    let mut out = Map::new();
    for (name, _) in files(root, folder) {
        let (stem, ext) = name
            .rsplit_once('.')
            .map_or((name.as_str(), String::new()), |(s, e)| (s, e.to_lowercase()));
        let key = stem.trim().replace('.', "_");
        if key.is_empty() || out.contains_key(&key) {
            continue;
        }
        let path = on_disk(root, &format!("{folder}/{name}"));
        let text = || {
            std::fs::read_to_string(&path)
                .ok()
                .map(|t| t.trim_start_matches('\u{feff}').to_string())
        };
        let value = match ext.as_str() {
            "json" => match std::fs::read(&path).ok().map(|b| serde_json::from_slice::<Value>(&b)) {
                Some(Ok(v)) => Some(v),
                Some(Err(_)) => text().map(|t| json!(t)),
                None => None,
            },
            "txt" => text().map(|t| json!(t.trim_end_matches(['\r', '\n']))),
            e if TEXT_EXTENSIONS.contains(&e) => text().map(Value::from),
            _ => Some(json!(format!("{folder}/{name}"))),
        };
        if let Some(v) = value {
            out.insert(key, v);
        }
    }
    out
}

/// Custom data for someone who isn't on a scoreboard: {} when there's none or it's off.
pub fn custom_data(ctx: &AppContext, name: &str, team: &str) -> Map<String, Value> {
    let root = root(ctx);
    if ctx.settings.get(SETTING) == Some(false.into()) {
        return Map::new();
    }
    find_folder(&root, name, team).map(|f| custom(&root, &f)).unwrap_or_default()
}

fn signature(ctx: &AppContext, root: &Path, name: &str, team: &str) -> u64 {
    let mut h = DefaultHasher::new();
    let stat = |p: &str, h: &mut DefaultHasher| {
        std::fs::metadata(on_disk(root, p))
            .ok()
            .map(|m| (m.len(), m.modified().ok()))
            .hash(h)
    };
    let sponsors = if team.is_empty() { vec![] } else { sponsor_paths(team) };
    for p in avatar_paths(team, name).iter().chain(&sponsors) {
        stat(p, &mut h);
    }
    let enabled = ctx.settings.get(SETTING) != Some(false.into());
    let folder = enabled.then(|| find_folder(root, name, team)).flatten();
    folder.hash(&mut h);
    for (n, m) in folder.map(|f| files(root, &f)).unwrap_or_default() {
        (n, m.len(), m.modified().ok()).hash(&mut h);
    }
    h.finish()
}

fn export(ctx: &AppContext, root: &Path, path: &str, name: &str, team: &str) {
    let state = &ctx.state;
    state.set(&format!("{path}.avatar"), json!(find_avatar(root, team, name)));
    let (logo, logos) = valid_sponsors(root, team);
    match logo {
        Some(l) => state.set(&format!("{path}.sponsor_logo"), l),
        None => state.unset(&format!("{path}.sponsor_logo")),
    }
    if logos.is_empty() {
        state.unset(&format!("{path}.sponsor_logos"));
    } else {
        let map: Map<String, Value> = logos
            .into_iter()
            .enumerate()
            .map(|(i, l)| ((i + 1).to_string(), l.into()))
            .collect();
        state.set(&format!("{path}.sponsor_logos"), map);
    }
    let custom = custom_data(ctx, name, team);
    let key = format!("{path}.custom");
    if custom.is_empty() {
        if state.get(&key).is_some() {
            state.unset(&key);
        }
    } else if state.get(&key) != Some(Value::Object(custom.clone())) {
        state.unset(&key);
        state.set(&key, custom);
    }
}

fn id(ctx: &AppContext) -> usize {
    std::sync::Arc::as_ptr(&ctx.state) as usize
}

/// Exports the media of the person now at `path`, and keeps it up to date (see `refresh`).
pub fn export_player_media(ctx: &AppContext, name: &str, team: &str, path: &str) {
    let root = root(ctx);
    let sig = signature(ctx, &root, name, team);
    PEOPLE.lock().insert((id(ctx), path.into()), (name.into(), team.into(), sig));
    export(ctx, &root, path, name, team);
}

/// Exports again the people whose files changed (all of them with `force`); forgets the paths gone from the state.
pub fn refresh(ctx: &AppContext, force: bool) {
    let root = root(ctx);
    let mut people = PEOPLE.lock();
    people.retain(|(s, path), _| *s != id(ctx) || ctx.state.get(path).is_some());
    for ((_, path), (name, team, sig)) in people.iter_mut().filter(|((s, _), _)| *s == id(ctx)) {
        let now = signature(ctx, &root, name, team);
        if force || now != *sig {
            *sig = now;
            export(ctx, &root, path, name, team);
        }
    }
}
