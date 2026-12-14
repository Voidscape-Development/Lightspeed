//! The games in user_data/games and their assets (HyperDrive's GameAssetManager): which game is
//! loaded, its characters, skins, variants, colors and stages, and the images of each.

mod icons;

/// Owned lookups on configs, whether a value or an object.
pub(crate) trait Json {
    /// The value at a dotted path (Null when missing).
    fn at(&self, path: &str) -> Value;
}

impl Json for Value {
    fn at(&self, path: &str) -> Value {
        lightspeed_core::json::ValueExt::at(self, path).clone()
    }
}

/// Python's truth and a list's items, on values.
pub(crate) trait Truth {
    fn truthy(&self) -> bool;
    fn items(&self) -> std::vec::IntoIter<&Value>;
}

impl Truth for Value {
    fn truthy(&self) -> bool {
        lightspeed_core::json::ValueExt::truthy(self)
    }
    fn items(&self) -> std::vec::IntoIter<&Value> {
        lightspeed_core::json::ValueExt::items(self).into_iter()
    }
}

impl Json for Object {
    fn at(&self, path: &str) -> Value {
        let (first, rest) = path.split_once('.').map_or((path, None), |(f, r)| (f, Some(r)));
        self.get(first).map_or(Value::Null, |v| rest.map_or(v.clone(), |r| Json::at(v, r)))
    }
}

/// Python's `or` and str(), on owned values.
pub(crate) trait Owned {
    fn or(self, other: Value) -> Value;
    fn text(&self) -> String;
}

impl Owned for Value {
    fn or(self, other: Value) -> Value {
        if self.truthy() { self } else { other }
    }
    fn text(&self) -> String {
        self.as_str().unwrap_or("").to_owned()
    }
}

pub use icons::initials;
use indexmap::IndexMap;
use lightspeed_core::StateManager;
use lightspeed_core::json::{Object, atomic_write, py_str};
use parking_lot::{Mutex, RwLock};
use regex::Regex;
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::{Path, PathBuf};
use std::sync::Arc;

/// Translations are looked up in English (the program isn't translated).
const LOCALE_KEYS: [&str; 2] = ["en_US", "en"];
/// Packs that don't picture the characters themselves
const NON_CHARACTER_TYPES: [&str; 6] = ["stage_icon", "variant_icon", "stage_bg", "logo", "banner", "background"];

/// What the loaded game has, as GameAssetManager keeps it.
#[derive(Default, Clone)]
pub struct Loaded {
    /// The game's config, with its "codename"
    pub game: Object,
    pub characters: IndexMap<String, Object>,
    pub variants: IndexMap<String, Object>,
    pub colors: Vec<Object>,
    pub stages: IndexMap<String, Object>,
    /// Each character's skin numbers
    pub skins: IndexMap<String, BTreeSet<i64>>,
    /// Each character's icon paths, by skin
    pub stock_icons: IndexMap<String, BTreeMap<i64, String>>,
    pub biggest_complete_pack: String,
    pub has_modded_content: bool,
    pub mods_active: bool,
}

/// An entry of a picker: its text, and the data the layouts get.
#[derive(Debug, Clone, PartialEq)]
pub struct Item {
    pub label: String,
    pub data: Value,
}

pub struct Games {
    root: PathBuf,
    state: Arc<StateManager>,
    games: RwLock<IndexMap<String, Object>>,
    loaded: RwLock<Loaded>,
    startgg_characters: RwLock<HashMap<String, Object>>,
    dirs: Mutex<HashMap<String, Arc<Vec<String>>>>,
    loading: Mutex<()>,
}

/// Whether a config's "type" (a string or a list) has `kind`, as Python's `in` does.
fn has_type(asset: &Value, kind: &str) -> bool {
    match &asset["type"] {
        Value::String(s) => s.contains(kind),
        Value::Array(types) => types.iter().any(|t| t == kind),
        _ => false,
    }
}

fn types(asset: &Value) -> Vec<String> {
    match &asset["type"] {
        Value::String(s) => vec![s.clone()],
        Value::Array(t) => t.iter().map(py_str).collect(),
        _ => vec![],
    }
}

