//! HyperDrive's web server: the program state over socket.io, the actions' HTTP routes and
//! socket events, and the layouts' files. The program's own behavior comes from a [`Host`].

pub mod actions;

use actions::{Action, Source, parse_message, run_action, socket_source};
use axum::Router;
use axum::extract::ConnectInfo;
use axum::extract::{Path as UrlPath, Request, State};
use axum::http::{HeaderValue, Method, StatusCode, header};
use axum::response::{Html, IntoResponse, Response};
use axum::routing::{any, get};
use lightspeed_core::StateManager;
use lightspeed_core::json::{Object, py_str};
use parking_lot::Mutex;
use serde_json::{Value, json};
use socketioxide::SocketIo;
use socketioxide::extract::{AckSender, SocketRef, TryData};
use socketioxide::socket::Sid;
use std::collections::{BTreeSet, HashMap};
use std::net::SocketAddr;
use std::path::{Component, Path, PathBuf};
use std::sync::{Arc, OnceLock};
use tokio::runtime::Handle;
use tokio::sync::broadcast::error::RecvError;
use tower::ServiceExt;
use tower_http::cors::CorsLayer;
use tower_http::services::ServeFile;

/// An action that can't be done as asked; status is the HTTP status that tells why.
#[derive(Debug, Clone, PartialEq)]
pub struct ActionError {
    pub message: String,
    pub status: u16,
}

impl ActionError {
    pub fn new(message: impl Into<String>, status: u16) -> Self {
        ActionError {
            message: message.into(),
            status,
        }
    }
}

/// What an action answers: text is HTML over HTTP, other values JSON, null an empty body.
/// With a status, socket clients get it as a second argument (like a Python tuple).
#[derive(Debug, Clone, PartialEq)]
pub struct Reply {
    pub body: Value,
    pub status: Option<u16>,
}

impl Reply {
    pub fn ok() -> Self {
        "OK".into()
    }
    pub fn status(body: impl Into<Value>, status: u16) -> Self {
        Reply {
            body: body.into(),
            status: Some(status),
        }
    }
}

impl<T: Into<Value>> From<T> for Reply {
    fn from(body: T) -> Self {
        Reply {
            body: body.into(),
            status: None,
        }
    }
}

/// The program behind the server: it runs the actions (on its GUI thread when `action.gui`).
pub trait Host: Send + Sync + 'static {
    /// The number of an existing scoreboard: 404 if there's no such one, 503 while there are none.
    fn scoreboard_number(&self, value: &Value) -> Result<i64, ActionError>;
    fn run(&self, action: &Action, args: Vec<Value>) -> Result<Reply, ActionError>;
    /// A request to one of the JSON APIs (`api` is "dashboard" or "reporting").
    fn web_api(&self, _api: &str, _call: &ApiCall) -> Reply {
        Reply::status(json!({"detail": "Not Found"}), 404)
    }
}

/// A request to /<api>-api/...
#[derive(Default)]
pub struct ApiCall {
    pub method: String,
    /// The path's segments after the API's prefix
    pub path: Vec<String>,
    pub query: Object,
    pub body: Value,
    /// The client's address
    pub address: String,
    /// X-Dashboard-Token, or X-Station-Token for /reporting-api
    pub token: Option<String>,
}

/// The pages of the stage strike app's build.
const APP_PAGES: [&str; 11] = [
    "/",
    "/dashboard",
    "/dashboard/{*path}",
    "/report",
    "/report-admin",
    "/report-approval",
    "/scoreboard",
    "/stage-strike-app",
    "/character-select",
    "/bracket-focus-app",
    "/commentary-dashboard",
];
const ALL: &str = "state:*";

#[derive(Clone)]
pub struct WebServer(Arc<Inner>);

struct Inner {
    host: Arc<dyn Host>,
    state: Arc<StateManager>,
    root: PathBuf,
    io: SocketIo,
    layer: Mutex<Option<socketioxide::layer::SocketIoLayer>>,
    /// Clients that subscribed to some top-level keys of the state
    subscriptions: Mutex<HashMap<Sid, BTreeSet<String>>>,
    runtime: OnceLock<Handle>,
}

