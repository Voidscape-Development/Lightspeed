//! A scoreboard's panel: the set's phase, match, best of and score, and each team's players.

use crate::ui::{self, Picker};
use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::checkbox::Checkbox;
use gpui_kit::component::input::{Input, InputState};
use gpui_kit::component::label::Label;
use gpui_kit::component::select::Select;
use gpui_kit::component::{ActiveTheme, Sizable, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::*;
use lightspeed_logic::hub::{Board, Hub};
use lightspeed_logic::scoreboard::{Pick, Player, save_player};
use serde_json::Value;
use std::sync::Arc;

/// Bumped when the program state changes, so every panel redraws from the model.
pub struct Rev;

fn edit(hub: &Hub, n: i64, f: impl FnOnce(&mut Board)) {
    let _ = hub.with(n, f);
}

/// The character pickers' labels, with each one's character key.
fn characters(hub: &Hub) -> Vec<(SharedString, String)> {
    hub.ctx
        .games
        .character_items()
        .into_iter()
        .map(|i| (i.label.into(), i.data["en_name"].as_str().unwrap_or("").to_string()))
        .collect()
}

/// Where a player card's player is: a scoreboard's (n, team, player), the team battle's (team, player) or a commentator.
#[derive(Clone, Copy)]
pub enum Seat {
    Board(i64, usize, usize),
    Battle(usize, usize),
    Comm(usize),
    List(usize, usize),
}

impl Seat {
    fn get(self, hub: &Hub) -> Option<Player> {
        match self {
            Seat::Board(n, t, p) => hub
                .with(n, |b| b.sb.teams.get(t).and_then(|x| x.players.get(p)).cloned())
                .ok()
                .flatten(),
            Seat::Battle(t, p) => hub.battle.lock().teams[t].players.get(p).map(|x| x.info.clone()),
            Seat::Comm(i) => hub.comms.lock().players.get(i).cloned(),
            Seat::List(s, p) => hub.players.lock().slots.get(s).and_then(|x| x.players.get(p)).cloned(),
        }
    }

    fn edit(self, hub: &Hub, f: impl FnOnce(&mut Player)) {
        match self {
            Seat::Board(n, t, p) => edit(hub, n, |b| b.sb.edit(t, p, f)),
            Seat::Battle(t, p) => hub.battle.lock().edit((t, p), f),
            Seat::Comm(i) => hub.comms.lock().edit(i, f),
            Seat::List(s, p) => hub.players.lock().edit(s, p, f),
        }
    }

    fn clear(self, hub: &Hub) {
        match self {
            Seat::Board(n, t, p) => edit(hub, n, |b| b.sb.clear_player(t, p, false)),
            Seat::Battle(t, p) => hub.battle.lock().clear_player((t, p)),
            Seat::Comm(i) => hub.comms.lock().set_data(i, &Value::Null, true, true, false),
            Seat::List(s, p) => hub.players.lock().clear_player(s, p),
        }
    }
}

pub struct PlayerCard {
    hub: Arc<Hub>,
    seat: Seat,
    texts: Vec<(&'static str, Entity<InputState>)>,
    country: Picker,
    countries: Vec<(SharedString, String)>,
    slots: Vec<(Picker, Picker, String)>,
    game: String,
}

impl PlayerCard {
    pub fn new(hub: Arc<Hub>, seat: Seat, rev: &Entity<Rev>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        cx.observe(rev, |_, _, cx| cx.notify()).detach();
        let fields = [
            ("team", "Sponsor"),
            ("name", "Tag"),
            ("real_name", "Name"),
            ("twitter", "Twitter"),
            ("pronoun", "Pronouns"),
            ("custom_textbox", "Custom"),
        ];
        let texts = fields
            .into_iter()
            .map(|(key, placeholder)| {
                let input = ui::text(placeholder, window, cx, move |this: &mut Self, v, _, _| {
                    this.seat.edit(&this.hub, |pl| *pl.text_mut(key).unwrap() = v);
                });
                (key, input)
            })
            .collect();
        let mut countries: Vec<(SharedString, String)> = hub
            .ctx
            .countries
            .countries
            .iter()
            .map(|(code, c)| (format!("{} ({code})", c["name"].as_str().unwrap_or("")).into(), code.clone()))
            .collect();
        countries.sort();
        let country = ui::picker(
            countries.iter().map(|c| c.0.clone()).collect(),
            window,
            cx,
            |this: &mut Self, label, _, _| {
                let code = this
                    .countries
                    .iter()
                    .find(|c| c.0 == label)
                    .map(|c| c.1.clone())
                    .unwrap_or_default();
                this.seat.edit(&this.hub, |pl| (pl.country, pl.state) = (code, String::new()));
            },
        );
        Self {
            hub,
            seat,
            texts,
            country,
            countries,
            slots: vec![],
            game: String::new(),
        }
    }

    fn slot(&self, i: usize, window: &mut Window, cx: &mut Context<Self>) -> (Picker, Picker, String) {
        let chars = characters(&self.hub);
        let character = ui::picker(
            chars.iter().map(|c| c.0.clone()).collect(),
            window,
            cx,
            move |this: &mut Self, label, _, _| {
                let key = characters(&this.hub)
                    .into_iter()
                    .find(|c| c.0 == label)
                    .map(|c| c.1)
                    .unwrap_or_default();
                this.seat.edit(&this.hub, |pl| {
                    pl.picks[i] = Pick {
                        character: key,
                        ..Default::default()
                    }
                });
            },
        );
        let skin = ui::picker(vec![], window, cx, move |this: &mut Self, label, _, _| {
            let key = this
                .seat
                .get(&this.hub)
                .and_then(|pl| pl.picks.get(i).map(|c| c.character.clone()))
                .unwrap_or_default();
            let skin = this
                .hub
                .ctx
                .games
                .skin_items(&key)
                .iter()
                .position(|s| s.label == label.as_ref())
                .unwrap_or(0);
            this.seat.edit(&this.hub, |pl| pl.picks[i].skin = skin as i64);
        });
        (character, skin, String::new())
    }
}

impl Render for PlayerCard {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let Some(player) = self.seat.get(&self.hub) else {
            return div();
        };
        let game = self.hub.ctx.game_codename().unwrap_or_default();
        if game != self.game || self.slots.len() != player.picks.len() {
            self.game = game;
            self.slots = (0..player.picks.len()).map(|i| self.slot(i, window, cx)).collect();
        }
        sync_player(self, &player, window, cx);
        let seat = self.seat;
        let input = |key: &str| Input::new(&self.texts.iter().find(|x| x.0 == key).unwrap().1).small();
        let (save, clear) = (self.hub.clone(), self.hub.clone());
        v_flex()
            .gap_1()
            .p_2()
            .border_1()
            .border_color(cx.theme().border)
            .rounded_md()
            .child(
                h_flex()
                    .gap_1()
                    .child(div().w(px(90.)).child(input("team")))
                    .child(div().flex_1().child(input("name")))
                    .child(Button::new("save").small().ghost().label("Save").on_click(move |_, _, _| {
                        if let Some(pl) = seat.get(&save) {
                            save_player(&save.ctx, &pl);
                        }
                    }))
                    .child(
                        Button::new("clear")
                            .small()
                            .ghost()
                            .label("Clear")
                            .on_click(move |_, _, _| seat.clear(&clear)),
                    ),
            )
            .child(
                h_flex()
                    .gap_1()
                    .child(div().flex_1().child(input("real_name")))
                    .child(div().flex_1().child(input("twitter")))
                    .child(div().w(px(90.)).child(input("pronoun"))),
            )
            .child(
                h_flex()
                    .gap_1()
                    .child(div().flex_1().child(Select::new(&self.country).small().placeholder("Country")))
                    .child(div().flex_1().child(input("custom_textbox"))),
            )
            .children(self.slots.iter().map(|(character, skin, _)| {
                h_flex()
                    .gap_1()
                    .child(div().flex_1().child(Select::new(character).small().placeholder("Character")))
                    .child(div().w(px(140.)).child(Select::new(skin).small().placeholder("Skin")))
            }))
    }
}

fn sync_player(card: &mut PlayerCard, player: &Player, window: &mut Window, cx: &mut Context<PlayerCard>) {
    for (key, value) in player.texts() {
        if let Some((_, input)) = card.texts.iter().find(|x| x.0 == key) {
            ui::sync(input, value, window, cx);
        }
    }
    let country = card
        .countries
        .iter()
        .find(|c| c.1 == player.country)
        .map_or(SharedString::default(), |c| c.0.clone());
    ui::sync_pick(&card.country, &country, window, cx);
    let chars = characters(&card.hub);
    for (i, pick) in player.picks.iter().enumerate() {
        let Some((character, skin, shown)) = card.slots.get_mut(i) else {
            continue;
        };
        let label = chars
            .iter()
            .find(|c| c.1 == pick.character)
            .map_or(SharedString::default(), |c| c.0.clone());
        ui::sync_pick(character, &label, window, cx);
        let skins = card.hub.ctx.games.skin_items(&pick.character);
        if *shown != pick.character {
            *shown = pick.character.clone();
            ui::set_items(skin, skins.iter().map(|s| s.label.clone().into()).collect(), window, cx);
        }
        let skin_label = skins.get(pick.skin.max(0) as usize).map_or(String::new(), |s| s.label.clone());
        ui::sync_pick(skin, &skin_label, window, cx);
    }
}

pub struct ScoreboardView {
    hub: Arc<Hub>,
    rev: Entity<Rev>,
    pub n: i64,
    phase: Entity<InputState>,
    round: Entity<InputState>,
    team_names: [Entity<InputState>; 2],
    colors: [Entity<InputState>; 2],
    cards: [Vec<Entity<PlayerCard>>; 2],
    games: Entity<crate::games::GamesView>,
}

impl ScoreboardView {
    pub fn new(hub: Arc<Hub>, n: i64, rev: Entity<Rev>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        cx.observe(&rev, |_, _, cx| cx.notify()).detach();
        let phase = ui::text("Phase", window, cx, |this: &mut Self, v, _, _| {
            edit(&this.hub, this.n, |b| b.sb.set_phase(&v))
        });
        let round = ui::text("Match", window, cx, |this: &mut Self, v, _, _| {
            edit(&this.hub, this.n, |b| b.sb.set_match(&v))
        });
        let team_names = [0, 1].map(|t| {
            ui::text("Team name", window, cx, move |this: &mut Self, v, _, _| {
                edit(&this.hub, this.n, |b| b.sb.edit_team(t, |tm| tm.name = v))
            })
        });
        let colors = [0, 1].map(|t| {
            ui::text("#rrggbb", window, cx, move |this: &mut Self, v, _, _| {
                if v.len() == 7 && v.starts_with('#') {
                    edit(&this.hub, this.n, |b| b.sb.set_team_color(t, &Value::from(v), false));
                }
            })
        });
        let games = cx.new(|cx| crate::games::GamesView::new(hub.clone(), n, &rev, window, cx));
        // The tracking bar's countdowns
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(std::time::Duration::from_secs(1)).await;
                let ticked = this.update(cx, |v, cx| {
                    if v.hub.with(v.n, |b| b.track.data.is_some() || b.track.next.is_some()) == Ok(true) {
                        cx.notify()
                    }
                });
                if ticked.is_err() {
                    break;
                }
            }
        })
        .detach();
        Self {
            games,
            hub,
            rev,
            n,
            phase,
            round,
            team_names,
            colors,
            cards: Default::default(),
        }
    }

    fn team(&self, t: usize, losers: bool, cx: &mut Context<Self>) -> impl IntoElement {
        let hub = self.hub.clone();
        let n = self.n;
        v_flex()
            .flex_1()
            .gap_2()
            .child(
                h_flex()
                    .gap_1()
                    .child(div().flex_1().child(Input::new(&self.team_names[t]).small()))
                    .child(div().w(px(90.)).child(Input::new(&self.colors[t]).small()))
                    .child(
                        Checkbox::new(("losers", t))
                            .label("[L]")
                            .checked(losers)
                            .on_click(move |checked, _, _| {
                                let losers = *checked;
                                let _ = hub.with(n, |b| b.sb.edit_team(t, |tm| tm.losers = losers));
                            }),
                    ),
            )
            .children(self.cards[t].iter().cloned())
            .text_color(cx.theme().foreground)
    }
}

