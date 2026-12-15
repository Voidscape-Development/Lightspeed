//! The Stream Queue panel: each stream's upcoming sets, from start.gg or added by hand.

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
use gpui_kit::component::{ActiveTheme, Disableable, IconName, Sizable, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::*;
use lightspeed_core::json::{ValueExt, py_str};
use lightspeed_logic::hub::Hub;
use lightspeed_logic::queue::{AFTER_SET_ASK, AFTER_SET_LOAD_NEXT, AFTER_SET_NOTHING, StreamQueue};
use serde_json::Value;
use std::sync::Arc;

const AFTER: [(&str, &str); 3] = [
    ("Do nothing", AFTER_SET_NOTHING),
    ("Load the next set", AFTER_SET_LOAD_NEXT),
    ("Ask to load the next set", AFTER_SET_ASK),
];

/// "Team 1 vs Team 2" for a queued set.
fn title(set: &Value) -> String {
    let team = |t: &str| {
        let team = set.at(&format!("team.{t}"));
        if team["teamName"].truthy() {
            return py_str(&team["teamName"]);
        }
        let names: Vec<String> = team["player"]
            .as_object()
            .into_iter()
            .flatten()
            .map(|(_, p)| py_str(p["mergedName"].or(&p["name"]).or(&"".into())))
            .filter(|n| !n.is_empty())
            .collect();
        if names.is_empty() { "TBD".into() } else { names.join(" / ") }
    };
    format!("{} vs {}", team("1"), team("2"))
}

fn edit(hub: &Hub, f: impl FnOnce(&mut StreamQueue)) {
    f(&mut hub.queue.lock().model);
    hub.queue_changed(true);
}

/// A row of the sets table: #, Match, Players, Station, Status, Starts.
fn row(cells: [String; 6]) -> Div {
    let [n, round, players, station, status, starts] = cells;
    h_flex()
        .px_2()
        .py_1()
        .gap_3()
        .text_sm()
        .child(div().w_6().child(n))
        .child(div().w(px(220.)).child(round))
        .child(div().flex_1().child(players))
        .child(div().w(px(70.)).child(station))
        .child(div().w(px(100.)).child(status))
        .child(div().w(px(130.)).child(starts))
}

#[derive(PartialEq)]
enum Form {
    None,
    Stream,
    CustomSet,
    /// Picking one of the tournament's sets
    Sets,
}

pub struct QueueView {
    hub: Arc<Hub>,
    after: Picker,
    stream: Entity<InputState>,
    /// A set typed in: team 1, team 2, match
    custom: [Entity<InputState>; 3],
    /// The stream shown, and its selected set
    tab: usize,
    selected: Option<String>,
    form: Form,
    /// The tournament's sets to add one from (None while they load), and why there are none
    sets: Option<Vec<Value>>,
    sets_error: String,
    filter: Entity<InputState>,
}

impl QueueView {
    pub fn new(hub: Arc<Hub>, rev: &Entity<Rev>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        cx.observe(rev, |_, _, cx| cx.notify()).detach();
        let after = ui::picker(
            AFTER.iter().map(|a| a.0.into()).collect(),
            window,
            cx,
            |this: &mut Self, label, _, _| {
                if let Some((_, v)) = AFTER.iter().find(|a| a.0 == label.as_ref()) {
                    edit(&this.hub, |q| q.after_set = v.to_string());
                }
            },
        );
        let input =
            |p: &str, window: &mut Window, cx: &mut Context<Self>| cx.new(|cx| InputState::new(window, cx).placeholder(p.to_string()));
        Self {
            stream: input("Stream name", window, cx),
            custom: [
                input("Player/Team 1", window, cx),
                input("Player/Team 2", window, cx),
                input("Match", window, cx),
            ],
            hub,
            after,
            tab: 0,
            selected: None,
            form: Form::None,
            sets: None,
            sets_error: String::new(),
            filter: ui::text("Filter", window, cx, |_: &mut Self, _, _, cx| cx.notify()),
        }
    }

    fn act(&self, id: impl Into<ElementId>, label: &str, f: impl Fn(&Hub, &mut App) + 'static) -> Button {
        let hub = self.hub.clone();
        Button::new(id)
            .small()
            .label(label.to_string())
            .on_click(move |_, _, cx| f(&hub, cx))
    }

    fn show(&mut self, form: Form, cx: &mut Context<Self>) {
        self.form = form;
        cx.notify();
    }

    /// The tournament's sets came in (or couldn't be had), for the set picker.
    pub fn sets_loaded(&mut self, data: &Value, cx: &mut Context<Self>) {
        if self.form == Form::Sets {
            self.sets = Some(data["sets"].items().into_iter().filter(|s| !s["id"].is_null()).cloned().collect());
            self.sets_error = if data["error"].truthy() {
                "Couldn't load the sets".into()
            } else {
                String::new()
            };
            cx.notify();
        }
    }

    /// The tournament's sets, to add one to the stream's queue.
    fn set_picker(&self, name: String, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        let query = self.filter.read(cx).value().to_lowercase();
        let cells = |s: &Value| {
            let text = |k: &str| Some(py_str(&s[k])).filter(|t| s[k].truthy() && t != "None").unwrap_or_default();
            let player = |k: &str| Some(text(k)).filter(|n| !n.is_empty()).unwrap_or("TBD".into());
            [
                text("tournament_phase"),
                text("round_name"),
                format!("{} vs {}", player("p1_name"), player("p2_name")),
                text("stream"),
            ]
        };
        let line = |[phase, round, players, stream]: [String; 4]| {
            h_flex()
                .px_2()
                .py_1()
                .gap_3()
                .text_sm()
                .child(div().w(px(200.)).child(phase))
                .child(div().w(px(220.)).child(round))
                .child(div().flex_1().child(players))
                .child(div().w(px(140.)).child(stream))
        };
        let listed: Vec<&Value> = self
            .sets
            .iter()
            .flatten()
            .filter(|s| cells(s).iter().any(|c| c.to_lowercase().contains(&query)))
            .collect();
        let status = match (&self.sets, self.hub.manager.as_ref().is_some_and(|m| m.provider().is_some())) {
            (_, false) => "No tournament loaded".to_string(),
            (None, _) => "Loading sets...".into(),
            (Some(_), _) if !self.sets_error.is_empty() => self.sets_error.clone(),
            (Some(_), _) => format!("{} sets", listed.len()),
        };
        let rows = listed.into_iter().enumerate().map(|(i, s)| {
            let (name, id) = (name.clone(), s["id"].clone());
            line(cells(s))
                .id(("pick-set", i))
                .hover(|r| r.bg(theme.muted))
                .on_click(cx.listener(move |v, _, _, cx| {
                    // Its players and state come with the queue's next update
                    edit(&v.hub, |q| drop(q.add_startgg_set(&name, &id, None, None)));
                    v.hub.refresh_queue();
                    v.show(Form::None, cx);
                }))
        });
        ui::card("Add a set", &status, cx)
            .p_3()
            .child(
                h_flex()
                    .gap_2()
                    .child(div().flex_1().child(Input::new(&self.filter).small()))
                    .child(
                        Button::new("q-sets-cancel")
                            .small()
                            .label("Cancel")
                            .on_click(cx.listener(|v, _, _, cx| v.show(Form::None, cx))),
                    ),
            )
            .child(
                line(["Phase", "Match", "Players", "Stream"].map(String::from))
                    .bg(theme.muted)
                    .text_color(theme.muted_foreground)
                    .font_weight(FontWeight::BOLD),
            )
            .child(v_flex().id("q-sets").max_h(px(300.)).overflow_y_scrollbar().children(rows))
    }

    /// The row asking for a stream's name or a custom set, under the top bar.
    fn form(&self, name: String, cx: &mut Context<Self>) -> impl IntoElement {
        let stream = self.form == Form::Stream;
        let inputs: Vec<_> = if stream { vec![self.stream.clone()] } else { self.custom.to_vec() };
        h_flex()
            .gap_2()
            .child(
                Label::new(if stream { "Add stream" } else { "Add custom set" })
                    .text_sm()
                    .font_weight(FontWeight::BOLD),
            )
            .children(inputs.iter().map(|i| div().w(px(200.)).child(Input::new(i).small())))
            .child(
                Button::new("q-ok")
                    .small()
                    .primary()
                    .label("Add")
                    .on_click(cx.listener(move |v, _, window, cx| {
                        let values: Vec<String> = inputs.iter().map(|i| i.read(cx).value().trim().to_string()).collect();
                        if stream {
                            edit(&v.hub, |q| drop(q.add_stream(&values[0], true)));
                        } else if !values[0].is_empty() || !values[1].is_empty() {
                            edit(&v.hub, |q| drop(q.add_custom_set(&name, &values[0], &values[1], &values[2], "")));
                        }
                        inputs.iter().for_each(|i| i.update(cx, |s, cx| s.set_value("", window, cx)));
                        v.show(Form::None, cx);
                    })),
            )
            .child(
                Button::new("q-cancel")
                    .small()
                    .label("Cancel")
                    .on_click(cx.listener(|v, _, _, cx| v.show(Form::None, cx))),
            )
    }

    /// A stream's scoreboard, its sets, and what to do with the selected one.
    fn stream(&self, s: &lightspeed_logic::queue::Stream, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let q = self.hub.queue.lock();
        let current = s
            .scoreboard
            .and_then(|n| self.hub.ctx.state.get(&format!("score.{n}.set_id")))
            .filter(|c| !c.is_null());
        let entries = q.model.queue(&s.name);
        let etas = q
            .model
            .estimates(&s.name, current.as_ref(), &q.durations, lightspeed_logic::queue::now());
        drop(q);
        let theme = cx.theme().clone();
        let name = s.name.clone();
        let boards: Vec<String> = self.hub.boards.lock().iter().enumerate().map(|(i, b)| b.label(i + 1)).collect();
        let board = s.scoreboard.and_then(|n| boards.get(n as usize - 1).cloned());
        let picked = entries.iter().find(|e| Some(&e.key) == self.selected.as_ref()).cloned();
        let key = picked.as_ref().map(|e| e.key.clone()).unwrap_or_default();
        let none = picked.is_none();
        let on_picked = |id: &'static str, f: fn(&mut StreamQueue, &str, &str)| {
            let (n, key) = (name.clone(), key.clone());
            self.act(id, "", move |h, _| edit(h, |q| f(q, &n, &key))).disabled(none)
        };
        let rows = entries.iter().zip(etas).enumerate().map(|(j, (e, (eta, minutes)))| {
            let on = current.as_ref().is_some_and(|c| lightspeed_logic::queue::set_key(c) == e.key);
            let set = &e.set;
            let round: Vec<String> = ["phase", "match"].iter().map(|k| py_str(set[*k].or(&"".into()))).collect();
            let status = match set["state"].as_i64() {
                _ if on => "On stream",
                Some(2) => "In progress",
                Some(6) => "Called",
                Some(3) => "Finished",
                _ => "",
            };
            let station = Some(py_str(&set["station"])).filter(|s| !["None", "-1", ""].contains(&s.as_str()));
            let key = e.key.clone();
            row([
                (j + 1).to_string(),
                round.into_iter().filter(|x| !x.is_empty()).collect::<Vec<_>>().join(" - "),
                title(set),
                station.unwrap_or_default(),
                status.into(),
                lightspeed_logic::queue::eta_text(eta, minutes),
            ])
            .id(("set", j))
            .hover(|s| s.bg(theme.muted))
            .when(on, |r| r.font_weight(FontWeight::BOLD))
            // Added here, not in start.gg's queue
            .when(e.source != "startgg", |r| r.italic())
            .when(self.selected.as_ref() == Some(&key), |r| r.bg(theme.accent))
            .on_click(cx.listener(move |v, _, _, cx| {
                v.selected = Some(key.clone());
                cx.notify();
            }))
        });
        let (hub, n1, n2, n3, n4) = (self.hub.clone(), name.clone(), name.clone(), name.clone(), name.clone());
        ui::group("", cx)
            .p_3()
            .gap_2()
            .child(
                h_flex()
                    .gap_2()
                    .child(Label::new("Scoreboard").text_sm())
                    .child(
                        Button::new("q-board")
                            .small()
                            .outline()
                            .dropdown_caret(true)
                            .label(board.unwrap_or("None".into()))
                            .dropdown_menu(move |menu, _, _| {
                                let item = |label: String, n: Option<i64>| {
                                    let (hub, name) = (hub.clone(), n1.clone());
                                    PopupMenuItem::new(label).on_click(move |_, _, _| edit(&hub, |q| q.set_scoreboard(&name, n)))
                                };
                                let menu = menu.item(item("None".into(), None));
                                boards
                                    .iter()
                                    .enumerate()
                                    .fold(menu, |m, (i, b)| m.item(item(b.clone(), Some(i as i64 + 1))))
                            }),
                    )
                    .child(
                        self.act("q-next", "Load next set", move |h, _| h.load_next(&n2, false))
                            .icon(ui::icon("list"))
                            .disabled(s.scoreboard.is_none()),
                    ),
            )
            .child(
                v_flex()
                    .min_h(px(240.))
                    .bg(theme.popover)
                    .border_1()
                    .border_color(theme.border)
                    .rounded(theme.radius)
                    .overflow_hidden()
                    .child(
                        row(["#", "Match", "Players", "Station", "Status", "Starts"].map(String::from))
                            .bg(theme.muted)
                            .text_color(theme.muted_foreground)
                            .font_weight(FontWeight::BOLD)
                            .border_b_1()
                            .border_color(theme.border),
                    )
                    .children(rows),
            )
            .child(
                h_flex()
                    .gap_1()
                    .child(
                        self.act("q-load", "Load into scoreboard", move |h, _| {
                            let sb = h.queue.lock().model.stream(&n3).and_then(|s| s.scoreboard);
                            if let (Some(sb), Some(entry)) = (sb, &picked) {
                                h.load_entry(entry, sb);
                            }
                        })
                        .disabled(key.is_empty() || s.scoreboard.is_none()),
                    )
                    .child(on_picked("q-up", |q, n, k| q.move_by(n, k, -1)).icon(ui::icon("arrow_up")))
                    .child(on_picked("q-down", |q, n, k| q.move_by(n, k, 1)).icon(ui::icon("arrow_down")))
                    .child(on_picked("q-remove", |q, n, k| q.remove(n, k)).label("Remove"))
                    .child(div().flex_1())
                    .child(
                        Button::new("q-add-set")
                            .small()
                            .label("Add set…")
                            .tooltip("One of the tournament's sets")
                            .on_click(cx.listener(|v, _, _, cx| {
                                v.sets = None;
                                if let Some(m) = &v.hub.manager {
                                    m.load_sets(false);
                                }
                                v.show(Form::Sets, cx);
                            })),
                    )
                    .child(
                        Button::new("q-custom")
                            .small()
                            .label("Add custom…")
                            .tooltip("A set that isn't on start.gg, e.g. an exhibition")
                            .on_click(cx.listener(|v, _, _, cx| v.show(Form::CustomSet, cx))),
                    )
                    .child(
                        self.act("q-reset", "Reset", move |h, _| edit(h, |q| q.reset_order(&n4)))
                            .tooltip("Back to start.gg's queue, undoing the changes made here"),
                    ),
            )
    }
}

