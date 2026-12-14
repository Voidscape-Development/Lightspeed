//! The web server's actions, declared once (HyperDrive's WebActionRegistry): each names what the
//! host runs, its parameters, and how clients reach it, by HTTP route and socket.io event.

use crate::{ActionError, Host, Reply};
use lightspeed_core::json::Object;
use regex::Regex;
use serde_json::{Value, json};
use std::sync::LazyLock;

/// A request's parameters. A socket.io message only has a body.
#[derive(Default)]
pub struct Source {
    pub path: Object,
    pub query: Object,
    pub body: Object,
}

/// A JSON body or socket message as an object ({} when it isn't one).
pub fn parse_message(message: &Value) -> Object {
    match message {
        Value::String(s) if !s.is_empty() => serde_json::from_str(s)
            .ok()
            .and_then(|v: Value| v.as_object().cloned())
            .unwrap_or_default(),
        Value::Object(o) => o.clone(),
        _ => Object::new(),
    }
}

pub fn socket_source(message: &Value) -> Source {
    Source {
        body: parse_message(message),
        ..Default::default()
    }
}

type Parse = fn(&dyn Host, Value) -> Result<Value, ActionError>;

/// The number of an existing scoreboard (404 otherwise).
fn scoreboard(host: &dyn Host, v: Value) -> Result<Value, ActionError> {
    host.scoreboard_number(&if v == "" { json!(1) } else { v }).map(Value::from)
}

fn team(_: &dyn Host, v: Value) -> Result<Value, ActionError> {
    match lightspeed_core::json::py_str(&v).as_str() {
        "1" => Ok(json!(1)),
        "2" => Ok(json!(2)),
        _ => Err(ActionError::new("team must be 1 or 2", 400)),
    }
}

fn whole_number(_: &dyn Host, v: Value) -> Result<Value, ActionError> {
    let n = match &v {
        Value::Number(n) => n.as_i64(),
        Value::String(s) => s.trim().strip_prefix('+').unwrap_or(s.trim()).replace('_', "").parse().ok(),
        _ => None,
    };
    let text = lightspeed_core::json::py_str(&v);
    n.map(Value::from)
        .ok_or_else(|| ActionError::new(format!("{text} is not a whole number"), 400))
}

/// True when the parameter is there, whatever its value, other than false in JSON.
fn flag(_: &dyn Host, v: Value) -> Result<Value, ActionError> {
    Ok(Value::Bool(v != false))
}

fn boolean(_: &dyn Host, v: Value) -> Result<Value, ActionError> {
    Ok(match v {
        Value::Bool(b) => Value::Bool(b),
        v => Value::Bool(lightspeed_core::json::py_str(&v).to_lowercase() != "false"),
    })
}

/// A color sent without its "#".
fn hex_color(_: &dyn Host, v: Value) -> Result<Value, ActionError> {
    Ok(format!("#{}", lightspeed_core::json::py_str(&v)).into())
}

fn tag(_: &dyn Host, v: Value) -> Result<Value, ActionError> {
    Ok(unescape(&lightspeed_core::json::py_str(&v)).into())
}

/// HTML character references, as html.unescape reads the common ones.
fn unescape(s: &str) -> String {
    static RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"&(#[xX]?[0-9a-fA-F]+|amp|lt|gt|quot|apos|nbsp);?").unwrap());
    RE.replace_all(s, |c: &regex::Captures| {
        let e = &c[1];
        let code = match e {
            "amp" => Some('&'),
            "lt" => Some('<'),
            "gt" => Some('>'),
            "quot" => Some('"'),
            "apos" => Some('\''),
            "nbsp" => Some('\u{a0}'),
            _ if e[1..].starts_with(['x', 'X']) => u32::from_str_radix(&e[2..], 16).ok().and_then(char::from_u32),
            _ => e[1..].parse().ok().and_then(char::from_u32),
        };
        code.map_or_else(|| c[0].to_string(), String::from)
    })
    .into_owned()
}

