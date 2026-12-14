//! The ruleset (stages, strike order, bans), saved rulesets, and a scoreboard's stage strike.

use crate::scoreboard::Rev;
use crate::ui::{self, Picker};
use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::input::{Input, InputState};
use gpui_kit::component::label::Label;
use gpui_kit::component::select::Select;
use gpui_kit::component::{ActiveTheme, Sizable, h_flex, v_flex};
use gpui_kit::*;
use lightspeed_logic::hub::Hub;
use lightspeed_logic::strike::Ruleset;
use serde_json::Value;
use std::path::PathBuf;
use std::sync::Arc;

pub struct RulesetView {
    hub: Arc<Hub>,
    /// The scoreboard whose stage strike is shown
    pub n: i64,
    name: Entity<InputState>,
    saved: Picker,
    game: String,
}

fn file() -> PathBuf {
    PathBuf::from("./user_data/rulesets.json")
}

fn saved_rulesets() -> Vec<Value> {
    std::fs::read(file())
        .ok()
        .and_then(|b| serde_json::from_slice(&b).ok())
        .unwrap_or_default()
}

impl RulesetView {
    pub fn new(hub: Arc<Hub>, rev: &Entity<Rev>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        cx.observe(rev, |_, _, cx| cx.notify()).detach();
        let name = ui::text("Ruleset Name", window, cx, |this: &mut Self, v, _, _| this.change(|r| r.name = v));
        let saved = ui::picker(vec![], window, cx, |this: &mut Self, name, _, _| {
            let game = this.hub.ctx.game_codename().unwrap_or_default();
            let stages = this.hub.stages();
            if let Some(r) = saved_rulesets()
                .iter()
                .find(|r| r["name"] == name.as_ref() && r["videogame"] == game.as_str())
            {
                this.hub.set_ruleset(Ruleset::from_json(r, &stages));
            }
        });
        Self {
            hub,
            n: 1,
            name,
            saved,
            game: String::new(),
        }
    }

    fn change(&self, f: impl FnOnce(&mut Ruleset)) {
        let mut r = self.hub.ruleset.lock().clone();
        f(&mut r);
        self.hub.set_ruleset(r);
    }

    fn save(&self) {
        let mut r = self.hub.ruleset.lock().clone();
        r.videogame = self.hub.ctx.game_codename().unwrap_or_default();
        if r.name.is_empty() || r.videogame.is_empty() {
            return;
        }
        let mut all = saved_rulesets();
        all.retain(|s| !(s["name"] == r.name.as_str() && s["videogame"] == r.videogame.as_str()));
        all.push(r.to_json(&self.hub.stages(), true));
        if let Ok(bytes) = serde_json::to_vec_pretty(&all) {
            let _ = lightspeed_core::json::atomic_write(&file(), &bytes);
        }
    }
}