fn keys_room(keys: &BTreeSet<String>) -> String {
    format!("state:{}", keys.iter().cloned().collect::<Vec<_>>().join(","))
}

/// The top-level keys a client subscribes to with auth {"state_keys": [...]}, or None for all.
fn state_keys(auth: &Value) -> Option<BTreeSet<String>> {
    let keys = auth.get("state_keys")?.as_array().filter(|k| !k.is_empty() && k.len() <= 64)?;
    Some(keys.iter().map(py_str).collect())
}

fn filter_state(message: &Value, keys: &BTreeSet<String>) -> Value {
    let state: Object = keys
        .iter()
        .filter_map(|k| Some((k.clone(), message["state"].get(k)?.clone())))
        .collect();
    json!({"state": state, "delta_index": message["delta_index"]})
}

/// Sent even when no delta is under the keys, so delta numbers stay one by one.
fn filter_update(message: &Value, keys: &BTreeSet<String>) -> Value {
    let delta: Vec<&Value> = message["delta"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|d| keys.contains(&py_str(&d["path"][0])))
        .collect();
    json!({"delta_index": message["delta_index"], "delta": delta})
}

fn emit(socket: &SocketRef, event: &str, reply: &Reply) {
    let _ = match reply.status {
        Some(status) => socket.emit(event, &(&reply.body, status)),
        None => socket.emit(event, &reply.body),
    };
}

impl WebServer {
    pub fn new(host: Arc<dyn Host>, state: Arc<StateManager>, root: impl Into<PathBuf>) -> Self {
        let (layer, io) = SocketIo::new_layer();
        let server = WebServer(Arc::new(Inner {
            host,
            state,
            root: root.into(),
            io: io.clone(),
            layer: Mutex::new(Some(layer)),
            subscriptions: Mutex::default(),
            runtime: OnceLock::new(),
        }));
        let s = server.clone();
        io.ns("/", move |socket: SocketRef, TryData(auth): TryData<Value>| {
            s.connect(socket, auth.unwrap_or_default())
        });
        server
    }

    fn program_state(&self) -> Value {
        serde_json::from_slice(&self.0.state.program_state_json()).unwrap_or_default()
    }

    async fn connect(self, socket: SocketRef, auth: Value) {
        // Subscribed first, so updates meanwhile are filtered too
        let keys = state_keys(&auth);
        socket.join(keys.as_ref().map_or(ALL.into(), keys_room));
        if let Some(keys) = &keys {
            self.0.subscriptions.lock().insert(socket.id, keys.clone());
        }
        self.send_state(&socket);
        let s = self.clone();
        socket.on_disconnect(move |socket: SocketRef| async move {
            s.0.subscriptions.lock().remove(&socket.id);
        });
        for event in ["program_state", "program-state-update"] {
            let s = self.clone();
            socket.on(event, move |socket: SocketRef| async move { s.send_state(&socket) });
        }
        let s = self.clone();
        socket.on("display", move |socket: SocketRef, TryData(message): TryData<Value>| async move {
            let reply = s.display(message.unwrap_or_default()).await;
            let _ = socket.emit("display", &reply);
        });
        for action in actions::ACTIONS.iter().filter(|a| a.socket.is_some()) {
            let s = self.clone();
            socket.on(
                action.socket.unwrap(),
                move |socket: SocketRef, TryData(message): TryData<Value>, ack: AckSender| async move {
                    let source = socket_source(&message.unwrap_or_default());
                    let reply = match s.run(action, source).await {
                        Some(Ok(reply)) => reply,
                        Some(Err(e)) => {
                            log::warn!("[Socket] {}: {}", action.socket.unwrap(), e.message);
                            json!({"error": e.message, "status": e.status}).into()
                        }
                        None => return,
                    };
                    for event in action.replies() {
                        emit(&socket, event, &reply);
                    }
                    let _ = match reply.status {
                        Some(status) => ack.send(&(&reply.body, status)),
                        None => ack.send(&reply.body),
                    };
                },
            );
        }
    }