/// The packs to look for a character's icon in: the icon pack, then the other packs picturing
/// characters, other icons first, then portraits, then full art.
pub fn icon_pack_order(assets: &Object, primary: &str) -> Vec<String> {
    let rank = |a: &Value| {
        let t = types(a);
        if t.iter().any(|t| t.starts_with("icon")) {
            0
        } else if t.iter().any(|t| t == "portrait") {
            1
        } else if t.iter().any(|t| t.starts_with("full")) {
            2
        } else {
            3
        }
    };
    let mut others: Vec<&String> = assets
        .iter()
        .filter(|(k, a)| *k != primary && *k != "base_files" && !types(a).iter().any(|t| NON_CHARACTER_TYPES.contains(&t.as_str())))
        .map(|(k, _)| k)
        .collect();
    others.sort_by_key(|k| (rank(&assets[*k]), (*k).clone()));
    assets
        .contains_key(primary)
        .then(|| primary.to_owned())
        .into_iter()
        .chain(others.into_iter().cloned())
        .collect()
}

/// The skin number in a pack's file name, as HyperDrive reads it: after the last postfix.
fn skin_number(file: &str, postfix: &str) -> Option<i64> {
    let start = file.rfind(postfix).map(|i| i + postfix.len())?;
    file.get(start..file.rfind('.')?)?.parse().ok()
}

/// The first of `keys` that `item["locale"]` has.
fn pick(item: &Value, keys: &[&str]) -> Option<Value> {
    keys.iter().find_map(|k| item["locale"].get(*k)).cloned()
}

fn localized(item: &Value, default: &Value) -> Value {
    pick(item, &LOCALE_KEYS).unwrap_or(default.clone())
}

/// "Display / English" when they differ.
fn label(display: &Value, en: &str) -> String {
    let display = display.as_str().unwrap_or(en);
    if display != en {
        format!("{display} / {en}")
    } else {
        en.to_owned()
    }
}

impl Games {
    pub fn new(root: impl Into<PathBuf>, state: Arc<StateManager>) -> Arc<Self> {
        let root = root.into();
        let _ = std::fs::create_dir_all(root.join("user_data/games"));
        state.set("game", json!({}));
        Arc::new(Games {
            root,
            state,
            games: RwLock::default(),
            loaded: RwLock::default(),
            startgg_characters: RwLock::default(),
            dirs: Mutex::default(),
            loading: Mutex::new(()),
        })
    }

    pub fn games(&self) -> IndexMap<String, Object> {
        self.games.read().clone()
    }

