//! The Stream Queue panel: each stream's upcoming sets, from start.gg or added by hand.

use crate::scoreboard::Rev;
use crate::ui::{self, Picker};
use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::checkbox::Checkbox;
use gpui_kit::component::input::{Input, InputState};
use gpui_kit::component::label::Label;
use gpui_kit::component::select::Select;
use gpui_kit::component::{ActiveTheme, Sizable, h_flex, v_flex};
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
    ("Ask first", AFTER_SET_ASK),
];

/// "Round: Team 1 vs Team 2" for a queued set.
fn label(set: &Value) -> String {
    let team = |t: &str| {
        let team = set.at(&format!("team.{t}"));
        if team["teamName"].truthy() {
            return py_str(&team["teamName"]);
        }
        let names: Vec<String> = team["player"]
            .as_object()
            .into_iter()
            .flatten()
            .map(|(_, p)| py_str(p["name"].or(&"".into())))
            .filter(|n| !n.is_empty())
            .collect();
        if names.is_empty() { "TBD".into() } else { names.join(" / ") }
    };
    format!("{}: {} vs {}", py_str(set["match"].or(&"".into())), team("1"), team("2"))
}

fn edit(hub: &Hub, f: impl FnOnce(&mut StreamQueue)) {
    f(&mut hub.queue.lock().model);
    hub.queue_changed(true);
}

pub struct QueueView {
    hub: Arc<Hub>,
    after: Picker,
    stream: Entity<InputState>,
    /// A set typed in: team 1, team 2, round
    custom: [Entity<InputState>; 3],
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
                    this.edit(|q| q.after_set = v.to_string());
                }
            },
        );
        let input =
            |p: &str, window: &mut Window, cx: &mut Context<Self>| cx.new(|cx| InputState::new(window, cx).placeholder(p.to_string()));
        Self {
            stream: input("Stream name", window, cx),
            custom: [input("Team 1", window, cx), input("Team 2", window, cx), input("Round", window, cx)],
            hub,
            after,
        }
    }

    fn edit(&self, f: impl FnOnce(&mut StreamQueue)) {
        edit(&self.hub, f);
    }

    fn act(&self, id: impl Into<ElementId>, label: &str, f: impl Fn(&Hub, &mut App) + 'static) -> Button {
        let hub = self.hub.clone();
        Button::new(id)
            .xsmall()
            .ghost()
            .label(label.to_string())
            .on_click(move |_, _, cx| f(&hub, cx))
    }

    fn stream_card(&self, s: &lightspeed_logic::queue::Stream, i: usize, cx: &mut Context<Self>) -> impl IntoElement + use<> {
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
        let boards = self.hub.boards.lock().len() as i64;
        let name = s.name.clone();
        let custom = self.custom.clone();
        let sb = s.scoreboard.unwrap_or(0);
        v_flex()
            .gap_1()
            .p_2()
            .border_1()
            .border_color(cx.theme().border)
            .rounded_md()
            .child(
                h_flex()
                    .gap_1()
                    .items_center()
                    .child(
                        Label::new(format!("{}{}", s.name, if s.manual { "" } else { " · start.gg" }))
                            .text_sm()
                            .flex_1(),
                    )
                    .child({
                        let (hub, name) = (self.hub.clone(), name.clone());
                        ui::stepper(format!("sb-{i}"), "Scoreboard", sb, move |d, _, _| {
                            let next = (sb + d).clamp(0, boards);
                            hub.queue.lock().model.set_scoreboard(&name, (next > 0).then_some(next));
                            hub.queue_changed(true);
                        })
                    })
                    .child(self.act(("next", i), "Load next", {
                        let n = name.clone();
                        move |h, _| h.load_next(&n, false)
                    }))
                    .child(self.act(("up", i), "↑", {
                        let n = name.clone();
                        move |h, _| edit(h, |q| q.move_stream(&n, -1))
                    }))
                    .child(self.act(("down", i), "↓", {
                        let n = name.clone();
                        move |h, _| edit(h, |q| q.move_stream(&n, 1))
                    }))
                    .when(!s.order.is_empty(), |r| {
                        r.child(self.act(("reset", i), "start.gg order", {
                            let n = name.clone();
                            move |h, _| edit(h, |q| q.reset_order(&n))
                        }))
                    })
                    .child(self.act(("custom", i), "+ Set", {
                        let n = name.clone();
                        move |h, cx| {
                            let [a, b, r] = custom.clone().map(|i| i.read(cx).value().trim().to_string());
                            if !a.is_empty() || !b.is_empty() {
                                edit(h, |q| drop(q.add_custom_set(&n, &a, &b, &r, "")));
                            }
                        }
                    }))
                    .child(self.act(("remove", i), "Remove", {
                        let n = name.clone();
                        move |h, _| edit(h, |q| q.remove_stream(&n))
                    })),
            )
            .when(entries.is_empty(), |c| {
                c.child(Label::new("No sets queued").text_xs().text_color(cx.theme().muted_foreground))
            })
            .children(entries.into_iter().zip(etas).enumerate().map(|(j, (e, (eta, _)))| {
                let on = current.as_ref().is_some_and(|c| lightspeed_logic::queue::set_key(c) == e.key);
                let id = i * 1000 + j;
                let eta = eta.map_or(String::new(), |m| format!(" · ~{m} min"));
                let (name, key) = (name.clone(), e.key.clone());
                let (k1, k2, k3, entry, nm) = (key.clone(), key.clone(), key, e.clone(), name.clone());
                h_flex()
                    .gap_1()
                    .items_center()
                    .child(
                        Label::new(format!(
                            "{}. {}{}{}",
                            j + 1,
                            label(&e.set),
                            if on { " · on stream" } else { "" },
                            eta
                        ))
                        .text_xs()
                        .flex_1(),
                    )
                    .child(self.act(("e-up", id), "↑", {
                        let n = name.clone();
                        move |h, _| edit(h, |q| q.move_by(&n, &k1, -1))
                    }))
                    .child(self.act(("e-down", id), "↓", {
                        let n = name.clone();
                        move |h, _| edit(h, |q| q.move_by(&n, &k2, 1))
                    }))
                    .child(self.act(("e-load", id), "Load", move |h, _| {
                        let sb = h.queue.lock().model.stream(&nm).and_then(|s| s.scoreboard);
                        if let Some(sb) = sb {
                            h.load_entry(&entry, sb);
                        }
                    }))
                    .child(self.act(("e-x", id), "✕", move |h, _| edit(h, |q| q.remove(&name, &k3))))
            }))
    }
}