impl Render for RulesetView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let ruleset = self.hub.ruleset.lock().clone();
        let game = self.hub.ctx.game_codename().unwrap_or_default();
        if game != self.game {
            self.game = game.clone();
            let names = saved_rulesets()
                .iter()
                .filter(|r| r["videogame"] == game.as_str())
                .filter_map(|r| r["name"].as_str().map(SharedString::from))
                .collect();
            ui::set_items(&self.saved, names, window, cx);
        }
        ui::sync(&self.name, &ruleset.name, window, cx);
        let theme = cx.theme().clone();
        let (muted, blue) = (theme.muted_foreground, Hsla::from(rgb(0x4f8cff)));
        let hub = &self.hub;
        // A click handler changing the ruleset
        let alter = |f: Box<dyn Fn(&mut Ruleset)>| {
            let hub = hub.clone();
            move |_: &ClickEvent, _: &mut Window, _: &mut App| {
                let mut r = hub.ruleset.lock().clone();
                f(&mut r);
                hub.set_ruleset(r);
            }
        };
        let all = hub.stages();
        let stages = all.iter().map(|s| {
            let code = s["codename"].as_str().unwrap_or("").to_string();
            let (kind, color) = if ruleset.neutral.contains(&code) {
                ("Neutral", theme.primary)
            } else if ruleset.counterpick.contains(&code) {
                ("Counterpick", blue)
            } else {
                ("Not used", theme.border)
            };
            let name = s["display_name"].as_str().or(s["name"].as_str()).unwrap_or(&code).to_string();
            v_flex()
                .id(SharedString::from(format!("stage-{code}")))
                .w(px(168.))
                .px_2()
                .py_1()
                .rounded(theme.radius)
                .border_1()
                .border_color(color)
                .hover(|s| s.bg(theme.muted))
                .child(div().text_sm().truncate().child(name))
                .child(
                    div()
                        .text_xs()
                        .text_color(if kind == "Not used" { muted } else { color })
                        .child(kind),
                )
                // not used -> neutral -> counterpick
                .on_click(alter(Box::new(move |r| {
                    let (neutral, counterpick) = (r.neutral.contains(&code), r.counterpick.contains(&code));
                    r.neutral.retain(|c| c != &code);
                    r.counterpick.retain(|c| c != &code);
                    match (neutral, counterpick) {
                        (false, false) => r.neutral.push(code.clone()),
                        (true, _) => r.counterpick.push(code.clone()),
                        _ => {}
                    }
                })))
        });
        let count = |n: usize, what: &str, color: Hsla| {
            Label::new(format!("{n} {what}"))
                .text_sm()
                .font_weight(FontWeight::BOLD)
                .text_color(color)
        };
        let unused = all.len().saturating_sub(ruleset.neutral.len() + ruleset.counterpick.len());
        let steps = ruleset.strike_order.iter().enumerate().map(|(i, &n)| {
            let player = if i % 2 == 0 { "A" } else { "B" };
            let h = hub.clone();
            h_flex()
                .gap_2()
                .px_2()
                .py_1()
                .rounded(theme.radius)
                .border_1()
                .border_color(theme.border)
                .child(
                    div()
                        .w_5()
                        .rounded(px(4.))
                        .bg(theme.muted)
                        .text_center()
                        .text_sm()
                        .font_weight(FontWeight::BOLD)
                        .child(player),
                )
                .child(Label::new(format!("Player {player} strikes")).text_sm().flex_1())
                .child(
                    div()
                        .w(px(70.))
                        .flex()
                        .child(ui::spin(format!("step-{i}"), n as i64, move |d, _, _| {
                            let mut r = h.ruleset.lock().clone();
                            r.strike_order[i] = (n as i64 + d).max(1) as usize;
                            h.set_ruleset(r);
                        })),
                )
                .child(
                    Button::new(("step-x", i))
                        .xsmall()
                        .icon(ui::icon("cancel"))
                        .tooltip("Remove this step")
                        .on_click(alter(Box::new(move |r| {
                            r.strike_order.remove(i);
                        }))),
                )
        });
        let clause = match (ruleset.use_dsr, ruleset.use_mdsr) {
            (_, true) => 2,
            (true, _) => 1,
            _ => 0,
        };
        let clauses = ["No DSR", "DSR", "MDSR"].into_iter().enumerate().map(|(i, label)| {
            let button = Button::new(("clause", i)).small().flex_1().label(label);
            if i == clause { button.primary() } else { button }
                .on_click(alter(Box::new(move |r| (r.use_dsr, r.use_mdsr) = (i == 1, i == 2))))
        });
        let bans = {
            let hub = hub.clone();
            ui::spin("bans", ruleset.ban_count as i64, move |d, _, _| {
                let mut r = hub.ruleset.lock().clone();
                r.ban_count = (r.ban_count as i64 + d).max(0) as usize;
                hub.set_ruleset(r);
            })
        };
        let (me, restart, n) = (cx.entity(), hub.clone(), self.n);
        let bold = |text: &'static str| Label::new(text).text_sm().font_weight(FontWeight::BOLD);
        let page = |name: &'static str, path: &str| {
            h_flex()
                .gap_3()
                .child(Label::new(name).text_sm().text_color(muted).w(px(110.)))
                .child(ui::web_link(hub, path))
        };
        v_flex()
            .gap_3()
            .p_3()
            .child(
                h_flex()
                    .gap_2()
                    .child(bold("Ruleset"))
                    .child(
                        div()
                            .w(px(220.))
                            .child(Select::new(&self.saved).small().placeholder("Saved rulesets")),
                    )
                    .child(bold("Name"))
                    .child(div().flex_1().child(Input::new(&self.name).small()))
                    .child(
                        Button::new("save-ruleset")
                            .small()
                            .icon(ui::icon("save"))
                            .label("Save")
                            .on_click(move |_, _, cx| me.read(cx).save()),
                    )
                    .child(
                        Button::new("restart")
                            .small()
                            .icon(ui::icon("undo"))
                            .label("Restart stage strike")
                            .on_click(move |_, _, _| drop(restart.with(n, |b| b.strike.initialize()))),
                    ),
            )
            .child(
                h_flex()
                    .gap_3()
                    .items_start()
                    .child(
                        v_flex()
                            .flex_1()
                            .min_w_0()
                            .gap_3()
                            .child(
                                ui::card("Stages", "", cx)
                                    .min_h(px(300.))
                                    .child(
                                        h_flex()
                                            .gap_3()
                                            .child(count(ruleset.neutral.len(), "neutral", theme.primary))
                                            .child(count(ruleset.counterpick.len(), "counterpick", blue))
                                            .child(count(unused, "not used", muted)),
                                    )
                                    .child(
                                        Label::new(
                                            "Click a stage to change it: not used → neutral (game 1) → counterpick (the following games).",
                                        )
                                        .text_sm(),
                                    )
                                    .child(h_flex().gap_2().flex_wrap().children(stages)),
                            )
                            .child(
                                ui::card("Stage strike page", "Open it on a phone or tablet on the same network.", cx)
                                    .child(page("Stage strike", ""))
                                    .child(page("Characters only", &format!("character-select?scoreboard={n}"))),
                            ),
                    )
                    .child(
                        v_flex()
                            .w(px(370.))
                            .flex_none()
                            .gap_3()
                            .child(
                                ui::card("Game 1 striking", "strike order", cx)
                                    .children(steps)
                                    .child(
                                        Button::new("add-step")
                                            .small()
                                            .label("+ Add a step")
                                            .on_click(alter(Box::new(|r| r.strike_order.push(1)))),
                                    )
                                    .child(
                                        Label::new("A wins rock-paper-scissors and strikes first; the players then take turns.")
                                            .text_sm()
                                            .text_color(muted),
                                    ),
                            )
                            .child(
                                ui::card("Bans after each game", "by the game's winner", cx).child(
                                    h_flex()
                                        .gap_2()
                                        .child(Label::new("Winner bans").text_sm().flex_1())
                                        .child(div().w(px(70.)).flex().child(bans))
                                        .child(Label::new("stages").text_sm().text_color(muted)),
                                ),
                            )
                            .child(
                                ui::card("Stage clause", "", cx).child(h_flex().gap_1().children(clauses)).child(
                                    Label::new(match clause {
                                        0 => "Any stage can be picked again during the set.",
                                        1 => "A player can't pick a stage they already won on during the set.",
                                        _ => "A player can't pick the last stage they won on.",
                                    })
                                    .text_sm()
                                    .text_color(muted),
                                ),
                            )
                            .child(self.strike(cx)),
                    ),
            )
    }
}

