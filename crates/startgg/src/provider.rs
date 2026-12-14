//! start.gg as HyperDrive's tournament data provider: the event, its
//! phases and brackets, sets, queues, stations, players' stats and entrants,
//! in the shapes the layouts and the rest of the app use.

use crate::{
    client::{Client, GQL_URL, Request, background, fetch_all_pages, par_map},
    context::Context,
    convert::*,
    error::{ErrorKind, ProviderError, Result},
    query,
};
use lightspeed_core::{
    json::{Object, ValueExt, get_or, most_common},
    placement::{DOUBLE_ELIMINATION, event_bracket_type, upset_factor},
};
use parking_lot::{Mutex, RwLock};
use serde_json::{Value, json};
use std::{
    collections::HashMap,
    ops::Deref,
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicUsize, Ordering},
        mpsc,
    },
    time::Duration,
};

/// The fields that come from the local player database with general.local_player_data.
pub const LOCAL_PROFILE_FIELDS: [&str; 5] = ["twitter", "socials", "pronoun", "country_code", "state_code"];
const TIMEOUT: Duration = Duration::from_secs(20);
/// Head to head: 20 sets a request (under the complexity cap), up to 1000.
const RECENT_SETS_PER_PAGE: u64 = 20;
const RECENT_SETS_MAX: u64 = 1000;

pub type Cancel<'a> = Option<&'a AtomicBool>;
pub type Progress<'a> = Option<&'a (dyn Fn(usize, usize) + Sync)>;

fn cancelled(cancel: Cancel) -> bool {
    cancel.is_some_and(|c| c.load(Ordering::Relaxed))
}

fn obj(v: Value) -> Object {
    match v {
        Value::Object(o) => o,
        _ => Object::new(),
    }
}

pub struct Inner {
    pub client: Client,
    pub ctx: Arc<dyn Context>,
    url: RwLock<String>,
    /// The game the event is for, once GetTournamentData found it.
    pub videogame: Mutex<Option<Value>>,
    /// {start.gg player id: seed} of the event's entrants.
    player_seeds: Mutex<HashMap<String, Value>>,
    /// {(user slug, videogame id): mains}
    mains_cache: Mutex<HashMap<(String, String), Value>>,
    /// {start.gg user id: profile fields}
    profile_cache: Mutex<HashMap<String, Object>>,
}

#[derive(Clone)]
pub struct StartGG(Arc<Inner>);

impl Deref for StartGG {
    type Target = Inner;
    fn deref(&self) -> &Inner {
        &self.0
    }
}

impl StartGG {
    pub const NAME: &str = "StartGG";
    pub const HOST: &str = "start.gg";

    pub fn new(url: &str, ctx: Arc<dyn Context>) -> Self {
        Self::with_client(url, ctx, Client::default())
    }

    pub fn with_client(url: &str, ctx: Arc<dyn Context>, client: Client) -> Self {
        StartGG(Arc::new(Inner {
            client,
            ctx,
            url: RwLock::new(url.to_owned()),
            videogame: Mutex::new(None),
            player_seeds: Default::default(),
            mains_cache: Default::default(),
            profile_cache: Default::default(),
        }))
    }

