//! The Bracket panel: the phases (built here or loaded from start.gg), their player lists and
//! results, and the focus channels the bracket layouts show.

use crate::scoreboard::Rev;
use crate::ui::{self, Picker};
use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::checkbox::Checkbox;
use gpui_kit::component::input::{Input, InputState};
use gpui_kit::component::label::Label;
use gpui_kit::component::menu::{DropdownMenu, PopupMenuItem};
use gpui_kit::component::scroll::ScrollableElement;
use gpui_kit::component::select::Select;
use gpui_kit::component::tab::{Tab, TabBar};
use gpui_kit::component::{ActiveTheme, Disableable, Sizable, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::*;
use lightspeed_core::json::{ValueExt, py_str};
use lightspeed_logic::bracket::{Bracket, DOUBLE, Match, PENDING, ROUND_ROBIN, SIDES, SINGLE, SWISS};
use lightspeed_logic::bracket_export::{roster_path, source_text, team_name};
use lightspeed_logic::focus::Channel;
use lightspeed_logic::hub::{Brackets, Hub};
use lightspeed_tournament::Manager;
use serde_json::{Value, json};
use std::collections::HashSet;
use std::sync::Arc;

const KINDS: [(&str, &str); 4] = [
    ("Double elimination", DOUBLE),
    ("Single elimination", SINGLE),
    ("Round robin", ROUND_ROBIN),
    ("Swiss", SWISS),
];

/// A set's width and height, and the space between columns and between sets
const SET: (f32, f32) = (226., 50.);
const GAP: (f32, f32) = (52., 12.);
const ROUND_NAME: f32 = 28.;

/// Where a bracket's round names and sets go, before zooming.
struct Plan<'a> {
    /// (key, name, x, y)
    rounds: Vec<(String, String, f32, f32)>,
    sets: Vec<(&'a Match, f32, f32)>,
    size: (f32, f32),
}

/// Whether a slot's source is the winner of `m` (or, for a grand final reset, one of its slots).
fn feeds(source: &Value, m: &Match) -> bool {
    (source["type"] == "winner" || source["type"] == "slot") && source["match"] == m.id.as_str()
}

/// Each side's rounds are columns; a set sits level with the sets its players come from. The grand
/// final follows the winners side, on its row.
fn plan(b: &Bracket) -> Plan<'_> {
    let mut plan = Plan {
        rounds: vec![],
        sets: vec![],
        size: (0., 0.),
    };
    for sides in [&SIDES[..2], &SIDES[2..3], &SIDES[3..4], &SIDES[4..]] {
        let (top, first, mut x) = (plan.size.1, plan.sets.len(), 0.);
        let mut bottom = top;
        for side in sides {
            for column in b.columns(side, false) {
                let round = column[0].column;
                plan.rounds
                    .push((Bracket::round_key(side, round), b.round_name(side, round), x, top));
                let mut next = top + ROUND_NAME;
                for m in column {
                    let from: Vec<f32> = plan.sets[first..]
                        .iter()
                        .filter(|s| m.sources.iter().any(|source| feeds(source, s.0)))
                        .map(|s| s.2)
                        .collect();
                    let level = from.iter().sum::<f32>() / from.len().max(1) as f32;
                    let y = if from.is_empty() { next } else { level.max(next) };
                    next = y + SET.1 + GAP.1;
                    plan.sets.push((m, x, y));
                    bottom = bottom.max(next);
                }
                x += SET.0 + GAP.0;
            }
        }
        if x > 0. {
            plan.size = (plan.size.0.max(x - GAP.0), bottom + 24.);
        }
    }
    plan
}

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
    /// Whether the phases' own controls are shown: building them, and loading them from start.gg
    editing: bool,
    zoom: f32,
    /// Sets and rounds selected with Ctrl+click, for the Selected focus
    picked: HashSet<String>,
    /// The sets in focus on the channel shown
    shown: HashSet<String>,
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
            editing: false,
            zoom: 1.,
            picked: HashSet::new(),
            shown: HashSet::new(),
        }
    }

    fn btn(&self, id: impl Into<ElementId>, label: &str, f: impl Fn(&mut Brackets) + 'static) -> Button {
        let hub = self.hub.clone();
        Button::new(id)
            .small()
            .label(label.to_string())
            .on_click(move |_, _, _| hub.brackets_do(&f))
    }

    /// One of the focus modes; `active` is the one the channel shows.
    fn focus_btn(&self, id: &'static str, label: &str, active: bool, f: impl Fn(&mut Channel) + 'static) -> Button {
        let hub = self.hub.clone();
        let button = Button::new(id).small().label(label.to_string());
        if active { button.primary() } else { button }.on_click(move |_, _, _| {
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
            .child(
                TabBar::new("channels")
                    .underline()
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
            .child(div().w(px(120.)).child(Input::new(&self.channel).small()))
            .child(
                Button::new("ch-add")
                    .small()
                    .label("+")
                    .tooltip("Add a channel")
                    .on_click(move |_, window, cx| {
                        add.update(cx, |v, cx| {
                            let name = v.channel.read(cx).value().to_string();
                            v.hub.brackets_do(|b| drop(b.focus.add(&name, None)));
                            v.channel.update(cx, |s, cx| s.set_value("", window, cx));
                        })
                    }),
            )
            .when(b.focus.current != "main", |r| {
                r.child(Button::new("ch-remove").small().label("Remove channel").on_click(move |_, _, _| {
                    let state = remove.ctx.state.clone();
                    remove.brackets_do(|b| {
                        let c = b.focus.current.clone();
                        b.focus.remove(&c, &state);
                    });
                }))
            })
    }

    /// A set's box, `z` times its usual size.
    fn match_card(&self, b: &Bracket, m: &Match, players: &str, phase: &str, z: f32, cx: &mut Context<Self>) -> Stateful<Div> {
        let state = &self.hub.ctx.state;
        let theme = cx.theme().clone();
        let (muted, raised) = (theme.muted_foreground, theme.muted);
        let (small, cell) = (px(11. * z), px(26. * z));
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
            let edit = |f: fn(&mut Bracket, &str, usize)| {
                let (hub, phase, id) = (self.hub.clone(), phase.to_string(), m.id.clone());
                move |e: &ClickEvent, _: &mut Window, _: &mut App| {
                    // Ctrl+click selects the set
                    if e.modifiers().control {
                        return;
                    }
                    hub.brackets_do(|bs| {
                        if let Some(br) = bs.tournament.phase_mut(&phase).and_then(|p| p.bracket.as_mut()) {
                            f(br, &id, slot)
                        }
                    })
                }
            };
            let key = |what: &str| SharedString::from(format!("{}-{slot}-{what}", m.id));
            let seed = if p > 0 { b.seed_of(p).to_string() } else { String::new() };
            let button = |what: &str| div().id(key(what)).h_full().flex().items_center().justify_center();
            h_flex()
                .flex_1()
                .gap(px(4. * z))
                .child(div().w(px(18. * z)).text_size(small).text_color(muted).child(seed))
                .child(
                    div()
                        .flex_1()
                        .truncate()
                        .when(won, |l| l.font_weight(FontWeight::BOLD))
                        .when(p <= 0, |l| l.italic().text_color(muted))
                        .child(name),
                )
                .when(p > 0, |r| {
                    r.child(
                        button("win")
                            .w(px(20. * z))
                            .text_size(small)
                            .text_color(muted)
                            .hover(|s| s.text_color(theme.foreground))
                            .child("W")
                            .on_click(edit(|b, id, s| b.set_winner(id, Some(s)))),
                    )
                })
                .child(button("up").w(cell).bg(raised).when(p > 0, |d| {
                    d.child(m.score[slot].to_string())
                        .on_click(edit(|b, id, s| b.set_score(id, s, b.m(id).score[s] + 1)))
                }))
        };
        let (hub, phase, id) = (self.hub.clone(), phase.to_string(), m.id.clone());
        h_flex()
            .id(SharedString::from(format!("{}-set", m.id)))
            .w(px(SET.0 * z))
            .h(px(SET.1 * z))
            .text_size(px(13. * z))
            .bg(if self.shown.contains(&m.id) { theme.accent } else { theme.popover })
            .border_1()
            .border_color(if self.picked.contains(&m.id) { theme.primary } else { theme.border })
            .rounded(theme.radius)
            .overflow_hidden()
            .on_click(self.pick(m.id.clone(), cx))
            .child(
                div()
                    .w(cell)
                    .text_size(small)
                    .text_color(muted)
                    .text_center()
                    .child(m.identifier.clone()),
            )
            .child(
                v_flex()
                    .flex_1()
                    .h_full()
                    .min_w_0()
                    .child(row(0).border_b_1().border_color(raised))
                    .child(row(1)),
            )
            // Right-click: back to an unplayed set
            .on_mouse_down(MouseButton::Right, move |_, _, _| {
                hub.brackets_do(|bs| {
                    if let Some(br) = bs.tournament.phase_mut(&phase).and_then(|p| p.bracket.as_mut()) {
                        br.clear_result(&id)
                    }
                })
            })
    }

    /// The bracket drawn `zoom` times its size: round names, sets, and the lines from each set to
    /// the one its winner plays in.
    fn bracket(&self, b: &Bracket, players: &str, phase: &str, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let (z, line) = (self.zoom, cx.theme().border);
        let plan = plan(b);
        let at = |x: f32, y: f32| div().absolute().left(px(x * z)).top(px(y * z));
        let rule = |x: f32, y: f32, w: f32, h: f32| at(x, y).w(px((w * z).max(1.))).h(px((h * z).max(1.))).bg(line);
        let mut canvas = div().relative().m_4().w(px(plan.size.0 * z)).h(px(plan.size.1 * z));
        for (key, name, x, y) in &plan.rounds {
            let picked = self.picked.contains(key);
            canvas = canvas.child(
                at(*x, *y)
                    .id(SharedString::from(key.clone()))
                    .text_size(px(13. * z))
                    .font_weight(FontWeight::BOLD)
                    .when(picked, |d| d.text_color(cx.theme().link))
                    .child(name.clone())
                    .on_click(self.pick(key.clone(), cx)),
            );
        }
        for &(m, x, y) in &plan.sets {
            for (slot, source) in m.sources.iter().enumerate() {
                // From the middle of the set it comes from to this slot, turning halfway
                // (not from the losers side up to the grand final: that line would cross the bracket)
                let same_row = |f: &Match| (f.side == SIDES[3]) == (m.side == SIDES[3]);
                let Some(&(_, fx, fy)) = plan.sets.iter().find(|s| feeds(source, s.0) && same_row(s.0)) else {
                    continue;
                };
                let (y1, y2) = (fy + SET.1 / 2., y + SET.1 * (0.25 + 0.5 * slot as f32));
                let turn = x - GAP.0 / 2.;
                canvas = canvas
                    .child(rule(fx + SET.0, y1, turn - fx - SET.0, 0.))
                    .child(rule(turn, y1.min(y2), 0., (y1 - y2).abs()))
                    .child(rule(turn, y2, x - turn, 0.));
            }
            canvas = canvas.child(
                self.match_card(b, m, players, phase, z, cx)
                    .absolute()
                    .left(px(x * z))
                    .top(px(y * z)),
            );
        }
        canvas
    }

    /// Ctrl+click on a set or a round's name selects it, or unselects it.
    fn pick(&self, key: String, cx: &mut Context<Self>) -> impl Fn(&ClickEvent, &mut Window, &mut App) + use<> {
        let me = cx.entity();
        move |e, _, cx| {
            if e.modifiers().control {
                me.update(cx, |v, cx| {
                    if !v.picked.remove(&key) {
                        v.picked.insert(key.clone());
                    }
                    cx.notify();
                })
            }
        }
    }

    /// Zoom out and in, and fit the bracket in the window.
    fn zoom_control(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let step = |id: &'static str, label: &'static str, by: f32| {
            Button::new(id).small().label(label).on_click(cx.listener(move |v, _, _, cx| {
                v.zoom = (v.zoom * by).clamp(0.3, 2.);
                cx.notify();
            }))
        };
        h_flex()
            .absolute()
            .bottom_3()
            .right_3()
            .gap_1()
            .p_1()
            .bg(cx.theme().popover)
            .border_1()
            .border_color(cx.theme().border)
            .rounded(cx.theme().radius + px(2.))
            .child(step("zoom-out", "−", 1. / 1.1))
            .child(Label::new(format!("{:.0}%", self.zoom * 100.)).text_sm().w_12().text_center())
            .child(step("zoom-in", "+", 1.1))
            .child(
                Button::new("zoom-fit")
                    .small()
                    .label("Fit")
                    .on_click(cx.listener(|v, _, window, cx| {
                        let size = v
                            .hub
                            .brackets
                            .lock()
                            .current_phase()
                            .and_then(|p| p.bracket.as_ref())
                            .map(|b| plan(b).size);
                        let view = window.viewport_size();
                        if let Some((w, h)) = size.filter(|s| s.0 > 0. && s.1 > 0.) {
                            // What's left of the window under the bars above the bracket
                            let fit = ((f32::from(view.width) - 40.) / w).min((f32::from(view.height) - 190.) / h);
                            v.zoom = fit.clamp(0.3, 1.);
                            cx.notify();
                        }
                    })),
            )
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
        let runs: Vec<(i64, String)> = b.focus.state(&b.focus.current, &hub.ctx.state)["players"]
            .items()
            .iter()
            .filter_map(|p| Some((p["id"].as_i64()?, format!("{}. {}", py_str(&p["seed"]), py_str(&p["name"])))))
            .collect();
        self.shown = match focus["mode"].as_str() {
            Some("all") | None => HashSet::new(),
            _ => focus["sets"].items().iter().map(|id| py_str(id)).collect(),
        };
        if let Some(br) = phase.as_ref().and_then(|p| p.bracket.as_ref()) {
            let rounds: HashSet<String> = plan(br).rounds.into_iter().map(|r| r.0).collect();
            self.picked.retain(|k| br.matches.contains_key(k) || rounds.contains(k));
        }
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
        let theme = cx.theme().clone();
        let mode = py_str(&focus["mode"]);
        let side = py_str(&focus["side"]);
        let showing = match (mode.as_str(), py_str(&focus["label"])) {
            ("all" | "None" | "", _) => "Showing the whole bracket".to_string(),
            (_, label) if label.is_empty() || label == "None" => format!("Showing: {} sets", focus["sets"].items().len()),
            (_, label) => format!("Showing {label}"),
        };
        let kind_name = phase.as_ref().and_then(|p| p.bracket.as_ref()).map(|br| br.kind.clone());
        let kind_name = KINDS.iter().find(|k| Some(k.1) == kind_name.as_deref()).map(|k| k.0);
        let source = match (local, self.manager.provider().is_some(), fetching) {
            (true, ..) => "Built here",
            (_, false, _) => "start.gg · No tournament loaded",
            (_, _, true) => "start.gg · Updating…",
            _ => "start.gg",
        };
        let swiss = phase.as_ref().and_then(|p| p.bracket.as_ref()).is_some_and(|br| br.kind == SWISS);
        let state = self.hub.ctx.state.clone();
        let (state1, state2, state3, h1, h2) = (state.clone(), state.clone(), state, self.hub.clone(), self.hub.clone());
        let (sets, rounds): (Vec<String>, Vec<String>) = self.picked.iter().cloned().partition(|k| !k.contains(':'));
        let count = self.picked.len();
        let in_focus = focus["sets"].items().len() + focus["rounds"].items().len() > 0;
        let run_hub = self.hub.clone();
        v_flex()
            .id("bracket")
            .child(
                h_flex()
                    .gap_2()
                    .px_2()
                    .py_1()
                    .child(channels)
                    .child(div().w(px(1.)).h_6().bg(theme.border))
                    .child(div().w(px(200.)).child(Select::new(&self.phase).small().placeholder("Phase")))
                    .children(kind_name.map(|k| div().px_2().py_0p5().rounded(theme.radius).bg(theme.muted).text_xs().child(k)))
                    .child(
                        Button::new("edit-phases")
                            .small()
                            .icon(ui::icon("pencil"))
                            .tooltip("Build phases here, or load them from start.gg")
                            .when(self.editing, |b| b.primary())
                            .on_click(cx.listener(|v, _, _, cx| {
                                v.editing = !v.editing;
                                cx.notify();
                            })),
                    )
                    .child(div().flex_1())
                    .child(
                        h_flex()
                            .gap_2()
                            .px_3()
                            .py_1()
                            .rounded_full()
                            .border_1()
                            .border_color(theme.border)
                            .text_sm()
                            .child(div().size_2().rounded_full().bg(theme.muted_foreground.opacity(0.5)))
                            .child(source),
                    ),
            )
            .when(self.editing, |c| {
                c.child(
                    h_flex()
                        .gap_1()
                        .px_2()
                        .py_1()
                        .flex_wrap()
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
                        .when(swiss, |r| {
                            r.child(self.btn("pair", "Pair next round", |b| {
                                if let Some(br) = b.current_phase_mut().and_then(|p| p.bracket.as_mut()) {
                                    br.pair_next_round();
                                }
                            }))
                        })
                        .child(div().w(px(1.)).h_6().mx_2().bg(theme.border))
                        .child(Label::new("start.gg").text_sm().font_weight(FontWeight::BOLD))
                        .child(
                            Button::new("get-phases")
                                .small()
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
                .children(roster.map(|r| div().px_2().child(ui::group("PLAYERS", cx).child(r))))
            })
            .child(
                h_flex()
                    .gap_2()
                    .px_2()
                    .py_1()
                    .bg(theme.popover)
                    .border_y_1()
                    .border_color(theme.border)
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
                    .child(div().w(px(70.)).flex().child({
                        let (h, l) = (self.hub.clone(), limit.unwrap_or(8));
                        ui::spin("limit-n", l, move |d, _, _| {
                            h.brackets_do(|b| {
                                let c = b.focus.current.clone();
                                b.focus.channels[&c].limit = Some((l + d).max(2));
                            })
                        })
                    }))
                    .child(
                        Checkbox::new("projected")
                            .label("Projected")
                            .checked(projected)
                            .on_click(move |on, _, _| {
                                h2.brackets_do(|b| {
                                    let c = b.focus.current.clone();
                                    b.focus.channels[&c].projected = *on;
                                })
                            }),
                    )
                    .child(
                        Label::new("Focus")
                            .text_sm()
                            .font_weight(FontWeight::BOLD)
                            .text_color(theme.muted_foreground),
                    )
                    .child(
                        h_flex()
                            .gap_0p5()
                            .child(
                                self.focus_btn("f-all", "Whole", mode == "all", |c: &mut Channel| c.set(&json!({"mode": "all"})))
                                    .tooltip("Show the whole bracket"),
                            )
                            .child(
                                self.focus_btn(
                                    "f-sets",
                                    &if count > 0 {
                                        format!("Selected ({count})")
                                    } else {
                                        "Selected".into()
                                    },
                                    mode == "sets",
                                    move |c: &mut Channel| c.set(&json!({"mode": "sets", "sets": sets, "rounds": rounds})),
                                )
                                .disabled(count == 0)
                                .tooltip("Zoom to the sets and rounds selected with Ctrl+click, and highlight them"),
                            )
                            .child(
                                self.focus_btn("f-round", "Round", mode == "rounds", move |c: &mut Channel| {
                                    // The round already in focus, else the first one
                                    if c.mode() != "rounds" {
                                        c.move_round(if in_focus { 0 } else { 1 }, &state3)
                                    }
                                })
                                .tooltip("Zoom to a round; the arrows step through them"),
                            )
                            .child(
                                self.focus_btn("f-side", "Side", mode == "side", |c: &mut Channel| {
                                    if c.mode() != "side" {
                                        c.set(&json!({"mode": "side", "side": "winners"}))
                                    }
                                })
                                .tooltip("Zoom to the winners side (with the grand final) or the losers side, and dim the other"),
                            )
                            .child(
                                Button::new("f-player")
                                    .small()
                                    .label("Player")
                                    .when(mode == "player", |b| b.primary())
                                    .tooltip("Zoom to every set of a player, and highlight them")
                                    .dropdown_menu(move |menu, _, _| {
                                        let menu = menu.max_h(px(360.)).scrollable(true);
                                        if runs.is_empty() {
                                            return menu.item(PopupMenuItem::new("No players in this bracket yet").disabled(true));
                                        }
                                        runs.iter().fold(menu, |menu, (id, name)| {
                                            let (hub, id) = (run_hub.clone(), *id);
                                            menu.item(PopupMenuItem::new(name.clone()).on_click(move |_, _, _| {
                                                let c = hub.brackets.lock().focus.current.clone();
                                                hub.focus_do(&c, |c| c.set(&json!({"mode": "player", "player": id})));
                                            }))
                                        })
                                    }),
                            )
                            .child(
                                self.focus_btn("f-follow", "Follow", mode == "follow", move |c: &mut Channel| {
                                    c.set(&json!({"mode": "follow", "scoreboard": follow}))
                                })
                                .tooltip(format!("Keep zooming to the set on scoreboard {follow}")),
                            )
                            .child(
                                self.focus_btn("f-tour", "Tour", mode == "tour", move |c: &mut Channel| {
                                    c.set(&json!({"mode": "tour", "interval": tour}))
                                })
                                .tooltip("Show the whole bracket, then each round in turn, over and over"),
                            ),
                    )
                    // What the mode in use can be set to
                    .when(mode == "rounds", |r| {
                        r.child(
                            self.focus_btn("f-prev", "", false, move |c: &mut Channel| c.move_round(-1, &state1))
                                .icon(ui::icon("arrow_left"))
                                .tooltip("Previous round"),
                        )
                        .child(
                            self.focus_btn("f-next", "", false, move |c: &mut Channel| c.move_round(1, &state2))
                                .icon(ui::icon("arrow_right"))
                                .tooltip("Next round"),
                        )
                    })
                    .when(mode == "side", |r| {
                        r.children([("Winners", "winners"), ("Losers", "losers")].map(|(label, key)| {
                            self.focus_btn(key, label, side == key, move |c: &mut Channel| {
                                c.set(&json!({"mode": "side", "side": key}))
                            })
                        }))
                    })
                    .when(count > 0, |r| {
                        r.child(
                            Button::new("f-unselect")
                                .small()
                                .label("Unselect")
                                .tooltip("Unselect the sets and rounds selected with Ctrl+click")
                                .on_click(cx.listener(|v, _, _, cx| {
                                    v.picked.clear();
                                    let c = v.hub.brackets.lock().focus.current.clone();
                                    v.hub.focus_do(&c, |c| {
                                        if c.mode() == "sets" {
                                            c.set(&json!({"mode": "all"}))
                                        }
                                    });
                                    cx.notify();
                                })),
                        )
                    })
                    .child(div().flex_1())
                    .child(
                        div()
                            .px_2()
                            .py_0p5()
                            .rounded(theme.radius)
                            .bg(theme.accent)
                            .text_color(theme.link)
                            .text_sm()
                            .font_weight(FontWeight::BOLD)
                            .child(showing),
                    ),
            )
            .when_some(phase.and_then(|p| p.bracket.map(|b| (p.id, b))), |c, (id, br)| {
                c.when(br.is_pool(), |c| c.child(div().p_4().child(self.standings(&br, &players))))
                    .child(
                        div()
                            .relative()
                            .min_h(px(320.))
                            .child(
                                div()
                                    .id("bracket-scroll")
                                    .overflow_x_scrollbar()
                                    // Ctrl and the wheel zoom
                                    .on_scroll(cx.listener(|v, e: &ScrollEvent, _, cx| {
                                        if e.modifiers.control {
                                            let up = e.delta.pixel_delta(px(20.)).y > px(0.);
                                            v.zoom = (v.zoom * if up { 1.1 } else { 1. / 1.1 }).clamp(0.3, 2.);
                                            cx.stop_propagation();
                                            cx.notify();
                                        }
                                    }))
                                    .child(self.bracket(&br, &players, &id, cx)),
                            )
                            .child(self.zoom_control(cx)),
                    )
            })
    }
}