impl Render for QueueView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let (streams, after, auto_add, ask, status) = {
            let q = self.hub.queue.lock();
            let status = match (&q.last_error, q.updating) {
                (_, true) => "Updating…".to_string(),
                (Some(e), _) => format!("Couldn't update: {e}"),
                _ => q.model.last_updated.map_or(String::new(), |t| {
                    format!("Updated {}s ago", (lightspeed_logic::queue::now() - t).max(0.) as i64)
                }),
            };
            (
                q.model.streams.clone(),
                q.model.after_set.clone(),
                q.model.auto_add,
                q.ask.clone(),
                status,
            )
        };
        ui::sync_pick(&self.after, AFTER.iter().find(|a| a.1 == after).map_or("", |a| a.0), window, cx);
        self.tab = self.tab.min(streams.len().saturating_sub(1));
        let current = streams.get(self.tab).map(|s| s.name.clone()).unwrap_or_default();
        let settings = self.hub.ctx.settings.clone();
        let auto = settings.get("stream_queue_options.auto_refresh") != Some(false.into());
        let interval = settings.get("stream_queue_options.interval").and_then(|v| v.as_i64()).unwrap_or(15);
        let (refresh, yes, no, menu_hub) = (self.hub.clone(), self.hub.clone(), self.hub.clone(), self.hub.clone());
        let (s1, s2, me, name) = (settings.clone(), settings, cx.entity(), current.clone());
        let pick = cx.entity();
        v_flex()
            .gap_2()
            .p_2()
            .child(
                h_flex()
                    .gap_2()
                    .child(
                        Button::new("q-refresh")
                            .small()
                            .icon(ui::icon("undo"))
                            .tooltip("Update the queues now")
                            .on_click(move |_, _, _| refresh.refresh_queue()),
                    )
                    .child(
                        Checkbox::new("q-auto")
                            .label("Update every")
                            .checked(auto)
                            .on_click(move |on, _, _| s1.set("stream_queue_options.auto_refresh", (*on).into())),
                    )
                    .child(div().w(px(74.)).flex().child(ui::spin("q-interval", interval, move |d, _, _| {
                        s2.set("stream_queue_options.interval", (interval + d * 5).max(5).into())
                    })))
                    .child(Label::new("s").text_sm())
                    .child(Label::new(status).text_xs().text_color(cx.theme().muted_foreground))
                    .child(div().flex_1())
                    .child(Label::new("After a set").text_sm())
                    .child(div().w(px(220.)).child(Select::new(&self.after).small()))
                    .child(Button::new("q-menu").small().icon(ui::icon("settings")).dropdown_menu_with_anchor(
                        Anchor::TopRight,
                        move |menu, _, _| {
                            let (hub, add) = (menu_hub.clone(), me.clone());
                            let shift = |label: &'static str, by: isize| {
                                let (hub, name) = (menu_hub.clone(), name.clone());
                                PopupMenuItem::new(label)
                                    .disabled(name.is_empty())
                                    .on_click(move |_, _, _| edit(&hub, |q| q.move_stream(&name, by)))
                            };
                            menu.item(
                                PopupMenuItem::new("Add start.gg's streams automatically")
                                    .checked(auto_add)
                                    .on_click(move |_, _, _| edit(&hub, |q| q.auto_add = !auto_add)),
                            )
                            .item(
                                PopupMenuItem::new("Add stream…")
                                    .on_click(move |_, _, cx| add.update(cx, |v, cx| v.show(Form::Stream, cx))),
                            )
                            .separator()
                            .item(shift("Move this stream left", -1))
                            .item(shift("Move this stream right", 1))
                        },
                    )),
            )
            .when_some(ask, |c, stream| {
                c.child(
                    h_flex()
                        .gap_2()
                        .p_2()
                        .rounded_md()
                        .bg(cx.theme().accent)
                        .child(Label::new(format!("Load the next set of {stream}?")).text_sm().flex_1())
                        .child(
                            Button::new("q-yes")
                                .small()
                                .primary()
                                .label("Load")
                                .on_click(move |_, _, _| yes.load_next(&stream, false)),
                        )
                        .child(Button::new("q-no").small().label("Not now").on_click(move |_, _, _| {
                            no.queue.lock().ask = None;
                            no.export_queue();
                        })),
                )
            })
            .map(|c| match self.form {
                Form::None => c,
                Form::Sets => c.child(self.set_picker(current, cx)),
                _ => c.child(self.form(current, cx)),
            })
            .when(streams.is_empty(), |c| {
                c.child(
                    div().py_20().flex().justify_center().child(
                        Label::new("No streams yet. Streams in start.gg's stream queue show up here, or add one with the gear button.")
                            .text_sm(),
                    ),
                )
            })
            .when_some(streams.get(self.tab), |c, s| {
                let tabs = streams.iter().enumerate().map(|(i, s)| {
                    let (hub, name) = (self.hub.clone(), s.name.clone());
                    Tab::new().label(s.name.clone()).suffix(
                        Button::new(("q-close", i))
                            .xsmall()
                            .ghost()
                            .icon(IconName::Close)
                            .tooltip("Remove this stream")
                            .on_click(move |_, _, _| edit(&hub, |q| q.remove_stream(&name))),
                    )
                });
                c.child(
                    h_flex()
                        .child(
                            TabBar::new("q-streams")
                                .underline()
                                .selected_index(self.tab)
                                .children(tabs)
                                .on_click(move |i, _, cx| {
                                    pick.update(cx, |v, cx| {
                                        (v.tab, v.selected) = (*i, None);
                                        cx.notify();
                                    })
                                }),
                        )
                        .child(div().flex_1())
                        .child(
                            Button::new("q-add")
                                .small()
                                .label("+")
                                .tooltip("Add a stream by hand")
                                .on_click(cx.listener(|v, _, _, cx| v.show(Form::Stream, cx))),
                        ),
                )
                .child(self.stream(s, cx))
            })
    }
}