    /// Whether both are the same provider (not just for the same event).
    pub fn same(&self, other: &StartGG) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }

    pub fn url(&self) -> String {
        self.url.read().clone()
    }

    fn slug(&self) -> String {
        self.url
            .read()
            .split_once("start.gg/")
            .map(|(_, s)| s.to_owned())
            .unwrap_or_default()
    }

    fn ctx(&self) -> &dyn Context {
        &*self.ctx
    }

    // =====================================================
    // Requests

    /// Runs a query (one of `queries`) and returns its answer. Fails when the
    /// request did, and with `require`, when the answer lacks it.
    fn gql(&self, operation: &str, variables: Value, query_name: &str, require: Option<&str>) -> Result<Value> {
        let data =
            Value::Object(self.client.query(
                Request::post(GQL_URL).json(json!({"operationName": operation, "variables": variables, "query": query(query_name)})),
            )?);
        if !data.truthy() {
            return Err(ProviderError::transient(format!("start.gg didn't answer {operation}")));
        }
        if let Some(path) = require
            && data.at(path).is_null()
        {
            if data["errors"].truthy() {
                return Err(ProviderError::transient(format!(
                    "start.gg refused {operation}: {}",
                    data["errors"]
                )));
            }
            let what = path.rsplit('.').next().unwrap();
            return Err(ProviderError::new(
                ErrorKind::NotFound,
                format!("start.gg has no {what} for {operation}"),
            ));
        }
        Ok(data)
    }

    /// Every node of a paged list (at `path`), in page order, without the
    /// ones sent twice. A failed page fails them all. Fetched again (twice
    /// at most) while start.gg's count says nodes are missing. [] once cancelled.
    fn fetch_connection(
        &self,
        fetch_page: impl Fn(u64) -> Result<Value> + Sync,
        path: &str,
        what: &str,
        cancel: Cancel,
        progress: Progress,
    ) -> Result<Vec<Value>> {
        let counted = AtomicUsize::new(0);
        let total_pages = AtomicUsize::new(1);
        let page = |n: u64| -> Result<Option<Value>> {
            if cancelled(cancel) {
                return Ok(None);
            }
            let data = fetch_page(n)?;
            if data.at(path).is_null() {
                return Err(ProviderError::transient(format!(
                    "start.gg sent no {what} (page {n}): {}",
                    data["errors"]
                )));
            }
            if let Some(p) = progress {
                let done = counted.fetch_add(1, Ordering::SeqCst) + 1;
                let total = data
                    .at(&format!("{path}.pageInfo.totalPages"))
                    .as_u64()
                    .map(|t| t as usize)
                    .unwrap_or(total_pages.load(Ordering::SeqCst));
                p(done, total);
            }
            Ok(Some(data))
        };
        let mut nodes: indexmap::IndexMap<String, Value> = Default::default();
        let mut total = None;
        for attempt in 0..3 {
            counted.store(0, Ordering::SeqCst);
            let Some(first) = page(1)? else { return Ok(vec![]) };
            let pages_count = first
                .at(&format!("{path}.pageInfo.totalPages"))
                .as_u64()
                .filter(|t| *t > 0)
                .unwrap_or(1);
            total_pages.store(pages_count as usize, Ordering::SeqCst);
            let rest: Vec<u64> = (2..=pages_count).collect();
            let mut pages = vec![Some(first)];
            for p in par_map(&rest, 4, |n| page(*n)) {
                pages.push(p?);
            }
            if pages.iter().any(Option::is_none) {
                return Ok(vec![]);
            }
            total = pages[0].as_ref().unwrap().at(&format!("{path}.pageInfo.total")).as_u64();
            for (number, data) in pages.iter().flatten().enumerate() {
                for (index, node) in data.at(&format!("{path}.nodes")).as_array().into_iter().flatten().enumerate() {
                    if node.is_null() {
                        continue;
                    }
                    let key = if node["id"].is_null() {
                        format!("#{number}/{index}")
                    } else {
                        node["id"].id_str()
                    };
                    nodes.entry(key).or_insert_with(|| node.clone());
                }
            }
            if total.is_none_or(|t| nodes.len() as u64 >= t) {
                break;
            }
            if attempt < 2 {
                log::warn!("{what}: got {} of {}, fetching again", nodes.len(), total.unwrap());
            }
        }
        if let Some(t) = total.filter(|t| (nodes.len() as u64) < *t) {
            log::error!("{what}: only got {} of {t}", nodes.len());
        }
        Ok(nodes.into_values().collect())
    }

    // =====================================================
    // Tournament

    pub fn get_tournament_data(&self) -> Result<Object> {
        let data = self.gql(
            "TournamentDataQuery",
            json!({"eventSlug": self.slug()}),
            "TournamentData",
            Some("data.event"),
        )?;
        let e = data.at("data.event");
        let t = &e["tournament"];
        if e.at("videogame.id").truthy() {
            *self.videogame.lock() = Some(e.at("videogame.id").clone());
        }
        let (city, state) = (t["city"].or(&json!("")).clone(), t["addrState"].or(&json!("")).clone());
        let city_state = [city.text(), state.text()]
            .iter()
            .map(|s| s.trim())
            .filter(|s| !s.is_empty())
            .collect::<Vec<_>>()
            .join(", ");
        let location = match &e["isOnline"] {
            Value::Null => "",
            v if v.truthy() => "online",
            _ => "offline",
        };
        let images = get_or(t, "images", json!([]));
        Ok(obj(json!({
            "tournamentName": get_or(t, "name", "".into()), "eventName": get_or(e, "name", "".into()),
            "numEntrants": get_or(e, "numEntrants", 0.into()), "address": get_or(t, "venueAddress", "".into()),
            "city": city, "state": state, "cityState": city_state, "locationType": location,
            "numAttendees": t["numAttendees"].or(&json!(0)), "timezone": t["timezone"].or(&json!("")),
            "hashtag": t["hashtag"].text().trim().trim_start_matches('#').trim(), "discord": t.at("links.discord").or(&json!("")),
            "shortLink": get_or(t, "shortSlug", "".into()), "startAt": get_or(t, "startAt", "".into()),
            "endAt": get_or(t, "endAt", "".into()), "eventStartAt": get_or(e, "startAt", "".into()),
            "eventEndAt": get_or(e, "endAt", "".into()),
            "logo": image_url(&images, "profile"), "banner": image_url(&images, "banner"),
        })))
    }

    pub fn get_icon_url(&self) -> Option<String> {
        let data = self
            .gql("TournamentIconQuery", json!({"eventSlug": self.slug()}), "TournamentIcon", None)
            .map_err(|e| log::error!("{e}"))
            .ok()?;
        data.at("data.event.tournament.images")
            .items()
            .first()
            .and_then(|i| i["url"].as_str())
            .map(String::from)
    }

    /// An admin link becomes its event's link. Returns the event's URL.
    pub fn connect(&self) -> Result<String> {
        let url = self.url();
        if let Some(id) = url
            .split_once("start.gg/admin/tournament/")
            .and_then(|(_, r)| r.split_once("/brackets/"))
            .map(|(_, id)| id.split('/').next().unwrap_or("").to_owned())
        {
            let data = self.gql("TournamentSlugQuery", json!({"id": id}), "TournamentSlug", None)?;
            let slug = data
                .at("data.event.slug")
                .as_str()
                .filter(|s| !s.is_empty())
                .ok_or_else(|| ProviderError::new(ErrorKind::NotFound, format!("No event found for {url}")))?;
            *self.url.write() = format!("https://www.start.gg/{slug}");
        }
        Ok(self.url())
    }

    // =====================================================
    // Phases and brackets

    pub fn get_tournament_phases(&self) -> Result<Vec<Value>> {
        let data = self.gql(
            "TournamentPhasesQuery",
            json!({"eventSlug": self.slug()}),
            "TournamentPhases",
            Some("data.event"),
        )?;
        Ok(data
            .at("data.event.phases")
            .items()
            .into_iter()
            .map(|phase| {
                let groups: Vec<Value> = phase.at("phaseGroups.nodes").items().into_iter().map(|g| {
                    json!({"id": g["id"], "name": self.ctx().term("phase", "group", &[&g["displayIdentifier"].id_str()]), "bracketType": g["bracketType"]})
                }).collect();
                json!({"id": phase["id"], "name": phase["name"], "groups": groups})
            })
            .collect())
    }

    fn fetch_phase_group_seeds(&self, id: &Value, cancel: Cancel) -> Result<(Vec<Value>, Value)> {
        let pages = fetch_all_pages(
            |page| {
                self.gql(
                    "TournamentPhaseGroupSeedsQuery",
                    json!({"id": id, "page": page, "perPage": 100}),
                    "TournamentPhaseGroupSeeds",
                    None,
                )
                .map(obj)
            },
            "data.phaseGroup.seeds.pageInfo.totalPages",
            || cancelled(cancel),
        )?;
        let pages: Vec<Value> = pages.into_iter().map(Value::Object).collect();
        let seeds = pages
            .iter()
            .flat_map(|p| p.at("data.phaseGroup.seeds.nodes").as_array().cloned().unwrap_or_default())
            .collect();
        Ok((seeds, pages[0].at("data.phaseGroup.progressionsOut").clone()))
    }

    fn fetch_phase_group_sets(&self, id: &Value, cancel: Cancel) -> Result<Vec<Value>> {
        // Sorted by round, which doesn't change between pages (CALL_ORDER does)
        let fetch_all = |sort: &str| -> Result<(Value, Option<u64>, Vec<Value>)> {
            let pages = fetch_all_pages(
                |page| {
                    self.gql(
                        "TournamentPhaseGroupSetsQuery",
                        json!({"id": id, "page": page, "perPage": 100, "sortType": sort}),
                        "TournamentPhaseGroupSets",
                        None,
                    )
                    .map(obj)
                },
                "data.phaseGroup.sets.pageInfo.totalPages",
                || cancelled(cancel),
            )?;
            let pages: Vec<Value> = pages.into_iter().map(Value::Object).collect();
            let nodes = pages
                .iter()
                .flat_map(|p| p.at("data.phaseGroup.sets.nodes").as_array().cloned().unwrap_or_default())
                .collect();
            Ok((pages[0].clone(), pages[0].at("data.phaseGroup.sets.pageInfo.total").as_u64(), nodes))
        };
        let (mut first, mut total, mut nodes) = fetch_all("ROUND")?;
        let mut sort = "ROUND";
        if first.at("data.phaseGroup").is_null() && first["errors"].truthy() {
            log::warn!("Retrying TournamentPhaseGroupSetsQuery sorted by CALL_ORDER");
            sort = "CALL_ORDER";
            (first, total, nodes) = fetch_all(sort)?;
        }
        let _ = first;
        let mut sets: indexmap::IndexMap<String, Value> = Default::default();
        let merge = |sets: &mut indexmap::IndexMap<String, Value>, nodes: Vec<Value>| {
            nodes.into_iter().filter(|s| !s["id"].is_null()).for_each(|s| {
                sets.entry(s["id"].id_str()).or_insert(s);
            })
        };
        merge(&mut sets, nodes);
        for _ in 0..2 {
            if total.is_none_or(|t| sets.len() as u64 >= t) || cancelled(cancel) {
                break;
            }
            log::warn!("Phase group {id}: got {} of {:?} sets, fetching again", sets.len(), total);
            let (_, t, n) = fetch_all(sort)?;
            total = t;
            merge(&mut sets, n);
        }
        Ok(sets.into_values().collect())
    }

    /// The phase group's entrants (by seed) and its sets, in the bracket model's format.
    pub fn get_tournament_phase_group(&self, id: &Value, cancel: Cancel) -> Result<Object> {
        let (seeds, sets) = std::thread::scope(|s| {
            let seeds = s.spawn(|| self.fetch_phase_group_seeds(id, cancel));
            let sets = self.fetch_phase_group_sets(id, cancel);
            (seeds.join().expect("seeds"), sets)
        });
        let (mut seeds, progressions_out) = seeds?;
        let sets = sets?;
        seeds.sort_by_key(|s| s["seedNum"].as_i64().unwrap_or(0));
        let teams: Vec<Value> = seeds
            .iter()
            .map(|seed| {
                let mut team = Object::new();
                if let Some(participants) = seed.at("entrant.participants").as_array() {
                    let participants: Vec<&Value> = participants.iter().filter(|p| !p.is_null()).collect();
                    if participants.len() > 1 {
                        team.insert("name".into(), seed.at("entrant.name").clone());
                    }
                    let players = participants
                        .iter()
                        .map(|p| Value::Object(process_entrant_data(self.ctx(), p, seed.at("entrant.paginatedSets.nodes"))))
                        .collect();
                    team.insert("players".into(), Value::Array(players));
                }
                Value::Object(team)
            })
            .collect();
        let entrant_ids: Vec<Value> = seeds
            .iter()
            .map(|s| {
                if s.at("entrant.id").is_null() {
                    Value::Null
                } else {
                    s.at("entrant.id").id_str().into()
                }
            })
            .collect();
        let progressions: Object = sets
            .iter()
            .map(|s| (s["id"].id_str(), progression_name(s)))
            .filter(|(_, n)| !n.is_empty())
            .map(|(k, n)| (k, n.into()))
            .collect();
        Ok(obj(json!({
            "entrants": teams, "entrantIds": entrant_ids, "sets": build_graph_sets(&seeds, &sets),
            "progressionsIn": seeds.iter().filter(|s| s.at("progressionSource.originPhaseGroup.id").truthy()).count(),
            "progressionsOut": progressions_out.as_array().map_or(0, Vec::len),
            "progressions": progressions,
        })))
    }

    /// Just the results of the phase group's sets, to refresh a bracket.
    pub fn get_tournament_phase_group_sets(&self, id: &Value, cancel: Cancel) -> Result<Object> {
        let sets: Vec<Value> = self
            .fetch_phase_group_sets(id, cancel)?
            .iter()
            .map(|s| {
                let slots: Vec<Value> = s["slots"].as_array().into_iter().flatten().map(|slot| Value::Object(slot_result(slot))).collect();
                json!({"id": s["id"].id_str(), "score": [s["entrant1Score"], s["entrant2Score"]], "finished": s["state"] == 3, "winnerSlot": set_winner_slot(s), "slots": slots})
            })
            .collect();
        Ok(obj(json!({ "sets": sets })))
    }

    // =====================================================
    // Sets

    /// A set to load into a scoreboard: the new API's data with the old
    /// API's selections and stage strike over it. Each API gets 20s.
    pub fn get_match(&self, set_id: &Value) -> Result<Object> {
        let (tx_old, rx_old) = mpsc::channel();
        let (tx_new, rx_new) = mpsc::channel();
        let (me, id) = (self.clone(), set_id.clone());
        std::thread::spawn(move || drop(tx_old.send(me.match_tasks(&id))));
        let (me, id) = (self.clone(), set_id.clone());
        std::thread::spawn(move || drop(tx_new.send(me.match_new_api(&id))));
        let new = match rx_new.recv_timeout(TIMEOUT) {
            Ok(r) => r?,
            Err(_) => Object::new(),
        };
        let old = rx_old.recv_timeout(TIMEOUT).unwrap_or_default();

        let mut result = new.clone();
        result.extend(old.clone());
        if let Some(progression) = old.get("winnerProgression").and_then(Value::as_str).filter(|p| !p.is_empty()) {
            let losers = result.get("round").and_then(Value::as_i64).unwrap_or(0) < 0;
            let indicator = self.ctx().term(
                "match",
                if losers {
                    "qualifier_losers_indicator"
                } else {
                    "qualifier_winners_indicator"
                },
                &[],
            );
            let progression = strip_brackets(progression);
            let qualifier = self.ctx().term("match", "qualifier", &[&progression, &indicator]);
            if !qualifier.is_empty() {
                result.insert("round_name".into(), qualifier.into());
            }
        }
        if new.get("isOnline") == Some(&Value::Bool(false)) {
            result.insert("bestOf".into(), Value::Null);
        }
        let mut entrants = new.get("entrants").filter(|e| e.truthy()).cloned().unwrap_or(json!([]));
        for (t, team) in old.get("entrants").map(|e| e.items()).unwrap_or_default().into_iter().enumerate() {
            for (p, player) in team.items().into_iter().enumerate() {
                if player["mains"].truthy()
                    && let Some(slot) = entrants.get_mut(t).and_then(|t| t.get_mut(p)).and_then(Value::as_object_mut)
                {
                    slot.insert("mains".into(), player["mains"].clone());
                    result.insert("has_selection_data".into(), true.into());
                }
            }
        }
        result.insert("entrants".into(), entrants);
        Ok(result)
    }

    fn match_tasks(&self, set_id: &Value) -> Object {
        if set_id.id_str().contains("preview") {
            return parse_match_data_old_api(self.ctx(), &json!({}));
        }
        let cache = json!({"version": 1, "noCache": true});
        let url = format!(
            r#"https://www.start.gg/api/-/gg_api./set/{};bustCache=true;expand=["setTask"];fetchMostRecentCached=true"#,
            set_id.id_str()
        );
        let request = Request::get(url)
            .param("extensions", json!({"cacheControl": cache}))
            .param("cacheControl", cache)
            .param("Cache-Control", "no-cache")
            .param("Pragma", "no-cache");
        match self.client.query(request) {
            Ok(data) => parse_match_data_old_api(self.ctx(), &Value::Object(data)),
            Err(e) => {
                log::error!("{e}");
                Object::new()
            }
        }
    }

    fn match_new_api(&self, set_id: &Value) -> Result<Object> {
        let data = self.gql(
            "SetQuery",
            json!({"id": set_id, "profile": !self.ctx().use_local_player_data()}),
            "Set",
            None,
        )?;
        let set = data.at("data.set");
        if !set.truthy() {
            log::error!("start.gg sent no set {set_id}: {}", data["errors"]);
            return Ok(Object::new());
        }
        Ok(self.parse_match_data_new_api(set))
    }

    /// The event's sets to pick one from: the ones not finished, or all.
    pub fn get_matches(&self, get_finished: bool, progress: Progress, cancel: Cancel) -> Result<Vec<Object>> {
        let mut states = vec![1, 6, 2];
        if get_finished {
            states.push(3);
        }
        let slug = self.slug();
        let fetch = |page| {
            self.gql(
                "EventMatchListQuery",
                json!({"filters": {"state": states, "hideEmpty": true}, "eventSlug": slug, "page": page, "perPage": 32}),
                "Sets",
                None,
            )
        };
        let nodes = self.fetch_connection(fetch, "data.event.sets", "the event's sets", cancel, progress)?;
        Ok(nodes.iter().map(|s| self.parse_match_data_new_api(s)).collect())
    }

    fn group_name(&self, set: &Value) -> Option<String> {
        let phase = set.at("phaseGroup.phase.name").as_str().unwrap_or("").to_owned();
        (set.at("phaseGroup.phase.groupCount").as_i64().unwrap_or(0) > 1).then(|| {
            format!(
                "{phase} - {}",
                self.ctx()
                    .term("phase", "group", &[&set.at("phaseGroup.displayIdentifier").id_str()])
            )
        })
    }

    pub fn parse_match_data_new_api(&self, set: &Value) -> Object {
        let slot = |i: usize| set["slots"].get(i).filter(|s| s.is_object()).unwrap_or(&Value::Null);
        let (p1, p2) = (slot(0), slot(1));
        let mut round_name = translate_round_name(self.ctx(), &set["fullRoundText"]);
        if set.at("phaseGroup.phase.bracketType") == "MATCHMAKING" {
            round_name = String::new();
        }
        let is_pools = set.at("phaseGroup.phase.groupCount").as_i64().unwrap_or(0) > 1;
        let phase_name = self
            .group_name(set)
            .map(Value::from)
            .unwrap_or_else(|| set.at("phaseGroup.phase.name").clone());
        let (stream_url, stream_name) = parse_stream(&set["stream"]);
        let name = |p: &Value| {
            if p.truthy() && !p["entrant"].is_null() {
                get_or(&p["entrant"], "name", "".into())
            } else {
                "".into()
            }
        };
        let seed = |p: &Value| {
            if p.truthy() && p["entrant"].truthy() {
                get_or(&p["entrant"], "initialSeedNum", Value::Null)
            } else {
                Value::Null
            }
        };
        let station = match set.get("station") {
            None => "".into(),
            Some(Value::Null) => "".into(),
            Some(s) => get_or(s, "number", "".into()),
        };
        let entrant_ids: Vec<Value> = [p1, p2]
            .iter()
            .map(|p| {
                if p.at("entrant.id").is_null() {
                    Value::Null
                } else {
                    p.at("entrant.id").id_str().into()
                }
            })
            .collect();
        let mut data = obj(json!({
            "id": set["id"], "round": set["round"], "groupCount": set.at("phaseGroup.phase.groupCount"),
            "numSeeds": get_or(set, "phaseGroup.phase.numSeeds", (-1).into()),
            "team1score": set.get("entrant1Score").cloned().unwrap_or(0.into()), "team2score": set.get("entrant2Score").cloned().unwrap_or(0.into()),
            "round_name": round_name, "tournament_phase": phase_name, "bracket_type": get_or(set, "phaseGroup.phase.bracketType", "".into()),
            "p1_name": name(p1), "p2_name": name(p2), "p1_seed": seed(p1), "p2_seed": seed(p2),
            "stream": stream_url, "stream_name": stream_name, "station": station,
            "isOnline": set.at("event.isOnline"), "isPools": is_pools, "state": set["state"],
            "entrant_ids": entrant_ids, "games": parse_set_games(self.ctx(), set, &entrant_ids),
        }));
        let mut players = vec![vec![], vec![]];
        for (i, slot) in [p1, p2].iter().enumerate() {
            for participant in slot.at("entrant.participants").items() {
                let (player, user) = (&participant["player"], &participant["user"]);
                let mut p = Object::new();
                if player.truthy() {
                    for k in ["prefix", "gamerTag", "name"] {
                        p.insert(k.into(), player[k].clone());
                    }
                }
                if user.truthy() {
                    parse_user_socials(user, &mut p);
                    if user["genderPronoun"].truthy() {
                        p.insert("pronoun".into(), user["genderPronoun"].clone());
                    }
                    if let Some(image) = user["images"].items().first() {
                        p.insert("avatar".into(), image["url"].clone());
                    }
                    if user["id"].truthy() {
                        p.insert("id".into(), json!([player["id"], user["id"]]));
                    }
                    let location = &user["location"];
                    if location.truthy() {
                        if location["country"].truthy()
                            && let Some(code) = self.ctx().countries().code_by_name(location["country"].text())
                        {
                            p.insert("country_code".into(), code.into());
                        }
                        if location["state"].truthy() {
                            p.insert("state_code".into(), location["state"].clone());
                        } else if location["city"].truthy()
                            && let Some(country) = p.get("country_code").and_then(Value::as_str).filter(|c| !c.is_empty())
                            && let Some(state) = self.ctx().countries().find_state(Some(country), location["city"].text())
                        {
                            p.insert("state_code".into(), state.into());
                        }
                        if location["city"].truthy() {
                            p.insert("city".into(), location["city"].clone());
                        }
                    }
                }
                if !p.contains_key("id") {
                    p.insert("id".into(), json!([player["id"], 0]));
                }
                if !p["id"][0].is_null() {
                    let seed = self.player_seeds.lock().get(&p["id"][0].id_str()).cloned().unwrap_or(Value::Null);
                    p.insert("seed".into(), seed);
                }
                if data[&format!("p{}_seed", i + 1)].truthy() {
                    p.insert("seed".into(), data[&format!("p{}_seed", i + 1)].clone());
                }
                let record = slot.at("entrant.standing.setRecordWithoutByes");
                p.insert("wins".into(), get_or(record, "wins", "0".into()));
                p.insert("losses".into(), get_or(record, "losses", "0".into()));
                p.insert("winPercentage".into(), get_or(record, "winPercentage", "N/A".into()));
                if self.ctx().use_local_player_data() {
                    self.fill_from_local_db(&mut p);
                }
                players[i].push(Value::Object(p));
            }
        }
        data.insert("entrants".into(), json!(players));
        data
    }

    // =====================================================
    // Future sets

    pub fn process_future_set(&self, set: &Value, event_slug: &str) -> Object {
        let phase = self
            .group_name(set)
            .map(Value::from)
            .unwrap_or_else(|| set.at("phaseGroup.phase.name").clone());
        let frt = set["fullRoundText"].text();
        let total_games = set["totalGames"].as_i64().unwrap_or(0);
        let set_event = get_or(set, "event.slug", "".into());
        let mut teams = Object::new();
        for (team_index, slot) in set["slots"].as_array().into_iter().flatten().enumerate() {
            let entrant = &slot["entrant"];
            if !entrant.truthy() {
                continue;
            }
            let losers = frt.contains("Gran") && (team_index == 1 || frt.contains("Reset"));
            let mut players = Object::new();
            for (i, participant) in entrant["participants"].items().into_iter().enumerate() {
                let mut p = process_entrant_data(self.ctx(), participant, &Value::Null);
                if self.ctx().use_local_player_data() {
                    self.fill_from_local_db(&mut p);
                }
                let p = Value::Object(p);
                let name = p["gamerTag"].or(&json!("")).clone();
                let team = get_or(&p, "prefix", "".into());
                let (country, state) = (
                    p.get("country_code").map(|c| c.text()).unwrap_or(""),
                    p.get("state_code").map(|c| c.text()).unwrap_or(""),
                );
                let state_data = if state.is_empty() {
                    Object::new()
                } else {
                    self.ctx().countries().state_info(country, state)
                };
                let merged = match team.as_str().filter(|t| !t.is_empty()) {
                    Some(t) => format!("{t}|{}", name.text()),
                    None => name.text().to_owned(),
                };
                players.insert(
                    (i + 1).to_string(),
                    json!({"country": self.ctx().countries().basic_info(country), "state": state_data, "name": name, "team": team,
                        "mergedName": merged, "pronoun": get_or(&p, "pronoun", "".into()), "real_name": get_or(&p, "name", "".into()),
                        "online_avatar": get_or(&p, "avatar", "".into()), "twitter": get_or(&p, "twitter", "".into()),
                        "socials": get_or(&p, "socials", json!({})), "id": p["id"]}),
                );
            }
            teams.insert(
                (team_index + 1).to_string(),
                json!({"teamName": get_or(entrant, "name", "".into()), "losers": losers, "seed": get_or(entrant, "initialSeed", 889977666.into()), "player": players}),
            );
        }
        obj(json!({
            "id": set["id"], "match": translate_round_name(self.ctx(), &set["fullRoundText"]), "phase": phase,
            "best_of": total_games, "best_of_text": if total_games > 0 { self.ctx().term("match", "best_of", &[&total_games.to_string()]) } else { String::new() },
            "state": set["state"], "started_at": set["startedAt"], "team": teams,
            "station": get_or(set, "station.number", (-1).into()), "event": set_event, "isCurrentEvent": set_event == event_slug,
        }))
    }

    /// A set in a queue, {} if it can't be found.
    pub fn get_future_match(&self, id: &Value) -> Result<Object> {
        let data = self.gql(
            "FutureSetQuery",
            json!({"id": id, "profile": !self.ctx().use_local_player_data()}),
            "FutureSet",
            None,
        )?;
        let set = data.at("data.set");
        Ok(if set.truthy() {
            self.process_future_set(set, &self.slug())
        } else {
            Object::new()
        })
    }

    /// The future set of each `{"id"}`, as {"1": set, ...}, null for one that failed.
    pub fn get_future_matches_list(&self, sets: &[Value]) -> Object {
        let found = par_map(sets, 4, |s| match self.get_future_match(&s["id"]) {
            Ok(m) if !m.is_empty() => Value::Object(m),
            Ok(_) => Value::Null,
            Err(e) => {
                log::error!("{e}");
                Value::Null
            }
        });
        found.into_iter().enumerate().map(|(i, s)| ((i + 1).to_string(), s)).collect()
    }

    // =====================================================
    // Streams and stations

    pub fn get_stations(&self) -> Result<Vec<Value>> {
        let data = self.gql("Stations", json!({"eventSlug": self.slug()}), "Stations", Some("data.event"))?;
        let queues = data.at("data.event.tournament.streamQueue").items();
        let mut stations: Vec<Value> = data
            .at("data.event.stations.nodes")
            .items()
            .into_iter()
            .map(|s| {
                let stream = queues
                    .iter()
                    .find(|q| q.at("stream.id").id_str() == s["streamId"].id_str())
                    .map(|q| get_or(q, "stream.streamName", Value::Null))
                    .unwrap_or("".into());
                json!({"id": s["id"], "identifier": s["number"], "type": "station", "stream": stream})
            })
            .collect();
        stations.extend(
            queues
                .iter()
                .filter(|q| !q["stream"].is_null())
                .map(|q| json!({"id": q["stream"]["id"], "identifier": q["stream"]["streamName"], "type": "stream"})),
        );
        Ok(stations)
    }

    /// Each stream's queue: {stream name: {"1": set, ...}}.
    pub fn get_stream_queue(&self) -> Result<Object> {
        let data = self.gql(
            "StreamQueueQuery",
            json!({"slug": self.slug(), "profile": !self.ctx().use_local_player_data()}),
            "StreamQueue",
            Some("data.event"),
        )?;
        let slug = get_or(data.at("data.event"), "slug", "".into());
        Ok(data
            .at("data.event.tournament.streamQueue")
            .items()
            .into_iter()
            .map(|q| {
                let sets: Object = q["sets"]
                    .items()
                    .into_iter()
                    .enumerate()
                    .map(|(i, s)| ((i + 1).to_string(), Value::Object(self.process_future_set(s, slug.text()))))
                    .collect();
                (q.at("stream.streamName").text().to_owned(), Value::Object(sets))
            })
            .collect())
    }

    /// The set on a stream now (by its name, or a station from get_stations), None if none.
    pub fn get_stream_match_id(&self, station: &Value) -> Result<Option<Value>> {
        let name = if station.is_object() {
            get_or(station, "identifier", "".into())
        } else {
            station.clone()
        };
        let name = name.as_str().unwrap_or("").to_lowercase();
        let data = self.gql(
            "StreamSetsQuery",
            json!({"eventSlug": self.slug()}),
            "StreamSets",
            Some("data.event"),
        )?;
        let event_id = data.at("data.event.id");
        let queues = data.at("data.event.tournament.streamQueue").items();
        let queue = queues.into_iter().find(|q| q.at("stream.streamName").text().to_lowercase() == name);
        Ok(queue.and_then(|q| q["sets"].items().into_iter().find(|s| s.at("event.id") == event_id).cloned()))
    }

    /// A station's sets, as start.gg gives them.
    pub fn get_station_matches_id(&self, station_id: &Value) -> Result<Vec<Value>> {
        let data = self.gql(
            "StationSetsQuery",
            json!({"eventSlug": self.slug(), "filters": {"state": [1, 2, 4, 5, 6], "hideEmpty": true}}),
            "StationSets",
            Some("data.event"),
        )?;
        Ok(data
            .at("data.event.sets.nodes")
            .items()
            .into_iter()
            .filter(|s| get_or(s, "station.id", "-1".into()).id_str() == station_id.id_str())
            .cloned()
            .collect())
    }

    /// The tournament's streams and the event's stations, with their ids.
    pub fn get_streams_and_stations(&self) -> Result<Object> {
        let data = self.gql("StreamsStationsQuery", json!({"eventSlug": self.slug()}), "StreamsStations", None)?;
        let enabled = |s: &&Value| s.is_object() && !s["id"].is_null() && s["enabled"] != false;
        let streams: Vec<Value> = data
            .at("data.event.tournament.streams")
            .items()
            .into_iter()
            .filter(enabled)
            .map(|s| json!({"id": s["id"], "name": s["streamName"].or(&json!(""))}))
            .collect();
        let name_of = |id: &Value| {
            streams
                .iter()
                .find(|s| s["id"].id_str() == id.id_str())
                .map(|s| s["name"].clone())
                .unwrap_or("".into())
        };
        let mut stations: Vec<Value> = data
            .at("data.event.stations.nodes")
            .items()
            .into_iter()
            .filter(enabled)
            .map(|s| json!({"id": s["id"], "number": s["number"], "stream": name_of(&s["streamId"])}))
            .collect();
        stations.sort_by_key(|s| s["number"].as_i64().unwrap_or(0));
        Ok(obj(json!({"streams": streams, "stations": stations})))
    }

    // =====================================================
    // Set history

    /// Characters as the layouts get them, most played first: {"1": {...}}.
    fn character_dict(&self, picks: &[Value]) -> Value {
        let mut result = Object::new();
        for (i, (id, _)) in most_common(picks.iter()).into_iter().enumerate() {
            if let Some((key, info)) = self.ctx().character_from_startgg_id(id) {
                let codename = info.get("codename").cloned().unwrap_or(key.into());
                result.insert(
                    (i + 1).to_string(),
                    json!({"name": info.get("display_name").cloned().unwrap_or(codename.clone()), "codename": codename,
                        "assets": self.ctx().character_assets(codename.text(), 0), "skin": 0, "variant": {}}),
                );
            }
        }
        json!({ "character": result })
    }

    fn phase_ids(set: &Value) -> (Value, Value) {
        let id = set.at("phaseGroup.displayIdentifier");
        (
            if *id != "1" { id.clone() } else { "".into() },
            set.at("phaseGroup.phase.name").clone(),
        )
    }

    /// The player's last sets in the event: {playerNumber, last_sets}.
    pub fn get_last_sets(&self, player_id: &Value, player_number: &str) -> Value {
        let run = || -> Result<Vec<Value>> {
            let data = self.gql(
                "PlayerLastSetsQuery",
                json!({"eventSlug": self.slug(), "playerID": player_id}),
                "PlayerLastSets",
                None,
            )?;
            let mut out = vec![];
            for set in data.at("data.event.sets.nodes").items() {
                let slots = set["slots"].as_array().cloned().unwrap_or_default();
                if !set["winnerId"].truthy() || slots.len() < 2 {
                    continue;
                }
                let (phase_id, phase_name) = Self::phase_ids(set);
                let first_player = |slot: &Value| {
                    slot.at("entrant.participants")
                        .items()
                        .first()
                        .map(|p| p["player"].clone())
                        .filter(Value::is_object)
                        .unwrap_or(json!({}))
                };
                let (p1, p2) = (first_player(&slots[0]), first_player(&slots[1]));
                let (e1, e2) = (slots[0].at("entrant.id").clone(), slots[1].at("entrant.id").clone());
                let picks = |e: &Value| -> Vec<Value> {
                    set["games"]
                        .items()
                        .iter()
                        .flat_map(|g| g["selections"].items())
                        .filter(|s| s.at("entrant.id") == e && (*e == e1 || *e == e2) && s["selectionValue"].truthy())
                        .map(|s| s["selectionValue"].clone())
                        .collect()
                };
                let focused = p1["id"] == *player_id;
                let (me, them) = if focused { ("1", "2") } else { ("2", "1") };
                let score = |k: &str| if set[k].is_null() { "0".into() } else { set[k].clone() };
                let mut s = obj(
                    json!({"phase_id": phase_id, "phase_name": phase_name, "round_name": translate_round_name(self.ctx(), &set["fullRoundText"])}),
                );
                for (n, p, slot, score_key) in [(me, &p1, &slots[0], "entrant1Score"), (them, &p2, &slots[1], "entrant2Score")] {
                    s.insert(format!("player{n}_score"), score(score_key));
                    s.insert(format!("player{n}_seed"), get_or(slot, "initialSeedNum", 0.into()));
                    s.insert(format!("player{n}_team"), p["prefix"].clone());
                    s.insert(format!("player{n}_name"), p["gamerTag"].clone());
                }
                let (fe, oe) = if focused { (&e1, &e2) } else { (&e2, &e1) };
                s.insert("player_char".into(), self.character_dict(&picks(fe)));
                s.insert("oponent_char".into(), self.character_dict(&picks(oe)));
                out.push(Value::Object(s));
            }
            Ok(out)
        };
        let sets = run().unwrap_or_else(|e| {
            log::error!("{e}");
            vec![]
        });
        json!({"playerNumber": player_number, "last_sets": sets})
    }

    /// The event's last completed sets, most recent first.
    pub fn get_completed_sets(&self) -> Result<Vec<Value>> {
        let data = self.gql(
            "CompletedSetsQuery",
            json!({"eventSlug": self.slug()}),
            "CompletedSets",
            Some("data.event"),
        )?;
        let mut out = vec![];
        for set in data.at("data.event.sets.nodes").items() {
            let slots = set["slots"].as_array().cloned().unwrap_or_default();
            if !set["winnerId"].truthy() || slots.len() < 2 {
                continue;
            }
            let (phase_id, phase_name) = Self::phase_ids(set);
            let (p1, p2) = (
                if slots[0].is_object() { &slots[0] } else { &Value::Null },
                if slots[1].is_object() { &slots[1] } else { &Value::Null },
            );
            // Characters played, by participant (or the entrant's only one)
            let mut characters: Vec<(Value, Vec<String>)> = vec![];
            for selection in set["games"].items().into_iter().flat_map(|g| g["selections"].items()) {
                let mut participant = selection.at("participant.id").clone();
                if participant.is_null() {
                    let entrant = selection.at("entrant.id");
                    let participants = slots
                        .iter()
                        .find(|s| s.at("entrant.id") == entrant)
                        .map(|s| s.at("entrant.participants").items())
                        .unwrap_or_default();
                    if participants.len() != 1 {
                        continue;
                    }
                    participant = participants[0]["id"].clone();
                }
                if let Some((key, _)) = self.ctx().character_from_startgg_id(&selection["selectionValue"]) {
                    let i = characters.iter().position(|(p, _)| *p == participant).unwrap_or_else(|| {
                        characters.push((participant.clone(), vec![]));
                        characters.len() - 1
                    });
                    if !key.is_empty() && !characters[i].1.contains(&key) {
                        characters[i].1.push(key);
                    }
                }
            }
            let team_info = |slot: &Value| -> Object {
                slot.at("entrant.participants")
                    .items()
                    .into_iter()
                    .enumerate()
                    .map(|(i, participant)| {
                        let player = participant["player"].or(&json!({})).clone();
                        let (country, state) = location_codes(self.ctx(), participant.at("user.location"));
                        let keys = characters.iter().find(|(p, _)| *p == participant["id"]).map(|(_, k)| k.clone()).unwrap_or_default();
                        ((i + 1).to_string(), json!({"sponsor": get_or(&player, "prefix", "".into()), "gamertag": player["gamerTag"], "country_code": country, "state_code": state, "character_keys": keys}))
                    })
                    .collect()
            };
            let (first, second) = if get_or(p1, "entrant.id", 0.into()) != set["winnerId"] {
                ("loser", "winner")
            } else {
                ("winner", "loser")
            };
            let score = |k: &str| if set[k].is_null() { "0".into() } else { set[k].clone() };
            let mut s = obj(
                json!({"phase_id": phase_id, "phase_name": phase_name, "round_name": translate_round_name(self.ctx(), &set["fullRoundText"]), "bracket_type": set.at("phaseGroup.phase.bracketType")}),
            );
            for (side, slot, key) in [(first, p1, "entrant1Score"), (second, p2, "entrant2Score")] {
                s.insert(format!("{side}_score"), score(key));
                s.insert(format!("{side}_seed"), get_or(slot, "entrant.initialSeedNum", 0.into()));
                s.insert(format!("{side}_team"), Value::Object(team_info(slot)));
                s.insert(format!("{side}_team_name"), get_or(slot, "entrant.name", "".into()));
            }
            out.push(Value::Object(s));
        }
        Ok(self.finish_completed_sets(out))
    }

    /// Country/state dicts with flags (from the local database without a
    /// location), character dicts with assets, and each set's upset factor.
    fn finish_completed_sets(&self, mut sets: Vec<Value>) -> Vec<Value> {
        for set in &mut sets {
            let bracket = set["bracket_type"]
                .as_str()
                .filter(|b| !b.is_empty())
                .unwrap_or(DOUBLE_ELIMINATION)
                .to_owned();
            let seed = |v: &Value| v.as_i64().or_else(|| v.as_str()?.trim().parse().ok());
            set["upset_factor"] = upset_factor(&bracket, seed(&set["winner_seed"]), seed(&set["loser_seed"])).into();
            set["bracket_type"] = bracket.into();
            for side in ["winner_team", "loser_team"] {
                for player in set[side]
                    .as_object_mut()
                    .into_iter()
                    .flat_map(|t| t.values_mut())
                    .filter_map(Value::as_object_mut)
                {
                    let mut country = player.shift_remove("country_code").filter(Value::truthy);
                    let mut state = player.shift_remove("state_code");
                    if country.is_none() {
                        let tag = lightspeed_db_tag(player.get("sponsor"), player.get("gamertag"));
                        let saved = self.ctx().saved_player(&tag).unwrap_or_default();
                        country = saved.get("country_code").cloned().filter(Value::truthy);
                        state = saved.get("state_code").cloned();
                    }
                    let (country_info, state_info) = match country.as_ref().map(|c| c.text()) {
                        Some(c) => (
                            self.ctx().countries().basic_info(c),
                            state
                                .as_ref()
                                .filter(|s| s.truthy())
                                .map(|s| self.ctx().countries().state_info(c, s.text()))
                                .unwrap_or_default(),
                        ),
                        None => (Object::new(), Object::new()),
                    };
                    player.insert("country".into(), country_info.into());
                    player.insert("state".into(), state_info.into());
                    let mut chars = Object::new();
                    for key in player
                        .shift_remove("character_keys")
                        .map(|k| k.items().into_iter().cloned().collect::<Vec<_>>())
                        .unwrap_or_default()
                    {
                        if let Some(info) = self.ctx().character(key.text()) {
                            let codename = info.get("codename").cloned().unwrap_or(key.clone());
                            let c = json!({"name": info.get("display_name").cloned().unwrap_or(codename.clone()), "en_name": key, "codename": codename, "assets": self.ctx().character_assets(codename.text(), 0)});
                            chars.insert((chars.len() + 1).to_string(), c);
                        }
                    }
                    player.insert("characters".into(), chars.into());
                }
            }
        }
        sets
    }

    /// The player's placements in past events: {playerNumber, history_sets}.
    pub fn get_player_history_standings(&self, player_id: &Value, player_number: &str, game: &Value) -> Value {
        let sets = self
            .gql("TournamentHistoryDataQuery", json!({"playerID": player_id, "gameID": game}), "PlayerTournamentHistory", None)
            .map(|data| {
                data.at("data.player.recentStandings")
                    .items()
                    .into_iter()
                    .filter(|s| s["placement"].truthy())
                    .filter_map(|standing| {
                        let event = standing.at("entrant.event");
                        if !event.truthy() {
                            log::warn!("Tournament history: placement without an event");
                            return None;
                        }
                        let t = &event["tournament"];
                        let picture = t["images"].items().first().map(|i| i["url"].clone()).unwrap_or(Value::Null);
                        let types: Vec<String> = event["phases"].items().iter().map(|p| p["bracketType"].text().to_owned()).filter(|t| !t.is_empty()).collect();
                        Some(json!({"placement": standing["placement"], "event_name": event["name"], "tournament_name": t["name"],
                            "tournament_picture": picture, "entrants": event["numEntrants"], "event_date": event["startAt"],
                            "seed": standing.at("entrant.initialSeedNum"), "bracket_type": event_bracket_type(types.iter().map(String::as_str))}))
                    })
                    .collect::<Vec<_>>()
            })
            .unwrap_or_else(|e| {
                log::error!("{e}");
                vec![]
            });
        json!({"playerNumber": player_number, "history_sets": sets})
    }

    /// The event's last completed sets, for how long sets take.
    pub fn get_set_durations(&self, count: u32) -> Result<Vec<Value>> {
        let data = self.gql(
            "SetDurationsQuery",
            json!({"eventSlug": self.slug(), "perPage": count}),
            "SetDurations",
            None,
        )?;
        Ok(data
            .at("data.event.sets.nodes")
            .items()
            .into_iter()
            .map(|s| json!({"id": s["id"], "startedAt": s["startedAt"], "completedAt": s["completedAt"], "totalGames": s["totalGames"], "dq": s["entrant1Score"] == -1 || s["entrant2Score"] == -1}))
            .collect())
    }

    /// The sets the two players (ids as in a player's "id") played against
    /// each other in `videogame`: {sets, request_time}.
    pub fn get_recent_sets(&self, id1: &Value, id2: &Value, videogame: &Value, request_time: &Value, cancel: Cancel) -> Option<Value> {
        let (pid1, pid2) = (id1[0].id_str(), id2[0].id_str());
        let run = || -> Result<Option<Vec<Value>>> {
            let (total, mut nodes) = self.fetch_head_to_head_page(&pid1, &pid2, 1, RECENT_SETS_PER_PAGE)?;
            if cancelled(cancel) {
                return Ok(None);
            }
            let pages: Vec<u64> = (2..=total.min(RECENT_SETS_MAX / RECENT_SETS_PER_PAGE)).collect();
            for page in par_map(&pages, 4, |p| self.fetch_head_to_head_page(&pid1, &pid2, *p, RECENT_SETS_PER_PAGE)) {
                nodes.extend(page?.1);
            }
            if cancelled(cancel) {
                return Ok(None);
            }
            let mut seen = std::collections::HashSet::new();
            let mut sets: Vec<Value> = nodes
                .iter()
                .filter(|s| s.truthy() && seen.insert(s["id"].id_str()))
                .filter(|s| s.at("event.videogame.id").id_str() == videogame.id_str())
                .filter_map(|s| self.parse_recent_set(s, &pid1, &pid2))
                .collect();
            sets.sort_by(|a, b| b["timestamp"].as_i64().unwrap_or(0).cmp(&a["timestamp"].as_i64().unwrap_or(0)));
            Ok(Some(sets))
        };
        match run() {
            Ok(None) => None,
            Ok(Some(sets)) => Some(json!({"sets": sets, "request_time": request_time})),
            Err(e) => {
                log::error!("{e}");
                Some(json!({"sets": [], "request_time": request_time}))
            }
        }
    }

    /// A page of pid1's sets against pid2: (total pages, nodes). Refused
    /// (the complexity cap), asked again as two pages of half the size.
    fn fetch_head_to_head_page(&self, pid1: &str, pid2: &str, page: u64, per_page: u64) -> Result<(u64, Vec<Value>)> {
        let data = self.gql(
            "HeadToHeadQuery",
            json!({"pid1": pid1, "pid2": pid2, "page": page, "perPage": per_page}),
            "HeadToHead",
            None,
        )?;
        let sets = data.at("data.player.sets");
        if sets.is_null() && data["errors"].truthy() && per_page > 1 && per_page.is_multiple_of(2) {
            let half = per_page / 2;
            let (t1, mut n1) = self.fetch_head_to_head_page(pid1, pid2, page * 2 - 1, half)?;
            n1.extend(self.fetch_head_to_head_page(pid1, pid2, page * 2, half)?.1);
            return Ok((t1.div_ceil(2), n1));
        }
        Ok((
            sets.at("pageInfo.totalPages").as_u64().filter(|t| *t > 0).unwrap_or(1),
            sets["nodes"].as_array().cloned().unwrap_or_default(),
        ))
    }

    fn parse_recent_set(&self, set: &Value, pid1: &str, pid2: &str) -> Option<Value> {
        let event = &set["event"];
        let p1_slot = recent_set_player1_slot(set, pid1, pid2)?;
        if !event.truthy() || set["entrant1Score"] == -1 || set["entrant2Score"] == -1 {
            return None;
        }
        let (phase_id, phase_name) = Self::phase_ids(set);
        let ids: Vec<String> = set["slots"]
            .as_array()?
            .iter()
            .map(|s| {
                if s.at("entrant.id").truthy() {
                    s.at("entrant.id").id_str()
                } else {
                    String::new()
                }
            })
            .collect();
        let (p1e, p2e) = (ids[p1_slot].clone(), ids[1 - p1_slot].clone());
        let winner = if set["winnerId"].id_str() == p1e { 0 } else { 1 };
        let scores = [&set["entrant1Score"], &set["entrant2Score"]];
        let score = if !scores[0].is_null() && !scores[1].is_null() {
            json!([scores[p1_slot], scores[1 - p1_slot]])
        } else if winner == 0 {
            json!(["W", "L"])
        } else {
            json!(["L", "W"])
        };
        let codename = |id: Option<&Value>| {
            id.and_then(|id| self.ctx().character_from_startgg_id(id))
                .map(|(k, info)| info.get("codename").cloned().unwrap_or(k.into()))
        };
        let mut games: Vec<&Value> = set["games"].as_array().map(|g| g.iter().collect()).unwrap_or_default();
        games.sort_by_key(|g| g["orderNum"].as_i64().unwrap_or(0));
        let (mut picks1, mut picks2, mut parsed) = (vec![], vec![], vec![]);
        for game in games {
            let mut first: HashMap<String, Value> = HashMap::new();
            for s in game["selections"].as_array().into_iter().flatten() {
                let eid = if s.at("entrant.id").truthy() {
                    s.at("entrant.id").id_str()
                } else {
                    String::new()
                };
                if (eid == p1e || eid == p2e) && s["selectionValue"].truthy() {
                    if eid == p1e { &mut picks1 } else { &mut picks2 }.push(s["selectionValue"].clone());
                    first.entry(eid).or_insert(s["selectionValue"].clone());
                }
            }
            let game_winner = if game["winnerId"].truthy() {
                game["winnerId"].id_str()
            } else {
                String::new()
            };
            if game_winner == p1e || game_winner == p2e {
                let stage = game.at("stage.id");
                let stage = stage
                    .truthy()
                    .then(|| self.ctx().stage_from_startgg_id(stage))
                    .flatten()
                    .map(|(key, info)| {
                        let name = info
                            .get("display_name")
                            .filter(|n| n.truthy())
                            .cloned()
                            .unwrap_or_else(|| info.get("name").cloned().unwrap_or(key.clone().into()));
                        json!({"codename": info.get("codename").cloned().unwrap_or(key.into()), "name": name, "path": info.get("path")})
                    });
                parsed.push(json!({"winner": (game_winner == p2e) as i64, "p1": codename(first.get(&p1e)), "p2": codename(first.get(&p2e)), "stage": stage}));
            }
        }
        Some(json!({
            "id": set["id"], "tournament": event.at("tournament.name"), "event": event["name"], "online": event["isOnline"],
            "score": score, "timestamp": event["startAt"], "winner": winner, "round": translate_round_name(self.ctx(), &set["fullRoundText"]),
            "phase_name": phase_name, "phase_id": phase_id, "p1_char": self.character_dict(&picks1), "p2_char": self.character_dict(&picks2), "games": parsed,
        }))
    }

    // =====================================================
    // Entrants and players

    /// The event's entrants, as the player database takes players.
    pub fn fetch_entrants(&self, cancel: Cancel) -> Result<Vec<Object>> {
        let slug = self.slug();
        let teams = self.fetch_connection(
            |page| self.gql("EventEntrantsListQuery", json!({"eventSlug": slug, "page": page}), "Entrants", None),
            "data.event.entrants",
            "the event's entrants",
            cancel,
            None,
        )?;
        if cancelled(cancel) {
            return Ok(vec![]);
        }
        let mut players = vec![];
        let mut seeds = self.player_seeds.lock();
        for team in &teams {
            let seed = get_or(team, "initialSeedNum", 0.into());
            for entrant in team["participants"].items() {
                let mut p = process_entrant_data(self.ctx(), entrant, &Value::Null);
                p.insert("seed".into(), seed.clone());
                seeds.insert(p["id"][0].id_str(), seed.clone());
                players.push(p);
            }
        }
        Ok(players)
    }

    /// Fills the profile fields from the local player database; a player
    /// not in it is looked up on start.gg once, and saved to it.
    pub fn fill_from_local_db(&self, p: &mut Object) {
        let tag = lightspeed_db_tag(p.get("prefix"), p.get("gamerTag"));
        if tag.is_empty() {
            return;
        }
        if let Some(saved) = self.ctx().saved_player(&tag) {
            for f in LOCAL_PROFILE_FIELDS {
                if saved.get(f).is_some_and(Value::truthy) && !p.get(f).is_some_and(Value::truthy) {
                    p.insert(f.into(), saved[f].clone());
                }
            }
            return;
        }
        let user = p.get("id").map(|id| id[1].clone()).filter(Value::truthy);
        if let Some(profile) = user.and_then(|u| self.get_user_profile(&u)).filter(|p| !p.is_empty()) {
            p.extend(profile.clone());
            let mut saved = obj(json!({"prefix": p.get("prefix"), "gamerTag": p.get("gamerTag")}));
            saved.extend(profile);
            self.ctx().save_players(vec![saved]);
        }
    }

    /// The profile fields of a start.gg user ({} without any), None when
    /// the request failed. Kept for the session.
    pub fn get_user_profile(&self, user_id: &Value) -> Option<Object> {
        if let Some(p) = self.profile_cache.lock().get(&user_id.id_str()) {
            return Some(p.clone());
        }
        let data = self
            .gql("UserProfileQuery", json!({"id": user_id}), "UserProfile", None)
            .map_err(|e| log::error!("{e}"))
            .ok()?;
        let user = data.at("data.user");
        if !user.truthy() {
            return if data["errors"].truthy() { None } else { Some(Object::new()) };
        }
        let parsed = process_entrant_data(self.ctx(), &json!({"player": {}, "user": user}), &Value::Null);
        let profile: Object = LOCAL_PROFILE_FIELDS
            .iter()
            .filter_map(|f| parsed.get(*f).filter(|v| v.truthy()).map(|v| (f.to_string(), v.clone())))
            .collect();
        self.profile_cache.lock().insert(user_id.id_str(), profile.clone());
        Some(profile)
    }

    /// What a player's mains are cached by: their start.gg user and the game.
    pub fn mains_key(&self, player: &Object) -> Option<(String, String)> {
        let slug = player.get("startgg_user_slug").filter(|s| s.truthy())?.id_str();
        let game = self.ctx().selected_game()?.get("smashgg_game_id").filter(|g| g.truthy())?.id_str();
        Some((slug, game))
    }

    pub fn is_mains_cached(&self, key: &(String, String)) -> bool {
        self.mains_cache.lock().contains_key(key)
    }

    /// A player's mains (by mains_key), cached. None if the request failed.
    pub fn fetch_mains(&self, key: &(String, String)) -> Option<Value> {
        if let Some(m) = self.mains_cache.lock().get(key) {
            return Some(m.clone());
        }
        let game: Value = key.1.parse::<i64>().map(Value::from).unwrap_or(key.1.clone().into());
        let mains = background(|| self.fetch_user_mains(&key.0, &game))?;
        self.mains_cache.lock().insert(key.clone(), mains.clone());
        Some(mains)
    }

    /// Fills the player's mains if missing: cached ones only unless `blocking`.
    pub fn enrich_player_data(&self, player: &mut Object, blocking: bool) {
        if player.get("mains").is_some_and(Value::truthy) {
            return;
        }
        let Some(key) = self.mains_key(player) else { return };
        let mains = if self.is_mains_cached(&key) || blocking {
            self.fetch_mains(&key)
        } else {
            None
        };
        if let Some(m) = mains.filter(Value::truthy) {
            player.insert("mains".into(), m);
        }
    }

    pub fn get_cached_mains(&self, player: &Object) -> Option<Value> {
        self.mains_key(player).and_then(|k| self.mains_cache.lock().get(&k).cloned())
    }

    /// {game codename: [[character], ...]} of a start.gg user, or {}.
    pub fn get_user_mains(&self, slug: &str, videogame: &Value) -> Value {
        self.fetch_user_mains(slug, videogame).unwrap_or(json!({}))
    }

    fn fetch_user_mains(&self, slug: &str, videogame: &Value) -> Option<Value> {
        if slug.is_empty() || !videogame.truthy() {
            return Some(json!({}));
        }
        let data = self
            .gql(
                "UserMainsQuery",
                json!({"userSlug": slug, "videogameId": videogame}),
                "UserMains",
                None,
            )
            .map_err(|e| log::error!("{e}"))
            .ok()?;
        if data["errors"].truthy() || !data["data"].truthy() {
            return None;
        }
        let player = data.at("data.user.player");
        if !player.truthy() {
            return Some(json!({}));
        }
        let parsed = process_entrant_data(self.ctx(), &json!({ "player": player }), &Value::Null);
        let game = self.ctx().selected_game().unwrap_or_default();
        let Some(codename) = game.get("codename").filter(|c| c.truthy()) else {
            return Some(json!({}));
        };
        let mains = mains_from_startgg(self.ctx(), parsed.get("startggMains").unwrap_or(&Value::Null));
        Some(if mains.is_empty() {
            json!({})
        } else {
            Value::Object(Object::from_iter([(codename.id_str(), mains.into())]))
        })
    }

    // =====================================================
    // Standings

    /// The event's top `count`, in placement order.
    pub fn get_standings(&self, count: u64, progress: Progress, cancel: Cancel) -> Result<Vec<Value>> {
        let slug = self.slug();
        // Each placement is its own page: an entrant's sets are too heavy for more
        let fetch = |placement: u64| -> Result<Option<Value>> {
            if cancelled(cancel) {
                return Ok(None);
            }
            self.gql(
                "TournamentStandingsQuery",
                json!({"playerNumber": placement, "eventSlug": slug}),
                "TournamentStandings",
                Some("data.event.standings"),
            )
            .map(Some)
        };
        let Some(first) = fetch(1)? else { return Ok(vec![]) };
        if cancelled(cancel) {
            return Ok(vec![]);
        }
        let count = first
            .at("data.event.standings.pageInfo.total")
            .as_u64()
            .map_or(count, |t| t.min(count));
        let done = AtomicUsize::new(1);
        if let Some(p) = progress {
            p(1, count as usize);
        }
        let rest: Vec<u64> = (2..=count).collect();
        let mut pages = vec![first];
        for page in par_map(&rest, 6, |n| {
            let r = fetch(*n);
            if let Some(p) = progress {
                p(done.fetch_add(1, Ordering::SeqCst) + 1, count as usize);
            }
            r
        }) {
            match page? {
                Some(p) => pages.push(p),
                None => return Ok(vec![]),
            }
        }
        if cancelled(cancel) {
            return Ok(vec![]);
        }
        Ok(pages
            .iter()
            .flat_map(|p| p.at("data.event.standings.nodes").as_array().cloned().unwrap_or_default())
            .map(|standing| {
                let participants = standing.at("entrant.participants").items();
                let mut team = Object::new();
                if participants.len() > 1 {
                    team.insert("name".into(), standing.at("entrant.name").clone());
                }
                let record = &standing["setRecordWithoutByes"];
                let seed = standing.at("entrant.initialSeedNum");
                let players: Vec<Value> = participants
                    .iter()
                    .map(|p| {
                        let mut d = process_entrant_data(self.ctx(), p, standing.at("entrant.paginatedSets.nodes"));
                        if seed.is_i64() || seed.is_u64() {
                            d.insert("seed".into(), seed.clone());
                        }
                        Value::Object(d)
                    })
                    .collect();
                team.insert("players".into(), players.into());
                team.insert("wins".into(), get_or(record, "wins", 0.into()));
                team.insert("losses".into(), get_or(record, "losses", 0.into()));
                team.insert("winPercentage".into(), get_or(record, "winPercentage", "N/A".into()));
                Value::Object(team)
            })
            .collect())
    }
}

