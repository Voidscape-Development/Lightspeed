//! A scoreboard: its teams, players and score, exported to `score.<n>` like HyperDrive's scoreboard widget.

use lightspeed_core::json::ValueExt;
use lightspeed_db::make_tag;
use lightspeed_startgg::context::term_from;
use lightspeed_tournament::{AppContext, Manager};
use serde_json::{Map, Value, json};
use std::sync::Arc;

/// A character slot: the character's key (its en_name, "" for none), skin and variant key.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Pick {
    pub character: String,
    pub skin: i64,
    pub variant: String,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Player {
    pub name: String,
    pub team: String,
    pub real_name: String,
    pub twitter: String,
    pub pronoun: String,
    pub custom_textbox: String,
    pub country: String,
    pub state: String,
    pub seed: i64,
    pub birthday: bool,
    pub picks: Vec<Pick>,
    pub id: Value,
    pub avatar: Value,
    pub city: Value,
    pub socials: Map<String, Value>,
}

impl Player {
    pub fn tag(&self) -> String {
        make_tag(Some(&self.team), Some(&self.name))
    }

    /// The text fields' (state key, value) pairs.
    pub fn texts(&self) -> [(&'static str, &str); 6] {
        [
            ("name", &self.name),
            ("team", &self.team),
            ("real_name", &self.real_name),
            ("twitter", &self.twitter),
            ("pronoun", &self.pronoun),
            ("custom_textbox", &self.custom_textbox),
        ]
    }

    pub fn text_mut(&mut self, key: &str) -> Option<&mut String> {
        Some(match key {
            "name" => &mut self.name,
            "team" => &mut self.team,
            "real_name" => &mut self.real_name,
            "twitter" => &mut self.twitter,
            "pronoun" => &mut self.pronoun,
            "custom_textbox" => &mut self.custom_textbox,
            _ => return None,
        })
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Team {
    pub name: String,
    pub color: String,
    pub losers: bool,
    pub players: Vec<Player>,
}

pub struct Scoreboard {
    pub number: i64,
    pub ctx: Arc<AppContext>,
    pub manager: Option<Arc<Manager>>,
    /// The teams as shown: team 0 is exported as team 1
    pub teams: [Team; 2],
    pub score: [i64; 2],
    pub best_of: i64,
    pub phase: String,
    pub round: String,
    pub swapped: bool,
    pub characters: usize,
    /// The set's games, reported to start.gg
    pub games: crate::report::Tracker,
    /// Set while start.gg's data for the set is applied, so it isn't taken for changes made here
    pub applying: bool,
}

fn text(v: &Value) -> String {
    match v {
        Value::Null => String::new(),
        Value::String(s) => s.clone(),
        v => v.to_string(),
    }
}

impl Scoreboard {
    pub fn new(number: i64, ctx: Arc<AppContext>, manager: Option<Arc<Manager>>) -> Self {
        let mut sb = Self {
            number,
            ctx,
            manager,
            teams: Default::default(),
            score: [0; 2],
            best_of: 0,
            phase: String::new(),
            round: String::new(),
            swapped: false,
            characters: 1,
            games: Default::default(),
            applying: false,
        };
        let base = sb.key("");
        sb.ctx.state.set(&base[..base.len() - 1], json!({}));
        for key in ["last_sets.1", "last_sets.2", "history_sets.1", "history_sets.2", "station_queue"] {
            sb.ctx.state.set(&sb.key(key), json!({}));
        }
        sb.set_players_per_team(1);
        (0..2).for_each(|t| {
            sb.export_team(t);
            sb.set_score(t, 0);
        });
        sb.set_best_of(0);
        sb
    }

    pub fn key(&self, key: &str) -> String {
        format!("score.{}.{key}", self.number)
    }

    fn set(&self, key: &str, value: impl Into<Value>) {
        self.ctx.state.set(&self.key(key), value);
    }

    fn player_key(&self, t: usize, p: usize, key: &str) -> String {
        format!("team.{}.player.{}.{key}", t + 1, p + 1)
    }

    // ---------------------------------------------------- players

    pub fn set_players_per_team(&mut self, n: usize) {
        let n = n.max(1);
        for t in 0..2 {
            let old = self.teams[t].players.len();
            self.teams[t].players.resize_with(n, Player::default);
            for p in n..old {
                self.ctx.state.unset(&self.key(&format!("team.{}.player.{}", t + 1, p + 1)));
            }
            for p in old..n {
                self.teams[t].players[p].picks.resize_with(self.characters, Pick::default);
                self.export_player(t, p);
            }
        }
    }

    pub fn set_characters_per_player(&mut self, n: usize) {
        self.characters = n.max(1);
        for t in 0..2 {
            for p in 0..self.teams[t].players.len() {
                self.teams[t].players[p].picks.resize_with(self.characters, Pick::default);
                self.export_characters(t, p, false);
            }
        }
    }

    /// Changes a player and exports them.
    pub fn edit(&mut self, t: usize, p: usize, f: impl FnOnce(&mut Player)) {
        let Some(player) = self.teams.get_mut(t).and_then(|team| team.players.get_mut(p)) else {
            return;
        };
        f(player);
        self.export_player(t, p);
        self.export_team(t);
    }

    pub fn export_player(&self, t: usize, p: usize) {
        export_player_at(
            &self.ctx,
            &self.key(&format!("team.{}.player.{}", t + 1, p + 1)),
            &self.teams[t].players[p],
            self.teams[t].losers,
        );
    }

    pub fn export_characters(&self, t: usize, p: usize, mains: bool) {
        export_characters_at(
            &self.ctx,
            &self.key(&format!("team.{}.player.{}", t + 1, p + 1)),
            &self.teams[t].players[p].picks,
            mains,
        );
    }

    pub fn apply_mains(&mut self, t: usize, p: usize, mains: &Value) {
        merge_mains(&self.ctx, &mut self.teams[t].players[p].picks, mains);
        self.export_characters(t, p, false);
    }

    /// Fills a player from a set's, the database's or a page's data, like ScoreboardPlayerWidget.SetData.
    pub fn set_player_data(&mut self, t: usize, p: usize, data: &Value, from_db: bool, clear: bool, no_mains: bool) {
        if t > 1 || p >= self.teams[t].players.len() {
            return;
        }
        if clear {
            self.clear_player(t, p, no_mains);
        }
        let d = apply_player_data(
            &self.ctx,
            self.manager.as_ref(),
            &mut self.teams[t].players[p],
            data,
            from_db,
            no_mains,
            true,
        );
        for key in ["wins", "losses", "winPercentage"] {
            if !d[key].is_null() {
                self.set(&self.player_key(t, p, key), d[key].clone());
            }
        }
        self.export_player(t, p);
        self.export_team(t);
    }

    pub fn clear_player(&mut self, t: usize, p: usize, no_mains: bool) {
        let picks = std::mem::take(&mut self.teams[t].players[p].picks);
        let picks = if no_mains { picks } else { vec![Pick::default(); self.characters] };
        self.teams[t].players[p] = Player {
            picks,
            ..Default::default()
        };
        for key in ["online_avatar", "wins", "losses", "winPercentage"] {
            self.ctx.state.unset(&self.key(&self.player_key(t, p, key)));
        }
        self.export_player(t, p);
    }

    pub fn save_player(&self, t: usize, p: usize) {
        save_player(&self.ctx, &self.teams[t].players[p]);
    }

    // ---------------------------------------------------- teams and score

    pub fn export_team(&self, t: usize) {
        let team = &self.teams[t];
        let n = t + 1;
        self.set(&format!("team.{n}.teamName"), team.name.clone());
        self.set(&format!("team.{n}.color"), team.color.clone());
        self.set(&format!("team.{n}.losers"), team.losers);
        let mut merged = team.name.clone();
        if merged.is_empty() {
            let names: Vec<&str> = team.players.iter().map(|p| p.name.as_str()).filter(|n| !n.is_empty()).collect();
            merged = if names.len() >= 2 {
                names.join(" / ")
            } else {
                team.players
                    .iter()
                    .filter(|p| !p.name.is_empty())
                    .map(|p| {
                        if p.team.is_empty() {
                            p.name.clone()
                        } else {
                            format!("{} | {}", p.team, p.name)
                        }
                    })
                    .collect::<Vec<_>>()
                    .join(" / ")
            };
        }
        let indicator = if team.losers { "[L]" } else { "" };
        if team.losers {
            merged = format!("{merged} {indicator}");
        }
        self.set(&format!("team.{n}.mergedTeamName"), merged);
        self.set(&format!("team.{n}.losersIndicator"), indicator);
        let logo = format!("./user_data/team_logo/{}.png", team.name.to_lowercase());
        let logo = self.ctx.games.path(&logo).exists().then_some(logo);
        self.set(&format!("team.{n}.logo"), logo);
    }

    pub fn edit_team(&mut self, t: usize, f: impl FnOnce(&mut Team)) {
        if t < 2 {
            f(&mut self.teams[t]);
            for p in 0..self.teams[t].players.len() {
                self.export_player(t, p);
            }
            self.export_team(t);
        }
    }

    /// A team's score, adding or removing its wins in the games.
    pub fn set_score(&mut self, t: usize, score: i64) {
        if t < 2 {
            self.put_score(t, score);
            self.score_changed(t, self.score[t], self.applying);
        }
    }

    /// Only the score shown.
    pub(crate) fn put_score(&mut self, t: usize, score: i64) {
        self.score[t] = score.max(0);
        self.set(&format!("team.{}.score", t + 1), self.score[t]);
    }

    pub fn set_best_of(&mut self, value: i64) {
        self.best_of = value.max(0);
        let v = self.best_of;
        let first_to = (v + 1) / 2;
        let term = |key: &str, n: i64| {
            if v > 0 {
                term_from(&self.ctx.terms.read(), "match", key, &[&n.to_string()])
            } else {
                String::new()
            }
        };
        self.set("best_of", v);
        self.set("best_of_short_text", format!("BO{v}"));
        self.set("best_of_text", term("best_of", v));
        self.set("first_to", first_to);
        self.set("first_to_short_text", format!("FT{first_to}"));
        self.set("first_to_text", term("first_to", first_to));
        self.games.report.set_best_of(v);
        self.export_games();
    }

    pub fn set_phase(&mut self, phase: &str) {
        self.phase = phase.into();
        self.set("phase", phase);
    }

    pub fn set_match(&mut self, round: &str) {
        self.round = round.into();
        self.set("match", round);
    }

    /// A team's color: "#rrggbb", or the index of one of the game's colors.
    pub fn set_team_color(&mut self, t: usize, color: &Value, force_opponent: bool) {
        let value = match color {
            Value::String(s) if !s.is_empty() => Some(s.clone()),
            Value::Number(n) if n.as_i64().is_some_and(|i| i > 0) => {
                let item = self.ctx.games.color_items().into_iter().nth(n.as_i64().unwrap() as usize);
                item.map(|i| i.data[if force_opponent { "force_opponent" } else { "value" }].clone())
                    .filter(|v| v.truthy())
                    .map(|v| format!("#{}", text(&v)))
            }
            _ => None,
        };
        if let Some(value) = value {
            self.edit_team(t, |team| team.color = value);
        }
    }

    /// Name, losers and color from the web API, for the team shown on side `t`.
    pub fn team_info(&mut self, t: usize, data: &Value) {
        if t > 1 {
            return;
        }
        if !data["name"].is_null() {
            self.edit_team(t, |team| team.name = text(&data["name"]));
        }
        if !data["losers"].is_null() {
            self.edit_team(t, |team| team.losers = data["losers"].truthy());
        }
        if data["color"].truthy() {
            self.set_team_color(t, &data["color"], false);
        }
    }

    pub fn swap_teams(&mut self) {
        let _block = self.ctx.state.save_block();
        self.teams.swap(0, 1);
        // Names, losers and players move; colors stay on their side
        let colors = [self.teams[1].color.clone(), self.teams[0].color.clone()];
        for (t, color) in colors.into_iter().enumerate() {
            self.teams[t].color = color;
        }
        for t in 0..2 {
            (0..self.teams[t].players.len()).for_each(|p| self.export_player(t, p));
            self.export_team(t);
        }
        let [a, b] = self.score;
        self.put_score(0, b);
        self.put_score(1, a);
        self.games.report.swap();
        self.export_games();
        let base = |k: &str, t: i32| self.key(&format!("{k}.{t}"));
        for key in ["last_sets", "history_sets"] {
            let (s1, s2) = (self.ctx.state.get(&base(key, 1)), self.ctx.state.get(&base(key, 2)));
            for (t, s) in [(1, s2), (2, s1)] {
                match s {
                    Some(s) => self.ctx.state.set(&base(key, t), s),
                    None => self.ctx.state.unset(&base(key, t)),
                }
            }
        }
        crate::stats::mirror_recent_sets(&self.ctx.state, self.number);
        self.swapped = !self.swapped;
        self.set("teamsSwapped", self.swapped);
    }

    pub fn clear_score(&mut self) {
        self.set_phase("");
        self.set_match("");
        (0..2).for_each(|t| self.set_score(t, 0));
        (0..2).for_each(|t| self.edit_team(t, |team| team.losers = false));
    }

    /// Back to an empty scoreboard; team names and colors are kept.
    pub fn clear_all(&mut self, no_mains: bool) {
        let _block = self.ctx.state.save_block();
        for t in 0..2 {
            (0..self.teams[t].players.len()).for_each(|p| self.clear_player(t, p, no_mains));
        }
        self.clear_score();
        for key in ["auto_update", "set_id", "station"] {
            self.set(key, Value::Null);
        }
        self.ctx.state.unset(&self.key("stage_strike"));
    }

    /// Applies a set's data, like ScoreboardWidget.ChangeSetData.
    pub fn change_set_data(&mut self, data: &Value) {
        let _block = self.ctx.state.save_block();
        let as_displayed = data["as_displayed"].truthy();
        let side = |t: usize| if self.swapped && !as_displayed { 1 - t } else { t };
        let (s0, s1) = (side(0), side(1));
        self.set("phase_size", data["numSeeds"].clone());
        self.set("num_groups", data["groupCount"].clone());
        self.set("round", data["round"].clone());
        if data["round_name"].truthy() {
            self.set_match(&text(&data["round_name"]));
        }
        if data["tournament_phase"].truthy() {
            let mut phase = text(&data["tournament_phase"]);
            let division = data["roundDivision"].as_i64().unwrap_or(0);
            if division != 0 && !data["isPools"].truthy() {
                let original = phase.clone();
                let top = term_from(&self.ctx.terms.read(), "phase", "top_n", &[&division.max(4).to_string()]);
                phase = match original.split_once(" - ") {
                    Some((head, _)) => format!("{head} - {top}"),
                    None if !original.contains("Top") => format!("{original} - {top}"),
                    None => top,
                };
            }
            self.set_phase(&phase);
        }
        if data["reset_score"].truthy() {
            self.set_score(0, 0);
            self.set_score(1, 0);
        }
        if as_displayed || !self.ctx.settings.get_bool("general.disable_scoreupdate") {
            for (key, t) in [("team1score", s0), ("team2score", s1)] {
                if let Some(score) = data[key].as_i64() {
                    self.set_score(t, score);
                }
            }
        }
        if let Some(best_of) = data["bestOf"].as_i64().filter(|b| *b != 0) {
            self.set_best_of(best_of);
        } else if data["overwrite"].truthy() && self.best_of == 0 {
            let default = self
                .ctx
                .settings
                .get("general.startgg_default_best_of")
                .and_then(|v| v.as_i64())
                .unwrap_or(0);
            self.set_best_of(default);
        }
        for (key, t) in [("team1losers", s0), ("team2losers", s1)] {
            if !data[key].is_null() {
                let losers = data[key].truthy();
                self.edit_team(t, |team| team.losers = losers);
            }
        }
        if let Some(entrants) = data["entrants"].as_array().filter(|e| !e.is_empty()) {
            let most = entrants.iter().map(|e| e.as_array().map_or(0, Vec::len)).max().unwrap_or(1);
            self.set_players_per_team(most);
            let names = [data["p1_name"].clone(), data["p2_name"].clone()];
            for (i, team) in entrants.iter().take(2).enumerate() {
                let t = if self.swapped { 1 - i } else { i };
                let team = team.as_array().cloned().unwrap_or_default();
                if team.len() > 1 {
                    let name = text(&names[if self.swapped { 1 - i } else { i }]);
                    self.edit_team(t, |tm| tm.name = name);
                }
                for (p, player) in team.iter().enumerate().take(self.teams[t].players.len()) {
                    let no_mains = data["no_mains"].truthy();
                    if data["overwrite"].truthy() {
                        self.set_player_data(t, p, player, false, true, no_mains);
                    }
                    if data["has_selection_data"].truthy() && !no_mains {
                        self.set_player_data(t, p, &json!({"mains": player["mains"]}), true, false, false);
                    }
                }
            }
        } else if let (Some(team), Some(player)) = (
            data["team"].as_i64().or(data["team"].as_str().and_then(|s| s.parse().ok())),
            data["player"].as_i64().or(data["player"].as_str().and_then(|s| s.parse().ok())),
        ) {
            let (t, p) = ((team - 1) as usize, (player - 1) as usize);
            if t < 2 && p < self.teams[t].players.len() {
                self.set_player_data(t, p, &data["data"], false, false, false);
                if data["data"]["savePlayerToDb"].truthy() {
                    self.save_player(t, p);
                }
            }
        }
        if data["stage_strike"].truthy() {
            self.set("stage_strike", data["stage_strike"].clone());
            self.set("ruleset", data["ruleset"].clone());
            if self.number == 1 {
                self.ctx.state.set("score.ruleset", data["ruleset"].clone());
            }
        }
        if data["bracket_type"].truthy() {
            self.ctx.state.set("score.bracket_type", data["bracket_type"].clone());
        }
        if data["top_n"].truthy() {
            self.set("top_n", data["top_n"].clone());
        }
    }

    /// The players' tags, for the stage strike pages and stats.
    pub fn team_label(&self, t: usize) -> String {
        let team = &self.teams[t];
        if !team.name.is_empty() {
            return team.name.clone();
        }
        team.players
            .iter()
            .map(|p| p.name.as_str())
            .filter(|n| !n.is_empty())
            .collect::<Vec<_>>()
            .join(" / ")
    }
}

/// A character slot as the layouts get it.
pub fn pick_data(ctx: &AppContext, pick: &Pick) -> Value {
    let games = &ctx.games;
    let item = games
        .character_items()
        .into_iter()
        .find(|i| i.data["en_name"] == pick.character.as_str());
    let Some(item) = item else {
        return json!({"name": "", "assets": {}, "skin": 0, "variant": {}});
    };
    let mut data = item.data;
    let skins = games.skin_items(&pick.character);
    let index = pick.skin.max(0) as usize;
    if let Some(skin) = skins.get(index) {
        for key in ["name", "en_name"] {
            if skin.data[key].truthy() {
                data[key] = skin.data[key].clone();
            }
        }
        data["assets"] = skin.data["assets"].clone();
        data["skin_name"] = skin.data.get("skin_name").cloned().unwrap_or("".into());
        data["en_skin_name"] = skin.data.get("en_skin_name").cloned().unwrap_or("".into());
    } else {
        data["assets"] = json!({});
    }
    data["skin"] = (index as i64).into();
    data["variant"] = games
        .variant_items()
        .into_iter()
        .find(|v| v.data["en_name"] == pick.variant.as_str())
        .map_or(json!({}), |v| v.data);
    data
}

/// A player's fields under `path` (score.<n>.team.<t>.player.<p>, team_battle...).
pub fn export_player_at(ctx: &AppContext, path: &str, pl: &Player, losers: bool) {
    let set = |key: &str, v: Value| ctx.state.set(&format!("{path}.{key}"), v);
    for (key, value) in pl.texts() {
        set(key, value.into());
    }
    set("seed", pl.seed.into());
    set("birthday", pl.birthday.into());
    let countries = &ctx.countries;
    set("country", countries.basic_info(&pl.country).into());
    set("state", countries.state_info(&pl.country, &pl.state).into());
    let losers = if losers { " [L]" } else { "" };
    let prefix = if pl.team.is_empty() {
        String::new()
    } else {
        format!("{} | ", pl.team)
    };
    set("mergedName", format!("{prefix}{}{losers}", pl.name).into());
    set("mergedOnlyName", format!("{}{losers}", pl.name).into());
    set("id", pl.id.clone());
    set("online_avatar", pl.avatar.clone());
    set("socials", pl.socials.clone().into());
    if !pl.city.is_null() {
        set("city", pl.city.clone());
    }
    export_characters_at(ctx, path, &pl.picks, false);
    crate::media::export_player_media(ctx, &pl.name, &pl.team, path);
}

pub fn export_characters_at(ctx: &AppContext, path: &str, picks: &[Pick], mains: bool) {
    let characters: Map<String, Value> = picks
        .iter()
        .enumerate()
        .map(|(i, c)| ((i + 1).to_string(), pick_data(ctx, c)))
        .collect();
    ctx.state.unset(&format!("{path}.character"));
    ctx.state.set(&format!("{path}.character"), characters.clone());
    if mains {
        ctx.state.set(&format!("{path}.mains"), characters);
    }
}

/// Puts a player's mains in the slots, then the characters already there, each character once.
/// `mains` is {game codename: [[name, skin, variant], ...]} or one [name, skin].
pub fn merge_mains(ctx: &AppContext, picks: &mut [Pick], mains: &Value) {
    let game = ctx.games.loaded().game.clone();
    let codename = game.get("codename").map(text).unwrap_or_default();
    let current: Vec<Pick> = picks.iter().filter(|c| !c.character.is_empty()).cloned().collect();
    let parse = |m: &Value| Pick {
        character: m.get(0).map(text).unwrap_or_default(),
        skin: m.get(1).and_then(Value::as_i64).unwrap_or(0),
        variant: m.get(2).map(text).unwrap_or_default(),
    };
    let entries: Vec<Pick> = match mains {
        Value::Object(m) => {
            let base = game.get("base_game_dir").map(text).unwrap_or(codename.clone());
            m.get(&codename)
                .or(m.get(&base))
                .and_then(Value::as_array)
                .map(|l| l.iter().map(parse).collect())
                .unwrap_or_default()
        }
        Value::Array(a) if a.first().is_some_and(Value::is_string) => {
            let main = parse(mains);
            vec![current.iter().find(|c| c.character == main.character).cloned().unwrap_or(main)]
        }
        _ => vec![],
    };
    let mut unique: Vec<Pick> = vec![];
    for main in entries.into_iter().chain(current) {
        if !main.character.is_empty() && !unique.iter().any(|u| u.character == main.character) {
            unique.push(main);
        }
    }
    for (i, slot) in picks.iter_mut().enumerate() {
        *slot = unique.get(i).cloned().unwrap_or_default();
    }
}

/// Fills a player like ScoreboardPlayerWidget.SetData (without clearing): the database's entry for their
/// tag, then the provider's details and `data`. Returns the data used.
pub fn apply_player_data(
    ctx: &AppContext,
    manager: Option<&Arc<Manager>>,
    pl: &mut Player,
    data: &Value,
    from_db: bool,
    no_mains: bool,
    blocking: bool,
) -> Value {
    let mut data = data.as_object().cloned().unwrap_or_default();
    if !from_db {
        let tag = make_tag(
            data.get("prefix").and_then(Value::as_str),
            data.get("gamerTag").and_then(Value::as_str),
        );
        if let Some(saved) = ctx.db.get(&tag) {
            apply_player_data(ctx, manager, pl, &saved.clone().into(), true, no_mains, blocking);
            if ctx.settings.get_bool("general.disable_overwrite") {
                data.extend(saved);
            }
        }
    }
    if let Some(m) = manager {
        m.enrich_player(&mut data, blocking);
    }
    let d = Value::Object(data);
    fill_player(pl, &d);
    if d["mains"].truthy() && !no_mains {
        merge_mains(ctx, &mut pl.picks, &d["mains"]);
    }
    d
}

/// Fills a player's fields from a set's, the database's or a page's data.
pub fn fill_player(pl: &mut Player, d: &Value) {
    for (key, field) in [
        ("gamerTag", "name"),
        ("prefix", "team"),
        ("name", "real_name"),
        ("twitter", "twitter"),
        ("pronoun", "pronoun"),
    ] {
        if d[key].truthy() {
            *pl.text_mut(field).unwrap() = text(&d[key]);
        }
    }
    if d["custom_textbox"].truthy() {
        pl.custom_textbox = text(&d["custom_textbox"]).replace("\\n", "\n");
    }
    if d["avatar"].truthy() {
        pl.avatar = d["avatar"].clone();
    }
    if d["id"].truthy() {
        pl.id = d["id"].clone();
    }
    if d["city"].truthy() {
        pl.city = d["city"].clone();
    }
    if let Some(s) = d["socials"].as_object() {
        pl.socials
            .extend(s.iter().filter(|(_, v)| v.truthy()).map(|(k, v)| (k.clone(), v.clone())));
    }
    if d["country_code"].truthy() {
        pl.country = text(&d["country_code"]);
    }
    if d["state_code"].truthy() {
        pl.state = text(&d["state_code"]);
    }
    if let Some(seed) = d["seed"].as_i64() {
        pl.seed = seed.max(0);
    }
}

/// Saves a player to the database, keyed by their tag.
pub fn save_player(ctx: &AppContext, pl: &Player) {
    if pl.name.is_empty() {
        return;
    }
    let game = ctx.game_codename().unwrap_or_default();
    let mains: Vec<Value> = pl
        .picks
        .iter()
        .filter(|c| !c.character.is_empty())
        .map(|c| json!([c.character, c.skin, c.variant]))
        .collect();
    let mut player = json!({
        "prefix": pl.team, "gamerTag": pl.name, "name": pl.real_name, "twitter": pl.twitter, "pronoun": pl.pronoun,
        "country_code": pl.country, "state_code": pl.state, "custom_textbox": pl.custom_textbox, "socials": pl.socials,
    });
    if !game.is_empty() {
        player["mains"] = json!({ game: mains });
    }
    let old = ctx.db.get(&pl.tag()).map(|_| pl.tag());
    let mut player = player.as_object().cloned().unwrap_or_default();
    if let Some(saved) = ctx.db.get(&pl.tag()) {
        let mut merged = saved;
        if let Some(Value::Object(m)) = merged.get("mains").cloned() {
            let mut m = m;
            m.extend(player["mains"].as_object().cloned().unwrap_or_default());
            player.insert("mains".into(), m.into());
        }
        merged.extend(player);
        player = merged;
    }
    ctx.db.update_player(old.as_deref(), player);
}