impl Render for QueueView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let (streams, after, ask, status) = {
            let q = self.hub.queue.lock();
            let status = match (&q.last_error, q.updating) {
                (_, true) => "Updating…".to_string(),
                (Some(e), _) => format!("Couldn't update: {e}"),
                _ => q.model.last_updated.map_or(String::new(), |t| {
                    format!("Updated {}s ago", (lightspeed_logic::queue::now() - t).max(0.) as i64)
                }),
            };
            (q.model.streams.clone(), q.model.after_set.clone(), q.ask.clone(), status)
        };
        ui::sync_pick(&self.after, AFTER.iter().find(|a| a.1 == after).map_or("", |a| a.0), window, cx);
        let auto = self.hub.ctx.settings.get("stream_queue_options.auto_refresh") != Some(false.into());
        let (refresh, add, yes, no) = (self.hub.clone(), cx.entity(), self.hub.clone(), self.hub.clone());
        let settings = self.hub.ctx.settings.clone();
        v_flex()
            .gap_2()
            .p_2()
            .child(
                h_flex()
                    .gap_2()
                    .items_center()
                    .child(
                        Button::new("q-refresh")
                            .small()
                            .label("Refresh")
                            .on_click(move |_, _, _| refresh.refresh_queue()),
                    )
                    .child(
                        Checkbox::new("q-auto")
                            .label("Auto refresh")
                            .checked(auto)
                            .on_click(move |on, _, _| settings.set("stream_queue_options.auto_refresh", (*on).into())),
                    )
                    .child(Label::new("After a set").text_sm())
                    .child(div().w(px(180.)).child(Select::new(&self.after).small()))
                    .child(Label::new(status).text_xs().text_color(cx.theme().muted_foreground)),
            )
            .when_some(ask, |c, stream| {
                c.child(
                    h_flex()
                        .gap_2()
                        .p_2()
                        .items_center()
                        .rounded_md()
                        .bg(cx.theme().accent)
                        .child(Label::new(format!("Load the next set of {stream}?")).text_sm().flex_1())
                        .child(
                            Button::new("q-yes")
                                .small()
                                .label("Load")
                                .on_click(move |_, _, _| yes.load_next(&stream, false)),
                        )
                        .child(Button::new("q-no").small().ghost().label("Not now").on_click(move |_, _, _| {
                            no.queue.lock().ask = None;
                            no.export_queue();
                        })),
                )
            })
            .child(
                h_flex()
                    .gap_1()
                    .child(div().w(px(200.)).child(Input::new(&self.stream).small()))
                    .child(Button::new("q-add").small().label("Add stream").on_click(move |_, window, cx| {
                        add.update(cx, |v, cx| {
                            let name = v.stream.read(cx).value().to_string();
                            v.edit(|q| drop(q.add_stream(&name, true)));
                            v.stream.update(cx, |s, cx| s.set_value("", window, cx));
                        })
                    }))
                    .child(div().w_4())
                    .children(self.custom.iter().map(|i| div().w(px(130.)).child(Input::new(i).small())))
                    .child(
                        Label::new("then + Set on a stream")
                            .text_xs()
                            .text_color(cx.theme().muted_foreground),
                    ),
            )
            .when(streams.is_empty(), |c| {
                c.child(Label::new("No streams yet: load a tournament with stream queues, or add one.").text_sm())
            })
            .children(streams.iter().enumerate().map(|(i, s)| self.stream_card(s, i, cx)))
    }
}
