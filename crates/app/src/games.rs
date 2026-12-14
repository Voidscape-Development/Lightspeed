//! A scoreboard's games under its score: who won each, on which stage, and reporting the set to start.gg.

use crate::scoreboard::Rev;
use crate::ui::{self, Picker};
use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::checkbox::Checkbox;
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::label::Label;
use gpui_kit::component::{ActiveTheme, Sizable, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::*;
use lightspeed_logic::hub::{Board, Hub};
use lightspeed_logic::report::DRAW;
use std::sync::Arc;

const TOKEN: &str = "api_keys.startgg";

pub struct GamesView {
    hub: Arc<Hub>,
    n: i64,
    selected: usize,
    /// The action waiting for a second click ("report" or "reset")
    confirm: Option<&'static str>,
    message: Option<String>,
    stage: Picker,
    stages: Vec<(SharedString, String)>,
    token: Entity<InputState>,
}

fn color(hex: &str, fallback: u32) -> Hsla {
    hex.strip_prefix('#')
        .and_then(|h| u32::from_str_radix(h, 16).ok())
        .map_or(rgb(fallback), rgb)
        .into()
}

/// The game's stages: (label, codename).
fn stages(hub: &Hub) -> Vec<(SharedString, String)> {
    let items = hub.ctx.games.stage_items().into_iter();
    items
        .map(|i| (i.label.into(), i.data["codename"].as_str().unwrap_or("").to_string()))
        .collect()
}

impl GamesView {
    pub fn new(hub: Arc<Hub>, n: i64, rev: &Entity<Rev>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        cx.observe(rev, |_, _, cx| cx.notify()).detach();
        let stages = stages(&hub);
        let stage = ui::picker(
            stages.iter().map(|s| s.0.clone()).collect(),
            window,
            cx,
            |this: &mut Self, label, _, _| {
                let codename = this.stages.iter().find(|s| s.0 == label).map(|s| s.1.clone());
                let i = this.selected;
                this.edit(|b| b.sb.set_game_stage(i, codename.as_deref()));
            },
        );
        let saved = hub.ctx.settings.get_str(TOKEN).unwrap_or_default();
        let token = cx.new(|cx| {
            InputState::new(window, cx)
                .masked(true)
                .placeholder("start.gg API token")
                .default_value(saved)
        });
        cx.subscribe_in(&token, window, |this, input, e: &InputEvent, _, cx| {
            if let InputEvent::Change = e {
                this.hub.ctx.settings.set(TOKEN, input.read(cx).value().trim().into());
            }
        })
        .detach();
        Self {
            hub,
            n,
            selected: 0,
            confirm: None,
            message: None,
            stage,
            stages,
            token,
        }
    }

    fn edit<T>(&self, f: impl FnOnce(&mut Board) -> T) -> Option<T> {
        self.hub.with(self.n, f).ok()
    }

    fn btn(
        &self,
        id: &'static str,
        label: impl Into<SharedString>,
        cx: &mut Context<Self>,
        f: impl Fn(&mut Self, &mut Context<Self>) + 'static,
    ) -> Button {
        Button::new(id).small().label(label).on_click(cx.listener(move |this, _, _, cx| {
            f(this, cx);
            cx.notify();
        }))
    }

    /// Runs a report or reset, after a second click when it needs confirming.
    fn confirmed(&mut self, what: &'static str, ask: bool, f: fn(&mut Board) -> Result<(), String>) {
        if ask && self.confirm != Some(what) {
            self.confirm = Some(what);
            return;
        }
        self.confirm = None;
        self.message = self.edit(f).and_then(Result::err);
    }

    fn test_token(&mut self, cx: &mut Context<Self>) {
        let (tx, rx) = tokio::sync::oneshot::channel();
        let token = self.hub.ctx.settings.get_str(TOKEN).unwrap_or_default();
        self.message = Some("Checking the token...".into());
        self.hub.reporter.test_token(token, move |r| {
            let _ = tx.send(r);
        });
        cx.spawn(async move |this, cx| {
            let message = match rx.await {
                Ok(Ok(name)) => format!(
                    "The token works. It belongs to {name}. Sets can only be reported if this account is an admin of the tournament."
                ),
                Ok(Err(e)) => format!("The token doesn't work: {e}"),
                Err(_) => return,
            };
            let _ = this.update(cx, |v, cx| {
                v.message = Some(message);
                cx.notify();
            });
        })
        .detach();
    }
}

impl Render for GamesView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let Some((games, current, teams, (text, kind), retry, toggles)) = self.edit(|b| {
            let sb = &b.sb;
            let teams = [0, 1].map(|t| (sb.team_label(t), sb.teams[t].color.clone()));
            let toggles = [sb.live_updates(), sb.mark_in_progress(), sb.confirm_report()];
            (
                sb.games.report.games.clone(),
                sb.games.report.current(),
                teams,
                sb.report_text(),
                sb.can_retry(),
                toggles,
            )
        }) else {
            return div();
        };
        let theme = cx.theme().clone();
        let now = stages(&self.hub);
        if now != self.stages {
            ui::set_items(&self.stage, now.iter().map(|s| s.0.clone()).collect(), window, cx);
            self.stages = now;
        }
        let colors = [color(&teams[0].1, 0xfe3636), color(&teams[1].1, 0x2e89ff)];
        let mut t = 0;
        let names = teams.map(|(name, _)| {
            t += 1;
            if name.is_empty() { format!("Team {t}") } else { name }
        });
        self.selected = self.selected.min(games.len().saturating_sub(1));
        let game = games.get(self.selected).cloned().unwrap_or_default();
        let stage_label = self
            .stages
            .iter()
            .find(|s| Some(&s.1) == game.stage.as_ref())
            .map_or("", |s| s.0.as_ref());
        ui::sync_pick(&self.stage, stage_label, window, cx);
        let squares = games.iter().enumerate().map(|(i, g)| {
            let bg = match g.winner {
                Some(t @ (1 | 2)) => colors[t as usize - 1],
                Some(_) => theme.muted_foreground,
                None => theme.secondary,
            };
            div()
                .id(("game", i))
                .w(px(26.))
                .h(px(20.))
                .rounded_sm()
                .bg(bg)
                .border_2()
                .border_color(if i == self.selected {
                    theme.foreground
                } else if i == current {
                    theme.ring
                } else {
                    bg
                })
                .text_xs()
                .text_center()
                .text_color(if g.winner.is_some() { theme.background } else { theme.foreground })
                .child((i + 1).to_string())
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.selected = i;
                    cx.notify();
                }))
        });
        let i = self.selected;
        let winner = |id: &'static str, label: String, w: Option<i64>, cx: &mut Context<Self>| {
            self.btn(id, label, cx, move |this, _| {
                this.edit(|b| b.sb.set_game_winner(i, w));
            })
            .when(game.winner == w, |b| b.primary())
        };
        let picks = |t: usize| {
            game.characters[t]
                .iter()
                .filter(|c| !c.is_empty())
                .cloned()
                .collect::<Vec<_>>()
                .join(", ")
        };
        let status_color = match kind {
            "ok" => theme.success,
            "error" => theme.danger,
            "muted" => theme.muted_foreground,
            _ => theme.foreground,
        };
        let toggle = |id: &'static str, label: &'static str, on: bool, key: &'static str| {
            let settings = self.hub.ctx.settings.clone();
            Checkbox::new(id)
                .label(label)
                .checked(on)
                .on_click(move |on, _, _| settings.set(&format!("startgg_reporting.{key}"), (*on).into()))
        };
        let confirm = toggles[2];
        v_flex()
            .gap_2()
            .p_2()
            .border_1()
            .border_color(theme.border)
            .rounded_md()
            .child(
                h_flex()
                    .gap_1()
                    .items_center()
                    .child(Label::new("Games").text_sm())
                    .children(squares)
                    .child(div().flex_1())
                    .child(self.btn("clear-games", "Clear games", cx, |this, _| {
                        this.edit(|b| b.sb.clear_games());
                    })),
            )
            .when(!games.is_empty(), |el| {
                el.child(
                    h_flex()
                        .gap_1()
                        .items_center()
                        .child(Label::new(format!("Game {}", i + 1)).text_sm())
                        .child(winner("won-1", names[0].clone(), Some(1), cx))
                        .child(winner("won-2", names[1].clone(), Some(2), cx))
                        .child(winner("draw", "Draw".into(), Some(DRAW), cx))
                        .child(winner("undecided", "Not played".into(), None, cx))
                        .child(
                            div()
                                .w(px(180.))
                                .child(gpui_kit::component::select::Select::new(&self.stage).small()),
                        )
                        .child(
                            Label::new(format!("{} vs {}", picks(0), picks(1)))
                                .text_xs()
                                .text_color(theme.muted_foreground),
                        ),
                )
            })
            .child(
                h_flex()
                    .gap_1()
                    .items_center()
                    .child(div().flex_1().text_sm().text_color(status_color).child(text))
                    .when(retry, |el| {
                        el.child(self.btn("retry", "Retry", cx, |this, _| {
                            this.edit(|b| b.sb.retry_last());
                        }))
                    })
                    .child(self.btn(
                        "reset-set",
                        if self.confirm == Some("reset") {
                            "Confirm reset?"
                        } else {
                            "Reset on start.gg"
                        },
                        cx,
                        |this, _| this.confirmed("reset", true, |b| b.sb.reset_set()),
                    ))
                    .child(
                        self.btn(
                            "report",
                            if self.confirm == Some("report") {
                                "Confirm report?"
                            } else {
                                "Report set"
                            },
                            cx,
                            move |this, _| this.confirmed("report", confirm, |b| b.sb.report_set()),
                        )
                        .primary(),
                    ),
            )
            .child(
                h_flex()
                    .gap_2()
                    .items_center()
                    .child(div().w(px(220.)).child(Input::new(&self.token).small().mask_toggle()))
                    .child(self.btn("test-token", "Test token", cx, |this, cx| this.test_token(cx)))
                    .child(toggle("live", "Live updates", toggles[0], "live_updates"))
                    .child(toggle("in-progress", "Mark in progress", toggles[1], "mark_in_progress"))
                    .child(toggle("confirm", "Confirm report", toggles[2], "confirm_report")),
            )
            .when_some(self.message.clone(), |el, m| {
                el.child(Label::new(m).text_xs().text_color(theme.muted_foreground))
            })
    }
}
