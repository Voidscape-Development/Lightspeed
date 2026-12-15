//! The Player List and Tournament Info panels.

use crate::panels::cards;
use crate::scoreboard::{PlayerCard, Rev, Seat};
use crate::ui::{self, Picker};
use gpui_kit::component::button::Button;
use gpui_kit::component::checkbox::Checkbox;
use gpui_kit::component::input::{Input, InputState};
use gpui_kit::component::label::Label;
use gpui_kit::component::select::Select;
use gpui_kit::component::{ActiveTheme, Disableable, Sizable, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::*;
use lightspeed_logic::alt_text;
use lightspeed_logic::hub::Hub;
use lightspeed_logic::info::{DATE_FIELDS, LOCATION_TYPES, NUMBER_FIELDS, TAGLINE, TEXT_FIELDS, TournamentInfo};
use lightspeed_logic::player_list::PlayerList;
use serde_json::json;
use std::sync::Arc;

const SHOW_OPTIONS: [(&str, &str); 10] = [
    ("show_date", "Date"),
    ("show_game", "Game"),
    ("show_country", "Country"),
    ("show_characters", "Characters"),
    ("show_variants", "Variants"),
    ("show_seed", "Seed"),
    ("show_twitter", "Twitter"),
    ("show_pronoun", "Pronouns"),
    ("show_bracket_link", "Bracket link"),
    ("show_commentators", "Commentators"),
];

pub struct PlayerListView {
    hub: Arc<Hub>,
    rev: Entity<Rev>,
    names: Vec<Entity<InputState>>,
    cards: Vec<Vec<Entity<PlayerCard>>>,
    /// Slots folded to their title; they start so, so a top 8 fits
    collapsed: Vec<bool>,
    results: bool,
}

impl PlayerListView {
    pub fn new(hub: Arc<Hub>, rev: Entity<Rev>, cx: &mut Context<Self>) -> Self {
        cx.observe(&rev, |_, _, cx| cx.notify()).detach();
        Self {
            hub,
            rev,
            names: vec![],
            cards: vec![],
            collapsed: vec![],
            results: false,
        }
    }

    fn results(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let settings = self.hub.ctx.settings.clone();
        let options = alt_text::load_options(&settings);
        let text = self
            .hub
            .results_text(&options, &settings.get_str("TOURNAMENT_URL").unwrap_or_default());
        let set = move |key: &'static str, value: serde_json::Value| {
            let settings = settings.clone();
            move |_: &_, _: &mut Window, cx: &mut App| {
                let mut options = alt_text::load_options(&settings);
                options.insert(key.into(), value.clone());
                settings.set(alt_text::OPTIONS_KEY, options.into());
                cx.refresh_windows();
            }
        };
        let template = options["mode"] == "template";
        let copy = text.clone();
        v_flex()
            .gap_2()
            .p_2()
            .border_1()
            .border_color(cx.theme().border)
            .rounded_md()
            .child(
                h_flex()
                    .gap_1()
                    .flex_wrap()
                    .child(
                        Checkbox::new("template")
                            .label("Templates (edit them in the web dashboard)")
                            .checked(template)
                            .on_click({
                                let f = set("mode", json!(if template { "simple" } else { "template" }));
                                move |_, w, cx| f(&(), w, cx)
                            }),
                    )
                    .children(SHOW_OPTIONS.iter().filter(|_| !template).map(|(key, label)| {
                        let on = options[*key] == true;
                        let f = set(key, json!(!on));
                        Checkbox::new(*key)
                            .label(*label)
                            .checked(on)
                            .on_click(move |_, w, cx| f(&(), w, cx))
                    })),
            )
            .child(
                div()
                    .text_sm()
                    .whitespace_normal()
                    .children(text.lines().map(|l| div().min_h(px(14.)).child(l.to_string()))),
            )
            .child(
                Button::new("copy")
                    .small()
                    .label("Copy text")
                    .on_click(move |_, _, cx| cx.write_to_clipboard(ClipboardItem::new_string(copy.clone()))),
            )
    }
}