impl ScoreboardView {
    /// What the scoreboard follows, when its next update is, and a stream's or station's next set.
    fn tracking(&self, cx: &mut Context<Self>) -> Option<impl IntoElement + use<>> {
        let t = self.hub.with(self.n, |b| b.track.clone()).ok()?;
        let mode = t.mode().map(str::to_string);
        if mode.is_none() && t.next.is_none() {
            return None;
        }
        let ident = t
            .station
            .as_ref()
            .map(|s| lightspeed_core::json::py_str(&s["identifier"]))
            .unwrap_or_default();
        let what = match mode.as_deref() {
            Some("stream") => format!("Following stream {ident}"),
            Some("station") => format!("Following station {ident}"),
            _ => "Keeping the set updated".into(),
        };
        let left = |at: f64| (at - lightspeed_logic::queue::now()).ceil().max(0.);
        let when = t.next_run.map_or("updating…".into(), |at| format!("next update in {}s", left(at)));
        let (n, stop, hold, load) = (self.n, self.hub.clone(), self.hub.clone(), self.hub.clone());
        Some(
            h_flex()
                .gap_2()
                .items_center()
                .p_2()
                .rounded_md()
                .bg(cx.theme().secondary)
                .child(Label::new(format!("{what} · {when}")).text_sm().flex_1())
                .children(t.next.map(|(data, at, held)| {
                    let id = lightspeed_core::json::py_str(&data["id"]);
                    let label = if held {
                        format!("Next set {id}: held")
                    } else {
                        format!("Next set {id} in {}s", left(at))
                    };
                    h_flex()
                        .gap_1()
                        .items_center()
                        .child(Label::new(label).text_sm())
                        .when(!held, |c| {
                            c.child(
                                Button::new("hold")
                                    .small()
                                    .ghost()
                                    .label("Hold")
                                    .on_click(move |_, _, _| hold.next_set(n, false)),
                            )
                        })
                        .child(
                            Button::new("load-next")
                                .small()
                                .label("Load now")
                                .on_click(move |_, _, _| load.next_set(n, true)),
                        )
                }))
                .child(
                    Button::new("stop")
                        .small()
                        .ghost()
                        .label("Stop")
                        .on_click(move |_, _, _| stop.stop_tracking(n, true)),
                ),
        )
    }
}