    pub fn loaded(&self) -> parking_lot::RwLockReadGuard<'_, Loaded> {
        self.loaded.read()
    }

    fn file(&self, path: &str) -> PathBuf {
        self.root.join(path.trim_start_matches("./"))
    }

    fn read_json(&self, path: &str, errors: &mut Vec<String>) -> Option<Value> {
        let text = std::fs::read(self.file(path)).ok()?;
        serde_json::from_slice(&text)
            .map_err(|e| errors.push(format!("{path}\n\n{e}")))
            .ok()
    }

    /// A pack's files, sorted (kept until the next game load).
    fn list_dir(&self, path: &str) -> Option<Arc<Vec<String>>> {
        if let Some(files) = self.dirs.lock().get(path) {
            return Some(files.clone());
        }
        let mut files: Vec<String> = std::fs::read_dir(self.file(path))
            .ok()?
            .flatten()
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .collect();
        files.sort();
        let files = Arc::new(files);
        self.dirs.lock().insert(path.to_owned(), files.clone());
        Some(files)
    }

    /// The files whose name the pattern matches from its start.
    fn matching(&self, dir: &str, pattern: &str) -> Option<Vec<String>> {
        let re = Regex::new(&format!("^(?:{pattern})")).ok()?;
        Some(self.list_dir(dir)?.iter().filter(|f| re.is_match(f)).cloned().collect())
    }

    /// Reads the games' configs. Returns the JSON errors found, for the program to show.
    pub fn load_games(&self) -> Vec<String> {
        let mut errors = vec![];
        let mut games = IndexMap::new();
        self.dirs.lock().clear();
        let dir = self.root.join("user_data/games");
        let mut names: Vec<String> = std::fs::read_dir(&dir)
            .into_iter()
            .flatten()
            .flatten()
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .collect();
        names.sort();
        for game in names {
            let base = format!("./user_data/games/{game}/base_files");
            if !self.file(&format!("{base}/config.json")).is_file() {
                log::info!("Game config for {game} doesn't exist.");
                continue;
            }
            let Some(Value::Object(mut config)) = self.read_json(&format!("{base}/config.json"), &mut errors) else {
                continue;
            };
            if let Some(logo) = ["logo_small.png", "logo.png"]
                .iter()
                .map(|l| format!("{base}/{l}"))
                .find(|l| self.file(l).is_file())
            {
                config.insert("logo_path".into(), logo.into());
            }
            let mut assets = Object::new();
            let mut dirs: Vec<String> = std::fs::read_dir(self.root.join(format!("user_data/games/{game}")))
                .into_iter()
                .flatten()
                .flatten()
                .map(|e| e.file_name().to_string_lossy().into_owned())
                .collect();
            dirs.sort();
            let mut base_dirs: Vec<String> = std::fs::read_dir(self.file(&base))
                .into_iter()
                .flatten()
                .flatten()
                .map(|e| format!("base_files/{}", e.file_name().to_string_lossy()))
                .collect();
            base_dirs.sort();
            for d in dirs.into_iter().chain(base_dirs) {
                let path = format!("./user_data/games/{game}/{d}");
                if !self.file(&path).is_dir() {
                    continue;
                }
                match self.file(&format!("{path}/config.json")).is_file() {
                    true => {
                        if let Some(asset) = self.read_json(&format!("{path}/config.json"), &mut errors) {
                            assets.insert(d, asset);
                        }
                    }
                    false => log::warn!("No config file for {game} - {d}"),
                }
            }
            config.insert("assets".into(), assets.into());
            config.insert("path".into(), format!("./user_data/games/{game}/").into());
            if let Some(name) = pick(&Value::Object(config.clone()), &LOCALE_KEYS)
                .map(|l| l.at("name"))
                .filter(|n| n.truthy())
            {
                config.insert("name".into(), name);
            }
            let alternates = config.at("alternate_versions").as_array().cloned().unwrap_or_default();
            games.insert(game.clone(), config.clone());
            for (i, alt) in alternates.iter().enumerate() {
                let mut entry = config.clone();
                entry.extend(alt.as_object().cloned().unwrap_or_default());
                entry.insert("base_game_dir".into(), game.clone().into());
                entry.insert("mods_active_default".into(), true.into());
                entry.insert("alternate_versions".into(), json!([]));
                if let Some(logo) = alt["logo_path"].as_str().filter(|l| !l.is_empty()) {
                    let path = format!("{base}/{logo}");
                    entry.insert(
                        "logo_path".into(),
                        if self.file(&path).is_file() {
                            path.into()
                        } else {
                            config.at("logo_path")
                        },
                    );
                }
                games.insert(format!("{game}__alt_{i}"), entry);
            }
        }
        *self.games.write() = games;
        errors.iter().for_each(|e| log::error!("JSON error in {e}"));
        errors
    }

    /// Replaces assets/characters.json with start.gg's current list.
    pub fn download_startgg_characters(&self) -> Result<(), String> {
        let text = reqwest::blocking::get("https://api.start.gg/characters")
            .and_then(|r| r.text())
            .map_err(|e| e.to_string())?;
        let json: Value = serde_json::from_str(&text).map_err(|e| e.to_string())?;
        atomic_write(
            &self.root.join("assets/characters.json"),
            serde_json::to_string_pretty(&json).unwrap().as_bytes(),
        )
        .map_err(|e| e.to_string())?;
        log::info!("startgg characters file updated");
        Ok(())
    }

    /// The game whose start.gg (`kind` "startgg") or IGDB ("igdb") id this is, if one is installed.
    pub fn find_game(&self, kind: &str, id: &Value) -> Option<String> {
        let key = if kind == "igdb" { "igdb_game_id" } else { "smashgg_game_id" };
        self.games
            .read()
            .iter()
            .find(|(_, g)| py_str(&g.at(key).or(json!(""))) == py_str(id))
            .map(|(k, _)| k.clone())
    }

    /// Loads a game's assets ("" for none), unless it's the one loaded (or `reload`).
    pub fn load_game(&self, codename: &str, mods_active: bool, reload: bool) {
        let _loading = self.loading.lock();
        let mut errors = vec![];
        let characters = self.read_json("./assets/characters.json", &mut errors).unwrap_or_default();
        *self.startgg_characters.write() = characters
            .at("entities.character")
            .items()
            .filter_map(|c| Some((py_str(&c["id"]), c.as_object()?.clone())))
            .collect();
        if self.games.read().is_empty() {
            return;
        }
        let meta = self.games.read().get(codename).cloned().unwrap_or_default();
        let game_dir = meta.get("base_game_dir").and_then(Value::as_str).unwrap_or(codename).to_owned();
        let mods_active = mods_active || meta.at("mods_active_default").truthy();
        if self.loaded.read().game.get("codename").and_then(Value::as_str) == Some(codename) && !reload {
            return;
        }
        log::info!("Changed to game: {codename}");
        self.dirs.lock().clear();
        self.copy_css(&game_dir);
        let loaded = self.build(codename, &game_dir, meta, mods_active);
        let game = &loaded.game;
        let _block = self.state.save_block();
        self.state.set(
            "game",
            json!({
                "name": game.at("name"),
                "smashgg_id": game.at("smashgg_game_id"),
                "codename": codename,
                "logo": game.at("logo_path").or(format!("{}/base_files/logo.png", game.at("path").as_str().unwrap_or("")).into()),
                "defaults": game.at("defaults"),
                "mods_active": mods_active,
                "has_stages": game.at("stage_to_codename").truthy(),
                "has_variants": game.at("variant_to_codename").truthy(),
                "has_colors": game.at("preset_colors").truthy(),
                "igdb_id": game.at("igdb_game_id"),
            }),
        );
        let stages: Object = loaded
            .stages
            .values()
            .filter(|s| s.at("codename").truthy())
            .map(|s| (py_str(&s["codename"]), s.clone().into()))
            .collect();
        self.state.set("game.stages", stages);
        self.state.set("game.has_modded_content", loaded.has_modded_content);
        if !codename.is_empty() {
            self.games.write().insert(codename.to_owned(), loaded.game.clone());
        }
        *self.loaded.write() = loaded;
    }

    fn build(&self, codename: &str, game_dir: &str, mut game: Object, mods_active: bool) -> Loaded {
        game.insert("codename".into(), codename.into());
        let objects = |v: Value| -> IndexMap<String, Object> {
            v.as_object()
                .into_iter()
                .flatten()
                .map(|(k, v)| (k.clone(), v.as_object().cloned().unwrap_or_default()))
                .collect()
        };
        let mut l = Loaded {
            characters: objects(game.at("character_to_codename")),
            variants: objects(game.at("variant_to_codename")),
            colors: game
                .at("preset_colors")
                .items()
                .map(|c| c.as_object().cloned().unwrap_or_default())
                .collect(),
            stages: objects(game.at("stage_to_codename")),
            mods_active,
            ..Default::default()
        };
        let mut assets = game.at("assets").as_object().cloned().unwrap_or_default();
        let icon_pack = assets
            .iter()
            .find(|(_, a)| has_type(a, "icon"))
            .or(assets.iter().next())
            .map(|(k, _)| k.clone())
            .unwrap_or_default();
        l.stock_icons = self.stock_icons(&l.characters, &assets, game_dir, &icon_pack);

        // Each character's skins, and which packs have every one of them
        let mut masks: HashMap<(&str, &str), BTreeSet<i64>> = HashMap::new();
        for (c, character) in &l.characters {
            let codename = py_str(&character.at("codename").or("None".into()));
            let skins = l.skins.entry(c.clone()).or_default();
            for (key, asset) in &assets {
                let (prefix, postfix) = (asset.at("prefix").text(), asset.at("postfix").text());
                let pattern = format!("({prefix})({codename})({postfix})([0-9]*)\\.([A-Za-z0-9]+)");
                for f in self
                    .matching(&format!("./user_data/games/{game_dir}/{key}"), &pattern)
                    .unwrap_or_default()
                {
                    let n = skin_number(&f, &postfix).unwrap_or(0);
                    skins.insert(n);
                    masks.entry((c.as_str(), key.as_str())).or_default().insert(n);
                }
            }
            log::info!("Character {c} has {} skins", skins.len());
        }
        let mut complete = vec![];
        for key in assets.keys() {
            let is_complete = l.characters.keys().filter(|c| !c.to_lowercase().contains("random")).all(|c| {
                let mask = masks.get(&(c.as_str(), key.as_str()));
                l.skins[c].iter().all(|s| mask.is_some_and(|m| m.contains(s)))
            });
            complete.push((key.clone(), is_complete));
        }
        drop(masks);
        for (key, done) in complete {
            if let Some(a) = assets.get_mut(&key).and_then(Value::as_object_mut) {
                a.insert("complete".into(), done.into());
            }
        }
        let mut biggest = 0.0;
        l.biggest_complete_pack = "base_files/icon".into();
        for (key, asset) in &assets {
            if asset["complete"] == true && asset.at("average_size").truthy() && !["stage_icon", "variant_icon"].contains(&key.as_str()) {
                let size: f64 = asset["average_size"]
                    .as_object()
                    .into_iter()
                    .flatten()
                    .filter_map(|(_, v)| v.as_f64())
                    .sum();
                if size > biggest {
                    l.biggest_complete_pack = key.clone();
                    biggest = size;
                }
            }
        }
        log::info!("Biggest complete assets: {}", l.biggest_complete_pack);
        game.insert("assets".into(), assets.clone().into());

        let stage_pack = assets.iter().find(|(_, a)| has_type(a, "stage_icon"));
        for (key, stage) in l.stages.iter_mut() {
            if let Some((pack, a)) = stage_pack {
                let path = format!(
                    "./user_data/games/{game_dir}/{pack}/{}{}{}.png",
                    a.at("prefix").text(),
                    stage.at("codename").text(),
                    a.at("postfix").text()
                );
                stage.insert("path".into(), path.into());
            }
            stage.insert("name".into(), key.clone().into());
        }
        for (key, item) in l.characters.iter_mut().chain(l.variants.iter_mut()) {
            let name = Value::from(key.clone());
            Self::translate(item, name);
        }
        for item in l.colors.iter_mut() {
            let name = item.at("name");
            Self::translate(item, name);
        }
        let igdb = game.at("igdb_game_id");
        let modded = |item: &Object| {
            let list = item.at("igdb_playable_list");
            item.at("modded").truthy() && (!list.truthy() || list.items().any(|i| *i == igdb))
        };
        l.has_modded_content = l.characters.values().chain(l.variants.values()).any(modded);
        for stage in l.stages.values_mut() {
            let en = stage.at("name");
            stage.insert("en_name".into(), en.clone());
            stage.insert("display_name".into(), localized(&Value::Object(stage.clone()), &en));
            stage.insert("name".into(), localized(&Value::Object(stage.clone()), &en));
            l.has_modded_content |= modded(stage);
        }
        let stages: Object = l.stages.iter().map(|(k, v)| (k.clone(), v.clone().into())).collect();
        game.insert("stage_to_codename".into(), stages.into());
        l.game = game;
        l
    }

    fn translate(item: &mut Object, name: Value) {
        let localized = localized(&Value::Object(item.clone()), &name);
        item.insert("display_name".into(), localized.clone());
        item.insert("export_name".into(), localized);
        item.insert("en_name".into(), name);
    }

    /// Each character's icon paths by skin, from the icon pack or the next pack that has them.
    fn stock_icons(
        &self,
        characters: &IndexMap<String, Object>,
        assets: &Object,
        game_dir: &str,
        icon_pack: &str,
    ) -> IndexMap<String, BTreeMap<i64, String>> {
        let packs: Vec<(String, &Value)> = icon_pack_order(assets, icon_pack)
            .into_iter()
            .filter(|k| self.list_dir(&format!("./user_data/games/{game_dir}/{k}")).is_some())
            .map(|k| {
                let a = &assets[&k];
                (k, a)
            })
            .collect();
        characters
            .iter()
            .map(|(c, character)| {
                let codename = py_str(&character.at("codename").or("None".into()));
                let mut icons = BTreeMap::new();
                for (key, asset) in &packs {
                    let (prefix, postfix) = (asset.at("prefix").text(), asset.at("postfix").text());
                    let dir = format!("./user_data/games/{game_dir}/{key}");
                    let files = self
                        .matching(&dir, &format!("({prefix})({codename})({postfix})([0-9]*)\\.([A-Za-z0-9]+)"))
                        .unwrap_or_default();
                    if files.is_empty() {
                        continue;
                    }
                    for f in files {
                        icons.insert(skin_number(&f, &postfix).unwrap_or(0), format!("{dir}/{f}"));
                    }
                    // Skin 0 is the character's icon wherever one is needed
                    if !icons.contains_key(&0) {
                        let first = icons.values().next().cloned().unwrap();
                        icons.insert(0, first);
                    }
                    break;
                }
                (c.clone(), icons)
            })
            .collect()
    }

    /// Empties out/css and copies the game's CSS files there.
    fn copy_css(&self, game_dir: &str) {
        let out = self.root.join("out/css");
        let _ = std::fs::create_dir_all(&out);
        let css = |dir: &Path| -> Vec<PathBuf> {
            std::fs::read_dir(dir)
                .into_iter()
                .flatten()
                .flatten()
                .map(|e| e.path())
                .filter(|p| p.extension().is_some_and(|e| e == "css"))
                .collect()
        };
        for f in css(&out) {
            let _ = std::fs::remove_file(f);
        }
        for f in css(&self.root.join(format!("user_data/games/{game_dir}/base_files/css"))) {
            if let Err(e) = std::fs::copy(&f, out.join(f.file_name().unwrap())) {
                log::error!("Error copying CSS file {}: {e}", f.display());
            }
        }
    }

    /// A character's images for a skin in each pack (or `pack` only), as the layouts get them.
    pub fn character_assets(&self, codename: &str, skin: i64, pack: Option<&str>) -> Object {
        let l = self.loaded.read();
        let assets = l.game.at("assets").as_object().cloned().unwrap_or_default();
        let path = l.game.at("path").text();
        let mut files = Object::new();
        let skin_key = skin.to_string();
        for (key, asset) in assets.iter().filter(|(k, _)| pack.is_none_or(|p| p == *k)) {
            if has_type(asset, "stage_icon") || has_type(asset, "variant_icon") {
                continue;
            }
            // A failed step skips the rest of the pack's information, as in HyperDrive
            let _ = (|| -> Option<()> {
                let dir = format!("{path}/{key}/");
                let base = format!("{}{codename}{}", asset.at("prefix").text(), asset.at("postfix").text());
                let re = Regex::new(&format!("^({base})([0-9]*)\\.([A-Za-z0-9])")).ok()?;
                let skin_files: BTreeMap<i64, String> = self
                    .list_dir(&dir)?
                    .iter()
                    .filter_map(|f| {
                        let c = re.captures(f)?;
                        Some((c[2].parse().unwrap_or(0), f.clone()))
                    })
                    .collect();
                if !skin_files.is_empty() {
                    files.insert(key.clone(), json!({"type": asset.get("type").cloned().unwrap_or(json!([]))}));
                    let mapped = asset
                        .at(&format!("skin_mapping.{codename}"))
                        .get(&skin_key)
                        .filter(|m| m.truthy())
                        .cloned();
                    let file = match (skin_files.get(&skin), mapped) {
                        (Some(f), _) => f,
                        (None, Some(target)) => skin_files.get(&py_str(&target).parse().ok()?)?,
                        (None, None) => skin_files.get(&0)?,
                    };
                    files[key]["asset"] = format!("{dir}{file}").into();
                }
                for (field, name, default) in [
                    ("eyesights", "eyesight", None),
                    ("image_sizes", "image_size", None),
                    ("rescaling_factor", "rescaling_factor", Some("0")),
                    ("unflippable", "unflippable", None),
                ] {
                    let by_skin = asset
                        .at(field)
                        .get(codename)
                        .and_then(Value::as_object)
                        .cloned()
                        .unwrap_or_default();
                    if !asset.at(field).truthy() || by_skin.is_empty() {
                        continue;
                    }
                    let value = match (by_skin.get(&skin_key), default) {
                        (Some(v), _) if files.contains_key(key) => v.clone(),
                        (Some(_), _) => continue,
                        // Eyesights make the pack's entry; the others need it
                        (None, _) if field == "eyesights" => {
                            files.entry(key.clone()).or_insert(json!({}));
                            by_skin.values().next()?.clone()
                        }
                        (None, Some(d)) => by_skin.get(d).cloned().unwrap_or(json!(1)),
                        (None, None) => by_skin.values().next()?.clone(),
                    };
                    files.get_mut(key)?.as_object_mut()?.insert(name.into(), value);
                }
                if let Some(metadata) = asset.at("metadata").as_array().filter(|m| !m.is_empty()) {
                    let entry = files.get_mut(key)?.as_object_mut()?;
                    let mut out = Object::new();
                    for (i, m) in metadata.iter().enumerate() {
                        let values = m.at("values").get(codename).cloned().unwrap_or_default();
                        let en = values.at("value").or("".into());
                        let title = pick(m, &["en-US", "en"]).unwrap_or(m.at("title").or("".into()));
                        let value = pick(&values, &["en-US", "en"]).unwrap_or(en.clone());
                        out.insert(
                            i.to_string(),
                            json!({"title_en": m.at("title").or("".into()), "title": title, "value_en": en, "value": value}),
                        );
                    }
                    entry.insert("metadata".into(), out.into());
                }
                for field in ["uncropped_edge", "average_size"] {
                    if asset.at(field).truthy()
                        && let Some(entry) = files.get_mut(key).and_then(Value::as_object_mut)
                    {
                        entry.insert(field.into(), asset[field].clone());
                    }
                }
                Some(())
            })();
        }
        files
    }

    fn available(&self, l: &Loaded, item: &Object) -> bool {
        let list = item.at("igdb_playable_list");
        !(!l.mods_active && item.at("modded").truthy()) && (!list.truthy() || list.items().any(|i| *i == l.game.at("igdb_game_id")))
    }

    /// The characters to pick from, sorted as the program lists them.
    pub fn character_items(&self) -> Vec<Item> {
        let l = self.loaded.read();
        let mut items: Vec<Item> = l
            .characters
            .iter()
            .filter(|(_, c)| self.available(&l, c))
            .map(|(key, c)| Item {
                label: label(&c.at("display_name"), key),
                data: json!({"name": c.at("export_name"), "en_name": key, "display_name": c.at("display_name"), "codename": c.at("codename"), "modded": c.at("modded").or(false.into())}),
            })
            .collect();
        items.sort_by(|a, b| a.label.cmp(&b.label));
        items
    }

    /// A character's skins (by its key), with their images and names.
    pub fn skin_items(&self, key: &str) -> Vec<Item> {
        let (character, skins) = {
            let l = self.loaded.read();
            (
                l.characters.get(key).cloned().unwrap_or_default(),
                l.skins.get(key).cloned().unwrap_or_default(),
            )
        };
        skins
            .into_iter()
            .map(|skin| {
                let index = skin.to_string();
                let names = character.at(&format!("skin_name.{index}"));
                let mut data = json!({"assets": self.character_assets(&character.at("codename").text(), skin, None)});
                let skin_name = pick(&names, &LOCALE_KEYS)
                    .or(names.get("name").filter(|n| n.truthy()).cloned())
                    .unwrap_or(character.at("name"));
                let skin_name_en = names.get("name").filter(|n| n.truthy()).cloned().unwrap_or(character.at("en_name"));
                if skin_name.truthy() {
                    data["skin_name"] = skin_name.clone();
                    data["en_skin_name"] = skin_name_en.clone().or(skin_name.clone());
                }
                if names.at("is_different_character").truthy() {
                    data["name"] = skin_name.clone();
                    data["en_name"] = skin_name_en;
                }
                Item {
                    label: if skin_name.truthy() { skin_name.text() } else { index },
                    data,
                }
            })
            .collect()
    }

    pub fn variant_items(&self) -> Vec<Item> {
        let l = self.loaded.read();
        let mut items: Vec<Item> = l
            .variants
            .iter()
            .filter(|(_, v)| self.available(&l, v))
            .map(|(key, v)| {
                let codename = v.at("codename");
                let mut data = json!({"name": v.at("export_name"), "en_name": key, "display_name": v.at("display_name"), "codename": codename, "modded": v.at("modded").or(false.into())});
                data["icon_path"] = self.variant_icon(&l, &codename.text(), false).into();
                data["image_size"] = self.variant_icon(&l, &codename.text(), true).map_or(Value::Null, Value::from);
                Item { label: label(&v.at("display_name"), key), data }
            })
            .collect();
        items.sort_by(|a, b| a.label.cmp(&b.label));
        items
    }

    /// A variant's icon path ("" without one), or with `size` its image size key ("null").
    fn variant_icon(&self, l: &Loaded, variant: &str, size: bool) -> Option<String> {
        let codename = l.game.at("codename").text();
        // The icon is the base game's; its size is looked up under the version's own codename
        let game = if size {
            codename.as_str()
        } else {
            codename.split("__alt_").next().unwrap_or("")
        };
        let dir = format!("./user_data/games/{game}/variant_icon");
        let config = self.read_json(&format!("{dir}/config.json"), &mut vec![]);
        let Some(config) = config else {
            return if size { None } else { Some(String::new()) };
        };
        let name = format!("{dir}/{}{variant}{}", py_str(&config["prefix"]), py_str(&config["postfix"]));
        if size {
            return self
                .file(&format!("{name}.png"))
                .is_file()
                .then(|| config.at(&format!("image_sizes.{variant}")).get("null").map(py_str))
                .flatten();
        }
        Some(
            ["png", "jpg", "gif", "webp"]
                .iter()
                .map(|e| format!("{name}.{e}"))
                .find(|f| self.file(f).is_file())
                .unwrap_or_default(),
        )
    }

    pub fn color_items(&self) -> Vec<Item> {
        let l = self.loaded.read();
        l.colors
            .iter()
            .enumerate()
            .map(|(i, c)| Item {
                label: label(&c.at("display_name"), &c.at("name").text()),
                data: json!({"name": c.at("export_name"), "en_name": i, "display_name": c.at("display_name"), "value": c.at("value"), "force_opponent": c.at("force_opponent")}),
            })
            .collect()
    }

    /// The stages to pick from, in the game's order.
    pub fn stage_items(&self) -> Vec<Item> {
        let l = self.loaded.read();
        l.stages
            .values()
            .filter(|s| self.available(&l, s))
            .map(|s| {
                let (display, en) = (s.at("display_name").text(), s.at("en_name").text());
                Item {
                    label: if display != en { format!("{display} / {en}") } else { display },
                    data: s.clone().into(),
                }
            })
            .collect()
    }

    /// GET /games: every game, with what it has.
    pub fn web_games(&self) -> Value {
        let games: Object = self
            .games
            .read()
            .iter()
            .map(|(k, g)| {
                let info = json!({
                    "name": g.at("name"), "locale": g.at("locale"), "smashgg_game_id": g.at("smashgg_game_id"), "igdb_game_id": g.at("igdb_game_id"),
                    "has_stages": g.at("stage_to_codename").truthy(), "has_variants": g.at("variant_to_codename").truthy(), "has_colors": g.at("preset_colors").truthy(),
                });
                (k.clone(), info)
            })
            .collect();
        games.into()
    }

    /// GET /characters: the characters to pick from, by name, with their skins.
    pub fn web_characters(&self) -> Value {
        let characters: Object = self
            .character_items()
            .into_iter()
            .map(|mut item| {
                item.data["skins"] = self.skin_items(&item.data["en_name"].text()).into_iter().map(|s| s.data).collect();
                (py_str(&item.data["name"]), item.data)
            })
            .collect();
        characters.into()
    }

    /// GET /variants
    pub fn web_variants(&self) -> Value {
        let variants: Object = self
            .variant_items()
            .into_iter()
            .map(|i| (py_str(&i.data["name"]), i.data))
            .collect();
        variants.into()
    }

    /// The loaded game's character (key, info) for a start.gg character id.
    pub fn character_from_startgg_id(&self, id: &Value) -> Option<(String, Object)> {
        let startgg = self.startgg_characters.read().get(&py_str(id)).cloned()?;
        self.loaded
            .read()
            .characters
            .iter()
            .find(|(_, c)| c.at("smashgg_name") == startgg.at("name"))
            .map(|(k, c)| (k.clone(), c.clone()))
    }

    /// start.gg's id of a character of the loaded game, by its key.
    pub fn startgg_character_id(&self, key: &str) -> Option<i64> {
        let l = self.loaded.read();
        let name = l.characters.get(key)?.at("smashgg_name");
        if !name.truthy() {
            return None;
        }
        let game = py_str(&l.game.at("smashgg_game_id").or("".into()));
        let game = if game == "None" || game == "false" { String::new() } else { game };
        self.startgg_characters
            .read()
            .iter()
            .find(|(_, c)| c.at("name") == name && (game.is_empty() || py_str(&c.at("videogameId")) == game))
            .and_then(|(id, _)| id.parse().ok())
    }

    pub fn stage_from_startgg_id(&self, id: &Value) -> Option<(String, Object)> {
        self.loaded
            .read()
            .stages
            .iter()
            .find(|(_, s)| py_str(&s.at("smashgg_id")) == py_str(id))
            .map(|(k, s)| (k.clone(), s.clone()))
    }

    pub fn startgg_stage_id(&self, codename: &str) -> Option<Value> {
        self.loaded
            .read()
            .stages
            .values()
            .find(|s| s.at("codename") == codename && !s.at("smashgg_id").is_null())
            .map(|s| s.at("smashgg_id"))
    }

    /// Where a path the layouts get ("./user_data/...") is on disk.
    pub fn path(&self, path: &str) -> PathBuf {
        self.file(path)
    }
}

#[cfg(test)]
mod tests;
