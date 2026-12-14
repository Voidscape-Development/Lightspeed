//! The Crew/Team Battle, Commentary and Display Controls panels.

use crate::scoreboard::{PlayerCard, Rev, Seat};
use crate::ui::{self, Picker};
use gpui_kit::component::button::Button;
use gpui_kit::component::checkbox::Checkbox;
use gpui_kit::component::input::{Input, InputState};
use gpui_kit::component::label::Label;
use gpui_kit::component::select::Select;
use gpui_kit::component::{ActiveTheme, Sizable, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::*;
use lightspeed_logic::battle::{Mode, TeamBattle};
use lightspeed_logic::hub::Hub;
use std::sync::Arc;

const MODES: [(&str, Mode, bool); 4] = [
    ("Stock Pool", Mode::StockPool, false),
    ("First To", Mode::FirstTo, false),
    ("Stock Pool, limited plays", Mode::StockPool, true),
    ("First To, limited plays", Mode::FirstTo, true),
];

/// Keeps one player card per seat.
pub fn cards(
    cards: &mut Vec<Entity<PlayerCard>>,
    n: usize,
    seat: impl Fn(usize) -> Seat,
    hub: &Arc<Hub>,
    rev: &Entity<Rev>,
    window: &mut Window,
    cx: &mut App,
) {
    cards.truncate(n);
    while cards.len() < n {
        let seat = seat(cards.len());
        cards.push(cx.new(|cx| PlayerCard::new(hub.clone(), seat, rev, window, cx)));
    }
}

fn button(id: impl Into<ElementId>, label: &str, hub: &Arc<Hub>, f: impl Fn(&Hub) + 'static) -> Button {
    let hub = hub.clone();
    Button::new(id).small().label(label.to_string()).on_click(move |_, _, _| f(&hub))
}

fn battle(f: impl Fn(&mut TeamBattle) + 'static) -> impl Fn(&Hub) + 'static {
    move |h: &Hub| f(&mut h.battle.lock())
}

pub struct BattleView {
    hub: Arc<Hub>,
    rev: Entity<Rev>,
    mode: Picker,
    /// Each team's name, short name and color
    team: [[Entity<InputState>; 3]; 2],
    cards: [Vec<Entity<PlayerCard>>; 2],
}

impl BattleView {
    pub fn new(hub: Arc<Hub>, rev: Entity<Rev>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        cx.observe(&rev, |_, _, cx| cx.notify()).detach();
        let mode = ui::picker(
            MODES.iter().map(|m| m.0.into()).collect(),
            window,
            cx,
            |this: &mut Self, label, _, _| {
                if let Some((_, mode, limited)) = MODES.iter().find(|m| m.0 == label.as_ref()) {
                    this.hub.battle.lock().switch_mode(*mode, *limited);
                }
            },
        );
        let team = [0, 1].map(|t| {
            [("Team name", 0), ("Short name", 1), ("#rrggbb", 2)].map(|(placeholder, field)| {
                ui::text(placeholder, window, cx, move |this: &mut Self, v, _, _| {
                    if field < 2 || (v.len() == 7 && v.starts_with('#')) {
                        this.hub
                            .battle
                            .lock()
                            .edit_team(t, |tm| *[&mut tm.name, &mut tm.short_name, &mut tm.color][field] = v);
                    }
                })
            })
        });
        Self {
            hub,
            rev,
            mode,
            team,
            cards: Default::default(),
        }
    }

    fn team(&self, t: usize, b: &TeamBattle, cx: &mut Context<Self>) -> impl IntoElement {
        let hub = &self.hub;
        let label = if b.mode == Mode::StockPool { "Take stock" } else { "Win game" };
        v_flex()
            .flex_1()
            .gap_2()
            .child(
                h_flex()
                    .gap_1()
                    .child(
                        div()
                            .size_7()
                            .flex_none()
                            .rounded(cx.theme().radius)
                            .bg(rgb(crate::theme::hex(&b.teams[t].color).unwrap_or([0xfe3636, 0x2e89ff][t]))),
                    )
                    .child(div().flex_1().child(Input::new(&self.team[t][0]).small()))
                    .child(div().w(px(80.)).child(Input::new(&self.team[t][1]).small()))
                    .child(div().w(px(90.)).child(Input::new(&self.team[t][2]).small())),
            )
            .child(
                h_flex()
                    .gap_1()
                    .items_center()
                    .child(button(("up", t), label, hub, battle(move |b| b.team_scored(t))))
                    .child(button(("down", t), "Undo", hub, battle(move |b| b.undo_team_scored(t))))
                    .child(button(
                        ("next", t),
                        "Next player",
                        hub,
                        battle(move |b| {
                            b.next_active(t);
                        }),
                    ))
                    .child(
                        Label::new(format!("Stocks left {} · plays left {}", b.stocks_left(t), b.plays_left(t)))
                            .text_xs()
                            .text_color(cx.theme().muted_foreground),
                    ),
            )
            .children(self.cards[t].iter().enumerate().map(|(p, card)| {
                let pl = &b.teams[t].players[p];
                let id = t * 100 + p;
                let h = hub.clone();
                v_flex()
                    .gap_1()
                    .child(
                        h_flex()
                            .gap_1()
                            .items_center()
                            .child(Label::new(b.status((t, p)).replace('_', " ").to_uppercase()).text_xs().w(px(64.)))
                            .child(ui::stepper(format!("spin-{id}"), "", pl.spinner, move |d, _, _| {
                                let mut b = h.battle.lock();
                                let s = b.teams[t].players[p].spinner;
                                b.set_spinner((t, p), s + d);
                            }))
                            .child(button(("play", id), "Play", hub, battle(move |b| b.set_active_player(t, p))))
                            .child(button(("mvup", id), "↑", hub, battle(move |b| b.move_player((t, p), -1))))
                            .child(button(("mvdn", id), "↓", hub, battle(move |b| b.move_player((t, p), 1)))),
                    )
                    .child(card.clone())
            }))
    }
}

impl Render for BattleView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let hub = self.hub.clone();
        let b = hub.battle.lock();
        let mode = MODES.iter().find(|m| m.1 == b.mode && m.2 == b.limited).map_or("", |m| m.0);
        ui::sync_pick(&self.mode, mode, window, cx);
        for t in 0..2 {
            let tm = &b.teams[t];
            for (input, value) in self.team[t].iter().zip([&tm.name, &tm.short_name, &tm.color]) {
                ui::sync(input, value, window, cx);
            }
            cards(
                &mut self.cards[t],
                tm.players.len(),
                |p| Seat::Battle(t, p),
                &self.hub,
                &self.rev,
                window,
                cx,
            );
        }
        let step = |f: fn(&mut TeamBattle, i64)| {
            let hub = hub.clone();
            move |d: i64, _: &mut Window, _: &mut App| f(&mut hub.battle.lock(), d)
        };
        let (auto, first) = (hub.clone(), hub.clone());
        v_flex()
            .gap_3()
            .p_3()
            .child(
                h_flex()
                    .gap_3()
                    .items_center()
                    .flex_wrap()
                    .child(div().w(px(220.)).child(Select::new(&self.mode).small()))
                    .child(ui::stepper(
                        "value",
                        if b.mode == Mode::StockPool { "Stocks" } else { "First to" },
                        b.value,
                        step(|b, d| b.set_battle_value(b.value + d)),
                    ))
                    .child(ui::stepper(
                        "players",
                        "Players",
                        b.teams[0].players.len() as i64,
                        step(|b, d| b.set_players((b.teams[0].players.len() as i64 + d).max(1) as usize)),
                    ))
                    .child(ui::stepper(
                        "chars",
                        "Characters",
                        b.characters as i64,
                        step(|b, d| b.set_characters((b.characters as i64 + d).max(1) as usize)),
                    ))
                    .when(b.limited, |row| {
                        row.child(ui::stepper(
                            "plays",
                            "Plays",
                            b.plays() as i64,
                            step(|b, d| b.set_plays((b.plays() as i64 + d).max(1) as usize)),
                        ))
                    }),
            )
            .child(
                h_flex()
                    .gap_3()
                    .items_center()
                    .child(
                        Checkbox::new("auto")
                            .label("Auto advance")
                            .checked(b.auto_advance)
                            .on_click(move |on, _, _| auto.battle.lock().set_auto_advance(*on)),
                    )
                    .when(b.limited, |row| {
                        row.child(
                            Checkbox::new("first")
                                .label("First player starts")
                                .checked(b.first_starts)
                                .on_click(move |on, _, _| first.battle.lock().set_first_starts(*on)),
                        )
                    })
                    .child(div().flex_1())
                    .child(button("reset-stocks", "Reset stocks", &hub, battle(|b| b.reset_all_stocks())))
                    .child(button("reset-all", "Reset everything", &hub, battle(|b| b.reset_everything()))),
            )
            .child(
                h_flex()
                    .gap_3()
                    .items_start()
                    .child(self.team(0, &b, cx))
                    .child(self.team(1, &b, cx)),
            )
    }
}