pub struct Param {
    pub name: &'static str,
    /// The placeholder in the HTTP path
    pub path: Option<&'static str>,
    /// Keys in the query string
    pub query: &'static [&'static str],
    /// Keys in the JSON body or socket message
    pub body: &'static [&'static str],
    /// The whole JSON body or socket message instead of one of its keys
    pub whole: bool,
    pub parse: Option<Parse>,
    pub default: Option<fn() -> Value>,
    pub required: bool,
}

const P: Param = Param {
    name: "",
    path: None,
    query: &[],
    body: &[],
    whole: false,
    parse: None,
    default: None,
    required: false,
};

impl Param {
    pub fn read(&self, host: &dyn Host, source: &Source) -> Result<Value, ActionError> {
        let found = if self.whole {
            Some(Value::Object(source.body.clone()))
        } else {
            let places = [
                (&source.path, self.path.as_slice()),
                (&source.query, self.query),
                (&source.body, self.body),
            ];
            places
                .iter()
                .flat_map(|(values, keys)| keys.iter().filter_map(|k| values.get(*k)))
                .find(|v| !v.is_null())
                .cloned()
        };
        match found.or_else(|| self.default.map(|d| d())) {
            None if self.required => Err(ActionError::new(format!("{} not specified", self.name), 400)),
            None => Ok(Value::Null),
            Some(v) => match self.parse {
                Some(parse) => parse(host, v),
                None => Ok(v),
            },
        }
    }
}

macro_rules! in_path {
    ($name:literal $(, $k:ident: $v:expr)*) => { Param { name: $name, path: Some($name), body: &[$name], $($k: $v,)* ..P } };
}
macro_rules! in_query {
    ($($name:literal),+ $(; $($k:ident: $v:expr),+)?) => {
        Param { name: in_query!(@first $($name),+), query: &[$($name),+], body: &[$($name),+], $($($k: $v,)+)? ..P }
    };
    (@first $first:literal $(, $rest:literal)*) => { $first };
}
macro_rules! in_body {
    ($name:literal) => {
        Param {
            name: $name,
            body: &[$name],
            ..P
        }
    };
}

const BODY: Param = Param {
    name: "body",
    whole: true,
    ..P
};
const ONE: Option<fn() -> Value> = Some(|| json!(1));
const NO: Option<fn() -> Value> = Some(|| json!(false));
/// /scoreboard<N>-..., or "scoreboardNumber" in a socket message (1 without)
const SCOREBOARD: Param = Param {
    name: "scoreboard",
    path: Some("scoreboardNumber"),
    body: &["scoreboardNumber"],
    parse: Some(scoreboard),
    default: ONE,
    ..P
};
const TEAM: Param = in_path!("team", parse: Some(team), required: true);
const PLAYER: Param = in_path!("player", parse: Some(whole_number), required: true);
/// Stage striking picks its scoreboard with ?scoreboard=<n> or "scoreboardNumber" in the body
const STRIKE_SCOREBOARD: Param = Param {
    name: "scoreboard",
    query: &["scoreboard"],
    body: &["scoreboardNumber"],
    parse: Some(scoreboard),
    default: ONE,
    ..P
};
const STRIKE_TEAM: Param = in_query!("team");
const COMMENTATOR: Param = Param {
    name: "commentator",
    path: Some("caster"),
    body: &["commentator"],
    parse: Some(whole_number),
    required: true,
    ..P
};
const NO_MAINS: Param = in_query!("no-mains"; parse: Some(flag), default: NO);

pub struct Route {
    pub path: &'static str,
    pub methods: &'static [&'static str],
}

const fn get(path: &'static str) -> Route {
    Route { path, methods: &["GET"] }
}
const fn post(path: &'static str) -> Route {
    Route { path, methods: &["POST"] }
}
/// Works as a plain link (GET), e.g. for a Stream Deck, and takes POST too.
const fn link(path: &'static str) -> Route {
    Route {
        path,
        methods: &["GET", "POST"],
    }
}

