//! The loaded event and what's asked of its provider (HyperDrive's TournamentDataManager).
//! Requests run in worker threads; their answers are passed on only while still wanted: the
//! provider is still the event's, and no later request was made with the same key.

pub mod context;
pub mod mains;

pub use context::AppContext;
use lightspeed_core::json::{Object, ValueExt};
use lightspeed_startgg::{Client, ErrorKind, ProviderError, Result, StartGG};
use mains::PlayerMains;
use parking_lot::Mutex;
use serde_json::{Value, json};
use std::collections::{HashMap, HashSet};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Weak};

/// What the program shows changed (HyperDrive's TournamentDataManagerSignals).
#[derive(Debug, Clone, PartialEq)]
pub enum Event {
    TournamentChanged,
    EntrantsUpdated,
    /// The event's data ({} when none is loaded), with "initial_load"
    TournamentData(Object),
    CompletedSets(Vec<Value>),
    Phases(Vec<Value>),
    /// A phase group's bracket, with its "phaseGroupId"
    PhaseGroup(Object),
    PhaseGroupSets {
        id: Value,
        data: Object,
    },
    /// The event's start.gg videogame id
    GameChanged(Value),
    /// The set list: {progress, totalPages, sets[, error]}
    SetsData(Value),
    Stations(Vec<Value>),
    /// Mains a non-blocking enrich asked for arrived
    PlayerMainsUpdated,
    ActivityStarted(&'static str),
    ActivityFinished(&'static str),
    /// A request failed: what was asked for, why. What was shown before is kept.
    ProviderError {
        what: &'static str,
        kind: ErrorKind,
        message: String,
    },
    /// The event couldn't be loaded; `show` unless the app is starting, `retry` when it might work.
    TournamentError {
        url: String,
        kind: ErrorKind,
        message: String,
        retry: bool,
        show: bool,
    },
}

/// A request being run: what it's for, and whether it's still wanted.
pub struct Job {
    manager: Weak<Manager>,
    pub provider: StartGG,
    key: Option<(String, u64)>,
    pub cancel: Arc<AtomicBool>,
}

impl Job {
    pub fn wanted(&self) -> bool {
        let Some(m) = self.manager.upgrade() else { return false };
        let s = m.s.lock();
        s.provider.as_ref().is_some_and(|p| p.same(&self.provider)) && self.key.as_ref().is_none_or(|(k, n)| s.sequence.get(k) == Some(n))
    }

    pub fn cancel(&self) -> Option<&AtomicBool> {
        Some(&self.cancel)
    }
}

#[derive(Default)]
struct St {
    provider: Option<StartGG>,
    sequence: HashMap<String, u64>,
    cancels: HashMap<String, Arc<AtomicBool>>,
    /// What was loaded of the event ("tournament", "phases"), to tell a refresh that failed from a first load
    loaded: HashSet<&'static str>,
    /// The event couldn't be loaded: loading its link again tries again
    load_failed: bool,
}

/// The set on a stream or station, its queue's ids, and the sets after the first one when they
/// aren't the ones known already.
#[derive(Debug, Clone, PartialEq)]
pub struct StationSets {
    pub set: Option<Value>,
    pub ids: Vec<Value>,
    pub queue: Option<Object>,
}

pub struct Manager {
    pub ctx: Arc<AppContext>,
    client: Client,
    sink: Box<dyn Fn(Event) + Send + Sync>,
    s: Mutex<St>,
    mains: Mutex<Option<Arc<PlayerMains>>>,
}

impl Manager {
    /// `sink` gets the events, from any thread.
    pub fn new(ctx: Arc<AppContext>, client: Client, sink: impl Fn(Event) + Send + Sync + 'static) -> Arc<Self> {
        Arc::new(Manager {
            ctx,
            client,
            sink: Box::new(sink),
            s: Mutex::default(),
            mains: Mutex::default(),
        })
    }

    fn emit(&self, event: Event) {
        (self.sink)(event)
    }

    pub fn provider(&self) -> Option<StartGG> {
        self.s.lock().provider.clone()
    }

    /// Runs `work` in a worker thread and calls `done` with its answer, or None when it isn't
    /// wanted anymore. With a key ("sets", "set:1"...), an earlier request with it is told to stop
    /// and its answer is dropped. Returns false without a provider (`done` isn't called).
    pub fn run<T: Send + 'static>(
        self: &Arc<Self>,
        key: Option<String>,
        activity: Option<&'static str>,
        work: impl FnOnce(&Job) -> Result<T> + Send + 'static,
        done: impl FnOnce(&Job, Option<Result<T>>) + Send + 'static,
    ) -> bool {
        let cancel = Arc::new(AtomicBool::new(false));
        let job = {
            let mut s = self.s.lock();
            let Some(provider) = s.provider.clone() else { return false };
            let key = key.map(|k| {
                let n = *s.sequence.entry(k.clone()).and_modify(|n| *n += 1).or_insert(1);
                if let Some(previous) = s.cancels.insert(k.clone(), cancel.clone()) {
                    previous.store(true, Ordering::Relaxed);
                }
                (k, n)
            });
            Job {
                manager: Arc::downgrade(self),
                provider,
                key,
                cancel,
            }
        };
        if let Some(a) = activity {
            self.emit(Event::ActivityStarted(a));
        }
        let this = self.clone();
        std::thread::spawn(move || {
            let result = catch_unwind(AssertUnwindSafe(|| work(&job))).unwrap_or_else(|panic| {
                let message = panic
                    .downcast_ref::<String>()
                    .cloned()
                    .or(panic.downcast_ref::<&str>().map(|s| s.to_string()));
                Err(ProviderError::transient(message.unwrap_or_default()))
            });
            let wanted = job.wanted();
            if !wanted {
                log::debug!("Dropped the answer to an outdated request ({:?})", job.key);
            }
            done(&job, wanted.then_some(result));
            if let Some((k, _)) = &job.key {
                let mut s = this.s.lock();
                if s.cancels.get(k).is_some_and(|c| Arc::ptr_eq(c, &job.cancel)) {
                    s.cancels.remove(k);
                }
            }
            if let Some(a) = activity {
                this.emit(Event::ActivityFinished(a));
            }
        });
        true
    }

    /// Runs a request whose failure is only reported, calling `ok` with its answer.
    fn fetch<T: Send + 'static>(
        self: &Arc<Self>,
        what: &'static str,
        key: Option<String>,
        activity: Option<&'static str>,
        work: impl FnOnce(&Job) -> Result<T> + Send + 'static,
        ok: impl FnOnce(&Manager, T) + Send + 'static,
    ) -> bool {
        let this = self.clone();
        self.run(key, activity, work, move |_, result| match result {
            Some(Ok(value)) => ok(&this, value),
            Some(Err(e)) => this.report_error(what, &e),
            None => {}
        })
    }

