//! The main window: the tournament and game bar, the scoreboards, and the ruleset.

use crate::bracket::BracketView;
use crate::lists::{InfoView, PlayerListView};
use crate::panels::{BattleView, CommsView, DisplayView};
use crate::queue::QueueView;
use crate::ruleset::RulesetView;
use crate::scoreboard::{Rev, ScoreboardView};
use crate::settings::{PlayerDbView, SettingsView};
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
use lightspeed_core::json::py_str;
use lightspeed_logic::hub::Hub;
use lightspeed_startgg::lookup::normalize_event_url;
use lightspeed_tournament::{Event, Manager};
use serde_json::Value;
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::mpsc::UnboundedReceiver;

pub struct MainView {
    hub: Arc<Hub>,
    manager: Arc<Manager>,
    rev: Entity<Rev>,
    url: Entity<InputState>,
    game: Picker,
    games: Vec<(SharedString, String)>,
    boards: Vec<Entity<ScoreboardView>>,
    current: usize,
    ruleset: Entity<RulesetView>,
    battle: Entity<BattleView>,
    comms: Entity<CommsView>,
    display: Entity<DisplayView>,
    queue: Entity<QueueView>,
    bracket: Entity<BracketView>,
    list: Entity<PlayerListView>,
    info: Entity<InfoView>,
    /// Scoreboards, Team Battle, Commentary, Stream Queue, Bracket, Player List or Tournament Info on the left; Ruleset or Display on the right
    section: [usize; 2],
    tournament: String,
    status: String,
    address: String,
    /// Sets to pick from for the current scoreboard: (label, id)
    sets: Option<Vec<(String, Value)>>,
    /// Streams and stations to follow on the current scoreboard
    stations: Option<Vec<Value>>,
    settings: Entity<SettingsView>,
    players: Entity<PlayerDbView>,
    /// 0: the panels, 1: settings, 2: the player database
    page: usize,
}

impl MainView {
    pub fn new(
        hub: Arc<Hub>,
        manager: Arc<Manager>,
        mut events: UnboundedReceiver<Event>,
        port: u16,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let rev = cx.new(|_| Rev);
        // Redraw when the program state changes, a few times a second at most
        let mut changes = hub.ctx.state.subscribe();
        let r = rev.clone();
        cx.spawn(async move |_, cx| {
            while !matches!(changes.recv().await, Err(tokio::sync::broadcast::error::RecvError::Closed)) {
                cx.background_executor().timer(Duration::from_millis(50)).await;
                while changes.try_recv().is_ok() {}
                r.update(cx, |_, cx| cx.notify());
            }
        })
        .detach();
        cx.spawn(async move |this, cx| {
            while let Some(e) = events.recv().await {
                if this.update(cx, |v, cx| v.event(e, cx)).is_err() {
                    break;
                }
            }
        })
        .detach();
        cx.observe(&rev, |_, _, cx| cx.notify()).detach();
        // open_sets from the web: the set list of that scoreboard
        let (open, mut opened) = tokio::sync::mpsc::unbounded_channel::<i64>();
        let _ = hub.on_open_sets.set(Box::new(move |n| {
            let _ = open.send(n);
        }));
        cx.spawn(async move |this, cx| {
            while let Some(n) = opened.recv().await {
                let shown = this.update(cx, |v, cx| {
                    if (1..=v.boards.len() as i64).contains(&n) {
                        v.section[0] = 0;
                        v.select_board(n as usize - 1, cx);
                        v.sets = Some(vec![]);
                        v.manager.load_sets(false);
                    }
                });
                if shown.is_err() {
                    break;
                }
            }
        })
        .detach();

        let url = cx.new(|cx| InputState::new(window, cx).placeholder("start.gg event URL"));
        let saved = hub.ctx.settings.get_str("TOURNAMENT_URL").unwrap_or_default();
        url.update(cx, |s, cx| s.set_value(saved, window, cx));
        let games: Vec<(SharedString, String)> = hub
            .ctx
            .games
            .games()
            .iter()
            .map(|(code, g)| (g.get("name").map_or(code.clone(), py_str).into(), code.clone()))
            .collect();
        let game = ui::picker(
            games.iter().map(|g| g.0.clone()).collect(),
            window,
            cx,
            |this: &mut Self, label, _, _| {
                if let Some((_, code)) = this.games.iter().find(|g| g.0 == label) {
                    let (games, code) = (this.hub.ctx.games.clone(), code.clone());
                    std::thread::spawn(move || games.load_game(&code, false, false));
                }
            },
        );
        let board = cx.new(|cx| ScoreboardView::new(hub.clone(), 1, rev.clone(), window, cx));
        let settings = cx.new(|cx| SettingsView::new(hub.clone(), window, cx));
        let players = cx.new(|cx| PlayerDbView::new(hub.clone(), window, cx));
        let ruleset = cx.new(|cx| RulesetView::new(hub.clone(), &rev, window, cx));
        let battle = cx.new(|cx| BattleView::new(hub.clone(), rev.clone(), window, cx));
        let comms = cx.new(|cx| CommsView::new(hub.clone(), rev.clone(), cx));
        let display = cx.new(|cx| DisplayView::new(hub.clone(), &rev, cx));
        let queue = cx.new(|cx| QueueView::new(hub.clone(), &rev, window, cx));
        let bracket = cx.new(|cx| BracketView::new(hub.clone(), manager.clone(), &rev, window, cx));
        let list = cx.new(|cx| PlayerListView::new(hub.clone(), rev.clone(), cx));
        let info = cx.new(|cx| InfoView::new(hub.clone(), &rev, window, cx));
        let address = format!("http://{}:{port}", lightspeed_server::local_ip());
        Self {
            hub,
            manager,
            rev,
            url,
            game,
            games,
            boards: vec![board],
            current: 0,
            ruleset,
            battle,
            comms,
            display,
            queue,
            bracket,
            list,
            info,
            section: [0, 0],
            tournament: String::new(),
            status: String::new(),
            address,
            sets: None,
            stations: None,
            settings,
            players,
            page: 0,
        }
    }