pub struct Action {
    /// What the host runs, with the params in order
    pub name: &'static str,
    pub params: &'static [Param],
    /// Whether it uses the program's widgets (the host runs it on the GUI thread)
    pub gui: bool,
    pub http: &'static [Route],
    /// The socket.io event that runs it
    pub socket: Option<&'static str>,
    /// The events it's answered with: the socket event, unless given
    pub replies: Option<&'static [&'static str]>,
    pub doc: &'static str,
}

const A: Action = Action {
    name: "",
    params: &[],
    gui: false,
    http: &[],
    socket: None,
    replies: None,
    doc: "",
};

impl Action {
    pub fn replies(&self) -> &[&'static str] {
        self.replies.unwrap_or(self.socket.as_slice())
    }
}

/// Runs an action for a client. Parameters are checked before anything is changed.
pub fn run_action(host: &dyn Host, action: &'static Action, source: &Source) -> Result<Reply, ActionError> {
    let args = action.params.iter().map(|p| p.read(host, source)).collect::<Result<_, _>>()?;
    host.run(action, args)
}

pub fn by_name(name: &str) -> &'static Action {
    ACTIONS.iter().find(|a| a.name == name).expect("action")
}

/// The action whose route matches, with its path parameters.
pub fn route(method: &str, path: &str) -> Option<(&'static Action, Object)> {
    static ROUTES: LazyLock<Vec<(Regex, &'static Action, &'static Route)>> = LazyLock::new(|| {
        let placeholder = Regex::new(r"\{(\w+)(:seg)?\}").unwrap();
        let routes = ACTIONS.iter().flat_map(|a| a.http.iter().map(move |r| (a, r)));
        routes
            .map(|(a, r)| {
                let mut pattern = String::from("^");
                let mut last = 0;
                for c in placeholder.captures_iter(r.path) {
                    let m = c.get(0).unwrap();
                    pattern += &regex::escape(&r.path[last..m.start()]);
                    pattern += &format!("(?P<{}>{})", &c[1], if c.get(2).is_some() { "[^/-]+" } else { "[^/]+" });
                    last = m.end();
                }
                (Regex::new(&(pattern + &regex::escape(&r.path[last..]) + "$")).unwrap(), a, r)
            })
            .collect()
    });
    ROUTES
        .iter()
        .filter(|(_, _, r)| r.methods.contains(&method))
        .find_map(|(re, a, _)| {
            let c = re.captures(path)?;
            Some((*a, re.capture_names().flatten().map(|n| (n.to_owned(), c[n].into())).collect()))
        })
}

const STRIKE: &[Param] = &[STRIKE_SCOREBOARD, STRIKE_TEAM];
const BODY_STRIKE: &[Param] = &[BODY, STRIKE_SCOREBOARD, STRIKE_TEAM];
const ONLY_SCOREBOARD: &[Param] = &[SCOREBOARD];