impl Render for PlayerListView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let hub = self.hub.clone();
        let l = hub.players.lock();
        let n = l.slots.len();
        self.names.truncate(n);
        while self.names.len() < n {
            let s = self.names.len();
            let input = ui::text("Team Name", window, cx, move |this: &mut Self, v, _, _| {
                this.hub.players.lock().set_slot(s, Some(v), None)
            });
            self.names.push(input);
        }
        self.collapsed.resize(n, true);
        self.cards.resize_with(n, Vec::new);
        for s in 0..n {
            ui::sync(&self.names[s], &l.slots[s].name, window, cx);
            cards(
                &mut self.cards[s],
                l.slots[s].players.len(),
                |p| Seat::List(s, p),
                &hub,
                &self.rev,
                window,
                cx,
            );
        }
        let step = |f: fn(&mut PlayerList, i64)| {
            let hub = hub.clone();
            move |d: i64, _: &mut Window, _: &mut App| f(&mut hub.players.lock(), d)
        };
        let fold = |all: bool| {
            cx.listener(move |v: &mut Self, _, _, cx| {
                v.collapsed.iter_mut().for_each(|c| *c = all);
                cx.notify();
            })
        };
        let (h, h2) = (hub.clone(), hub.clone());
        let loading = l.loading.map(|(d, t)| format!("Loading standings… {d}/{t}"));
        v_flex()
            .gap_3()
            .p_3()
            .child(
                h_flex()
                    .gap_3()
                    .flex_wrap()
                    .child(ui::stepper(
                        "slots",
                        "Number of slots",
                        n as i64,
                        step(|l, d| l.set_slots((l.slots.len() as i64 + d).max(0) as usize)),
                    ))
                    .child(ui::stepper(
                        "players",
                        "Players per slot",
                        l.players as i64,
                        step(|l, d| l.set_players((l.players as i64 + d).max(0) as usize)),
                    ))
                    .child(ui::stepper(
                        "chars",
                        "Characters per player",
                        l.characters as i64,
                        step(|l, d| l.set_characters((l.characters as i64 + d).max(0) as usize)),
                    ))
                    .child(
                        Checkbox::new("scores")
                            .label("Show scores")
                            .checked(l.show_scores)
                            .on_click(move |on, _, _| h.players.lock().show_scores = *on),
                    ),
            )
            .child(
                h_flex()
                    .gap_1()
                    .child(
                        Button::new("collapse")
                            .small()
                            .icon(ui::icon("arrow_right"))
                            .label("Collapse all")
                            .on_click(fold(true)),
                    )
                    .child(
                        Button::new("expand")
                            .small()
                            .icon(ui::icon("arrow_down"))
                            .label("Expand all")
                            .on_click(fold(false)),
                    )
                    .child(
                        Button::new("standings")
                            .small()
                            .label(loading.clone().unwrap_or("Load tournament standings".into()))
                            .disabled(loading.is_some())
                            .on_click(move |_, _, _| {
                                h2.load_standings();
                            }),
                    )
                    .child(
                        Button::new("results")
                            .small()
                            .label("Generate Descriptive Text for Results")
                            .on_click(cx.listener(|v, _, _, cx| {
                                v.results = !v.results;
                                cx.notify();
                            })),
                    ),
            )
            .when(self.results, |c| c.child(self.results(cx)))
            .children((0..n).map(|s| {
                let slot = &l.slots[s];
                let collapsed = self.collapsed[s];
                let h = hub.clone();
                ui::group("", cx)
                    .child(
                        h_flex()
                            .gap_2()
                            .items_center()
                            .child(
                                Button::new(("fold", s))
                                    .small()
                                    .icon(ui::icon(if collapsed { "arrow_right" } else { "arrow_down" }))
                                    .on_click(cx.listener(move |v, _, _, cx| {
                                        v.collapsed[s] = !v.collapsed[s];
                                        cx.notify();
                                    })),
                            )
                            .child(Label::new(format!("{}.", s + 1)).font_weight(FontWeight::BOLD).w_6().text_right())
                            .child(div().flex_1().child(Input::new(&self.names[s]).small()))
                            .when(slot.name.is_empty() && l.placeholder(s) != "Team Name", |c| {
                                c.child(Label::new(l.placeholder(s)).text_xs().text_color(cx.theme().muted_foreground))
                            })
                            .when(l.show_scores, |c| {
                                c.child(ui::stepper(format!("score{s}"), "Score", slot.score, move |d, _, _| {
                                    let mut l = h.players.lock();
                                    let score = (l.slots[s].score + d).max(0);
                                    l.set_slot(s, None, Some(score));
                                }))
                            }),
                    )
                    .when(!collapsed, |c| {
                        c.child(
                            h_flex()
                                .gap_2()
                                .flex_wrap()
                                .children(self.cards[s].iter().map(|card| div().w(px(420.)).child(card.clone()))),
                        )
                    })
            }))
    }
}