    /// A request failed: says so. What was shown before it stays.
    pub fn report_error(&self, what: &'static str, error: &ProviderError) {
        log::error!("{what}: {:?} error: {}", error.kind, error.message);
        self.emit(Event::ProviderError {
            what,
            kind: error.kind,
            message: error.message.clone(),
        });
    }

    /// The event's game was found: it's loaded, as the layouts' game comes with it.
    pub fn game_changed(&self, videogame: Value) {
        self.ctx.state.set("provider_videogame", json!({ "id": videogame }));
        self.emit(Event::GameChanged(videogame));
        self.set_game_from_provider();
    }

    /// Loads the provider's game, once the games are read too.
    pub fn set_game_from_provider(&self) {
        let Some(videogame) = self.provider().and_then(|p| p.videogame.lock().clone()) else {
            return;
        };
        if let Some(game) = self.ctx.games.find_game("startgg", &videogame) {
            self.ctx.games.load_game(&game, false, false);
        }
    }

    /// Loads an event by its link (a short or admin link becomes its event's link). Loading the
    /// same link again does nothing, unless it failed to load.
    pub fn set_tournament(self: &Arc<Self>, url: &str, initial: bool) {
        {
            let mut s = self.s.lock();
            if s.provider.as_ref().is_some_and(|p| p.url() == url) && !s.load_failed {
                return;
            }
            *s = St::default();
        }
        self.ctx.settings.set("TOURNAMENT_URL", url.into());
        if url.is_empty() || !url.contains("start.gg") {
            log::error!("Unsupported provider...");
            return self.no_tournament();
        }
        let provider = StartGG::with_client(url, self.ctx.clone(), self.client.clone());
        self.s.lock().provider = Some(provider);
        let (this, url) = (self.clone(), url.to_owned());
        self.run(
            None,
            Some("connect"),
            |job| job.provider.connect(),
            move |job, result| match result {
                Some(Ok(_)) => {
                    this.ctx.settings.set("TOURNAMENT_URL", job.provider.url().into());
                    this.get_tournament_data(initial);
                    this.get_tournament_phases();
                    this.load_entrants();
                    this.emit(Event::TournamentChanged);
                }
                Some(Err(e)) => {
                    // Like a link without a provider; loading it again tries again
                    this.s.lock().provider = None;
                    this.no_tournament();
                    this.tournament_failed(&url, &e, initial);
                }
                None => {}
            },
        );
    }