    /// The program state, as the client subscribed to it.
    fn send_state(&self, socket: &SocketRef) {
        let message = self.program_state();
        let keys = self.0.subscriptions.lock().get(&socket.id).cloned();
        let _ = socket.emit("program_state", &keys.map_or(message.clone(), |k| filter_state(&message, &k)));
    }

    /// Runs an action in a worker thread; None if it panicked.
    async fn run(&self, action: &'static Action, source: Source) -> Option<Result<Reply, ActionError>> {
        let host = self.0.host.clone();
        tokio::task::spawn_blocking(move || run_action(&*host, action, &source)).await.ok()
    }

    /// Display Controls over socket.io: {"folder"|"group"|"all": <name>, "action": show|hide|toggle}.
    async fn display(&self, message: Value) -> Value {
        let info = parse_message(&message);
        let kind = ["folder", "group", "all"].into_iter().find(|k| info.contains_key(*k));
        let name = kind.and_then(|k| info.get(k)).cloned().unwrap_or_default();
        let path = json!({"kind": kind, "name": name, "action": info.get("action")});
        let source = Source {
            path: path.as_object().unwrap().clone(),
            ..Default::default()
        };
        match self.run(actions::by_name("display"), source).await {
            Some(Ok(Reply { body, status: Some(_) })) => json!({"error": body}),
            Some(Ok(reply)) => reply.body,
            Some(Err(e)) => json!({"error": e.message}),
            None => Value::Null,
        }
    }

    /// Sends a state message to every client: whole, or filtered by the keys they subscribed to.
    async fn broadcast_state(&self, event: &str, message: &Value, filter: fn(&Value, &BTreeSet<String>) -> Value) {
        let _ = self.0.io.to(ALL).emit(event, message).await;
        let subscribed: BTreeSet<_> = self.0.subscriptions.lock().values().cloned().collect();
        for keys in subscribed {
            let _ = self.0.io.to(keys_room(&keys)).emit(event, &filter(message, &keys)).await;
        }
    }

    /// Sends an event to every client, from any thread (nothing before the server runs).
    pub fn emit_all(&self, event: &'static str, data: Value) {
        if let Some(runtime) = self.0.runtime.get() {
            let io = self.0.io.clone();
            runtime.spawn(async move { io.emit(event, &data).await });
        }
    }

    /// Runs an action and sends its answer to every client, for the program to tell them about
    /// a change (e.g. the characters, once the game changed).
    pub fn broadcast_action(&self, name: &str, message: &Value) {
        let action = actions::by_name(name);
        match run_action(&*self.0.host, action, &socket_source(message)) {
            Ok(reply) => action.replies().iter().for_each(|event| self.emit_all(event, reply.body.clone())),
            Err(e) => log::error!("{name}: {}", e.message),
        }
    }

    /// The whole program state, to every client.
    pub fn send_program_state(&self) {
        if let Some(runtime) = self.0.runtime.get() {
            let s = self.clone();
            runtime.spawn(async move { s.broadcast_state("program_state", &s.program_state(), filter_state).await });
        }
    }

    /// The HTTP routes, with `extra` ones (e.g. the dashboard's) before the files.
    pub fn router(&self, extra: Router<WebServer>) -> Router {
        let root = self.0.root.clone();
        let index = root.join("stage_strike_app/build/index.html");
        let mut router = Router::<WebServer>::new()
            .route(
                "/program-state",
                get(|State(s): State<WebServer>| async move { json_response(s.0.state.program_state_json()) }),
            )
            .route(
                "/layouts",
                get(|State(s): State<WebServer>| async move { axum::Json(list_layouts(&s.0.root)) }),
            )
            .route("/bracket-focus/{action}", get(bracket_focus))
            .route("/dashboard-api/{*path}", any(|s, req| web_api(s, "dashboard", req)))
            .route("/reporting-api/{*path}", any(|s, req| web_api(s, "reporting", req)))
            .route(
                "/favicon.ico",
                get(move |req: Request| serve_file(root.join("assets/icons/icon.ico"), "no-cache", req)),
            );
        for page in APP_PAGES {
            let index = index.clone();
            router = router.route(page, get(move |req: Request| serve_file(index.clone(), "no-cache", req)));
        }
        let socket_layer = self.0.layer.lock().take().expect("the router is made once");
        router
            .merge(extra)
            .fallback(fallback)
            .with_state(self.clone())
            .layer(socket_layer)
            .layer(CorsLayer::permissive())
            .layer(axum::middleware::from_fn(log_requests))
    }

