//! The Bracket panel: the phases (built here or loaded from start.gg), their player lists and
//! results, and the focus channels the bracket layouts show.

use crate::scoreboard::Rev;
use crate::ui::{self, Picker};
use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::checkbox::Checkbox;
use gpui_kit::component::input::{Input, InputState};
use gpui_kit::component::label::Label;
use gpui_kit::component::scroll::ScrollableElement;
use gpui_kit::component::select::Select;
use gpui_kit::component::tab::{Tab, TabBar};
use gpui_kit::component::{ActiveTheme, Sizable, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::*;
use lightspeed_core::json::{ValueExt, py_str};
use lightspeed_logic::bracket::{Bracket, DOUBLE, Match, PENDING, ROUND_ROBIN, SIDES, SINGLE, SWISS};
use lightspeed_logic::bracket_export::{roster_path, source_text, team_name};
use lightspeed_logic::focus::Channel;
use lightspeed_logic::hub::{Brackets, Hub};
use lightspeed_tournament::Manager;
use serde_json::{Value, json};
use std::sync::Arc;

const KINDS: [(&str, &str); 4] = [
    ("Double elimination", DOUBLE),
    ("Single elimination", SINGLE),
    ("Round robin", ROUND_ROBIN),
    ("Swiss", SWISS),
];

pub struct BracketView {
    hub: Arc<Hub>,
    manager: Arc<Manager>,
    phase: Picker,
    phases: Vec<(SharedString, String)>,
    kind: Picker,
    group: Picker,
    groups: Vec<(SharedString, Value, Value)>,
    channel: Entity<InputState>,
    slots: Vec<Entity<InputState>>,
}

impl BracketView {
    pub fn new(hub: Arc<Hub>, manager: Arc<Manager>, rev: &Entity<Rev>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        cx.observe(rev, |_, _, cx| cx.notify()).detach();
        let phase = ui::picker(vec![], window, cx, |this: &mut Self, label, _, _| {
            if let Some((_, id)) = this.phases.iter().find(|p| p.0 == label) {
                let id = json!(id);
                this.hub.brackets_do(|b| {
                    let c = b.focus.current.clone();
                    b.focus.channels[&c].set_phase(&id);
                });
            }
        });
        let kind = ui::picker(KINDS.iter().map(|k| k.0.into()).collect(), window, cx, |_: &mut Self, _, _, _| {});
        let group = ui::picker(vec![], window, cx, |_: &mut Self, _, _, _| {});
        let channel = cx.new(|cx| InputState::new(window, cx).placeholder("New channel"));
        Self {
            hub,
            manager,
            phase,
            phases: vec![],
            kind,
            group,
            groups: vec![],
            channel,
            slots: vec![],
        }
    }

    fn btn(&self, id: impl Into<ElementId>, label: &str, f: impl Fn(&mut Brackets) + 'static) -> Button {
        let hub = self.hub.clone();
        Button::new(id)
            .small()
            .label(label.to_string())
            .on_click(move |_, _, _| hub.brackets_do(&f))
    }

    fn focus_btn(&self, id: &'static str, label: &str, f: impl Fn(&mut Channel) + 'static) -> Button {
        let hub = self.hub.clone();
        Button::new(id).small().ghost().label(label.to_string()).on_click(move |_, _, _| {
            let c = hub.brackets.lock().focus.current.clone();
            hub.focus_do(&c, &f);
        })
    }

    fn channels(&self, b: &Brackets, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let names: Vec<String> = b.focus.channels.keys().cloned().collect();
        let current = names.iter().position(|n| *n == b.focus.current).unwrap_or(0);
        let (hub, list) = (self.hub.clone(), names.clone());
        let (add, remove) = (cx.entity(), self.hub.clone());
        h_flex()
            .gap_1()
            .items_center()
            .child(
                TabBar::new("channels")
                    .selected_index(current)
                    .children(
                        names
                            .iter()
                            .map(|n| Tab::new().label(if n == "main" { "Main".into() } else { n.clone() })),
                    )
                    .on_click(move |i, _, _| {
                        let name = list[*i].clone();
                        hub.brackets_do(|b| b.focus.current = name.clone());
                    }),
            )
            .child(div().w(px(140.)).child(Input::new(&self.channel).small()))
            .child(
                Button::new("ch-add")
                    .small()
                    .ghost()
                    .label("Add channel")
                    .on_click(move |_, window, cx| {
                        add.update(cx, |v, cx| {
                            let name = v.channel.read(cx).value().to_string();
                            v.hub.brackets_do(|b| drop(b.focus.add(&name, None)));
                            v.channel.update(cx, |s, cx| s.set_value("", window, cx));
                        })
                    }),
            )
            .when(b.focus.current != "main", |r| {
                r.child(
                    Button::new("ch-remove")
                        .small()
                        .ghost()
                        .label("Remove channel")
                        .on_click(move |_, _, _| {
                            let state = remove.ctx.state.clone();
                            remove.brackets_do(|b| {
                                let c = b.focus.current.clone();
                                b.focus.remove(&c, &state);
                            });
                        }),
                )
            })
    }

    fn match_card(&self, b: &Bracket, m: &Match, players: &str, phase: &str, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let state = &self.hub.ctx.state;
        let row = |slot: usize| {
            let p = m.players[slot];
            let name = if p > 0 {
                team_name(state, p, players)
            } else if p == PENDING {
                source_text(b, &m.sources[slot])
            } else {
                "Bye".into()
            };
            let name = if name.is_empty() { format!("Player {p}") } else { name };
            let won = m.finished && m.winner_slot == Some(slot);
            let edit = |f: fn(&mut Bracket, &str, usize, i64), arg: i64| {
                let (hub, phase, id) = (self.hub.clone(), phase.to_string(), m.id.clone());
                move |_: &ClickEvent, _: &mut Window, _: &mut App| {
                    hub.brackets_do(|bs| {
                        if let Some(br) = bs.tournament.phase_mut(&phase).and_then(|p| p.bracket.as_mut()) {
                            f(br, &id, slot, arg)
                        }
                    })
                }
            };
            let key = format!("{}-{slot}", m.id);
            h_flex()
                .gap_1()
                .items_center()
                .child(Label::new(name).text_xs().flex_1().when(won, |l| l.font_weight(FontWeight::BOLD)))
                .child(Label::new(m.score[slot].to_string()).text_xs())
                .when(p > 0, |r| {
                    r.child(
                        Button::new(SharedString::from(format!("{key}-up")))
                            .xsmall()
                            .ghost()
                            .label("+")
                            .on_click(edit(|b, id, s, _| b.set_score(id, s, b.m(id).score[s] + 1), 0)),
                    )
                    .child(
                        Button::new(SharedString::from(format!("{key}-win")))
                            .xsmall()
                            .ghost()
                            .label("W")
                            .on_click(edit(|b, id, s, _| b.set_winner(id, Some(s)), 0)),
                    )
                })
        };
        let (hub, phase, id) = (self.hub.clone(), phase.to_string(), m.id.clone());
        v_flex()
            .w(px(220.))
            .p_1()
            .gap_0p5()
            .border_1()
            .border_color(if m.projected { cx.theme().border } else { cx.theme().input })
            .rounded_md()
            .child(
                h_flex()
                    .justify_between()
                    .child(Label::new(m.identifier.clone()).text_xs().text_color(cx.theme().muted_foreground))
                    .when(m.finished || m.score != [0, 0], |r| {
                        r.child(
                            Button::new(SharedString::from(format!("{}-clear", m.id)))
                                .xsmall()
                                .ghost()
                                .label("Clear")
                                .on_click(move |_, _, _| {
                                    hub.brackets_do(|bs| {
                                        if let Some(br) = bs.tournament.phase_mut(&phase).and_then(|p| p.bracket.as_mut()) {
                                            br.clear_result(&id)
                                        }
                                    })
                                }),
                        )
                    }),
            )
            .child(row(0))
            .child(row(1))
    }

    fn bracket(&self, b: &Bracket, players: &str, phase: &str, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        v_flex()
            .gap_3()
            .children(SIDES.iter().filter(|s| b.matches.values().any(|m| m.side == **s)).map(|side| {
                h_flex()
                    .gap_2()
                    .items_start()
                    .children(b.columns(side, false).into_iter().map(|col| {
                        let column = col[0].column;
                        v_flex()
                            .gap_1()
                            .child(Label::new(b.round_name(side, column)).text_xs().font_weight(FontWeight::SEMIBOLD))
                            .children(col.into_iter().map(|m| self.match_card(b, m, players, phase, cx)))
                    }))
            }))
    }

    fn standings(&self, b: &Bracket, players: &str) -> impl IntoElement + use<> {
        let state = &self.hub.ctx.state;
        v_flex().gap_0p5().children(b.standings().into_iter().map(|s| {
            Label::new(format!(
                "{}. {} · {}-{}-{} · {} pts · games {}-{}",
                s.rank,
                team_name(state, s.player, players),
                s.wins,
                s.draws,
                s.losses,
                s.points,
                s.game_wins,
                s.game_losses
            ))
            .text_xs()
        }))
    }

    /// The local player list: one name per slot.
    fn roster(&mut self, b: &mut Brackets, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let names: Vec<String> = b
            .local()
            .iter()
            .map(|t| py_str(t["name"].or(&t["players"][0]["gamerTag"]).or(&json!(""))))
            .collect();
        while self.slots.len() < names.len() {
            let i = self.slots.len();
            self.slots.push(ui::text(
                &format!("Player {}", i + 1),
                window,
                cx,
                move |this: &mut Self, v, _, _| {
                    this.hub.brackets_do(|b| {
                        if let Some(t) = b.local().get_mut(i) {
                            *t = json!({"name": "", "players": [{"gamerTag": v}]});
                        }
                    });
                    let roster = this.hub.brackets.lock().local().clone();
                    this.hub.export_roster("local", &roster);
                    this.hub.export_brackets();
                },
            ));
        }
        self.slots.truncate(names.len());
        for (input, name) in self.slots.iter().zip(&names) {
            ui::sync(input, name, window, cx);
        }
        let (hub, n) = (self.hub.clone(), names.len() as i64);
        v_flex()
            .gap_1()
            .child(ui::stepper("slots", "Players", n, move |d, _, _| {
                let n = (n + d).clamp(2, 256) as usize;
                hub.brackets_do(|b| b.local().resize(n, json!({"name": "", "players": []})));
                let roster = hub.brackets.lock().local().clone();
                hub.export_roster("local", &roster);
                hub.export_brackets();
            }))
            .child(
                h_flex()
                    .flex_wrap()
                    .gap_1()
                    .children(self.slots.iter().map(|s| div().w(px(150.)).child(Input::new(s).small()))),
            )
    }
}

impl Render for BracketView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let hub = self.hub.clone();
        let mut guard = hub.brackets.lock();
        let b = &mut *guard;
        self.phases = b
            .tournament
            .phases
            .iter()
            .enumerate()
            .map(|(i, p)| (format!("{}. {}", i + 1, p.name).into(), p.id.clone()))
            .collect();
        let groups: Vec<(SharedString, Value, Value)> = b
            .provider_phases
            .iter()
            .flat_map(|p| {
                p["groups"].items().into_iter().map(move |g| {
                    (
                        format!("{} - {}", py_str(&p["name"]), py_str(&g["name"])).into(),
                        p.clone(),
                        g.clone(),
                    )
                })
            })
            .collect();
        if groups.iter().map(|g| &g.0).ne(self.groups.iter().map(|g| &g.0)) {
            ui::set_items(&self.group, groups.iter().map(|g| g.0.clone()).collect(), window, cx);
            self.groups = groups;
        }
        ui::set_items(&self.phase, self.phases.iter().map(|p| p.0.clone()).collect(), window, cx);
        let current = b.current_phase().map(|p| p.id.clone());
        let label = self
            .phases
            .iter()
            .find(|p| Some(&p.1) == current.as_ref())
            .map_or(SharedString::default(), |p| p.0.clone());
        ui::sync_pick(&self.phase, &label, window, cx);
        let ch = &b.focus.channels[&b.focus.current];
        let (limit, projected, focus) = (ch.limit, ch.projected, ch.focus.clone().unwrap_or_default());
        let phase = b.current_phase().cloned();
        let local = phase.as_ref().is_some_and(|p| p.provider_phase_group_id.is_null());
        let players = roster_path(&Brackets::roster_key(phase.as_ref()));
        let fetching = b.fetching > 0;
        let channels = self.channels(b, cx);
        let roster = local.then(|| self.roster(b, window, cx));
        drop(guard);

        let settings = self.hub.ctx.settings.clone();
        let auto = settings.get_bool("general.bracket_auto_update");
        let (kind, me, mgr, hub2, hub3) = (
            self.kind.clone(),
            cx.entity(),
            self.manager.clone(),
            self.hub.clone(),
            self.hub.clone(),
        );
        let follow = focus["scoreboard"].as_i64().unwrap_or(1);
        let tour = settings.get("bracket_focus_tour_interval").unwrap_or(json!(8));
        v_flex()
            .id("bracket")
            .gap_2()
            .p_2()
            .child(channels)
            .child(
                h_flex()
                    .gap_1()
                    .items_center()
                    .child(Label::new("Phase").text_sm())
                    .child(div().w(px(220.)).child(Select::new(&self.phase).small()))
                    .child(div().w(px(170.)).child(Select::new(&self.kind).small().placeholder("Type")))
                    .child(Button::new("new-phase").small().label("New phase").on_click(move |_, _, cx| {
                        let picked = kind.read(cx).selected_value().cloned().unwrap_or_default();
                        let k = KINDS.iter().find(|k| k.0 == picked.as_ref()).map_or(DOUBLE, |k| k.1);
                        hub2.brackets_do(|b| drop(b.new_phase(k, None)));
                    }))
                    .child(self.btn("rebuild", "Rebuild", |b| b.rebuild()))
                    .child(self.btn("remove-phase", "Remove", |b| {
                        if let Some(id) = b.current_phase().map(|p| p.id.clone()) {
                            b.remove_phase(&id)
                        }
                    }))
                    .when(
                        phase.as_ref().and_then(|p| p.bracket.as_ref()).is_some_and(|br| br.kind == SWISS),
                        |r| {
                            r.child(self.btn("pair", "Pair next round", |b| {
                                if let Some(br) = b.current_phase_mut().and_then(|p| p.bracket.as_mut()) {
                                    br.pair_next_round();
                                }
                            }))
                        },
                    ),
            )
            .child(
                h_flex()
                    .gap_1()
                    .items_center()
                    .child(Label::new("start.gg").text_sm())
                    .child(
                        Button::new("get-phases")
                            .small()
                            .ghost()
                            .label("Get phases")
                            .on_click(move |_, _, _| mgr.get_tournament_phases()),
                    )
                    .child(div().w(px(260.)).child(Select::new(&self.group).small().placeholder("Phase group")))
                    .child(Button::new("load-group").small().label("Load").on_click(move |_, _, cx| {
                        let v = me.read(cx);
                        let picked = v.group.read(cx).selected_value().cloned().unwrap_or_default();
                        if let Some((_, p, g)) = v.groups.iter().find(|g| g.0 == picked) {
                            v.hub.load_phase_group(p, g);
                        }
                    }))
                    .child(
                        Button::new("update-sets")
                            .small()
                            .ghost()
                            .label(if fetching { "Updating…" } else { "Update sets" })
                            .on_click(move |_, _, _| {
                                hub3.refresh_bracket_sets();
                            }),
                    )
                    .child(
                        Checkbox::new("auto-sets")
                            .label("Auto update")
                            .checked(auto)
                            .on_click(move |on, _, _| settings.set("general.bracket_auto_update", (*on).into())),
                    ),
            )
            .child({
                let (h1, h2) = (self.hub.clone(), self.hub.clone());
                h_flex()
                    .gap_2()
                    .items_center()
                    .child(
                        Checkbox::new("limit")
                            .label("Top")
                            .checked(limit.is_some())
                            .on_click(move |on, _, _| {
                                h1.brackets_do(|b| {
                                    let c = b.focus.current.clone();
                                    b.focus.channels[&c].limit = on.then_some(8);
                                })
                            }),
                    )
                    .when_some(limit, |r, l| {
                        let h = self.hub.clone();
                        r.child(ui::stepper("limit-n", "", l, move |d, _, _| {
                            h.brackets_do(|b| {
                                let c = b.focus.current.clone();
                                b.focus.channels[&c].limit = Some((l + d).max(2));
                            })
                        }))
                    })
                    .child(
                        Checkbox::new("projected")
                            .label("Projected winners")
                            .checked(projected)
                            .on_click(move |on, _, _| {
                                h2.brackets_do(|b| {
                                    let c = b.focus.current.clone();
                                    b.focus.channels[&c].projected = *on;
                                })
                            }),
                    )
            })
            .child(
                h_flex()
                    .gap_1()
                    .items_center()
                    .child(Label::new("Focus").text_sm())
                    .child(self.focus_btn("f-all", "All", |c| c.set(&json!({"mode": "all"}))))
                    .child(self.focus_btn("f-winners", "Winners", |c| c.set(&json!({"mode": "side", "side": "winners"}))))
                    .child(self.focus_btn("f-losers", "Losers", |c| c.set(&json!({"mode": "side", "side": "losers"}))))
                    .child({
                        let state = self.hub.ctx.state.clone();
                        self.focus_btn("f-prev", "◀ Round", move |c| c.move_round(-1, &state))
                    })
                    .child({
                        let state = self.hub.ctx.state.clone();
                        self.focus_btn("f-next", "Round ▶", move |c| c.move_round(1, &state))
                    })
                    .child(self.focus_btn("f-follow", &format!("Follow scoreboard {follow}"), move |c| {
                        c.set(&json!({"mode": "follow", "scoreboard": follow}))
                    }))
                    .child(self.focus_btn("f-tour", "Tour", move |c| c.set(&json!({"mode": "tour", "interval": tour}))))
                    .child(
                        Label::new(format!("{} {}", py_str(&focus["mode"]), py_str(&focus["label"])))
                            .text_xs()
                            .text_color(cx.theme().muted_foreground),
                    ),
            )
            .children(roster)
            .when_some(phase.and_then(|p| p.bracket.map(|b| (p.id, b))), |c, (id, br)| {
                c.when(br.is_pool(), |c| c.child(self.standings(&br, &players))).child(
                    div()
                        .id("bracket-scroll")
                        .overflow_x_scrollbar()
                        .child(self.bracket(&br, &players, &id, cx)),
                )
            })
    }
}