/// The routes are matched in this order.
pub static ACTIONS: &[Action] = &[
    // Stage striking
    Action {
        name: "ruleset",
        // Not checked: the page may still ask for a scoreboard that was removed
        params: &[Param {
            name: "scoreboard",
            query: &["scoreboard"],
            body: &["scoreboardNumber"],
            default: ONE,
            ..P
        }],
        gui: true,
        http: &[get("/ruleset")],
        socket: Some("ruleset"),
        doc: "The stage strike page's data: ruleset, teams, score and strikes",
        ..A
    },
    Action {
        name: "stage_clicked",
        params: BODY_STRIKE,
        gui: true,
        http: &[post("/stage_strike_stage_clicked")],
        socket: Some("stage_strike_stage_clicked"),
        ..A
    },
    Action {
        name: "confirm_clicked",
        params: STRIKE,
        gui: true,
        http: &[post("/stage_strike_confirm_clicked")],
        socket: Some("stage_strike_confirm_clicked"),
        ..A
    },
    Action {
        name: "report_characters",
        params: BODY_STRIKE,
        gui: true,
        http: &[post("/stage_strike_report_characters")],
        socket: Some("stage_strike_report_characters"),
        doc: r#"Characters picked for the next game: {"characters": {team: {player: [[character, skin], ...]}}}"#,
        ..A
    },
    Action {
        name: "character_select_report",
        params: BODY_STRIKE,
        gui: true,
        http: &[post("/character_select_report")],
        doc: "The character select page's picks: like stage_strike_report_characters, but each team picks once per score",
        ..A
    },
    Action {
        name: "rps_win",
        params: &[in_body!("winner"), STRIKE_SCOREBOARD, STRIKE_TEAM],
        gui: true,
        http: &[post("/stage_strike_rps_win")],
        socket: Some("stage_strike_rps_win"),
        ..A
    },
    Action {
        name: "match_win",
        params: &[in_body!("winner"), STRIKE_SCOREBOARD, STRIKE_TEAM],
        gui: true,
        http: &[post("/stage_strike_match_win")],
        socket: Some("stage_strike_match_win"),
        ..A
    },
    Action {
        name: "set_gentlemans",
        params: &[in_body!("value"), STRIKE_SCOREBOARD, STRIKE_TEAM],
        gui: true,
        http: &[post("/stage_strike_set_gentlemans")],
        socket: Some("stage_strike_set_gentlemans"),
        ..A
    },
    Action {
        name: "stage_strike_undo",
        params: STRIKE,
        gui: true,
        http: &[post("/stage_strike_undo")],
        socket: Some("stage_strike_undo"),
        ..A
    },
    Action {
        name: "stage_strike_redo",
        params: STRIKE,
        gui: true,
        http: &[post("/stage_strike_redo")],
        socket: Some("stage_strike_redo"),
        ..A
    },
    Action {
        name: "reset",
        params: STRIKE,
        gui: true,
        http: &[post("/stage_strike_reset")],
        socket: Some("stage_strike_reset"),
        ..A
    },
    // Scoreboard score and teams
    Action {
        name: "post_score",
        params: &[
            Param {
                name: "scoreboard",
                body: &["scoreboard"],
                parse: Some(scoreboard),
                default: ONE,
                ..P
            },
            BODY,
        ],
        gui: true,
        http: &[post("/score")],
        socket: Some("score"),
        doc: r#"Sets the score, e.g. {"scoreboard": 1, "team1score": 2, "team2score": 0}"#,
        ..A
    },
    Action {
        name: "team_scoreup",
        params: &[SCOREBOARD, TEAM],
        gui: true,
        http: &[link("/scoreboard{scoreboardNumber:seg}-team{team:seg}-scoreup")],
        socket: Some("team_scoreup"),
        doc: "Ticks score of Team specified up by 1 point",
        ..A
    },
    Action {
        name: "team_scoredown",
        params: &[SCOREBOARD, TEAM],
        gui: true,
        http: &[link("/scoreboard{scoreboardNumber:seg}-team{team:seg}-scoredown")],
        socket: Some("team_scoredown"),
        doc: "Ticks score of Team specified down by 1 point",
        ..A
    },
    Action {
        name: "team_color",
        params: &[SCOREBOARD, TEAM, in_path!("color", parse: Some(hex_color), required: true)],
        http: &[link("/scoreboard{scoreboardNumber:seg}-team{team:seg}-color-{color:seg}")],
        socket: Some("team_color"),
        doc: "Set color of team, as hex without the #",
        ..A
    },
    Action {
        name: "team_info",
        params: &[SCOREBOARD, TEAM, BODY],
        gui: true,
        http: &[post("/scoreboard{scoreboardNumber:seg}-team{team:seg}-info")],
        socket: Some("team_info"),
        doc: "Sets a team's name, losers state and/or color",
        ..A
    },
    // Crew/team battle
    Action {
        name: "team_battle_scoreup",
        params: &[in_path!("team")],
        gui: true,
        http: &[link("/team-battle-team{team:seg}-scoreup")],
        socket: Some("team_battle_scoreup"),
        ..A
    },
    Action {
        name: "team_battle_scoredown",
        params: &[in_path!("team")],
        gui: true,
        http: &[link("/team-battle-team{team:seg}-scoredown")],
        socket: Some("team_battle_scoredown"),
        ..A
    },
    Action {
        name: "team_battle_next_player",
        params: &[in_path!("team")],
        gui: true,
        http: &[link("/team-battle-team{team:seg}-next-player")],
        socket: Some("team_battle_next_player"),
        ..A
    },
    Action {
        name: "team_battle_set_active",
        params: &[in_path!("team"), in_path!("player")],
        gui: true,
        http: &[link("/team-battle-team{team:seg}-player{player:seg}-active")],
        socket: Some("team_battle_set_active"),
        ..A
    },
    Action {
        name: "team_battle_reset_stocks",
        gui: true,
        http: &[link("/team-battle-reset-stocks")],
        socket: Some("team_battle_reset_stocks"),
        ..A
    },
    Action {
        name: "team_battle_reset",
        gui: true,
        http: &[link("/team-battle-reset")],
        socket: Some("team_battle_reset"),
        ..A
    },
    Action {
        name: "get_team_battle",
        http: &[get("/team-battle-get")],
        ..A
    },
    // Scoreboard data
    Action {
        name: "get_scoreboard",
        params: ONLY_SCOREBOARD,
        http: &[get("/scoreboard{scoreboardNumber:seg}-get")],
        ..A
    },
    Action {
        name: "set_route",
        params: &[
            SCOREBOARD,
            in_query!("best-of", "best_of"; parse: Some(whole_number)),
            in_query!("phase"),
            in_query!("match"),
            in_query!("players"; parse: Some(whole_number)),
            in_query!("characters"; parse: Some(whole_number)),
            in_query!("losers"; parse: Some(boolean)),
            in_query!("team"),
        ],
        gui: true,
        http: &[link("/scoreboard{scoreboardNumber:seg}-set")],
        socket: Some("set"),
        doc: "Sets any of the set's information. Ex. /scoreboard1-set?best-of=5&phase=Top 32&match=Winners Finals",
        ..A
    },
    Action {
        name: "set_team_data",
        params: &[SCOREBOARD, TEAM, PLAYER, BODY],
        http: &[post("/scoreboard{scoreboardNumber:seg}-update-team-{team:seg}-{player:seg}")],
        socket: Some("update_team"),
        doc: "Set player data",
        ..A
    },
    Action {
        name: "set_commentary_data",
        params: &[COMMENTATOR, BODY],
        http: &[post("/update-commentary-{caster}")],
        socket: Some("update_commentary"),
        ..A
    },
    Action {
        name: "set_game",
        params: &[BODY],
        http: &[post("/update-game")],
        socket: Some("update_game"),
        doc: r#"Set game: {"codename": <game>, "mods_active": <bool>}"#,
        ..A
    },
    // Games and characters
    Action {
        name: "get_games",
        http: &[get("/games")],
        socket: Some("games"),
        doc: "Get games",
        ..A
    },
    Action {
        name: "get_current_game",
        http: &[get("/current-game")],
        socket: Some("current_game"),
        replies: Some(&["current_game", "get_current_game"]),
        ..A
    },
    Action {
        name: "get_match_names",
        http: &[get("/match-names")],
        socket: Some("match_names"),
        doc: "Get match and phase names",
        ..A
    },
    Action {
        name: "get_characters",
        gui: true,
        http: &[get("/characters")],
        socket: Some("characters"),
        doc: "Get characters",
        ..A
    },
    Action {
        name: "get_variants",
        gui: true,
        http: &[get("/variants")],
        socket: Some("variants"),
        doc: "Get variants",
        ..A
    },
    // Swapping and loading sets
    Action {
        name: "swap_teams",
        params: ONLY_SCOREBOARD,
        http: &[link("/scoreboard{scoreboardNumber:seg}-swap-teams")],
        socket: Some("swap_teams"),
        ..A
    },
    Action {
        name: "get_swap",
        params: ONLY_SCOREBOARD,
        http: &[get("/scoreboard{scoreboardNumber:seg}-get-swap")],
        socket: Some("get_swap"),
        ..A
    },
    Action {
        name: "open_sets",
        params: ONLY_SCOREBOARD,
        http: &[link("/scoreboard{scoreboardNumber:seg}-open-set")],
        socket: Some("open_set"),
        ..A
    },
    Action {
        name: "pull_stream_set",
        params: ONLY_SCOREBOARD,
        http: &[link("/scoreboard{scoreboardNumber:seg}-pull-stream")],
        socket: Some("pull_stream"),
        ..A
    },
    // Player stats
    Action {
        name: "stats_recent_sets",
        params: ONLY_SCOREBOARD,
        http: &[link("/scoreboard{scoreboardNumber:seg}-stats-recent-sets")],
        socket: Some("stats_recent_sets"),
        ..A
    },
    Action {
        name: "stats_upset_factor",
        params: ONLY_SCOREBOARD,
        http: &[link("/scoreboard{scoreboardNumber:seg}-stats-upset-factor")],
        socket: Some("stats_upset_factor"),
        ..A
    },
    Action {
        name: "stats_last_sets",
        params: &[SCOREBOARD, in_path!("player")],
        http: &[link("/scoreboard{scoreboardNumber:seg}-stats-last-sets-{player}")],
        socket: Some("stats_last_sets"),
        ..A
    },
    Action {
        name: "stats_history_sets",
        params: &[SCOREBOARD, in_path!("player")],
        gui: true,
        http: &[link("/scoreboard{scoreboardNumber:seg}-stats-history-sets-{player}")],
        socket: Some("stats_history_sets"),
        ..A
    },
    Action {
        name: "stats_refresh",
        params: ONLY_SCOREBOARD,
        gui: true,
        http: &[link("/scoreboard{scoreboardNumber:seg}-stats-refresh")],
        ..A
    },
    Action {
        name: "commentary_preview",
        params: &[BODY],
        http: &[post("/commentary-preview")],
        ..A
    },
    // Resetting
    Action {
        name: "reset_scores",
        params: ONLY_SCOREBOARD,
        gui: true,
        http: &[link("/scoreboard{scoreboardNumber:seg}-reset-scores")],
        socket: Some("reset_scores"),
        ..A
    },
    Action {
        name: "reset_match",
        params: ONLY_SCOREBOARD,
        gui: true,
        http: &[link("/scoreboard{scoreboardNumber:seg}-reset-match")],
        socket: Some("reset_match"),
        ..A
    },
    Action {
        name: "reset_players",
        params: ONLY_SCOREBOARD,
        gui: true,
        http: &[link("/scoreboard{scoreboardNumber:seg}-reset-players")],
        socket: Some("reset_players"),
        ..A
    },
    Action {
        name: "clear_all",
        params: ONLY_SCOREBOARD,
        gui: true,
        http: &[link("/scoreboard{scoreboardNumber:seg}-clear-all")],
        socket: Some("clear_all"),
        ..A
    },
    // Sets and commentators
    Action {
        name: "get_sets",
        params: &[in_query!("getFinished"; parse: Some(flag), default: NO)],
        http: &[get("/get-sets")],
        socket: Some("get_sets"),
        ..A
    },
    Action {
        name: "get_match",
        params: &[in_path!("setId", parse: Some(whole_number), required: true)],
        http: &[get("/get-match-{setId}")],
        socket: Some("get_match"),
        ..A
    },
    Action {
        name: "get_comms",
        http: &[get("/get-comms")],
        socket: Some("get_comms"),
        ..A
    },
    Action {
        name: "load_set",
        params: &[SCOREBOARD, in_query!("set"), NO_MAINS],
        gui: true,
        http: &[link("/scoreboard{scoreboardNumber:seg}-load-set")],
        socket: Some("load_set"),
        ..A
    },
    Action {
        name: "get_set",
        params: ONLY_SCOREBOARD,
        http: &[get("/scoreboard{scoreboardNumber:seg}-get-set")],
        socket: Some("get_set"),
        ..A
    },
    // Player database
    Action {
        name: "get_playerdb",
        http: &[get("/playerdb")],
        socket: Some("playerdb"),
        ..A
    },
    // Bracket
    Action {
        name: "update_bracket",
        http: &[link("/update-bracket")],
        socket: Some("update_bracket"),
        ..A
    },
    Action {
        name: "update_bracket_sets",
        gui: true,
        http: &[link("/update-bracket-sets")],
        socket: Some("update_bracket_sets"),
        ..A
    },
    // Stream queue
    Action {
        name: "stream_queue",
        gui: true,
        http: &[get("/stream-queue")],
        ..A
    },
    Action {
        name: "stream_queue_refresh",
        gui: true,
        http: &[link("/stream-queue/refresh")],
        ..A
    },
    Action {
        name: "stream_queue_load_next",
        params: &[in_query!("stream"), in_query!("scoreboard")],
        gui: true,
        http: &[link("/stream-queue/load-next")],
        ..A
    },
    // Bracket focus, for a channel with ?channel=<name> ("main" without)
    Action {
        name: "bracket_focus",
        params: &[in_query!("channel")],
        gui: true,
        http: &[get("/bracket-focus")],
        socket: Some("bracket_focus"),
        ..A
    },
    Action {
        name: "bracket_focus_set",
        // A socket message has its channel in the request itself
        params: &[
            BODY,
            Param {
                name: "channel",
                query: &["channel"],
                ..P
            },
        ],
        gui: true,
        http: &[post("/bracket-focus")],
        socket: Some("bracket_focus_set"),
        replies: Some(&["bracket_focus"]),
        ..A
    },
    // Display controls
    Action {
        name: "display_state",
        gui: true,
        http: &[get("/display/state")],
        socket: Some("display_state"),
        ..A
    },
    Action {
        name: "display_all",
        params: &[in_path!("action")],
        gui: true,
        http: &[link("/display/all/{action}")],
        ..A
    },
    Action {
        name: "display",
        params: &[in_path!("kind"), in_path!("name"), in_path!("action")],
        gui: true,
        http: &[get("/display/{kind}/{name}"), link("/display/{kind}/{name}/{action}")],
        ..A
    },
    Action {
        name: "display_register",
        params: &[in_body!("groups")],
        gui: true,
        socket: Some("display_register"),
        replies: Some(&[]),
        ..A
    },
    // Loading players from tags
    Action {
        name: "load_player_from_tag",
        params: &[SCOREBOARD, in_query!("tag"; parse: Some(tag)), TEAM, PLAYER, NO_MAINS],
        gui: true,
        http: &[link(
            "/scoreboard{scoreboardNumber:seg}-load-player-from-tag-{team:seg}-{player:seg}",
        )],
        socket: Some("load_player_from_tag"),
        ..A
    },
    Action {
        name: "load_commentator_from_tag",
        params: &[COMMENTATOR, in_query!("tag"; parse: Some(tag)), NO_MAINS],
        http: &[link("/load-commentator-from-tag-{caster}")],
        socket: Some("load_commentator_from_tag"),
        ..A
    },
    // Tournament
    Action {
        name: "load_tournament",
        params: &[in_query!("url")],
        http: &[link("/set-tournament")],
        socket: Some("set_tournament"),
        ..A
    },
    Action {
        name: "get_tournament_events",
        params: &[in_query!("url")],
        http: &[get("/tournament-events")],
        socket: Some("get_tournament_events"),
        ..A
    },
    // States and stages
    Action {
        name: "get_states",
        params: &[in_query!("countryCode")],
        gui: true,
        http: &[get("/states")],
        socket: Some("states"),
        replies: Some(&[]),
        ..A
    },
    Action {
        name: "set_current_stage",
        params: &[SCOREBOARD, in_body!("codename")],
        gui: true,
        http: &[post("/scoreboard{scoreboardNumber:seg}-set-current-stage")],
        socket: Some("set_current_stage"),
        ..A
    },
];