    /// Serves until `shutdown` resolves.
    pub async fn serve(
        self,
        listener: tokio::net::TcpListener,
        extra: Router<WebServer>,
        shutdown: impl Future<Output = ()> + Send + 'static,
    ) -> std::io::Result<()> {
        let _ = self.0.runtime.set(Handle::current());
        let mut events = self.0.state.subscribe();
        let s = self.clone();
        // Sent in the order of their delta_index; a client that missed one fetches the whole state.
        tokio::spawn(async move {
            loop {
                match events.recv().await {
                    Ok(lightspeed_core::StateEvent::Update(update)) => {
                        s.broadcast_state("program_state_update", &update, filter_update).await
                    }
                    Ok(lightspeed_core::StateEvent::BigChange) | Err(RecvError::Lagged(_)) => {
                        s.broadcast_state("program_state", &s.program_state(), filter_state).await
                    }
                    Err(RecvError::Closed) => break,
                }
            }
        });
        log::info!("Starting HyperDrive Web Server at {}:{}", local_ip(), listener.local_addr()?.port());
        let app = self.router(extra).into_make_service_with_connect_info::<SocketAddr>();
        axum::serve(listener, app).with_graceful_shutdown(shutdown).await
    }
}

fn json_response(body: Vec<u8>) -> Response {
    ([(header::CONTENT_TYPE, "application/json")], body).into_response()
}

fn respond(result: Result<Reply, ActionError>) -> Response {
    let reply = match result {
        Ok(reply) => reply,
        Err(e) => return (status(e.status), Html(e.message)).into_response(),
    };
    let code = status(reply.status.unwrap_or(200));
    match reply.body {
        Value::Null => code.into_response(),
        Value::String(text) => (code, Html(text)).into_response(),
        body => (code, json_response(serde_json::to_vec(&body).unwrap_or_default())).into_response(),
    }
}

fn status(code: u16) -> StatusCode {
    StatusCode::from_u16(code).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR)
}

fn query(req: &Request) -> Object {
    form_urlencoded::parse(req.uri().query().unwrap_or("").as_bytes())
        .map(|(k, v)| (k.into_owned(), v.into_owned().into()))
        .collect()
}

async fn log_requests(req: Request, next: axum::middleware::Next) -> Response {
    let (method, path) = (req.method().clone(), req.uri().path().to_owned());
    log::info!("[HTTP] → {method} {path}");
    let response = next.run(req).await;
    log::info!("[HTTP] ← {method} {path} [{}]", response.status().as_u16());
    response
}

/// Bracket focus requests as links, e.g. /bracket-focus/next-round?channel=<name>.
async fn bracket_focus(State(s): State<WebServer>, UrlPath(action): UrlPath<String>, req: Request) -> Response {
    let args = query(&req);
    let arg = |k: &str, default: Value| args.get(k).cloned().unwrap_or(default);
    let body = match action.as_str() {
        "all" => json!({"mode": "all"}),
        "next-round" => json!({"move": 1}),
        "previous-round" => json!({"move": -1}),
        "winners" => json!({"mode": "side", "side": "winners"}),
        "losers" => json!({"mode": "side", "side": "losers"}),
        "follow" => json!({"mode": "follow", "scoreboard": arg("scoreboard", json!(1))}),
        "tour" => json!({"mode": "tour", "interval": arg("interval", Value::Null)}),
        "player" => json!({"mode": "player", "player": arg("id", Value::Null)}),
        "phase" => json!({"phase": arg("phase", json!(""))}),
        "projected" => json!({"projected": arg("on", json!("toggle"))}),
        _ => return (StatusCode::NOT_FOUND, Html("Unknown action")).into_response(),
    };
    let source = Source {
        query: args,
        body: body.as_object().unwrap().clone(),
        ..Default::default()
    };
    run_response(&s, actions::by_name("bracket_focus_set"), source).await
}