    fn event(&mut self, e: Event, cx: &mut Context<Self>) {
        self.hub.tournament_event(&e);
        match e {
            Event::TournamentData(data) => {
                self.tournament = data.get("tournamentName").map(py_str).unwrap_or_default();
                if let Some(name) = data.get("eventName").map(py_str).filter(|n| !n.is_empty() && n != "None") {
                    self.tournament = format!("{} · {name}", self.tournament);
                }
            }
            Event::ActivityStarted(what) => self.status = format!("Loading {what}…"),
            Event::ActivityFinished(_) => self.status.clear(),
            Event::ProviderError { message, .. } | Event::TournamentError { message, .. } => self.status = message,
            Event::Stations(list) if self.stations.is_some() => self.stations = Some(list),
            Event::SetsData(data) if data["totalPages"] == 0 && self.sets.is_some() => {
                let sets = data["sets"].as_array().cloned().unwrap_or_default();
                self.sets = Some(
                    sets.iter()
                        .map(|s| {
                            let stream = s["stream"]
                                .as_str()
                                .filter(|s| !s.is_empty())
                                .map_or(String::new(), |s| format!(" · {s}"));
                            let label = format!(
                                "{} · {} vs {}{stream}",
                                py_str(&s["round_name"]),
                                py_str(&s["p1_name"]),
                                py_str(&s["p2_name"])
                            );
                            (label, s["id"].clone())
                        })
                        .collect(),
                );
            }
            _ => {}
        }
        cx.notify();
    }

    fn select_board(&mut self, i: usize, cx: &mut Context<Self>) {
        self.current = i;
        self.ruleset.update(cx, |r, cx| {
            r.n = i as i64 + 1;
            cx.notify();
        });
        cx.notify();
    }

