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
use gpui_kit::component::dock::{
    BasePanel, DockArea, DockEvent, DockLayout, DockPlacement, DockSkin, Panel, PanelEvent, PanelId, panel_handle, register_panel,
};
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::label::Label;
use gpui_kit::component::menu::{DropdownMenu, PopupMenu, PopupMenuItem};
use gpui_kit::component::scroll::ScrollableElement;
use gpui_kit::component::select::Select;
use gpui_kit::component::tab::{Tab, TabBar};
use gpui_kit::component::{ActiveTheme, IconName, Sizable, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::*;
use lightspeed_core::json::py_str;
use lightspeed_logic::hub::Hub;
use lightspeed_startgg::client::Client;
use lightspeed_startgg::lookup::{LookupError, Parsed, fetch_tournament_events, parse_tournament_input, parse_tournament_link};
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

/// Where the arrangement of the widgets is kept in the settings: the one in use, the saved
/// workspaces by name, and the name of the one last picked
const LAYOUT: &str = "lightspeed.layout";
const WORKSPACES: &str = "lightspeed.workspaces";
const WORKSPACE: &str = "lightspeed.workspace";

/// One of the widgets as a dockable panel.
pub struct Widget {
    ix: usize,
    view: AnyView,
    focus: FocusHandle,
    dock: WeakEntity<DockArea>,
    /// Its own window, while it's out of the tabs
    window: Option<AnyWindowHandle>,
}

/// Takes a widget out of the tabs into a window of its own; closing it puts it back.
fn pop_out(me: Entity<Widget>, window: &mut Window, cx: &mut App) {
    let widget = me.read(cx);
    let (dock, view, name, main) = (
        widget.dock.clone(),
        widget.view.clone(),
        WIDGETS[widget.ix].0,
        window.window_handle(),
    );
    let _ = dock.update(cx, |d, cx| d.remove_panel(me.clone(), window, cx));
    let options = WindowOptions {
        window_bounds: Some(WindowBounds::centered(None, size(px(960.), px(720.)), cx)),
        ..Default::default()
    };
    let this = me.clone();
    let opened = gpui_kit::open_window(options, cx, move |window, cx| {
        window.set_window_title(name);
        window.on_window_should_close(cx, move |_, cx| {
            me.update(cx, |w, _| w.window = None);
            let _ = main.update(cx, |_, window, cx| {
                dock.update(cx, |d, cx| {
                    d.add_panel_view(panel_handle(me.clone()), DockPlacement::Center, None, window, cx)
                })
            });
            true
        });
        cx.new(|_| Detached(view))
    });
    cx.spawn(async move |cx| {
        if let Ok((handle, _)) = opened.await {
            this.update(cx, |w, _| w.window = Some(handle));
        }
    })
    .detach();
}

impl Widget {
    /// Closes its own window, if it's in one, without putting it back in the tabs.
    fn close_window(&mut self, cx: &mut Context<Self>) {
        if let Some(handle) = self.window.take() {
            let _ = handle.update(cx, |_, window, _| window.remove_window());
        }
    }
}

/// A widget in a window of its own.
struct Detached(AnyView);

impl Render for Detached {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .id("detached")
            .size_full()
            .bg(cx.theme().background)
            .text_color(cx.theme().foreground)
            .overflow_y_scrollbar()
            .child(self.0.clone())
    }
}

impl EventEmitter<PanelEvent> for Widget {}

impl Focusable for Widget {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl BasePanel for Widget {
    fn panel_name(&self) -> &'static str {
        WIDGETS[self.ix].0
    }
}

impl Panel for Widget {
    fn title(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let (name, icon) = WIDGETS[self.ix];
        h_flex()
            .gap_1p5()
            .when(!icon.is_empty(), |t| t.child(ui::icon(icon).small()))
            .child(name)
    }

    fn inner_padding(&self, _: &App) -> bool {
        false
    }

    fn dropdown_menu(&mut self, menu: PopupMenu, _: &mut Window, cx: &mut Context<Self>) -> PopupMenu {
        let me = cx.entity();
        menu.item(PopupMenuItem::new("Open in its own window").on_click(move |_, window, cx| pop_out(me.clone(), window, cx)))
    }
}