/// The dashboard's and reporting pages' JSON APIs, run by the host in a worker thread.
async fn web_api(State(s): State<WebServer>, api: &'static str, req: Request) -> Response {
    let prefix = format!("/{api}-api/");
    let path = req.uri().path().strip_prefix(&prefix).unwrap_or("").to_string();
    let header = if api == "dashboard" {
        "x-dashboard-token"
    } else {
        "x-station-token"
    };
    let mut call = ApiCall {
        method: req.method().to_string(),
        path: path
            .split('/')
            .filter(|p| !p.is_empty())
            .map(|p| percent_encoding::percent_decode_str(p).decode_utf8_lossy().into_owned())
            .collect(),
        query: query(&req),
        address: req
            .extensions()
            .get::<ConnectInfo<SocketAddr>>()
            .map_or(String::new(), |c| c.0.ip().to_string()),
        token: req.headers().get(header).and_then(|v| v.to_str().ok()).map(Into::into),
        ..Default::default()
    };
    let bytes = axum::body::to_bytes(req.into_body(), usize::MAX).await.unwrap_or_default();
    call.body = parse_message(&Value::String(String::from_utf8_lossy(&bytes).into_owned())).into();
    let host = s.0.host.clone();
    match tokio::task::spawn_blocking(move || host.web_api(api, &call)).await {
        Ok(reply) => respond(Ok(reply)),
        Err(_) => StatusCode::INTERNAL_SERVER_ERROR.into_response(),
    }
}

async fn run_response(s: &WebServer, action: &'static Action, source: Source) -> Response {
    match s.run(action, source).await {
        Some(result) => respond(result),
        None => StatusCode::INTERNAL_SERVER_ERROR.into_response(),
    }
}

/// The actions' routes, then the files under the root.
async fn fallback(State(s): State<WebServer>, req: Request) -> Response {
    if req.method() != Method::GET && req.method() != Method::POST {
        return StatusCode::METHOD_NOT_ALLOWED.into_response();
    }
    let path = percent_encoding::percent_decode_str(req.uri().path())
        .decode_utf8_lossy()
        .into_owned();
    if let Some((action, params)) = actions::route(req.method().as_str(), &path) {
        let query = query(&req);
        let body = if req.method() == Method::POST {
            let bytes = axum::body::to_bytes(req.into_body(), usize::MAX).await.unwrap_or_default();
            parse_message(&Value::String(String::from_utf8_lossy(&bytes).into_owned()))
        } else {
            Object::new()
        };
        return run_response(&s, action, Source { path: params, query, body }).await;
    }
    file_request(&s.0.root, &path[1..], req).await
}

/// The path inside root, without "." and ".." (None when it leaves root).
fn inside(root: &Path, filename: &str) -> Option<PathBuf> {
    let filename = filename.replace('\\', "/");
    let mut parts: Vec<&str> = vec![];
    for part in Path::new(&filename).components() {
        match part {
            Component::Normal(p) => parts.push(p.to_str()?),
            Component::ParentDir => {
                parts.pop()?;
            }
            Component::CurDir => {}
            _ => return None,
        }
    }
    Some(parts.iter().fold(root.to_path_buf(), |p, part| p.join(part)))
}

async fn file_request(root: &Path, filename: &str, req: Request) -> Response {
    let filename = if filename.is_empty() {
        "stage_strike_app/build/index.html"
    } else {
        filename
    };
    let Some(path) = inside(root, filename) else {
        return (StatusCode::NOT_FOUND, Html("File not found")).into_response();
    };
    // The settings hold API keys and passwords, and web reporting's file the addresses of the
    // devices that reported, so they're never served
    let relative = path
        .strip_prefix(root)
        .unwrap_or(&path)
        .to_string_lossy()
        .replace('\\', "/")
        .to_lowercase();
    let name = relative.rsplit('/').next().unwrap_or("");
    if relative.starts_with("user_data/") && (name.starts_with("settings.json") || name.starts_with("web_reporting.json")) {
        return (StatusCode::FORBIDDEN, Html("Not allowed")).into_response();
    }
    if !path.is_file() {
        log::error!("File not found: {filename}");
        return (StatusCode::NOT_FOUND, Html("File not found")).into_response();
    }
    let ext = filename.rsplit('.').next().unwrap_or("").to_lowercase();
    let cache = if ["html", "js", "css", "json"].contains(&ext.as_str()) {
        "no-cache, max-age=0"
    } else {
        "public, max-age=86400"
    };
    serve_file(path, cache, req).await
}

