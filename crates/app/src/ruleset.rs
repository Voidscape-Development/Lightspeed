//! The ruleset (stages, strike order, bans), saved rulesets, and a scoreboard's stage strike.

use crate::scoreboard::Rev;
use crate::ui::{self, Picker};
use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::checkbox::Checkbox;
use gpui_kit::component::input::{Input, InputState};
use gpui_kit::component::label::Label;
use gpui_kit::component::menu::{DropdownMenu, PopupMenuItem};
use gpui_kit::component::select::Select;
use gpui_kit::component::{ActiveTheme, Disableable, Sizable, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder;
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
    /// The scoreboard whose ruleset is edited: 0 for the one all scoreboards share
    target: i64,
    name: Entity<InputState>,
    saved: Picker,
    game: String,
    search: Entity<InputState>,
    /// Whether only the ruleset's stages are listed
    in_ruleset: bool,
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
        let name = ui::text("Ruleset Name", window, cx, |this: &mut Self, v, _, _| {
            this.hub.edit_ruleset(this.target, |r| r.name = v)
        });
        let saved = ui::picker(vec![], window, cx, |this: &mut Self, name, _, _| this.load(&name));
        let search = ui::text("Search stages", window, cx, |_: &mut Self, _, _, cx| cx.notify());
        Self {
            hub,
            n: 1,
            target: 0,
            name,
            saved,
            game: String::new(),
            search,
            in_ruleset: false,
        }
    }

    /// The saved ruleset of the game with this name.
    fn find(&self, name: &str) -> Option<Ruleset> {
        let game = self.hub.ctx.game_codename().unwrap_or_default();
        let found = saved_rulesets()
            .into_iter()
            .find(|r| r["name"] == name && r["videogame"] == game.as_str());
        found.map(|r| Ruleset::from_json(&r, &self.hub.stages()))
    }

    /// Replaces the ruleset edited with a saved one, or an empty one if there's none by that name.
    fn load(&self, name: &str) {
        let ruleset = self.find(name).unwrap_or_default();
        self.hub.edit_ruleset(self.target, |r| *r = ruleset);
    }

    /// Saves the ruleset edited under its name, or with `delete` removes the saved one.
    fn save(&mut self, delete: bool) {
        let mut r = self.hub.ruleset_for(self.target);
        r.videogame = self.hub.ctx.game_codename().unwrap_or_default();
        if r.name.is_empty() || r.videogame.is_empty() {
            return;
        }
        let mut all = saved_rulesets();
        all.retain(|s| !(s["name"] == r.name.as_str() && s["videogame"] == r.videogame.as_str()));
        if !delete {
            all.push(r.to_json(&self.hub.stages(), true));
        }
        if let Ok(bytes) = serde_json::to_vec_pretty(&all) {
            let _ = lightspeed_core::json::atomic_write(&file(), &bytes);
        }
        // The list of saved rulesets is read again
        self.game.clear();
    }
}