    /// No event is loaded: nothing of the last one is left showing.
    pub fn no_tournament(&self) {
        self.emit(Event::TournamentData(Object::new()));
        self.emit(Event::Phases(vec![]));
        self.emit(Event::TournamentChanged);
        self.ctx.games.load_game("", false, false);
    }

    /// What to tell the user about an event that couldn't be loaded.
    pub fn error_message(kind: ErrorKind) -> String {
        match kind {
            ErrorKind::Auth => "start.gg refused the request.",
            ErrorKind::NotFound => "This event wasn't found on start.gg. Check its link.",
            ErrorKind::RateLimited => "start.gg is getting too many requests. Try again in a moment.",
            ErrorKind::Transient => "start.gg couldn't be reached. Check your connection and try again.",
        }
        .into()
    }

    fn tournament_failed(&self, url: &str, error: &ProviderError, initial: bool) {
        self.s.lock().load_failed = true;
        let kind = error.kind;
        log::error!("Couldn't load {url}: {kind:?} error: {}", error.message);
        self.emit(Event::ProviderError {
            what: "connect",
            kind,
            message: error.message.clone(),
        });
        let retry = matches!(kind, ErrorKind::Transient | ErrorKind::RateLimited);
        self.emit(Event::TournamentError {
            url: url.into(),
            kind,
            message: Self::error_message(kind),
            retry,
            show: !initial,
        });
    }

    pub fn get_tournament_data(self: &Arc<Self>, initial: bool) {
        let this = self.clone();
        let work = |job: &Job| {
            *job.provider.videogame.lock() = None;
            let data = job.provider.get_tournament_data()?;
            Ok((data, job.provider.videogame.lock().clone()))
        };
        self.run(
            Some("tournament".into()),
            Some("tournament"),
            work,
            move |job, result| match result {
                Some(Ok((mut data, videogame))) => {
                    this.s.lock().loaded.insert("tournament");
                    // The event's game first, as the layouts' game comes with it
                    if let Some(v) = videogame.filter(|v| v.truthy()) {
                        this.game_changed(v);
                    }
                    data.insert("initial_load".into(), initial.into());
                    this.emit(Event::TournamentData(data));
                }
                Some(Err(e)) if this.s.lock().loaded.contains("tournament") => this.report_error("tournament", &e),
                Some(Err(e)) => {
                    this.emit(Event::TournamentData(json!({"initial_load": initial}).as_object().unwrap().clone()));
                    this.tournament_failed(&job.provider.url(), &e, initial);
                }
                None => {}
            },
        );
    }