pub struct CommsView {
    hub: Arc<Hub>,
    rev: Entity<Rev>,
    cards: Vec<Entity<PlayerCard>>,
}

impl CommsView {
    pub fn new(hub: Arc<Hub>, rev: Entity<Rev>, cx: &mut Context<Self>) -> Self {
        cx.observe(&rev, |_, _, cx| cx.notify()).detach();
        Self { hub, rev, cards: vec![] }
    }
}

impl Render for CommsView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let hub = self.hub.clone();
        let (count, characters) = {
            let c = hub.comms.lock();
            (c.players.len(), c.characters)
        };
        cards(&mut self.cards, count, Seat::Comm, &self.hub, &self.rev, window, cx);
        let step = |f: fn(&mut lightspeed_logic::comms::Commentary, i64)| {
            let hub = hub.clone();
            move |d: i64, _: &mut Window, _: &mut App| f(&mut hub.comms.lock(), d)
        };
        v_flex()
            .gap_3()
            .p_3()
            .child(
                h_flex()
                    .gap_3()
                    .child(ui::stepper(
                        "count",
                        "Number of commentators",
                        count as i64,
                        step(|c, d| c.set_count((c.players.len() as i64 + d).max(0) as usize)),
                    ))
                    .child(ui::stepper(
                        "chars",
                        "Characters per player",
                        characters as i64,
                        step(|c, d| c.set_characters((c.characters as i64 + d).max(1) as usize)),
                    )),
            )
            .child(ui::web_page(
                &hub,
                "commentary-dashboard",
                "for the commentary dashboard: the players' info and stats, and what's up next.",
            ))
            .children(self.cards.iter().enumerate().map(|(i, card)| {
                let (up, down) = (hub.clone(), hub.clone());
                v_flex()
                    .gap_1()
                    .child(
                        h_flex()
                            .gap_1()
                            .items_center()
                            .child(Label::new(format!("Commentator {}", i + 1)).text_sm())
                            .child(
                                Button::new(("up", i))
                                    .small()
                                    .icon(crate::ui::icon("arrow_up"))
                                    .on_click(move |_, _, _| up.comms.lock().swap(i, i.wrapping_sub(1))),
                            )
                            .child(
                                Button::new(("down", i))
                                    .small()
                                    .icon(crate::ui::icon("arrow_down"))
                                    .on_click(move |_, _, _| down.comms.lock().swap(i, i + 1)),
                            ),
                    )
                    .child(card.clone())
            }))
    }
}