    fn top_bar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let (load, clear) = (cx.entity(), cx.entity());
        h_flex()
            .gap_2()
            .p_2()
            .border_b_1()
            .border_color(cx.theme().border)
            .child(div().w(px(360.)).child(Input::new(&self.url).small()))
            .child(Button::new("load").small().label("Load").on_click(move |_, _, cx| {
                let v = load.read(cx);
                let url = normalize_event_url(v.url.read(cx).value().trim());
                v.hub.ctx.settings.set("TOURNAMENT_URL", url.clone().into());
                v.manager.set_tournament(&url, false);
            }))
            .child(Button::new("unload").small().ghost().label("Clear").on_click(move |_, window, cx| {
                clear.update(cx, |v, cx| {
                    v.hub.ctx.settings.set("TOURNAMENT_URL", Value::Null);
                    v.manager.set_tournament("", false);
                    v.url.update(cx, |s, cx| s.set_value("", window, cx));
                    v.tournament.clear();
                });
            }))
            .child(div().w(px(220.)).child(Select::new(&self.game).small().placeholder("Game")))
            .child(Label::new(self.tournament.clone()).text_sm())
            .child(div().flex_1())
            .child({
                let hub = self.hub.clone();
                Button::new("pull")
                    .small()
                    .ghost()
                    .label("Pull completed sets")
                    .on_click(move |_, _, _| {
                        hub.pull_completed_sets();
                    })
            })
            .child({
                let settings = self.hub.ctx.settings.clone();
                let left = self
                    .hub
                    .pull_remaining()
                    .map_or(String::new(), |r| format!(" ({}s)", r.max(0.).ceil()));
                Checkbox::new("auto-pull")
                    .label(format!("Auto{left}"))
                    .checked(!left.is_empty())
                    .on_click(move |on, _, _| settings.set("general.completed_sets_auto_pull", (*on).into()))
            })
            .children([(2usize, "Player database"), (1, "Settings")].map(|(page, label)| {
                Button::new(("page", page))
                    .small()
                    .when(self.page != page, |b| b.ghost())
                    .label(label)
                    .on_click(cx.listener(move |v, _, _, cx| {
                        v.page = if v.page == page { 0 } else { page };
                        cx.notify();
                    }))
            }))
            .child(Label::new(self.status.clone()).text_xs().text_color(cx.theme().muted_foreground))
            .child(Label::new(self.address.clone()).text_xs().text_color(cx.theme().muted_foreground))
    }

    fn sections(&self, side: usize, names: &[&str], cx: &mut Context<Self>) -> impl IntoElement {
        let me = cx.entity();
        TabBar::new(("sections", side))
            .selected_index(self.section[side])
            .children(names.iter().map(|n| Tab::new().label(n.to_string())))
            .on_click(move |i, _, cx| {
                me.update(cx, |v, cx| {
                    v.section[side] = *i;
                    cx.notify();
                })
            })
    }

    fn tabs(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let me = cx.entity();
        let (add, remove, sets, stations) = (me.clone(), me.clone(), me.clone(), me.clone());
        h_flex()
            .gap_1()
            .px_2()
            .child(
                TabBar::new("boards")
                    .selected_index(self.current)
                    .children(
                        self.hub
                            .boards
                            .lock()
                            .iter()
                            .enumerate()
                            .map(|(i, b)| Tab::new().label(b.label(i + 1))),
                    )
                    .on_click(move |i, _, cx| me.update(cx, |v, cx| v.select_board(*i, cx))),
            )
            .child(Button::new("add-board").small().ghost().label("+").on_click(move |_, _, cx| {
                add.update(cx, |v, cx| {
                    let n = v.hub.add_scoreboard();
                    v.select_board(n - 1, cx);
                })
            }))
            .child(Button::new("remove-board").small().ghost().label("−").on_click(move |_, _, cx| {
                remove.update(cx, |v, cx| {
                    v.hub.remove_scoreboard();
                    let last = v.hub.boards.lock().len() - 1;
                    v.select_board(v.current.min(last), cx);
                })
            }))
            .child(div().flex_1())
            .child(
                Button::new("stations")
                    .small()
                    .ghost()
                    .label("Track a stream or station…")
                    .on_click(move |_, _, cx| {
                        stations.update(cx, |v, cx| {
                            v.stations = Some(vec![]);
                            v.manager.load_stations();
                            cx.notify();
                        })
                    }),
            )
            .child(Button::new("sets").small().label("Load set").on_click(move |_, _, cx| {
                sets.update(cx, |v, cx| {
                    v.sets = Some(vec![]);
                    v.manager.load_sets(false);
                    cx.notify();
                })
            }))
    }

    fn set_list(&self, sets: &[(String, Value)], cx: &mut Context<Self>) -> impl IntoElement {
        let close = cx.entity();
        v_flex()
            .id("sets")
            .gap_1()
            .p_2()
            .max_h(px(320.))
            .border_1()
            .border_color(cx.theme().border)
            .rounded_md()
            .overflow_y_scrollbar()
            .child(
                h_flex()
                    .justify_between()
                    .child(Label::new(if sets.is_empty() { "Loading sets…" } else { "Pick a set" }).text_sm())
                    .child(Button::new("close-sets").small().ghost().label("Close").on_click(move |_, _, cx| {
                        close.update(cx, |v, cx| {
                            v.sets = None;
                            cx.notify();
                        })
                    })),
            )
            .children(sets.iter().enumerate().map(|(i, (label, id))| {
                let (me, id) = (cx.entity(), id.clone());
                Button::new(("set", i))
                    .small()
                    .ghost()
                    .label(label.clone())
                    .on_click(move |_, _, cx| {
                        me.update(cx, |v, cx| {
                            let no_mains = v.hub.ctx.settings.get_bool("general.force_no_mains_on_new_set_loads");
                            v.hub.load_set(v.current as i64 + 1, id.clone(), no_mains);
                            v.sets = None;
                            cx.notify();
                        })
                    })
            }))
    }
}

