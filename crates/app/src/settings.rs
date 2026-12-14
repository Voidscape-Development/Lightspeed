//! The Settings and Player database pages (HyperDrive's SettingsWindow and PlayerDBWindow). Settings
//! are saved as they change, under HyperDrive's keys.

use crate::ui;
use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::label::Label;
use gpui_kit::component::scroll::ScrollableElement;
use gpui_kit::component::switch::Switch;
use gpui_kit::component::{ActiveTheme, Sizable, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::*;
use lightspeed_core::json::py_str;
use lightspeed_logic::hub::Hub;
use serde_json::{Map, Value};
use std::sync::Arc;

#[derive(Clone, Copy)]
enum Kind {
    /// Its default, and whether it's stored as "disable X" but shown as "X"
    Toggle(bool, bool),
    /// Default, minimum, maximum
    Number(i64, i64, i64),
    Text(&'static str),
    Secret,
}

use Kind::*;

type Row = (&'static str, Kind, &'static str, &'static str);

const PAGES: [(&str, &str, &[Row]); 8] = [
    (
        "General",
        "Tournament data and how often HyperDrive gets it.",
        &[
            (
                "general.profanity_filter",
                Toggle(true, false),
                "Profanity filter",
                "Masks offensive words in the tags, sponsors, names and handles of players loaded from a tournament",
            ),
            (
                "general.completed_sets_pull_interval",
                Number(60, 30, 99999),
                "Pull completed sets every (s)",
                "While Auto pull is on",
            ),
            (
                "general.bracket_auto_update_interval",
                Number(30, 15, 99999),
                "Update the bracket every (s)",
                "While the bracket's Auto update is on",
            ),
        ],
    ),
    (
        "Web pages & PIN",
        "HyperDrive's web pages, for your phone or a second screen: the remote scoreboard, the dashboard and the players' pages.",
        &[
            (
                "general.webserver_port",
                Number(5500, 1, 65535),
                "Web server port",
                "The pages are at http://<this computer>:<port>. Takes effect on restart.",
            ),
            (
                "general.dashboard_pin",
                Secret,
                "Web dashboard PIN",
                "Each browser asks for it once. Empty: no PIN. The players' pages never ask.",
            ),
        ],
    ),
    (
        "Scoreboard",
        "How sets load onto the scoreboards and stay up to date while they're played.",
        &[
            (
                "general.disable_autoupdate",
                Toggle(false, true),
                "Update the loaded set automatically",
                "Games, characters and stages from start.gg while the set is played",
            ),
            (
                "general.scoreboard_auto_update_interval",
                Number(5, 3, 99999),
                "Check every (s)",
                "",
            ),
            (
                "general.disable_scoreupdate",
                Toggle(false, true),
                "Update the score automatically",
                "Off: the score only changes when you or the stage striking app change it",
            ),
            (
                "general.startgg_default_best_of",
                Number(0, 0, 99),
                "Default best-of for start.gg sets",
                "For sets start.gg doesn't give one, like offline events' sets. 0: leave it as it is",
            ),
            (
                "general.force_no_mains_on_new_set_loads",
                Toggle(false, true),
                "Fill in characters when a set loads",
                "From the players' mains and the set's games. Off: the characters picked stay",
            ),
            (
                "general.tracking_next_set_delay",
                Number(5, 0, 99999),
                "Wait before loading a tracked stream's next set (s)",
                "Holds it while the current set isn't over. 0 loads it at once.",
            ),
            (
                "general.control_score_from_stage_strike",
                Toggle(true, false),
                "Players can change the score",
                "From the stage striking app",
            ),
            (
                "general.stage_strike_ask_characters",
                Toggle(true, false),
                "The stage striking app asks for characters",
                "",
            ),
            (
                "general.local_player_data",
                Toggle(false, false),
                "Use the player database's details over start.gg's",
                "",
            ),
            (
                "general.disable_overwrite",
                Toggle(false, false),
                "Keep values already in the player database",
                "",
            ),
            ("general.team_1_default_color", Text("#fe3636"), "Team 1's color", ""),
            ("general.team_2_default_color", Text("#2e89ff"), "Team 2's color", ""),
        ],
    ),
    (
        "Crew battles",
        "What a new crew or team battle starts with.",
        &[
            (
                "general.team_battle_default_stocks",
                Number(3, 1, 99999),
                "Starting stocks per player",
                "Stock Pool battles",
            ),
            (
                "general.team_battle_default_first_to",
                Number(2, 1, 99999),
                "Games to win a matchup",
                "First To battles",
            ),
        ],
    ),
    (
        "API keys",
        "Keys are saved as plain text in user_data/settings.json.",
        &[(
            "api_keys.startgg",
            Secret,
            "start.gg token",
            "For reporting sets, calling them and assigning streams. Create one at start.gg > Developer Settings, with an account that's an admin of the tournament.",
        )],
    ),
    (
        "start.gg reporting",
        "Reporting sets to start.gg from the scoreboard's games. Needs the start.gg token of API keys.",
        &[
            (
                "startgg_reporting.live_updates",
                Toggle(true, false),
                "Send each game to start.gg as it's played",
                "Lets viewers follow the set on start.gg. Off: games are sent when the set is reported.",
            ),
            (
                "startgg_reporting.mark_in_progress",
                Toggle(true, false),
                "Mark sets as in progress when they're loaded on a scoreboard",
                "",
            ),
            (
                "startgg_reporting.confirm_report",
                Toggle(true, false),
                "Ask before reporting a set",
                "",
            ),
        ],
    ),
    (
        "Web reporting",
        "Players report their sets' results from /report, for an admin to approve.",
        &[
            (
                "web_reporting.stations_enabled",
                Toggle(true, false),
                "Accept results from player reporting stations",
                "Players' results wait on the Approval page until an admin approves them.",
            ),
            (
                "web_reporting.station_pin",
                Secret,
                "Reporting station PIN",
                "Asked once by each reporting station. Empty: no PIN. The admin pages use the web dashboard PIN.",
            ),
            (
                "web_reporting.refresh_interval",
                Number(30, 10, 99999),
                "Get the sets from start.gg every (s)",
                "While a reporting page is open",
            ),
        ],
    ),
    (
        "Data & file export",
        "The data HyperDrive sends to the layouts and writes to files.",
        &[
            (
                "general.custom_player_export",
                Toggle(true, false),
                "Send custom player data to the layouts",
                "The files in user_data/custom_player_export, in a folder named after a player's tag.",
            ),
            (
                "general.disable_export",
                Toggle(false, true),
                "Write the layouts' data to the out folder",
                "For other software that reads HyperDrive's files. The layouts don't need it.",
            ),
            (
                "general.statemanager_logging",
                Toggle(false, false),
                "Log every change of the layouts' data",
                "For troubleshooting. Makes the log much longer.",
            ),
        ],
    ),
];

fn rows() -> impl Iterator<Item = &'static Row> {
    PAGES.iter().flat_map(|p| p.2.iter())
}

pub struct SettingsView {
    hub: Arc<Hub>,
    page: usize,
    inputs: Vec<(&'static str, Entity<InputState>)>,
}

impl SettingsView {
    pub fn new(hub: Arc<Hub>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let inputs = rows()
            .filter(|r| !matches!(r.1, Toggle(..)))
            .map(|&(key, kind, ..)| {
                let input = cx.new(|cx| InputState::new(window, cx).masked(matches!(kind, Secret)));
                cx.subscribe_in(&input, window, move |this: &mut Self, input, e: &InputEvent, _, cx| {
                    if !matches!(e, InputEvent::Change) {
                        return;
                    }
                    let (s, v) = (&this.hub.ctx.settings, input.read(cx).value().trim().to_string());
                    match kind {
                        Number(_, min, max) => {
                            if let Ok(n) = v.parse::<i64>() {
                                s.set(key, n.clamp(min, max).into())
                            }
                        }
                        _ => s.set(key, v.into()),
                    }
                })
                .detach();
                (key, input)
            })
            .collect();
        Self { hub, page: 0, inputs }
    }

    fn value(&self, key: &str, kind: Kind) -> String {
        let s = &self.hub.ctx.settings;
        match (s.get(key), kind) {
            (Some(v), _) if !v.is_null() => py_str(&v),
            (_, Number(d, ..)) => d.to_string(),
            (_, Text(d)) => d.into(),
            _ => String::new(),
        }
    }
}

impl Render for SettingsView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let (title, about, rows) = PAGES[self.page];
        for &(key, kind, ..) in rows {
            if let Some((_, input)) = self.inputs.iter().find(|i| i.0 == key) {
                ui::sync(input, &self.value(key, kind), window, cx);
            }
        }
        let theme = cx.theme().clone();
        let muted = theme.muted_foreground;
        h_flex()
            .size_full()
            .items_start()
            .child(
                v_flex()
                    .w(px(240.))
                    .h_full()
                    .p_2()
                    .gap_1()
                    .bg(theme.popover)
                    .border_r_1()
                    .border_color(theme.border)
                    .children(PAGES.iter().enumerate().map(|(i, p)| {
                        div()
                            .id(("page", i))
                            .px_2()
                            .py_1()
                            .rounded(theme.radius)
                            .text_sm()
                            .hover(|s| s.bg(theme.muted))
                            .when(i == self.page, |d| d.bg(theme.accent).text_color(theme.link))
                            .child(p.0)
                            .on_click(cx.listener(move |v, _, _, cx| {
                                v.page = i;
                                cx.notify();
                            }))
                    })),
            )
            .child(
                v_flex()
                    .id("settings-rows")
                    .flex_1()
                    .h_full()
                    .p_6()
                    .gap_1()
                    .overflow_y_scrollbar()
                    .child(Label::new(title).text_xl().font_weight(FontWeight::BOLD))
                    .child(Label::new(about).text_sm().mb_3())
                    .child(
                        ui::card("", "", cx)
                            .max_w(px(800.))
                            .gap_3()
                            .children(rows.iter().map(|&(key, kind, name, help)| {
                                let control = match kind {
                                    Toggle(default, invert) => {
                                        let s = self.hub.ctx.settings.clone();
                                        let on = s.get(key).and_then(|v| v.as_bool()).unwrap_or(default) != invert;
                                        Switch::new(key)
                                            .checked(on)
                                            .on_click(move |on, _, _| s.set(key, (*on != invert).into()))
                                            .into_any_element()
                                    }
                                    _ => {
                                        let input = &self.inputs.iter().find(|i| i.0 == key).unwrap().1;
                                        let input = Input::new(input).small();
                                        div()
                                            .w(px(260.))
                                            .child(if matches!(kind, Secret) { input.mask_toggle() } else { input })
                                            .into_any_element()
                                    }
                                };
                                h_flex()
                                    .gap_3()
                                    .items_center()
                                    .child(
                                        v_flex()
                                            .flex_1()
                                            .child(Label::new(name).text_sm().font_weight(FontWeight::BOLD))
                                            .when(!help.is_empty(), |c| c.child(Label::new(help).text_sm().text_color(muted))),
                                    )
                                    .child(control)
                            })),
                    ),
            )
    }
}

/// The player database's text fields: (key, placeholder)
const PLAYER_FIELDS: [(&str, &str); 8] = [
    ("prefix", "Sponsor"),
    ("gamerTag", "Tag"),
    ("name", "Name"),
    ("twitter", "Twitter"),
    ("pronoun", "Pronouns"),
    ("country_code", "Country code"),
    ("state_code", "State code"),
    ("custom_textbox", "Custom"),
];

pub struct PlayerDbView {
    hub: Arc<Hub>,
    search: Entity<InputState>,
    fields: Vec<(&'static str, Entity<InputState>)>,
    /// The player being edited: their tag, None for a new one
    editing: Option<Option<String>>,
    message: String,
}

impl PlayerDbView {
    pub fn new(hub: Arc<Hub>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let search = ui::text("Search players", window, cx, |_: &mut Self, _, _, cx| cx.notify());
        let fields = PLAYER_FIELDS
            .iter()
            .map(|&(key, label)| (key, ui::text(label, window, cx, |_: &mut Self, _, _, _| {})))
            .collect();
        // Redraw as the database changes (a tournament's players come in)
        let mut changes = hub.ctx.db.subscribe();
        cx.spawn(async move |this, cx| {
            while changes.recv().await.is_ok() {
                if this.update(cx, |_, cx| cx.notify()).is_err() {
                    break;
                }
            }
        })
        .detach();
        Self {
            hub,
            search,
            fields,
            editing: None,
            message: String::new(),
        }
    }

    fn open(&mut self, tag: Option<String>, window: &mut Window, cx: &mut Context<Self>) {
        let player = tag.as_deref().and_then(|t| self.hub.ctx.db.get(t)).unwrap_or_default();
        for (key, input) in &self.fields {
            let value = player.get(*key).map(py_str).unwrap_or_default();
            input.update(cx, |s, cx| s.set_value(value, window, cx));
        }
        self.editing = Some(tag);
        cx.notify();
    }

    fn save(&mut self, cx: &mut Context<Self>) {
        let Some(old) = self.editing.clone() else { return };
        let db = &self.hub.ctx.db;
        let mut player: Map<String, Value> = old.as_deref().and_then(|t| db.get(t)).unwrap_or_default();
        for (key, input) in &self.fields {
            player.insert((*key).into(), input.read(cx).value().trim().to_string().into());
        }
        if player["gamerTag"].as_str().is_none_or(str::is_empty) {
            self.message = "A player needs a tag".into();
            return;
        }
        let tag = db.update_player(old.as_deref(), player);
        self.message = "Saved".into();
        self.editing = Some(tag.or(old));
    }

    fn file(&mut self, export: bool, cx: &mut Context<Self>) {
        let db = self.hub.ctx.db.clone();
        let paths = cx.prompt_for_paths(PathPromptOptions {
            files: !export,
            directories: export,
            multiple: false,
            prompt: None,
        });
        cx.spawn(async move |this, cx| {
            let Ok(Ok(Some(paths))) = paths.await else { return };
            let Some(path) = paths.into_iter().next() else { return };
            let message = if export {
                let path = path.join("players.json");
                db.export_json(&path)
                    .map_or_else(|e| format!("Couldn't export: {e}"), |_| format!("Exported to {}", path.display()))
            } else {
                db.import_json(&path)
                    .map_or_else(|e| format!("Couldn't import: {e}"), |n| format!("Imported {n} players"))
            };
            let _ = this.update(cx, |v, cx| {
                v.message = message;
                cx.notify();
            });
        })
        .detach();
    }
}

impl Render for PlayerDbView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let query = self.search.read(cx).value().to_lowercase();
        let players = self.hub.ctx.db.snapshot();
        let total = players.len();
        let found: Vec<String> = players
            .keys()
            .filter(|t| t.to_lowercase().contains(&query))
            .take(200)
            .cloned()
            .collect();
        let editing = self.editing.clone();
        h_flex()
            .size_full()
            .items_start()
            .child(
                v_flex()
                    .id("players")
                    .w(px(320.))
                    .h_full()
                    .p_2()
                    .gap_1()
                    .overflow_y_scrollbar()
                    .child(Input::new(&self.search).small())
                    .child(
                        Label::new(format!("{total} players"))
                            .text_xs()
                            .text_color(cx.theme().muted_foreground),
                    )
                    .children(found.into_iter().enumerate().map(|(i, tag)| {
                        let selected = editing.as_ref().is_some_and(|e| e.as_deref() == Some(tag.as_str()));
                        Button::new(("player", i))
                            .small()
                            .when(!selected, |b| b.ghost())
                            .label(tag.clone())
                            .on_click(cx.listener(move |v, _, w, cx| v.open(Some(tag.clone()), w, cx)))
                    })),
            )
            .child(
                v_flex()
                    .flex_1()
                    .p_3()
                    .gap_2()
                    .child(
                        h_flex()
                            .gap_1()
                            .child(
                                Button::new("new")
                                    .small()
                                    .label("New player")
                                    .on_click(cx.listener(|v, _, w, cx| v.open(None, w, cx))),
                            )
                            .child(
                                Button::new("import")
                                    .small()
                                    .label("Import JSON")
                                    .on_click(cx.listener(|v, _, _, cx| v.file(false, cx))),
                            )
                            .child(
                                Button::new("export")
                                    .small()
                                    .label("Export JSON")
                                    .on_click(cx.listener(|v, _, _, cx| v.file(true, cx))),
                            )
                            .child(Label::new(self.message.clone()).text_xs().text_color(cx.theme().muted_foreground)),
                    )
                    .when_some(editing, |c, tag| {
                        c.child(Label::new(tag.clone().unwrap_or("New player".into())).text_lg())
                            .children(self.fields.iter().map(|(key, input)| {
                                let label = PLAYER_FIELDS.iter().find(|f| f.0 == *key).map_or("", |f| f.1);
                                h_flex()
                                    .gap_2()
                                    .items_center()
                                    .child(Label::new(label).text_sm().w(px(120.)))
                                    .child(div().flex_1().child(Input::new(input).small()))
                            }))
                            .child(
                                h_flex()
                                    .gap_1()
                                    .child(
                                        Button::new("save")
                                            .small()
                                            .label("Save")
                                            .on_click(cx.listener(|v, _, _, cx| v.save(cx))),
                                    )
                                    .when_some(tag, |c, tag| {
                                        c.child(
                                            Button::new("delete")
                                                .small()
                                                .label("Delete")
                                                .on_click(cx.listener(move |v, _, _, cx| {
                                                    v.hub.ctx.db.delete_players(&[tag.as_str()]);
                                                    v.editing = None;
                                                    v.message = format!("Deleted {tag}");
                                                    cx.notify();
                                                })),
                                        )
                                    }),
                            )
                    }),
            )
    }
}