pub struct InfoView {
    hub: Arc<Hub>,
    inputs: Vec<(&'static str, Entity<InputState>)>,
    location: Picker,
    message: String,
    /// The layouts' logo as it is on disk, and when it was last changed
    logo: Option<(std::time::SystemTime, Arc<Image>)>,
}

fn label(key: &str) -> &'static str {
    match key {
        "tournamentName" => "Tournament Name",
        "eventName" => "Event Name",
        "address" => "Location",
        "cityState" => "City, State",
        "shortLink" => "Short Link",
        "timezone" => "Time Zone",
        "hashtag" => "Hashtag",
        "discord" => "Discord",
        "startAt" => "Start (yyyy-mm-dd)",
        "endAt" => "End (yyyy-mm-dd)",
        "numEntrants" => "Entrants",
        "numAttendees" => "Attendees",
        "locationType" => "In person or online",
        _ => "Tagline",
    }
}

impl InfoView {
    pub fn new(hub: Arc<Hub>, rev: &Entity<Rev>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        cx.observe(rev, |_, _, cx| cx.notify()).detach();
        let keys = [TAGLINE].into_iter().chain(TEXT_FIELDS).chain(DATE_FIELDS).chain(NUMBER_FIELDS);
        let inputs = keys
            .map(|key| {
                let input = ui::text(label(key), window, cx, move |this: &mut Self, v, _, _| {
                    // A date or number is taken once it's one
                    this.hub.info.lock().set(key, &v.into());
                });
                (key, input)
            })
            .collect();
        let location = ui::picker(
            LOCATION_TYPES.iter().map(|l| l.1.into()).collect(),
            window,
            cx,
            |this: &mut Self, picked, _, _| {
                let value = LOCATION_TYPES.iter().find(|l| l.1 == picked.as_ref()).map_or("", |l| l.0);
                this.hub.info.lock().set("locationType", &value.into());
            },
        );
        Self {
            hub,
            inputs,
            location,
            message: String::new(),
            logo: None,
        }
    }

