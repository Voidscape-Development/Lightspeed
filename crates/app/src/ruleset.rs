//! The ruleset (stages, strike order, bans), saved rulesets, and a scoreboard's stage strike.

use crate::scoreboard::Rev;
use crate::ui::{self, Picker};
use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::checkbox::Checkbox;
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
    order: Entity<InputState>,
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
        let name = ui::text("Ruleset name", window, cx, |this: &mut Self, v, _, _| this.change(|r| r.name = v));
        let order = ui::text("Strike order, e.g. 1, 2, 1", window, cx, |this: &mut Self, v, _, _| {
            let order = v.split([',', ' ']).filter_map(|s| s.trim().parse().ok()).collect();
            this.change(|r| r.strike_order = order);
        });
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
            order,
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
        let order = ruleset.strike_order.iter().map(|n| n.to_string()).collect::<Vec<_>>().join(", ");
        if self
            .order
            .read(cx)
            .value()
            .split([',', ' '])
            .filter_map(|s| s.trim().parse().ok())
            .collect::<Vec<usize>>()
            != ruleset.strike_order
        {
            ui::sync(&self.order, &order, window, cx);
        }
        let hub = self.hub.clone();
        let stages = self.hub.stages().into_iter().map(|s| {
            let code = s["codename"].as_str().unwrap_or("").to_string();
            let kind = if ruleset.neutral.contains(&code) {
                "Neutral"
            } else if ruleset.counterpick.contains(&code) {
                "Counterpick"
            } else {
                "—"
            };
            let hub = hub.clone();
            h_flex()
                .justify_between()
                .child(Label::new(s["display_name"].as_str().or(s["name"].as_str()).unwrap_or(&code).to_string()).text_sm())
                .child(
                    Button::new(SharedString::from(format!("stage-{code}")))
                        .small()
                        .ghost()
                        .label(kind)
                        .on_click(move |_, _, _| {
                            let mut r = hub.ruleset.lock().clone();
                            let (in_neutral, in_cp) = (r.neutral.contains(&code), r.counterpick.contains(&code));
                            r.neutral.retain(|c| c != &code);
                            r.counterpick.retain(|c| c != &code);
                            match (in_neutral, in_cp) {
                                (false, false) => r.neutral.push(code.clone()),
                                (true, _) => r.counterpick.push(code.clone()),
                                _ => {}
                            }
                            hub.set_ruleset(r);
                        }),
                )
        });
        let toggle = |id: &'static str, label: &'static str, on: bool, f: fn(&mut Ruleset, bool)| {
            let hub = self.hub.clone();
            Checkbox::new(id).label(label).checked(on).on_click(move |c, _, _| {
                let mut r = hub.ruleset.lock().clone();
                f(&mut r, *c);
                hub.set_ruleset(r);
            })
        };
        let bans = {
            let hub = self.hub.clone();
            ui::stepper("bans", "Bans after game 1", ruleset.ban_count as i64, move |d, _, _| {
                let mut r = hub.ruleset.lock().clone();
                r.ban_count = (r.ban_count as i64 + d).max(0) as usize;
                hub.set_ruleset(r);
            })
        };
        let me = cx.entity();
        v_flex()
            .gap_2()
            .p_3()
            .child(Label::new("Ruleset").text_lg())
            .child(
                h_flex()
                    .gap_1()
                    .child(div().flex_1().child(Select::new(&self.saved).small().placeholder("Saved rulesets"))),
            )
            .child(
                h_flex().gap_1().child(div().flex_1().child(Input::new(&self.name).small())).child(
                    Button::new("save-ruleset")
                        .small()
                        .label("Save")
                        .on_click(move |_, _, cx| me.read(cx).save()),
                ),
            )
            .child(Input::new(&self.order).small())
            .child(bans)
            .child(
                h_flex()
                    .gap_3()
                    .child(toggle("dsr", "DSR", ruleset.use_dsr, |r, c| r.use_dsr = c))
                    .child(toggle("mdsr", "MDSR", ruleset.use_mdsr, |r, c| r.use_mdsr = c)),
            )
            .child(v_flex().gap_1().children(stages))
            .child(self.strike(cx))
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
            Button::new(id).small().ghost().label(label).on_click(move |_, _, _| {
                let _ = hub.with(n, f);
            })
        };
        v_flex()
            .gap_1()
            .pt_2()
            .border_t_1()
            .border_color(cx.theme().border)
            .child(Label::new(format!("Stage strike · scoreboard {n}")).text_sm())
            .child(
                Label::new(summary.unwrap_or_default())
                    .text_xs()
                    .text_color(cx.theme().muted_foreground),
            )
            .child(
                h_flex()
                    .gap_1()
                    .flex_wrap()
                    .child(act("rps1", "RPS: team 1", |b| b.strike.rps_result(0)))
                    .child(act("rps2", "RPS: team 2", |b| b.strike.rps_result(1)))
                    .child(act("undo", "Undo", |b| b.strike.undo()))
                    .child(act("redo", "Redo", |b| b.strike.redo()))
                    .child(act("restart", "Restart", |b| b.strike.initialize())),
            )
    }
}