impl Render for RulesetView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let boards: Vec<(String, bool)> = {
            let boards = self.hub.boards.lock();
            boards.iter().enumerate().map(|(i, b)| (b.label(i + 1), b.own_ruleset)).collect()
        };
        self.target = self.target.min(boards.len() as i64);
        let target = self.target;
        let own = target > 0 && boards[target as usize - 1].1;
        let ruleset = self.hub.ruleset_for(target);
        let game = self.hub.ctx.game_codename().unwrap_or_default();
        if game != self.game {
            self.game = game.clone();
            let names: Vec<SharedString> = saved_rulesets()
                .iter()
                .filter(|r| r["videogame"] == game.as_str())
                .filter_map(|r| r["name"].as_str().map(SharedString::from))
                .collect();
            // A ruleset just saved is the one selected: reverting goes back to it
            let picked = names.iter().find(|n| n.as_ref() == ruleset.name).cloned();
            ui::set_items(&self.saved, names, window, cx);
            if let Some(name) = picked {
                ui::sync_pick(&self.saved, &name, window, cx);
            }
        }
        // What Revert goes back to: the saved ruleset selected, or an empty one
        let selected = self.saved.read(cx).selected_value().cloned().unwrap_or_default();
        let saved_as = self.find(&ruleset.name).is_some();
        let edited = ruleset != self.find(&selected).unwrap_or_default();
        let query = self.search.read(cx).value().to_lowercase();
        let in_ruleset = self.in_ruleset;
        ui::sync(&self.name, &ruleset.name, window, cx);
        let theme = cx.theme().clone();
        let (muted, blue) = (theme.muted_foreground, Hsla::from(rgb(0x4f8cff)));
        let hub = &self.hub;
        // A click handler changing the ruleset
        let alter = |f: Box<dyn Fn(&mut Ruleset)>| {
            let hub = hub.clone();
            move |_: &ClickEvent, _: &mut Window, _: &mut App| hub.edit_ruleset(target, &f)
        };
        let all = hub.stages();
        let listed = all.iter().filter(|s| {
            let code = s["codename"].as_str().unwrap_or("").to_string();
            let name = s["display_name"].as_str().or(s["name"].as_str()).unwrap_or(&code).to_lowercase();
            name.contains(&query) && (!in_ruleset || ruleset.neutral.contains(&code) || ruleset.counterpick.contains(&code))
        });
        let stages = listed.map(|s| {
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
                            h.edit_ruleset(target, |r| r.strike_order[i] = (n as i64 + d).max(1) as usize)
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
                hub.edit_ruleset(target, |r| r.ban_count = (r.ban_count as i64 + d).max(0) as usize)
            })
        };
        // Bans by the set's best-of, while there's no count for every set: (games, bans)
        let mut by_best_of: Vec<(i64, i64)> = ruleset
            .ban_by_max_games
            .iter()
            .filter_map(|(games, bans)| Some((games.parse().ok()?, bans.as_i64()?)))
            .collect();
        by_best_of.sort();
        let per_best_of = ruleset.ban_count == 0 && !by_best_of.is_empty();
        let set_bans = |rows: Vec<(i64, i64)>| {
            move |r: &mut Ruleset| r.ban_by_max_games = rows.iter().map(|(g, b)| (g.to_string(), (*b).into())).collect()
        };
        let fixed = ruleset.ban_count.max(by_best_of.first().map_or(0, |r| r.1) as usize);
        let ban_modes = [("Same every set", false), ("Depends on best-of", true)].map(|(label, best_of)| {
            let button = Button::new(label).small().flex_1().label(label);
            if best_of == per_best_of { button.primary() } else { button }.on_click(alter(Box::new(move |r| {
                // The count carries over: to best of 3 and 5, or back from the first best-of
                let rows = if best_of {
                    vec![(3, fixed as i64), (5, fixed as i64)]
                } else {
                    vec![]
                };
                r.ban_count = if best_of { 0 } else { fixed };
                set_bans(rows)(r)
            })))
        });
        let best_of_rows = by_best_of.iter().enumerate().map(|(i, &(games, bans))| {
            let rows = by_best_of.clone();
            let spin = |id: &str, value: i64, games_edited: bool| {
                let (h, rows) = (hub.clone(), rows.clone());
                div().w(px(70.)).flex().child(ui::spin(format!("{id}-{i}"), value, move |d, _, _| {
                    let mut rows = rows.clone();
                    if games_edited {
                        // Not onto a best-of that's already listed
                        let next = (games + d).clamp(1, 99);
                        if rows.iter().any(|r| r.0 == next) {
                            return;
                        }
                        rows[i].0 = next;
                    } else {
                        rows[i].1 = (bans + d).clamp(0, 20);
                    }
                    h.edit_ruleset(target, set_bans(rows))
                }))
            };
            let mut rest = rows.clone();
            rest.remove(i);
            h_flex()
                .gap_2()
                .child(Label::new("Best of").text_sm())
                .child(spin("games", games, true))
                .child(div().flex_1())
                .child(spin("bans", bans, false))
                .child(Label::new("stages").text_sm().text_color(muted))
                .child(
                    Button::new(("best-of-x", i))
                        .xsmall()
                        .icon(ui::icon("cancel"))
                        .tooltip("Remove this best-of")
                        .on_click(alter(Box::new(set_bans(rest)))),
                )
        });
        let mut more = by_best_of.clone();
        more.push((
            by_best_of.last().map_or(3, |r| (r.0 + 2).min(99)),
            by_best_of.last().map_or(0, |r| r.1),
        ));
        let (restart, own_hub, n) = (hub.clone(), hub.clone(), if target > 0 { target } else { self.n });
        let last = boards.len() as i64;
        let target_name = |n: i64| match boards.get((n - 1).max(0) as usize).filter(|_| n > 0) {
            Some((name, true)) => format!("{name} (own ruleset)"),
            Some((name, _)) => name.clone(),
            None => "All scoreboards".into(),
        };
        let names: Vec<String> = (0..=last).map(target_name).collect();
        let pick = cx.entity();
        let filter = |id: &'static str, label: &'static str, only: bool| {
            let button = Button::new(id).small().label(label);
            if only == in_ruleset { button.primary() } else { button }.on_click(cx.listener(move |v, _, _, cx| {
                v.in_ruleset = only;
                cx.notify();
            }))
        };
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
                    .child(bold("Applies to"))
                    .child(
                        Button::new("target")
                            .small()
                            .outline()
                            .dropdown_caret(true)
                            .label(target_name(target))
                            .dropdown_menu(move |menu, _, _| {
                                names.iter().enumerate().fold(menu, |menu, (i, name)| {
                                    let pick = pick.clone();
                                    menu.item(
                                        PopupMenuItem::new(name.clone())
                                            .checked(i as i64 == target)
                                            .on_click(move |_, _, cx| {
                                                pick.update(cx, |v, cx| {
                                                    v.target = i as i64;
                                                    cx.notify();
                                                })
                                            }),
                                    )
                                })
                            }),
                    )
                    .child(
                        Checkbox::new("own")
                            .label("Use its own ruleset")
                            .checked(own)
                            .disabled(target == 0)
                            .on_click(move |on, _, _| own_hub.set_own_ruleset(target, *on)),
                    )
                    .child(
                        Label::new(if own {
                            format!("Editing {}'s own ruleset.", boards[target as usize - 1].0)
                        } else {
                            "Editing the ruleset shared by all scoreboards.".into()
                        })
                        .text_sm()
                        .flex_1(),
                    )
                    .child(
                        Button::new("restart")
                            .small()
                            .icon(ui::icon("undo"))
                            .label("Restart stage strike")
                            .on_click(move |_, _, _| {
                                // The scoreboard picked, or all of them
                                for n in if target > 0 { target..=target } else { 1..=last } {
                                    let _ = restart.with(n, |b| b.strike.initialize());
                                }
                            }),
                    ),
            )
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
                    .when(edited, |row| row.child(Label::new("Edited").text_sm().text_color(theme.link)))
                    .child(
                        Button::new("revert")
                            .small()
                            .icon(ui::icon("undo"))
                            .label("Revert")
                            .tooltip("Back to the saved ruleset selected, undoing the changes made here")
                            .disabled(!edited)
                            .on_click(cx.listener(move |v, _, _, _| v.load(&selected))),
                    )
                    .child(
                        Button::new("delete-ruleset")
                            .small()
                            .icon(ui::icon("cancel"))
                            .label("Delete")
                            .tooltip("Delete the saved ruleset")
                            .disabled(!saved_as)
                            .on_click(cx.listener(|v, _, _, cx| {
                                v.save(true);
                                cx.notify();
                            })),
                    )
                    .child(
                        Button::new("save-ruleset")
                            .small()
                            .icon(ui::icon("save"))
                            .label(if saved_as { "Update" } else { "Save new" })
                            .disabled(ruleset.name.trim().is_empty())
                            .on_click(cx.listener(|v, _, _, cx| {
                                v.save(false);
                                cx.notify();
                            })),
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
                                            .child(count(unused, "not used", muted))
                                            .child(div().flex_1())
                                            .child(div().w(px(180.)).child(Input::new(&self.search).small()))
                                            .child(filter("all-stages", "All stages", false))
                                            .child(filter("in-ruleset", "In ruleset", true)),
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
                                ui::card("Bans after each game", "by the game's winner", cx)
                                    .child(h_flex().gap_1().children(ban_modes))
                                    .when(!per_best_of, |card| {
                                        card.child(
                                            h_flex()
                                                .gap_2()
                                                .child(Label::new("Winner bans").text_sm().flex_1())
                                                .child(div().w(px(70.)).flex().child(bans))
                                                .child(Label::new("stages").text_sm().text_color(muted)),
                                        )
                                    })
                                    .when(per_best_of, |card| {
                                        card.children(best_of_rows).child(
                                            Button::new("add-best-of")
                                                .small()
                                                .label("+ Add a best-of")
                                                .on_click(alter(Box::new(set_bans(more)))),
                                        )
                                    }),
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
        let n = if self.target > 0 { self.target } else { self.n };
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