impl MainView {
    fn station_list(&self, stations: &[Value], cx: &mut Context<Self>) -> impl IntoElement {
        let close = cx.entity();
        let loaded = self.manager.provider().is_some();
        v_flex()
            .id("stations")
            .gap_1()
            .p_2()
            .max_h(px(320.))
            .border_1()
            .border_color(cx.theme().border)
            .rounded_md()
            .overflow_y_scrollbar()
            .child(
                h_flex()
                    .justify_between()
                    .child(
                        Label::new(match (loaded, stations.is_empty()) {
                            (false, _) => "Load a tournament to follow its streams and stations",
                            (true, true) => "Loading streams and stations…",
                            _ => "Follow a stream or station: its sets load on this scoreboard as they come up",
                        })
                        .text_sm(),
                    )
                    .child(
                        Button::new("close-stations")
                            .small()
                            .ghost()
                            .label("Close")
                            .on_click(move |_, _, cx| {
                                close.update(cx, |v, cx| {
                                    v.stations = None;
                                    cx.notify();
                                })
                            }),
                    ),
            )
            .children(stations.iter().enumerate().map(|(i, st)| {
                let kind = if st["type"] == "stream" { "Stream" } else { "Station" };
                let stream = st["stream"]
                    .as_str()
                    .filter(|s| !s.is_empty())
                    .map_or(String::new(), |s| format!(" · {s}"));
                let pick = |next: bool| {
                    let (me, mut st) = (cx.entity(), st.clone());
                    st["wait_for_next"] = next.into();
                    move |_: &ClickEvent, _: &mut Window, cx: &mut App| {
                        me.update(cx, |v, cx| {
                            v.hub.track_station(v.current as i64 + 1, st.clone());
                            v.stations = None;
                            cx.notify();
                        })
                    }
                };
                h_flex()
                    .gap_1()
                    .items_center()
                    .child(
                        Label::new(format!("{kind} {}{stream}", py_str(&st["identifier"])))
                            .text_sm()
                            .flex_1(),
                    )
                    .child(Button::new(("track", i)).small().label("Follow").on_click(pick(false)))
                    .child(
                        Button::new(("track-next", i))
                            .small()
                            .ghost()
                            .label("From its next set")
                            .on_click(pick(true)),
                    )
            }))
    }
}

impl Render for MainView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let game = self.hub.ctx.game_codename().unwrap_or_default();
        let label = self
            .games
            .iter()
            .find(|g| g.1 == game)
            .map_or(SharedString::default(), |g| g.0.clone());
        ui::sync_pick(&self.game, &label, window, cx);
        // Scoreboards added or removed from the dashboard
        let count = self.hub.boards.lock().len();
        self.boards.truncate(count);
        while self.boards.len() < count {
            let (hub, rev, n) = (self.hub.clone(), self.rev.clone(), self.boards.len() as i64 + 1);
            self.boards.push(cx.new(|cx| ScoreboardView::new(hub, n, rev, window, cx)));
        }
        self.current = self.current.min(count.saturating_sub(1));
        let sets = self.sets.clone();
        let stations = self.stations.clone();
        v_flex()
            .size_full()
            .bg(cx.theme().background)
            .text_color(cx.theme().foreground)
            .child(self.top_bar(cx))
            .when(self.page == 1, |c| c.child(div().flex_1().min_h_0().child(self.settings.clone())))
            .when(self.page == 2, |c| c.child(div().flex_1().min_h_0().child(self.players.clone())))
            .when(self.page == 0, |c| {
                c.child(
                    h_flex()
                        .flex_1()
                        .min_h_0()
                        .items_start()
                        .child(
                            v_flex()
                                .id("left")
                                .flex_1()
                                .min_w_0()
                                .h_full()
                                .overflow_y_scrollbar()
                                .child(self.sections(
                                    0,
                                    &[
                                        "Scoreboards",
                                        "Team Battle",
                                        "Commentary",
                                        "Stream Queue",
                                        "Bracket",
                                        "Player List",
                                        "Tournament Info",
                                    ],
                                    cx,
                                ))
                                .map(|left| match self.section[0] {
                                    0 => left
                                        .child(self.tabs(cx))
                                        .children(sets.map(|s| div().p_2().child(self.set_list(&s, cx))))
                                        .children(stations.map(|s| div().p_2().child(self.station_list(&s, cx))))
                                        .child(self.boards[self.current].clone()),
                                    1 => left.child(self.battle.clone()),
                                    2 => left.child(self.comms.clone()),
                                    3 => left.child(self.queue.clone()),
                                    4 => left.child(self.bracket.clone()),
                                    5 => left.child(self.list.clone()),
                                    _ => left.child(self.info.clone()),
                                }),
                        )
                        .child(
                            div()
                                .id("right")
                                .w(px(380.))
                                .flex_none()
                                .h_full()
                                .border_l_1()
                                .border_color(cx.theme().border)
                                .overflow_y_scrollbar()
                                .child(self.sections(1, &["Ruleset", "Display"], cx))
                                .map(|right| match self.section[1] {
                                    0 => right.child(self.ruleset.clone()),
                                    _ => right.child(self.display.clone()),
                                }),
                        ),
                )
            })
    }
}
