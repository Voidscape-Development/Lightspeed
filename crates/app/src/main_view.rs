//! The main window: the tournament and game bar, the scoreboards, and the ruleset.

use crate::bracket::BracketView;
use crate::lists::{InfoView, PlayerListView};
use crate::panels::{BattleView, CommsView, DisplayView};
use crate::queue::QueueView;
use crate::ruleset::RulesetView;
use crate::scoreboard::{Rev, ScoreboardView};
use crate::settings::{PlayerDbView, SettingsView};
use crate::theme::STATUS_OK;
use crate::ui::{self, Picker};
use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::input::{Input, InputState};
use gpui_kit::component::label::Label;
use gpui_kit::component::menu::{DropdownMenu, PopupMenuItem};
use gpui_kit::component::scroll::ScrollableElement;
use gpui_kit::component::select::Select;
use gpui_kit::component::tab::{Tab, TabBar};
use gpui_kit::component::{ActiveTheme, IconName, Sizable, h_flex, v_flex};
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

/// The widgets and their icons, in HyperDrive's order
const WIDGETS: [(&str, &str); 9] = [
    ("Scoreboard Manager", "list"),
    ("Ruleset", ""),
    ("Commentary", "mic"),
    ("Tournament Info", "info"),
    ("Crew/Team Battle", "info"),
    ("Player List", "list"),
    ("Bracket", "info"),
    ("Stream Queue", "list"),
    ("Display Controls", "eye"),
];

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
    /// The widget shown, an index of WIDGETS
    section: usize,
    /// The tournament and event loaded, and the line above them
    tournament: String,
    entrants: String,
    /// Whether the bar asks for a tournament's URL
    asking: bool,
    /// How many things are loading in the background
    busy: usize,
    status: String,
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
                        v.section = 0;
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
            section: 0,
            tournament: String::new(),
            entrants: "Tournament".into(),
            asking: false,
            busy: 0,
            status: String::new(),
            sets: None,
            stations: None,
            settings,
            players,
            page: 0,
        }
    }

    fn event(&mut self, e: Event, cx: &mut Context<Self>) {
        self.hub.tournament_event(&e);
        if let Event::SetsData(data) = &e
            && data["totalPages"] == 0
        {
            self.queue.update(cx, |q, cx| q.sets_loaded(data, cx));
        }
        match e {
            Event::TournamentData(data) => {
                self.tournament = data.get("tournamentName").map(py_str).unwrap_or_default();
                if let Some(name) = data.get("eventName").map(py_str).filter(|n| !n.is_empty() && n != "None") {
                    self.tournament = format!("{} · {name}", self.tournament);
                }
                self.entrants = match data.get("numEntrants").and_then(Value::as_i64) {
                    Some(n) if n > 0 => format!("Tournament · {n} entrants"),
                    _ => "Tournament".into(),
                };
            }
            Event::ActivityStarted(what) => {
                self.busy += 1;
                self.status = format!("Loading {what}…");
            }
            Event::ActivityFinished(_) => {
                self.busy = self.busy.saturating_sub(1);
                self.status.clear();
            }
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

    fn unload(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.hub.ctx.settings.set("TOURNAMENT_URL", Value::Null);
        self.manager.set_tournament("", false);
        self.url.update(cx, |s, cx| s.set_value("", window, cx));
        self.tournament.clear();
        cx.notify();
    }

    /// The command bar: the tournament and game that are loaded, completed sets, and the window's menu.
    fn top_bar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let t = cx.theme();
        let (muted, border, surface, accent) = (t.muted_foreground, t.border, t.popover, t.primary);
        let me = cx.entity();
        let shown = me.clone();
        let show = move |page: usize| {
            let me = shown.clone();
            move |_: &ClickEvent, _: &mut Window, cx: &mut App| {
                me.update(cx, |v, cx| {
                    v.page = if v.page == page { 0 } else { page };
                    cx.notify();
                })
            }
        };
        let tournament = if self.tournament.is_empty() {
            Button::new("tournament")
                .primary()
                .small()
                .label("Load tournament")
                .on_click(cx.listener(|v, _, _, cx| {
                    v.asking = !v.asking;
                    cx.notify();
                }))
                .into_any_element()
        } else {
            let me = me.clone();
            Button::new("tournament")
                .outline()
                .h(px(36.))
                .dropdown_caret(true)
                .child(
                    v_flex()
                        .items_start()
                        .max_w(px(360.))
                        .overflow_hidden()
                        .child(Label::new(self.entrants.clone()).text_xs().text_color(muted))
                        .child(Label::new(self.tournament.clone()).text_sm().font_weight(FontWeight::BOLD)),
                )
                .dropdown_menu(move |menu, _, _| {
                    let (repull, other, unload) = (me.clone(), me.clone(), me.clone());
                    menu.item(PopupMenuItem::new("Repull entrants").on_click(move |_, _, cx| repull.read(cx).manager.load_entrants()))
                        .item(PopupMenuItem::new("Load a different tournament…").on_click(move |_, _, cx| {
                            other.update(cx, |v, cx| {
                                v.asking = true;
                                cx.notify();
                            })
                        }))
                        .item(
                            PopupMenuItem::new("Unload tournament")
                                .on_click(move |_, window, cx| unload.update(cx, |v, cx| v.unload(window, cx))),
                        )
                })
                .into_any_element()
        };
        let (games, code) = (self.hub.ctx.games.clone(), self.hub.ctx.game_codename());
        let (status, detail) = match self.hub.pull_remaining() {
            Some(left) => (rgb(STATUS_OK).into(), format!("Next pull in {}s", left.max(0.).ceil())),
            None => (muted.opacity(0.5), "Auto pull off".into()),
        };
        let (settings, pull, pull_now) = (self.hub.ctx.settings.clone(), self.hub.clone(), self.hub.clone());
        h_flex()
            .relative()
            .gap_2()
            .px_3()
            .py_1p5()
            .bg(surface)
            .border_b_1()
            .border_color(border)
            .child(img(std::path::PathBuf::from("assets/icons/icon.png")).size_7().rounded(px(6.)))
            .child(tournament)
            .child(div().w(px(180.)).child(Select::new(&self.game).small().placeholder("Game")))
            .child(
                Button::new("game-menu")
                    .ghost()
                    .small()
                    .icon(IconName::ChevronDown)
                    .dropdown_menu(move |menu, _, _| {
                        let (games, code) = (games.clone(), code.clone());
                        menu.item(PopupMenuItem::new("Reload game assets").on_click(move |_, _, _| {
                            let (games, code) = (games.clone(), code.clone());
                            std::thread::spawn(move || {
                                games.load_games();
                                if let Some(code) = code {
                                    games.load_game(&code, false, true);
                                }
                            });
                        }))
                    }),
            )
            .child(div().flex_1())
            .child(Label::new(self.status.clone()).text_xs().text_color(muted))
            .child(
                Button::new("completed-sets")
                    .outline()
                    .small()
                    .rounded(px(15.))
                    .child(
                        h_flex()
                            .gap_2()
                            .child(div().size_2().rounded_full().bg(status))
                            .child(Label::new("Completed sets").text_sm().font_weight(FontWeight::BOLD))
                            .child(Label::new(detail).text_sm().text_color(muted)),
                    )
                    .dropdown_menu(move |menu, _, _| {
                        let (settings, pull) = (settings.clone(), pull.clone());
                        let on = settings.get_bool("general.completed_sets_auto_pull");
                        menu.item(
                            PopupMenuItem::new("Auto pull")
                                .checked(on)
                                .on_click(move |_, _, _| settings.set("general.completed_sets_auto_pull", (!on).into())),
                        )
                        .item(PopupMenuItem::new("Pull completed sets now").on_click(move |_, _, _| {
                            pull.pull_completed_sets();
                        }))
                    }),
            )
            .child(
                Button::new("pull")
                    .ghost()
                    .small()
                    .child(ui::icon("refresh").size(px(18.)))
                    .tooltip("Pull completed sets now")
                    .on_click(move |_, _, _| {
                        pull_now.pull_completed_sets();
                    }),
            )
            .child(div().w(px(1.)).h(px(26.)).bg(border))
            .child(
                Button::new("players")
                    .ghost()
                    .small()
                    .child(ui::icon("db").size(px(18.)))
                    .tooltip("Player database")
                    .on_click(show.clone()(2)),
            )
            .child(
                Button::new("menu")
                    .ghost()
                    .small()
                    .child(ui::icon("menu").size(px(18.)))
                    .dropdown_menu_with_anchor(Anchor::TopRight, move |menu, _, _| {
                        menu.item(PopupMenuItem::new("Player database").icon(ui::icon("db")).on_click(show(2)))
                            .separator()
                            .link("Report a bug", "https://github.com/Voidscape-Development/HyperDrive/issues")
                            .link(
                                "Contribute to the Asset Database",
                                "https://github.com/joaorb64/StreamHelperAssets/",
                            )
                            .separator()
                            .item(PopupMenuItem::new("Settings").icon(ui::icon("settings")).on_click(show(1)))
                    }),
            )
            // Something is loading in the background
            .when(self.busy > 0, |bar| {
                bar.child(div().absolute().bottom_0().left_0().right_0().h(px(2.)).bg(accent))
            })
    }

    /// Asks for the tournament to load, under the bar.
    fn ask_url(&self, cx: &mut Context<Self>) -> impl IntoElement {
        h_flex()
            .gap_2()
            .px_3()
            .py_2()
            .bg(cx.theme().popover)
            .border_b_1()
            .border_color(cx.theme().border)
            .child(Label::new("Tournament").text_sm().font_weight(FontWeight::BOLD))
            .child(div().w(px(460.)).child(Input::new(&self.url).small()))
            .child(
                Button::new("load")
                    .primary()
                    .small()
                    .label("Load")
                    .on_click(cx.listener(|v, _, _, cx| {
                        let url = normalize_event_url(v.url.read(cx).value().trim());
                        v.hub.ctx.settings.set("TOURNAMENT_URL", url.clone().into());
                        v.manager.set_tournament(&url, false);
                        v.asking = false;
                        cx.notify();
                    })),
            )
            .child(Button::new("cancel").small().label("Cancel").on_click(cx.listener(|v, _, _, cx| {
                v.asking = false;
                cx.notify();
            })))
    }

    /// The widgets' tabs, in HyperDrive's order.
    fn widgets(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let me = cx.entity();
        TabBar::new("widgets")
            .underline()
            .px_2()
            .selected_index(self.section)
            .children(WIDGETS.map(|(name, icon)| {
                let tab = Tab::new().label(name);
                if icon.is_empty() {
                    tab
                } else {
                    tab.prefix(ui::icon(icon).small().mr_1())
                }
            }))
            .on_click(move |i, _, cx| {
                me.update(cx, |v, cx| {
                    v.section = *i;
                    cx.notify();
                })
            })
    }

    /// The scoreboards' tabs, and the buttons adding and removing one.
    fn tabs(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let me = cx.entity();
        let (add, remove) = (me.clone(), me.clone());
        h_flex()
            .gap_1()
            .px_2()
            .pt_1()
            .child(
                TabBar::new("boards")
                    .underline()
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
            .child(div().flex_1())
            .child(Button::new("remove-board").small().label("−").on_click(move |_, _, cx| {
                remove.update(cx, |v, cx| {
                    v.hub.remove_scoreboard();
                    let last = v.hub.boards.lock().len() - 1;
                    v.select_board(v.current.min(last), cx);
                })
            }))
            .child(Button::new("add-board").small().label("+ Scoreboard").on_click(move |_, _, cx| {
                add.update(cx, |v, cx| {
                    let n = v.hub.add_scoreboard();
                    v.select_board(n - 1, cx);
                })
            }))
    }

    /// The scoreboard's set and station buttons, and where to edit it from a browser.
    fn board_footer(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let pick = |id: &'static str, icon: &str, label: &'static str, stations: bool| {
            Button::new(id)
                .small()
                .flex_1()
                .icon(ui::icon(icon))
                .label(label)
                .on_click(cx.listener(move |v, _, _, cx| {
                    if stations {
                        v.stations = Some(vec![]);
                        v.manager.load_stations();
                    } else {
                        v.sets = Some(vec![]);
                        v.manager.load_sets(false);
                    }
                    cx.notify();
                }))
        };
        v_flex()
            .gap_2()
            .child(h_flex().gap_2().child(pick("sets", "list", "Load a set…", false)).child(pick(
                "stations",
                "station",
                "Track a stream or station…",
                true,
            )))
            .child(ui::web_page(&self.hub, "scoreboard", "to edit the scoreboard remotely."))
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
                    .child(Button::new("close-sets").small().label("Close").on_click(move |_, _, cx| {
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
                    .child(Button::new("close-stations").small().label("Close").on_click(move |_, _, cx| {
                        close.update(cx, |v, cx| {
                            v.stations = None;
                            cx.notify();
                        })
                    })),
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
        let page = |title: &'static str, view: AnyView, cx: &mut Context<Self>| {
            let header = h_flex()
                .px_3()
                .py_2()
                .border_b_1()
                .border_color(cx.theme().border)
                .child(Label::new(title).font_weight(FontWeight::BOLD).flex_1())
                .child(
                    Button::new("close-page")
                        .small()
                        .label("Close")
                        .on_click(cx.listener(|v, _, _, cx| {
                            v.page = 0;
                            cx.notify();
                        })),
                );
            v_flex()
                .flex_1()
                .min_h_0()
                .child(header)
                .child(div().flex_1().min_h_0().child(view))
        };
        v_flex()
            .size_full()
            .bg(cx.theme().background)
            .text_color(cx.theme().foreground)
            .child(self.top_bar(cx))
            .when(self.asking, |c| c.child(self.ask_url(cx)))
            .when(self.page == 1, |c| c.child(page("Settings", self.settings.clone().into(), cx)))
            .when(self.page == 2, |c| {
                c.child(page("Player database", self.players.clone().into(), cx))
            })
            .when(self.page == 0, |c| {
                c.child(self.widgets(cx))
                    .child(v_flex().id("widget").flex_1().min_h_0().overflow_y_scrollbar().map(|w| {
                        match self.section {
                            0 => w.child(self.tabs(cx)).child(
                                ui::group("", cx)
                                    .m_2()
                                    .mt_0()
                                    .p_3()
                                    .gap_3()
                                    .child(self.boards[self.current].clone())
                                    .child(self.board_footer(cx))
                                    .children(sets.map(|s| self.set_list(&s, cx).into_any_element()))
                                    .children(stations.map(|s| self.station_list(&s, cx).into_any_element())),
                            ),
                            1 => w.child(self.ruleset.clone()),
                            2 => w.child(self.comms.clone()),
                            3 => w.child(self.info.clone()),
                            4 => w.child(self.battle.clone()),
                            5 => w.child(self.list.clone()),
                            6 => w.child(self.bracket.clone()),
                            7 => w.child(self.queue.clone()),
                            _ => w.child(self.display.clone()),
                        }
                    }))
            })
    }
}