    /// Adds the event's entrants to the player database, then fetches their mains ahead of time.
    /// Again later for entrants who registered since: players already pulled are updated.
    pub fn load_entrants(self: &Arc<Self>) {
        let this = self.clone();
        let work = move |job: &Job| {
            let players = job.provider.fetch_entrants(job.cancel())?;
            if !players.is_empty() {
                this.ctx.add_players(players.clone());
                if job.wanted()
                    && let Some(mains) = this.mains_for(&job.provider)
                {
                    mains.prewarm(players.clone());
                }
            }
            Ok(players)
        };
        self.fetch("entrants", Some("entrants".into()), Some("entrants"), work, |m, _| {
            m.emit(Event::EntrantsUpdated)
        });
    }

    /// The background mains fetching for the provider.
    pub fn mains_for(self: &Arc<Self>, provider: &StartGG) -> Option<Arc<PlayerMains>> {
        let mut mains = self.mains.lock();
        if mains.as_ref().is_none_or(|m| !m.provider.same(provider)) {
            let (current, updated) = (Arc::downgrade(self), Arc::downgrade(self));
            let p = provider.clone();
            *mains = Some(PlayerMains::new(
                provider.clone(),
                self.ctx.clone(),
                move || current.upgrade().and_then(|m| m.provider()).is_some_and(|c| c.same(&p)),
                move || {
                    if let Some(m) = updated.upgrade() {
                        m.emit(Event::PlayerMainsUpdated)
                    }
                },
            ));
        }
        mains.clone()
    }

    /// Fills in what the provider can add to a player loaded on a scoreboard (their mains).
    /// Without blocking, only what it already has: the rest is fetched in the background, and
    /// PlayerMainsUpdated says when it's there.
    pub fn enrich_player(self: &Arc<Self>, player: &mut Object, blocking: bool) {
        let Some(provider) = self.provider() else { return };
        provider.enrich_player_data(player, blocking);
        if !blocking
            && !player.get("mains").is_some_and(|m| m.truthy())
            && let Some(mains) = self.mains_for(&provider)
        {
            mains.queue(player);
        }
    }

    pub fn get_tournament_phases(self: &Arc<Self>) {
        let this = self.clone();
        self.run(
            Some("phases".into()),
            Some("phases"),
            |job| job.provider.get_tournament_phases(),
            move |_, result| match result {
                Some(Ok(phases)) => {
                    this.s.lock().loaded.insert("phases");
                    this.emit(Event::Phases(phases));
                }
                Some(Err(e)) => {
                    this.report_error("phases", &e);
                    // The phases shown are kept, unless they're another event's
                    if !this.s.lock().loaded.contains("phases") {
                        this.emit(Event::Phases(vec![]));
                    }
                }
                None => {}
            },
        );
    }

    /// A phase group's bracket; when it fails, the bracket shown is left as it is.
    pub fn get_tournament_phase_group(self: &Arc<Self>, id: Value) {
        let key = format!("phase_group:{}", id.id_str());
        let work = {
            let id = id.clone();
            move |job: &Job| job.provider.get_tournament_phase_group(&id, job.cancel())
        };
        self.fetch("phase_group", Some(key), None, work, move |m, mut data| {
            if !data.is_empty() {
                data.insert("phaseGroupId".into(), id);
            }
            m.emit(Event::PhaseGroup(data));
        });
    }

    /// `finished` is called once it's done, whatever happened.
    pub fn get_tournament_phase_group_sets(self: &Arc<Self>, id: Value, finished: impl FnOnce() + Send + 'static) {
        if self.provider().is_none() {
            return finished();
        }
        let key = format!("phase_group_sets:{}", id.id_str());
        let this = self.clone();
        let work = {
            let id = id.clone();
            move |job: &Job| job.provider.get_tournament_phase_group_sets(&id, job.cancel())
        };
        self.run(Some(key), None, work, move |_, result| {
            match result {
                Some(Ok(data)) => this.emit(Event::PhaseGroupSets { id, data }),
                Some(Err(e)) => this.report_error("phase_group_sets", &e),
                None => {}
            }
            finished()
        });
    }