pub struct DisplayView {
    hub: Arc<Hub>,
}

impl DisplayView {
    pub fn new(hub: Arc<Hub>, rev: &Entity<Rev>, cx: &mut Context<Self>) -> Self {
        cx.observe(rev, |_, _, cx| cx.notify()).detach();
        Self { hub }
    }

    fn list(&self, kind: &'static str, values: &serde_json::Value, cx: &mut Context<Self>) -> impl IntoElement {
        let items = values.as_object().cloned().unwrap_or_default();
        v_flex()
            .gap_1()
            .child(
                Label::new(if kind == "folder" { "Layouts" } else { "Groups" })
                    .text_sm()
                    .text_color(cx.theme().muted_foreground),
            )
            .children(items.into_iter().enumerate().map(|(i, (name, shown))| {
                let (hub, remove, n) = (self.hub.clone(), self.hub.clone(), name.clone());
                h_flex()
                    .gap_1()
                    .child(
                        Checkbox::new((kind, i))
                            .label(name.clone())
                            .checked(shown == true)
                            .on_click(move |on, _, _| drop(hub.display_do(|d| d.set(kind, &name, if *on { "show" } else { "hide" })))),
                    )
                    .when(kind == "group", |row| {
                        row.child(
                            Button::new(("remove", i))
                                .small()
                                .icon(crate::ui::icon("cancel"))
                                .on_click(move |_, _, _| remove.display_do(|d| d.remove_group(&n))),
                        )
                    })
            }))
    }
}

impl Render for DisplayView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let state = self.hub.display.lock().state();
        let hub = &self.hub;
        let all = |id: &'static str, label: &str, action: &'static str| {
            button(id, label, hub, move |h| drop(h.display_do(|d| d.set_all(action))))
        };
        v_flex()
            .gap_3()
            .p_3()
            .child(
                h_flex()
                    .gap_1()
                    .child(all("show-all", "Show all", "show").flex_1())
                    .child(all("hide-all", "Hide all", "hide").flex_1())
                    .child(
                        button("refresh", "", hub, |h| h.display_do(|d| d.refresh_folders()))
                            .icon(ui::icon("undo"))
                            .flex_1(),
                    ),
            )
            .child(
                ui::group("", cx)
                    .bg(cx.theme().popover)
                    .p_3()
                    .gap_3()
                    .child(self.list("group", &state["groups"], cx))
                    .child(self.list("folder", &state["folders"], cx)),
            )
            .child(
                Label::new("Layouts with ?display=<group> in their URL are also hidden with their group")
                    .text_xs()
                    .text_color(cx.theme().muted_foreground),
            )
    }
}