async fn serve_file(path: PathBuf, cache: &'static str, req: Request) -> Response {
    let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    let lower = name.to_lowercase();
    // A gzipped file is its content's type, sent as an attachment
    let gz = lower.strip_suffix(".gz");
    let mime = match lower.rsplit('.').next() {
        Some("js") => Some("text/javascript".into()),
        Some("png") => Some("image/apng".into()),
        Some("svg") => Some("image/svg+xml".into()),
        _ => gz.map(stem_mime),
    };
    let Ok(response) = ServeFile::new(&path).oneshot(req).await;
    let mut response = response.into_response();
    let headers = response.headers_mut();
    if let Some(mime) = mime.and_then(|m: String| HeaderValue::from_str(&m).ok()) {
        headers.insert(header::CONTENT_TYPE, mime);
    }
    headers.insert(header::CACHE_CONTROL, HeaderValue::from_static(cache));
    if gz.is_some()
        && let Ok(v) = HeaderValue::from_str(&format!("attachment; filename=\"{name}\""))
    {
        headers.insert(header::CONTENT_DISPOSITION, v);
    }
    response
}

fn stem_mime(name: &str) -> String {
    let ext = name.rsplit('.').next().unwrap_or("");
    match ext {
        "json" => "application/json",
        "html" => "text/html",
        "css" => "text/css",
        "txt" => "text/plain",
        _ => "application/octet-stream",
    }
    .into()
}

/// Folders in layout/ that hold layouts' shared files rather than a layout.
const SKIPPED: [&str; 5] = ["include", "fonts", "icons", "game_screenshots", "deprecated"];

/// Every layout folder with its pages, for tools such as the OBS plugin:
/// {"layouts": [{"folder", "pages": [{"name", "path", "preview"}]}]}.
pub fn list_layouts(root: &Path) -> Value {
    let names = |dir: &Path| -> Vec<String> {
        let mut names: Vec<String> = std::fs::read_dir(dir)
            .into_iter()
            .flatten()
            .flatten()
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .collect();
        names.sort_by_key(|n| n.to_lowercase());
        names
    };
    let layout = root.join("layout");
    let layouts: Vec<Value> = names(&layout)
        .into_iter()
        .filter(|f| !SKIPPED.contains(&f.as_str()) && !f.starts_with('.') && layout.join(f).is_dir())
        .filter_map(|folder| {
            let files = names(&layout.join(&folder));
            let pages: Vec<Value> = files
                .iter()
                .filter(|f| f.to_lowercase().ends_with(".html") && layout.join(&folder).join(f).is_file())
                .map(|file| {
                    let name = &file[..file.len() - 5];
                    let preview = format!("{name}_preview.png");
                    let preview = files.contains(&preview).then(|| format!("layout/{folder}/{preview}"));
                    json!({"name": name, "path": format!("layout/{folder}/{file}"), "preview": preview})
                })
                .collect();
            (!pages.is_empty()).then(|| json!({"folder": folder, "pages": pages}))
        })
        .collect();
    json!({ "layouts": layouts })
}

/// This machine's address on the local network.
pub fn local_ip() -> String {
    let socket = std::net::UdpSocket::bind("0.0.0.0:0");
    // Doesn't even have to be reachable
    let ip = socket.and_then(|s| s.connect("10.255.255.255:1").and_then(|_| s.local_addr()));
    ip.map_or("127.0.0.1".into(), |a| a.ip().to_string())
}