impl RulesetView {
    /// The scoreboard's stage strike as it stands, with what HyperDrive can do to it.
    fn strike(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let n = self.n;
        let summary = self.hub.with(n, |b| {
            let s = b.strike.current();
            let turn = match s.player {
                -1 => "RPS not decided".to_string(),
                p => format!("{}'s turn", b.sb.team_label(p as usize).chars().take(24).collect::<String>()),
            };
            format!(
                "Game {} · {} · struck: {} · stage: {}",
                s.game + 1,
                turn,
                s.striked.iter().flatten().cloned().collect::<Vec<_>>().join(", "),
                s.selected.clone().unwrap_or_else(|| "—".into())
            )
        });
        let act = |id: &'static str, label: &'static str, f: fn(&mut lightspeed_logic::hub::Board)| {
            let hub = self.hub.clone();
            Button::new(id).small().label(label).on_click(move |_, _, _| {
                let _ = hub.with(n, f);
            })
        };
        ui::card("Stage strike", &format!("scoreboard {n}"), cx)
            .child(
                Label::new(summary.unwrap_or_default())
                    .text_sm()
                    .text_color(cx.theme().muted_foreground),
            )
            .child(
                h_flex()
                    .gap_1()
                    .flex_wrap()
                    .child(act("rps1", "RPS: team 1", |b| b.strike.rps_result(0)))
                    .child(act("rps2", "RPS: team 2", |b| b.strike.rps_result(1)))
                    .child(act("undo", "Undo", |b| b.strike.undo()))
                    .child(act("redo", "Redo", |b| b.strike.redo())),
            )
    }
}
