//! HyperDrive: the stream helper's window, its web server and its tournament data.

mod bracket;
mod games;
mod lists;
mod main_view;
mod panels;
mod queue;
mod ruleset;
mod scoreboard;
mod settings;
mod theme;
mod ui;

use gpui_kit::*;
use lightspeed_core::countries::Countries;
use lightspeed_core::terms::Terms;
use lightspeed_core::{Paths, Settings, StateManager};
use lightspeed_db::PlayerDb;
use lightspeed_games::Games;
use lightspeed_logic::hub::Hub;
use lightspeed_server::WebServer;
use lightspeed_startgg::client::Client;
use lightspeed_tournament::{AppContext as Ctx, Event, Manager};
use parking_lot::RwLock;
use std::sync::Arc;

fn main() {
    env_logger_lite();
    let paths = Paths::from_cwd();
    let settings = Arc::new(Settings::load(paths.settings()));
    let state = StateManager::new(paths.out(), settings.clone());
    let games = Games::new(&paths.root, state.clone());
    for error in games.load_games() {
        log::error!("{error}");
    }
    let db = Arc::new(PlayerDb::open(paths.players_db()).expect("player database"));
    let ctx = Arc::new(Ctx {
        state: state.clone(),
        settings: settings.clone(),
        games: games.clone(),
        db,
        countries: Countries::load(paths.assets()),
        terms: RwLock::new(Terms::load(paths.user_data().join("tournament_terms.json"))),
    });

    // Tournament events go to the window through a channel
    let (events, rx) = tokio::sync::mpsc::unbounded_channel::<Event>();
    let manager = Manager::new(ctx.clone(), Client::default(), move |e| {
        let _ = events.send(e);
    });
    let hub = Hub::new(ctx.clone(), Some(manager.clone()));
    hub.add_scoreboard();
    hub.start_timers();
    std::thread::spawn(move || {
        if let Err(e) = games.download_startgg_characters() {
            log::warn!("start.gg characters: {e}");
        }
    });
    let port = settings.get("general.webserver_port").and_then(|p| p.as_u64()).unwrap_or(5500) as u16;
    let server = WebServer::new(hub.clone(), state, &paths.root);
    let s = server.clone();
    let _ = hub.on_display.set(Box::new(move |v| s.emit_all("display_state", v)));
    std::thread::spawn(move || {
        let rt = tokio::runtime::Runtime::new().expect("runtime");
        rt.block_on(async move {
            match tokio::net::TcpListener::bind(("0.0.0.0", port)).await {
                Ok(listener) => drop(server.serve(listener, Default::default(), std::future::pending()).await),
                Err(e) => log::error!("Web server on port {port}: {e}"),
            }
        });
    });
    if let Some(url) = settings.get_str("TOURNAMENT_URL").filter(|u| !u.is_empty()) {
        manager.set_tournament(&url, true);
    }

    gpui_kit::application()
        .with_assets(Assets(paths.assets().join("icons")))
        .run(move |cx| {
            gpui_kit::init(cx);
            theme::apply(&settings, cx);
            let options = WindowOptions {
                window_bounds: Some(WindowBounds::centered(None, size(px(1280.), px(860.)), cx)),
                ..Default::default()
            };
            gpui_kit::open_window(options, cx, move |window, cx| {
                window.set_window_title("HyperDrive");
                cx.new(|cx| main_view::MainView::new(hub, manager, rx, window, cx))
            })
            .detach_and_log_err(cx);
        });
}

/// The components' icons, and HyperDrive's own under "hd/" (assets/icons).
struct Assets(std::path::PathBuf);

impl AssetSource for Assets {
    fn load(&self, path: &str) -> Result<Option<std::borrow::Cow<'static, [u8]>>> {
        match path.strip_prefix("hd/") {
            Some(icon) => Ok(std::fs::read_to_string(self.0.join(icon))
                .ok()
                .map(|svg| glyph(svg).into_bytes().into())),
            None => gpui_kit::assets::Assets.load(path),
        }
    }

    fn list(&self, path: &str) -> Result<Vec<SharedString>> {
        gpui_kit::assets::Assets.list(path)
    }
}

/// HyperDrive's icons are white glyphs over a black outline or backing, made for a dark background.
/// Keeps the white as the icon's shape (a luminance mask), so it's drawn in the theme's text color.
fn glyph(svg: String) -> String {
    let start = svg.find("<svg").and_then(|i| Some(i + svg[i..].find('>')? + 1));
    let (Some(start), Some(end)) = (start, svg.rfind("</svg>")) else {
        return svg;
    };
    if !svg.to_lowercase().contains("#ffffff") {
        return svg;
    }
    let (open, body) = (&svg[..start], &svg[start..end]);
    format!(r##"{open}<mask id="hd">{body}</mask><rect width="100%" height="100%" fill="#fff" mask="url(#hd)"/></svg>"##)
}

/// Logs to stderr: `RUST_LOG`-free, info and up.
fn env_logger_lite() {
    struct Stderr;
    impl log::Log for Stderr {
        fn enabled(&self, m: &log::Metadata) -> bool {
            m.level() <= log::Level::Info
        }
        fn log(&self, r: &log::Record) {
            if self.enabled(r.metadata()) {
                eprintln!("[{}] {}", r.level(), r.args());
            }
        }
        fn flush(&self) {}
    }
    let _ = log::set_logger(&Stderr).map(|_| log::set_max_level(log::LevelFilter::Info));
}