#[cfg(test)]
mod tests {
    use super::*;

    struct Two;
    impl Host for Two {
        fn scoreboard_number(&self, v: &Value) -> Result<i64, ActionError> {
            let n = v.as_i64().or_else(|| {
                v.as_str()
                    .filter(|s| s.bytes().all(|b| b.is_ascii_digit()))
                    .and_then(|s| s.parse().ok())
            });
            n.filter(|n| (1..=2).contains(n))
                .ok_or_else(|| ActionError::new(format!("Scoreboard {} not found", lightspeed_core::json::py_str(v)), 404))
        }
        fn run(&self, action: &Action, args: Vec<Value>) -> Result<Reply, ActionError> {
            Ok(json!([action.name, args]).into())
        }
    }

    fn http(method: &str, path: &str, query: &str) -> Result<Value, ActionError> {
        let (action, path) = route(method, path).ok_or(ActionError::new("no route", 404))?;
        let query = form_urlencoded::parse(query.as_bytes())
            .map(|(k, v)| (k.into_owned(), v.into()))
            .collect();
        run_action(
            &Two,
            action,
            &Source {
                path,
                query,
                body: Object::new(),
            },
        )
        .map(|r| r.body)
    }

    #[test]
    fn routes_and_params() {
        assert_eq!(
            http("GET", "/scoreboard2-team1-scoreup", "").unwrap(),
            json!(["team_scoreup", [2, 1]])
        );
        assert_eq!(
            http("GET", "/scoreboard1-load-set", "set=5").unwrap(),
            json!(["load_set", [1, "5", false]])
        );
        assert_eq!(
            http("GET", "/scoreboard1-team2-color-ff0000", "").unwrap(),
            json!(["team_color", [1, 2, "#ff0000"]])
        );
        let tag = http("GET", "/scoreboard1-load-player-from-tag-1-2", "tag=A%26amp%3BB&no-mains").unwrap();
        assert_eq!(tag, json!(["load_player_from_tag", [1, "A&B", 1, 2, true]]));
        assert_eq!(http("GET", "/scoreboard3-get", "").unwrap_err().status, 404);
        assert_eq!(
            http("GET", "/scoreboard1-team3-scoreup", "").unwrap_err().message,
            "team must be 1 or 2"
        );
        assert_eq!(http("GET", "/get-match-x1", "").unwrap_err().message, "x1 is not a whole number");
        assert!(http("GET", "/score", "").is_err());
        assert_eq!(
            http("GET", "/display/group/main", "").unwrap(),
            json!(["display", ["group", "main", null]])
        );
        let set = http("POST", "/scoreboard1-set", "best_of=3&losers=False&team=1").unwrap();
        assert_eq!(set, json!(["set_route", [1, 3, null, null, null, null, false, "1"]]));
        let body = run_action(
            &Two,
            by_name("rps_win"),
            &socket_source(&json!(r#"{"winner": 1, "scoreboardNumber": "2"}"#)),
        );
        assert_eq!(body.unwrap().body, json!(["rps_win", [1, 2, null]]));
    }
}