    /// The set list. Asked for again, it replaces the one being loaded.
    pub fn load_sets(self: &Arc<Self>, show_finished: bool) {
        let this = self.clone();
        let progress_to = self.clone();
        let work = move |job: &Job| {
            let progress = |n: usize, t: usize| {
                if job.wanted() {
                    log::info!("SetDataUpdated: {n}/{t}");
                    progress_to.emit(Event::SetsData(json!({"progress": n, "totalPages": t, "sets": []})));
                }
            };
            job.provider.get_matches(show_finished, Some(&progress), job.cancel())
        };
        let started = self.run(Some("sets".into()), None, work, move |_, result| match result {
            Some(Ok(sets)) => this.emit(Event::SetsData(json!({"progress": 0, "totalPages": 0, "sets": sets}))),
            Some(Err(e)) => {
                this.report_error("sets", &e);
                // The list says it has no sets because it couldn't get them
                this.emit(Event::SetsData(
                    json!({"progress": 0, "totalPages": 0, "sets": [], "error": e.message}),
                ));
            }
            None => {}
        });
        if !started {
            self.emit(Event::SetsData(json!({"progress": 0, "totalPages": 0, "sets": []})));
        }
    }

    /// A set for a scoreboard, with "overwrite" and "no_mains". One at a time for each
    /// scoreboard: the last one asked for is loaded. `done` gets None when nothing is to be loaded.
    pub fn get_match(
        self: &Arc<Self>,
        scoreboard: u32,
        set_id: Value,
        overwrite: bool,
        no_mains: bool,
        done: impl FnOnce(Option<Object>) + Send + 'static,
    ) {
        if self.provider().is_none() {
            return done(None);
        }
        let this = self.clone();
        let work = move |job: &Job| job.provider.get_match(&set_id);
        self.run(Some(format!("set:{scoreboard}")), None, work, move |_, result| {
            let data = match result {
                Some(Ok(mut data)) if !data.is_empty() => {
                    data.insert("overwrite".into(), overwrite.into());
                    data.insert("no_mains".into(), no_mains.into());
                    Some(data)
                }
                Some(Err(e)) => {
                    this.report_error("set", &e);
                    None
                }
                _ => None,
            };
            done(data)
        });
    }

    pub fn load_stations(self: &Arc<Self>) {
        let this = self.clone();
        let started = self.run(
            Some("stations".into()),
            None,
            |job| job.provider.get_stations(),
            move |_, result| match result {
                Some(Ok(stations)) => this.emit(Event::Stations(stations)),
                Some(Err(e)) => {
                    this.report_error("stations", &e);
                    // Whoever asked stops waiting for them
                    this.emit(Event::Stations(vec![]));
                }
                None => {}
            },
        );
        if !started {
            self.emit(Event::Stations(vec![]));
        }
    }

    /// The set on a scoreboard's stream or station and, when its queue isn't `known`, the sets
    /// after it. When it fails, the scoreboard is left as it is (`done` gets None).
    pub fn load_station_sets(
        self: &Arc<Self>,
        scoreboard: u32,
        station: Value,
        known: Vec<Value>,
        done: impl FnOnce(Option<StationSets>) + Send + 'static,
    ) {
        if self.provider().is_none() {
            return done(None);
        }
        let this = self.clone();
        let work = move |job: &Job| fetch_station_sets(&job.provider, &station, &known);
        self.run(Some(format!("station_sets:{scoreboard}")), None, work, move |_, result| {
            let sets = match result {
                Some(Ok(sets)) => Some(sets),
                Some(Err(e)) => {
                    this.report_error("station_sets", &e);
                    None
                }
                None => None,
            };
            done(sets)
        });
    }