    /// Changes the logo off the window's thread, then says how it went.
    fn logo(&self, cx: &mut Context<Self>, f: impl FnOnce(&Hub) -> Result<(), String> + Send + 'static) {
        let hub = self.hub.clone();
        let task = cx.background_executor().spawn(async move { f(&hub) });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |v, cx| {
                v.message = result.map_or_else(
                    |e| format!("The icon couldn't be changed: {e}"),
                    |_| "The icon is now in layout/logo.png".into(),
                );
                cx.notify();
            })
        })
        .detach();
    }

    /// A field's name over its control, and how to get back what the tournament had.
    fn field(&self, key: &'static str, info: &TournamentInfo, cx: &App) -> AnyElement {
        let hub = self.hub.clone();
        let loaded = info.loaded.get(key).map(lightspeed_core::json::py_str).unwrap_or_default();
        let control = match self.inputs.iter().find(|i| i.0 == key) {
            Some((_, input)) => Input::new(input).small().into_any_element(),
            None => Select::new(&self.location).small().placeholder("Not set").into_any_element(),
        };
        let name = Label::new(label(key))
            .text_sm()
            .font_weight(FontWeight::BOLD)
            .text_color(cx.theme().muted_foreground);
        v_flex()
            .flex_1()
            .gap_1()
            .child(h_flex().gap_2().h_6().child(name).when(info.is_edited(key), |c| {
                c.child(Label::new("Edited").text_xs().text_color(cx.theme().warning)).child(
                    Button::new(key)
                        .xsmall()
                        .label(format!("Back to {loaded}"))
                        .on_click(move |_, _, _| hub.info.lock().revert(&[key])),
                )
            }))
            .child(control)
            .into_any_element()
    }
}