fn lightspeed_db_tag(prefix: Option<&Value>, tag: Option<&Value>) -> String {
    let (p, t) = (
        prefix.map(|v| v.text()).unwrap_or("").trim(),
        tag.map(|v| v.text()).unwrap_or("").trim(),
    );
    if p.is_empty() { t.to_owned() } else { format!("{p} {t}") }
}

/// Without anything in brackets: "Top 8 (Bracket)" -> "Top 8".
fn strip_brackets(s: &str) -> String {
    let mut s = s.to_owned();
    while let Some(open) = s.find(['(', '{', '['])
        && let Some(close) = s[open..].find([')', '}', ']'])
    {
        let start = s[..open].trim_end().len();
        s.replace_range(start..open + close + 1, "");
    }
    s.trim().to_owned()
}

/// A set's stream as (url, name to show).
pub fn parse_stream(stream: &Value) -> (String, String) {
    let name = stream["streamName"].text().to_owned();
    if name.is_empty() {
        return (String::new(), String::new());
    }
    let channel_id = |s: &str| s.len() == 24 && s.starts_with("UC") && s[2..].chars().all(|c| c.is_alphanumeric() || c == '_' || c == '-');
    match stream["streamSource"].text() {
        "TWITCH" => (format!("https://twitch.tv/{name}"), name),
        "YOUTUBE" => {
            let channel = [stream["streamId"].text(), &name]
                .into_iter()
                .find(|c| channel_id(c))
                .map(String::from);
            let shown = if channel_id(&name) {
                stream["shortName"].as_str().filter(|s| !s.is_empty()).unwrap_or(&name).to_owned()
            } else {
                name.clone()
            };
            let url = channel
                .map(|c| format!("https://youtube.com/channel/{c}"))
                .unwrap_or(format!("https://youtube.com/{shown}"));
            (url, shown)
        }
        _ => (name.clone(), name),
    }
}