    /// The two players' sets against each other: {sets, request_time}.
    pub fn get_recent_sets(self: &Arc<Self>, id1: Value, id2: Value, videogame: Value, done: impl FnOnce(Value) + Send + 'static) {
        let time = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos() as u64);
        let work = move |job: &Job| Ok(job.provider.get_recent_sets(&id1, &id2, &videogame, &json!(time), job.cancel()));
        self.run(None, None, work, move |_, result| {
            if let Some(Ok(Some(sets))) = result {
                done(sets)
            }
        });
    }

    pub fn get_last_sets(self: &Arc<Self>, player_id: Value, player_number: String, done: impl FnOnce(Value) + Send + 'static) {
        let work = move |job: &Job| Ok(job.provider.get_last_sets(&player_id, &player_number));
        self.run(None, None, work, move |_, result| {
            if let Some(Ok(sets)) = result {
                done(sets)
            }
        });
    }

    pub fn get_player_history_standings(
        self: &Arc<Self>,
        player_id: Value,
        player_number: String,
        game: Value,
        done: impl FnOnce(Value) + Send + 'static,
    ) {
        let work = move |job: &Job| Ok(job.provider.get_player_history_standings(&player_id, &player_number, &game));
        self.run(None, None, work, move |_, result| {
            if let Some(Ok(history)) = result {
                done(history)
            }
        });
    }

    /// When it fails, the completed sets shown are kept.
    pub fn get_completed_sets(self: &Arc<Self>) {
        self.fetch(
            "completed_sets",
            Some("completed_sets".into()),
            Some("completed_sets"),
            |job| job.provider.get_completed_sets(),
            |m, sets| m.emit(Event::CompletedSets(sets)),
        );
    }

    /// The event's top `count` placements. When it fails, nothing is passed on: standings made of
    /// the placements that did load would be wrong.
    pub fn get_standings(
        self: &Arc<Self>,
        count: u64,
        progress: impl Fn(usize, usize) + Send + Sync + 'static,
        done: impl FnOnce(Option<Vec<Value>>) + Send + 'static,
    ) {
        if self.provider().is_none() {
            return done(None);
        }
        let this = self.clone();
        let work = move |job: &Job| {
            let progress = |n: usize, t: usize| {
                if job.wanted() {
                    progress(n, t)
                }
            };
            job.provider.get_standings(count, Some(&progress), job.cancel())
        };
        self.run(None, None, work, move |_, result| {
            let standings = match result {
                Some(Ok(s)) => Some(s),
                Some(Err(e)) => {
                    this.report_error("standings", &e);
                    None
                }
                None => None,
            };
            done(standings)
        });
    }
}

/// Whether two queues have the same sets, in the same state, with the same entrants.
pub fn same_queue(known: &[Value], incoming: &[Value]) -> bool {
    known.len() == incoming.len()
        && known.iter().zip(incoming).all(|(a, b)| {
            a["id"] == b["id"]
                && a["state"] == b["state"]
                && (0..2).all(|i| a["slots"][i].at("entrant.id") == b["slots"][i].at("entrant.id"))
        })
}

/// Runs in a worker thread: the set on the station now, its sets' ids, and the sets after the
/// first one when they aren't the ones known already.
pub fn fetch_station_sets(provider: &StartGG, station: &Value, known: &[Value]) -> Result<StationSets> {
    let mut set = if station["type"] == "stream" {
        provider.get_stream_match_id(station)?
    } else {
        None
    };
    let ids = provider.get_station_matches_id(&station["id"])?;
    let mut queue = None;
    if !ids.is_empty() {
        set = set.or(Some(ids[0].clone()));
        if !same_queue(known, &ids) {
            queue = Some(provider.get_future_matches_list(&ids[1..]));
        }
    }
    Ok(StationSets { set, ids, queue })
}