impl Render for Widget {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div().id("widget").size_full().overflow_y_scrollbar().child(self.view.clone())
    }
}

/// The Scoreboard Manager, drawn by the window: it holds the scoreboards and their set lists.
struct Boards(WeakEntity<MainView>, bool);

impl Render for Boards {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let Some(main) = self.0.upgrade() else {
            return div().into_any_element();
        };
        if !std::mem::replace(&mut self.1, true) {
            cx.observe(&main, |_, _, cx| cx.notify()).detach();
        }
        main.update(cx, |v, cx| v.scoreboards(cx).into_any_element())
    }
}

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
    queue: Entity<QueueView>,
    /// The widgets, as tabs that can be dragged beside each other or closed
    dock: Entity<DockArea>,
    widgets: Vec<Entity<Widget>>,
    /// Saves the arrangement a moment after it last changed
    saving: Option<Task<()>>,
    /// The name asked for when saving a workspace (None: not asking)
    naming: Option<Entity<InputState>>,
    /// The tournament and event loaded, and the line above them
    tournament: String,
    entrants: String,
    /// Whether the bar asks for a tournament's URL
    asking: bool,
    /// The events of the tournament looked up there, its name, and what the dialog says
    events: Vec<Value>,
    events_of: String,
    looking: String,
    filter: Entity<InputState>,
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
        // Closing the window closes HyperDrive, the widgets' own windows with it
        window.on_window_should_close(cx, |_, cx| {
            cx.quit();
            true
        });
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
        cx.spawn_in(window, async move |this, cx| {
            while let Some(n) = opened.recv().await {
                let shown = this.update_in(cx, |v, window, cx| {
                    if (1..=v.boards.len() as i64).contains(&n) {
                        v.show_widget(0, true, window, cx);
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

        let url = cx.new(|cx| InputState::new(window, cx).placeholder("start.gg tournament or event link"));
        // Enter looks the link up
        cx.subscribe(&url, |this, _, e: &InputEvent, cx| {
            if let InputEvent::PressEnter { .. } = e {
                this.look_up(false, cx)
            }
        })
        .detach();
        let filter = ui::text("Filter...", window, cx, |_: &mut Self, _, _, cx| cx.notify());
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
        let me = cx.weak_entity();
        let boards = cx.new(|_| Boards(me, false));
        let views: [AnyView; 9] = [
            boards.into(),
            ruleset.clone().into(),
            comms.into(),
            info.into(),
            battle.into(),
            list.into(),
            bracket.into(),
            queue.clone().into(),
            display.into(),
        ];
        let dock = cx.new(|cx| DockArea::new("widgets", Some(1), window, cx).with_renderer(DockSkin::new(cx)));
        let widgets: Vec<Entity<Widget>> = views
            .into_iter()
            .enumerate()
            .map(|(ix, view)| {
                let widget = cx.new(|cx| Widget {
                    ix,
                    view,
                    focus: cx.focus_handle(),
                    dock: dock.downgrade(),
                    window: None,
                });
                // A saved arrangement gets the widgets themselves back
                let restored = widget.clone();
                register_panel(cx, WIDGETS[ix].0, move |_, _, _| panel_handle(restored.clone()));
                widget
            })
            .collect();
        let saved = hub.ctx.settings.get(LAYOUT).and_then(|v| serde_json::from_value(v).ok());
        dock.update(cx, |d, cx| {
            if !saved.is_some_and(|state| d.load(state, window, cx).is_ok()) {
                d.set_center(default_layout(&widgets, cx), window, cx);
            }
        });
        cx.subscribe(&dock, |this, dock, e: &DockEvent, cx| {
            if let DockEvent::LayoutChanged = e {
                let (dock, settings) = (dock.clone(), this.hub.ctx.settings.clone());
                this.saving = Some(cx.spawn(async move |_, cx| {
                    cx.background_executor().timer(Duration::from_secs(1)).await;
                    cx.update(|cx| settings.set(LAYOUT, serde_json::to_value(dock.read(cx).dump(cx)).unwrap_or_default()));
                }));
                cx.notify();
            }
        })
        .detach();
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
            queue,
            dock,
            widgets,
            saving: None,
            naming: None,
            tournament: String::new(),
            entrants: "Tournament".into(),
            asking: false,
            events: vec![],
            events_of: String::new(),
            looking: String::new(),
            filter,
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
                .on_click(cx.listener(|v, _, _, cx| v.ask(false, cx)))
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
                    let (repull, other, unload, events) = (me.clone(), me.clone(), me.clone(), me.clone());
                    menu.item(PopupMenuItem::new("Repull entrants").on_click(move |_, _, cx| repull.read(cx).manager.load_entrants()))
                        .item(
                            PopupMenuItem::new("Load a different tournament…")
                                .on_click(move |_, _, cx| other.update(cx, |v, cx| v.ask(false, cx))),
                        )
                        .item(
                            PopupMenuItem::new("Switch to another of its events…")
                                .on_click(move |_, _, cx| events.update(cx, |v, cx| v.ask(true, cx))),
                        )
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
            .child({
                let (me, current) = (me.clone(), self.hub.ctx.settings.get_str(WORKSPACE).unwrap_or_default());
                let saved: Vec<String> = self.workspaces().keys().cloned().collect();
                Button::new("workspace")
                    .ghost()
                    .small()
                    .child(ui::icon("workspace").size(px(18.)))
                    .when(saved.contains(&current), |b| b.child(Label::new(current.clone()).text_sm()))
                    .tooltip("Workspace: save and switch arrangements of the widgets")
                    .dropdown_menu_with_anchor(Anchor::TopRight, move |menu, _, _| {
                        let item = |label: String, f: fn(&mut Self, &str, &mut Window, &mut Context<Self>), name: &str| {
                            let (me, name) = (me.clone(), name.to_string());
                            PopupMenuItem::new(label).on_click(move |_, window, cx| me.update(cx, |v, cx| f(v, &name, window, cx)))
                        };
                        let menu = saved.iter().fold(menu, |menu, name| {
                            menu.item(item(name.clone(), Self::load_workspace, name).checked(*name == current))
                        });
                        let menu = if saved.is_empty() { menu } else { menu.separator() };
                        let menu = menu.item(item(
                            "Save current arrangement…".into(),
                            |v, name, window, cx| {
                                let input = cx.new(|cx| InputState::new(window, cx).placeholder("Workspace name"));
                                input.update(cx, |s, cx| s.set_value(name.to_string(), window, cx));
                                v.naming = Some(input);
                                cx.notify();
                            },
                            if saved.contains(&current) { &current } else { "" },
                        ));
                        let menu = saved.iter().fold(menu, |menu, name| {
                            menu.item(item(
                                format!("Delete workspace “{name}”"),
                                |v, name, _, cx| v.save_workspace(name, false, cx),
                                name,
                            ))
                        });
                        menu.item(item("Reset to default arrangement".into(), Self::load_workspace, ""))
                    })
            })
            .child({
                let me = me.clone();
                let hidden = (0..WIDGETS.len()).filter(|ix| !self.shown(*ix, cx)).count();
                Button::new("widgets")
                    .ghost()
                    .small()
                    .child(ui::icon("widgets").size(px(18.)))
                    .when(hidden > 0, |b| b.child(Label::new(hidden.to_string()).text_sm()))
                    .tooltip("Widgets: show or hide each one")
                    .dropdown_menu_with_anchor(Anchor::TopRight, move |menu, _, cx| {
                        WIDGETS.iter().enumerate().fold(menu, |menu, (ix, (name, _))| {
                            let (me, shown) = (me.clone(), me.read(cx).shown(ix, cx));
                            menu.item(
                                PopupMenuItem::new(*name)
                                    .checked(shown)
                                    .on_click(move |_, window, cx| me.update(cx, |v, cx| v.show_widget(ix, !shown, window, cx))),
                            )
                        })
                    })
            })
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

    /// Opens the dialog loading a tournament; with `events`, on the events of the one loaded.
    fn ask(&mut self, events: bool, cx: &mut Context<Self>) {
        (self.asking, self.looking) = (true, String::new());
        self.events.clear();
        if events {
            self.look_up(true, cx);
        }
        cx.notify();
    }

    /// Loads the event typed in, or lists the events of the tournament typed in (always, with `events`).
    fn look_up(&mut self, events: bool, cx: &mut Context<Self>) {
        let text = self.url.read(cx).value().to_string();
        let parsed = if events {
            parse_tournament_link(&text)
        } else {
            parse_tournament_input(&text)
        };
        match parsed {
            Some(Parsed::Event { url }) => self.load_event(url, cx),
            Some(Parsed::Tournament { slug, short, .. }) => {
                self.looking = "Loading events...".into();
                self.events.clear();
                let found = cx
                    .background_executor()
                    .spawn(async move { fetch_tournament_events(&Client::default(), &slug, short) });
                cx.spawn(async move |this, cx| {
                    let found = found.await;
                    let _ = this.update(cx, |v, cx| {
                        match found {
                            Ok(t) => {
                                v.events = t["events"].as_array().cloned().unwrap_or_default();
                                v.events_of = py_str(&t["tournamentName"]);
                                v.looking.clear();
                            }
                            Err(LookupError::NoEvents(_)) => v.looking = "This tournament has no events.".into(),
                            Err(_) => v.looking = "The tournament's events could not be loaded.".into(),
                        }
                        cx.notify();
                    });
                })
                .detach();
            }
            None => self.looking = "Paste a start.gg tournament or event link.".into(),
        }
        cx.notify();
    }

    fn load_event(&mut self, url: String, cx: &mut Context<Self>) {
        self.hub.ctx.settings.set("TOURNAMENT_URL", url.clone().into());
        self.manager.set_tournament(&url, false);
        self.asking = false;
        cx.notify();
    }

    /// The dialog loading a tournament: its link, then its events to pick one from.
    fn event_dialog(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let theme = cx.theme().clone();
        let muted = theme.muted_foreground;
        let query = self.filter.read(cx).value().to_lowercase();
        let listed = self.events.iter().filter(|e| {
            format!("{} {}", py_str(&e["name"]), py_str(&e["game"]))
                .to_lowercase()
                .contains(&query)
        });
        // By start.gg game id, as the game is switched to when the event loads
        let games = self.hub.ctx.games.clone();
        let logos: std::collections::HashMap<String, std::path::PathBuf> = games
            .games()
            .values()
            .filter_map(|g| Some((py_str(g.get("smashgg_game_id")?), games.path(g.get("logo_path")?.as_str()?))))
            .collect();
        let cards = listed.enumerate().map(|(i, e)| {
            let (status, color) = match e["state"].as_str() {
                Some("active") => ("IN PROGRESS", 0x1e8449),
                Some("completed") => ("COMPLETED", 0x6b7280),
                _ => ("UPCOMING", 0x2563eb),
            };
            let game = py_str(&e["game"]);
            let initials: String = game.split_whitespace().filter_map(|w| w.chars().next()).take(3).collect();
            let date = e["startAt"]
                .as_f64()
                .map(lightspeed_logic::info::short_date)
                .filter(|d| !d.is_empty());
            let place = if e["location"] == "online" { "Online" } else { "Offline" };
            let details = [
                Some(game),
                Some(format!("{} entrants", py_str(&e["numEntrants"]))),
                date,
                Some(place.into()),
            ];
            let details: Vec<String> = details.into_iter().flatten().filter(|d| !d.is_empty()).collect();
            let url = py_str(&e["url"]);
            h_flex()
                .id(("event", i))
                .gap_3()
                .p_2()
                .rounded(theme.radius)
                .bg(theme.popover)
                .border_1()
                .border_color(theme.border)
                .hover(|s| s.border_color(theme.primary))
                .child(div().w_1().h_10().rounded_full().bg(rgb(color)))
                .child(
                    div()
                        .size_10()
                        .flex()
                        .flex_none()
                        .items_center()
                        .justify_center()
                        .rounded(theme.radius)
                        .bg(theme.muted)
                        .text_color(muted)
                        .font_weight(FontWeight::BOLD)
                        // The game's logo when HyperDrive has the game, else its initials
                        .map(|tile| match logos.get(&py_str(&e["gameId"])) {
                            Some(logo) => tile.child(img(logo.clone()).size_8().object_fit(ObjectFit::Contain)),
                            None => tile.child(initials.to_uppercase()),
                        }),
                )
                .child(
                    v_flex()
                        .flex_1()
                        .min_w_0()
                        .child(
                            h_flex()
                                .gap_2()
                                .child(Label::new(py_str(&e["name"])).font_weight(FontWeight::BOLD))
                                .child(
                                    div()
                                        .px_2()
                                        .rounded_full()
                                        .bg(rgb(color))
                                        .text_color(rgb(0xffffff))
                                        .text_xs()
                                        .font_weight(FontWeight::BOLD)
                                        .child(status),
                                ),
                        )
                        .child(Label::new(details.join("  ·  ")).text_sm().text_color(muted)),
                )
                .on_click(cx.listener(move |v, _, _, cx| v.load_event(url.clone(), cx)))
        });
        let header = match (self.looking.is_empty(), self.events.len()) {
            (false, _) => self.looking.clone(),
            (true, 0) => "A tournament's link lists its events; an event's link loads it.".into(),
            (true, n) => format!("{} · {n} events", self.events_of),
        };
        let dialog = v_flex()
            .w(px(660.))
            .max_h(px(640.))
            .p_4()
            .gap_3()
            .bg(theme.background)
            .border_1()
            .border_color(theme.border)
            .rounded(theme.radius + px(4.))
            .child(
                h_flex()
                    .child(
                        Label::new(if self.events.is_empty() {
                            "Load tournament"
                        } else {
                            "Select an event"
                        })
                        .font_weight(FontWeight::BOLD)
                        .flex_1(),
                    )
                    .child(
                        Button::new("close-events")
                            .small()
                            .label("Cancel")
                            .on_click(cx.listener(|v, _, _, cx| {
                                v.asking = false;
                                cx.notify();
                            })),
                    ),
            )
            .child(
                h_flex().gap_2().child(div().flex_1().child(Input::new(&self.url).small())).child(
                    Button::new("load")
                        .primary()
                        .small()
                        .label("Load")
                        .on_click(cx.listener(|v, _, _, cx| v.look_up(false, cx))),
                ),
            )
            .child(Label::new(header).text_sm().text_color(muted))
            .when(!self.events.is_empty(), |d| d.child(Input::new(&self.filter).small()))
            .child(v_flex().id("events").gap_2().min_h_0().overflow_y_scrollbar().children(cards));
        // Over the whole window, which it keeps clicks from
        div()
            .absolute()
            .inset_0()
            .occlude()
            .flex()
            .items_center()
            .justify_center()
            .bg(gpui_kit::black().opacity(0.5))
            .child(dialog)
    }

    fn shown(&self, ix: usize, cx: &App) -> bool {
        let id = PanelId::from(self.widgets[ix].entity_id());
        let docked = self
            .dock
            .read(cx)
            .layout(DockPlacement::Center)
            .is_some_and(|tree| tree.panels().any(|p| p == id));
        docked || self.widgets[ix].read(cx).window.is_some()
    }

    /// Shows a widget (bringing it to the front) or hides it.
    fn show_widget(&mut self, ix: usize, show: bool, window: &mut Window, cx: &mut Context<Self>) {
        let widget = self.widgets[ix].clone();
        // Out of its own window first: back among the tabs, or hidden
        widget.update(cx, |w, cx| w.close_window(cx));
        self.dock.update(cx, |d, cx| {
            if show {
                d.add_panel_view(panel_handle(widget.clone()), DockPlacement::Center, None, window, cx);
                d.select_panel(PanelId::from(widget.entity_id()), window, cx);
            } else {
                d.remove_panel(widget, window, cx);
            }
        });
    }

    /// The saved arrangements of the widgets, by name.
    fn workspaces(&self) -> serde_json::Map<String, Value> {
        let saved = self.hub.ctx.settings.get(WORKSPACES);
        saved.and_then(|v| v.as_object().cloned()).unwrap_or_default()
    }

    /// Arranges the widgets as a saved workspace has them, or ("") as they start out.
    fn load_workspace(&mut self, name: &str, window: &mut Window, cx: &mut Context<Self>) {
        let state = self.workspaces().get(name).and_then(|v| serde_json::from_value(v.clone()).ok());
        let widgets = self.widgets.clone();
        widgets.iter().for_each(|w| w.update(cx, |w, cx| w.close_window(cx)));
        self.dock.update(cx, |d, cx| match state {
            Some(state) => drop(d.load(state, window, cx)),
            None => d.set_center(default_layout(&widgets, cx), window, cx),
        });
        self.hub.ctx.settings.set(WORKSPACE, name.into());
        cx.notify();
    }

    /// Saves the arrangement in use under a name, or with None removes the one saved under it.
    fn save_workspace(&mut self, name: &str, save: bool, cx: &mut Context<Self>) {
        let mut all = self.workspaces();
        all.remove(name);
        if save && !name.is_empty() {
            all.insert(name.into(), serde_json::to_value(self.dock.read(cx).dump(cx)).unwrap_or_default());
            self.hub.ctx.settings.set(WORKSPACE, name.into());
        }
        self.hub.ctx.settings.set(WORKSPACES, all.into());
        cx.notify();
    }

    /// Asks for the name to save the arrangement under, under the bar.
    fn ask_name(&self, input: &Entity<InputState>, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let done = |save: bool| {
            cx.listener(move |v: &mut Self, _: &ClickEvent, _, cx| {
                if let Some(input) = v.naming.take().filter(|_| save) {
                    let name = input.read(cx).value().trim().to_string();
                    v.save_workspace(&name, true, cx);
                }
                cx.notify();
            })
        };
        h_flex()
            .gap_2()
            .px_3()
            .py_2()
            .bg(cx.theme().popover)
            .border_b_1()
            .border_color(cx.theme().border)
            .child(Label::new("Save workspace").text_sm().font_weight(FontWeight::BOLD))
            .child(Label::new("Name of this arrangement of the widgets:").text_sm())
            .child(div().w(px(260.)).child(Input::new(input).small()))
            .child(Button::new("save-workspace").primary().small().label("Save").on_click(done(true)))
            .child(Button::new("cancel-workspace").small().label("Cancel").on_click(done(false)))
    }

    /// The Scoreboard Manager widget: the scoreboards' tabs, the one picked, and its sets.
    fn scoreboards(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let (sets, stations) = (self.sets.clone(), self.stations.clone());
        v_flex().child(self.tabs(cx)).child(
            ui::group("", cx)
                .m_2()
                .mt_0()
                .p_3()
                .gap_3()
                .child(self.boards[self.current].clone())
                .child(self.board_footer(cx))
                .children(sets.map(|s| self.set_list(&s, cx).into_any_element()))
                .children(stations.map(|s| self.station_list(&s, cx).into_any_element())),
        )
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
            .relative()
            .size_full()
            .bg(cx.theme().background)
            .text_color(cx.theme().foreground)
            .child(self.top_bar(cx))
            .children(self.naming.clone().map(|input| self.ask_name(&input, cx)))
            .when(self.page == 1, |c| c.child(page("Settings", self.settings.clone().into(), cx)))
            .when(self.page == 2, |c| {
                c.child(page("Player database", self.players.clone().into(), cx))
            })
            .when(self.page == 0, |c| c.child(div().flex_1().min_h_0().child(self.dock.clone())))
            // Last, so it's drawn over everything else
            .when(self.asking, |c| c.child(self.event_dialog(cx)))
    }
}

/// Every widget as a tab, in HyperDrive's order.
fn default_layout(widgets: &[Entity<Widget>], cx: &App) -> DockLayout {
    let tabs = DockLayout::tabs();
    widgets
        .iter()
        .fold(tabs, |tabs, widget| tabs.panel_view(panel_handle(widget.clone()), cx))
}