impl Render for InfoView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let hub = self.hub.clone();
        // The logo is read again when its file changes
        let path = lightspeed_logic::info::logo_path(&hub.ctx);
        let changed = std::fs::metadata(&path).and_then(|m| m.modified()).ok();
        if changed != self.logo.as_ref().map(|l| l.0) {
            let image = std::fs::read(&path)
                .ok()
                .map(|bytes| Arc::new(Image::from_bytes(ImageFormat::Png, bytes)));
            self.logo = changed.zip(image);
        }
        let info = hub.info.lock();
        for (key, input) in &self.inputs {
            ui::sync(input, &info.get(key), window, cx);
        }
        let location = LOCATION_TYPES.iter().find(|l| l.0 == info.get("locationType")).map_or("", |l| l.1);
        ui::sync_pick(&self.location, if location == "Not set" { "" } else { location }, window, cx);
        let loaded = hub.manager.as_ref().is_some_and(|m| m.provider().is_some());
        let edited = info.edited_count();
        let banner = info.banner();
        let muted = cx.theme().muted_foreground;
        let (h1, h2, h3, h4) = (hub.clone(), hub.clone(), hub.clone(), hub.clone());
        let f = |key| self.field(key, &info, cx);
        let row = |a: AnyElement, b: AnyElement| h_flex().gap_4().items_start().child(a).child(b);
        let (title, note) = match (loaded, edited) {
            (false, _) => (
                "No tournament loaded".to_string(),
                "Fill these in by hand, or load a tournament to fill them in.",
            ),
            (true, 0) => ("From the tournament".to_string(), "What the layouts show about the event."),
            (true, n) => (
                format!("{n} changed since the tournament loaded"),
                "Edited fields stay as they are when it updates.",
            ),
        };
        v_flex()
            .gap_3()
            .p_3()
            .child(
                h_flex()
                    .gap_2()
                    .child(div().size_2().rounded_full().bg(if loaded {
                        rgb(crate::theme::STATUS_OK).into()
                    } else {
                        muted.opacity(0.5)
                    }))
                    .child(
                        v_flex()
                            .flex_1()
                            .child(Label::new(title).text_sm().font_weight(FontWeight::BOLD))
                            .child(Label::new(note).text_sm()),
                    )
                    .child(
                        Button::new("clear")
                            .small()
                            .label("Clear all")
                            .on_click(move |_, _, _| h2.info.lock().clear()),
                    )
                    .child(
                        Button::new("load")
                            .small()
                            .icon(ui::icon("refresh"))
                            .label("Load from tournament")
                            .disabled(!loaded)
                            .on_click(move |_, _, _| {
                                if let Some(m) = &h1.manager {
                                    m.get_tournament_data(false);
                                }
                            }),
                    ),
            )
            .child(
                ui::card("Identity", "", cx)
                    .child(
                        h_flex()
                            .gap_4()
                            .items_start()
                            .child(
                                div()
                                    .size(px(112.))
                                    .flex_none()
                                    .p_2()
                                    .rounded(cx.theme().radius + px(2.))
                                    .bg(cx.theme().muted)
                                    .border_1()
                                    .border_color(cx.theme().border)
                                    .children(self.logo.clone().map(|l| img(l.1).size_full().object_fit(ObjectFit::Contain))),
                            )
                            .child(v_flex().flex_1().gap_2().child(f("tournamentName")).child(f("eventName"))),
                    )
                    .child(f(TAGLINE))
                    .child(
                        h_flex()
                            .gap_1()
                            .items_center()
                            .child(Label::new("Icon").text_sm().font_weight(FontWeight::BOLD).text_color(muted).mr_2())
                            .child(
                                Button::new("icon-file")
                                    .small()
                                    .label("Load local file")
                                    .on_click(cx.listener(|v, _, _, cx| {
                                        let paths = cx.prompt_for_paths(PathPromptOptions {
                                            files: true,
                                            directories: false,
                                            multiple: false,
                                            prompt: None,
                                        });
                                        let hub = v.hub.clone();
                                        cx.spawn(async move |this, cx| {
                                            let Ok(Ok(Some(paths))) = paths.await else { return };
                                            let Some(path) = paths.into_iter().next() else { return };
                                            let result = std::fs::read(&path)
                                                .map_err(|e| e.to_string())
                                                .and_then(|b| lightspeed_logic::info::save_logo(&hub.ctx, &b));
                                            let _ = this.update(cx, |v, cx| {
                                                v.message = result.map_or_else(
                                                    |e| format!("The icon couldn't be changed: {e}"),
                                                    |_| "The icon is now in layout/logo.png".into(),
                                                );
                                                cx.notify();
                                            });
                                        })
                                        .detach();
                                    })),
                            )
                            .child(
                                Button::new("icon-dl")
                                    .small()
                                    .label("Download from start.gg")
                                    .disabled(!loaded)
                                    .on_click(cx.listener(|v, _, _, cx| {
                                        v.logo(cx, |hub| {
                                            let url = hub
                                                .manager
                                                .as_ref()
                                                .and_then(|m| m.provider()?.get_icon_url())
                                                .ok_or("the tournament has no icon")?;
                                            lightspeed_logic::info::download_logo(&hub.ctx, &url)
                                        })
                                    })),
                            )
                            .child(
                                Button::new("icon-default")
                                    .small()
                                    .label("Default icon")
                                    .on_click(cx.listener(|v, _, _, cx| v.logo(cx, |hub| lightspeed_logic::info::default_logo(&hub.ctx)))),
                            )
                            .child(Label::new(self.message.clone()).text_xs().text_color(cx.theme().muted_foreground)),
                    ),
            )
            .child(
                ui::card("Details", "", cx)
                    .child(row(f("startAt"), f("endAt")))
                    .child(row(f("address"), f("cityState")))
                    .child(row(f("locationType"), f("timezone")))
                    .child(row(f("numEntrants"), f("numAttendees")))
                    .child(f("shortLink")),
            )
            .child(ui::card("Social", "", cx).child(row(f("hashtag"), f("discord"))))
            .child(
                ui::card("Banner", "from the tournament, for layouts that show one", cx).child(
                    h_flex()
                        .gap_2()
                        .items_center()
                        .child(
                            Label::new(if banner.is_empty() { "No banner".into() } else { banner.clone() })
                                .text_sm()
                                .flex_1(),
                        )
                        .when(!banner.is_empty(), |c| {
                            c.child(
                                Button::new("no-banner")
                                    .small()
                                    .label("Remove")
                                    .on_click(move |_, _, _| h3.info.lock().set_banner("")),
                            )
                        })
                        .when(info.banner_removed(), |c| {
                            c.child(
                                Button::new("banner-back")
                                    .small()
                                    .label("Restore")
                                    .on_click(move |_, _, _| h4.info.lock().revert(&["banner"])),
                            )
                        }),
                ),
            )
    }
}