impl Render for ScoreboardView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let Ok(sb) = self.hub.with(self.n, |b| {
            let sb = &b.sb;
            (
                sb.phase.clone(),
                sb.round.clone(),
                sb.teams.clone(),
                sb.score,
                sb.best_of,
                sb.characters as i64,
            )
        }) else {
            return div();
        };
        let (phase, round, teams, score, best_of, characters) = sb;
        ui::sync(&self.phase, &phase, window, cx);
        ui::sync(&self.round, &round, window, cx);
        for t in 0..2 {
            ui::sync(&self.team_names[t], &teams[t].name, window, cx);
            ui::sync(&self.colors[t], &teams[t].color, window, cx);
            let count = teams[t].players.len();
            self.cards[t].truncate(count);
            while self.cards[t].len() < count {
                let p = self.cards[t].len();
                let (hub, n, rev) = (self.hub.clone(), self.n, self.rev.clone());
                self.cards[t].push(cx.new(|cx| PlayerCard::new(hub, Seat::Board(n, t, p), &rev, window, cx)));
            }
        }
        let hub = self.hub.clone();
        let n = self.n;
        let step = move |f: fn(&mut Board, i64)| {
            let hub = hub.clone();
            move |d: i64, _: &mut Window, _: &mut App| {
                let _ = hub.with(n, |b| f(b, d));
            }
        };
        let act = |id: &'static str, label: &'static str, f: fn(&mut Board)| {
            let hub = self.hub.clone();
            Button::new(id).small().label(label).on_click(move |_, _, _| {
                let _ = hub.with(n, f);
            })
        };
        let players = teams[0].players.len() as i64;
        v_flex()
            .gap_3()
            .p_3()
            .children(self.tracking(cx))
            .child(
                h_flex()
                    .gap_2()
                    .child(div().flex_1().child(Input::new(&self.phase).small()))
                    .child(div().flex_1().child(Input::new(&self.round).small()))
                    .child(ui::stepper(
                        "bo",
                        "Best of",
                        best_of,
                        step(|b, d| b.sb.set_best_of(b.sb.best_of + d * 2 - (b.sb.best_of == 0 && d > 0) as i64)),
                    )),
            )
            .child(
                h_flex()
                    .gap_3()
                    .items_center()
                    .child(ui::stepper(
                        "s1",
                        "Score",
                        score[0],
                        step(|b, d| b.sb.set_score(0, b.sb.score[0] + d)),
                    ))
                    .child(ui::stepper("s2", "", score[1], step(|b, d| b.sb.set_score(1, b.sb.score[1] + d))))
                    .child(act("swap", "Swap", |b| b.sb.swap_teams()))
                    .child(act("reset", "Reset score", |b| (0..2).for_each(|t| b.sb.set_score(t, 0))))
                    .child(act("clear", "Clear all", |b| {
                        b.sb.clear_all(false);
                        b.clear_set();
                    }))
                    .child(ui::stepper(
                        "ppt",
                        "Players",
                        players,
                        step(|b, d| b.sb.set_players_per_team((b.sb.teams[0].players.len() as i64 + d).max(1) as usize)),
                    ))
                    .child(ui::stepper(
                        "cpp",
                        "Characters",
                        characters,
                        step(|b, d| b.sb.set_characters_per_player((b.sb.characters as i64 + d).max(1) as usize)),
                    )),
            )
            .child(self.games.clone())
            .child(
                h_flex()
                    .gap_3()
                    .items_start()
                    .child(self.team(0, teams[0].losers, cx))
                    .child(self.team(1, teams[1].losers, cx)),
            )
            .child(
                Label::new(format!("Scoreboard {}", self.n))
                    .text_xs()
                    .text_color(cx.theme().muted_foreground),
            )
    }
}
