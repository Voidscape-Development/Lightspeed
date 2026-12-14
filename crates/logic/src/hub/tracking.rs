//! A scoreboard following its set, a stream or a station (ScoreboardWidget's auto update and
//! TrackingBar, HyperDrive's Scheduler jobs): the set is reloaded every few seconds, and a followed
//! stream's or station's next set loads after a countdown that can be held. Also the completed
//! sets' auto pull.

use super::Hub;
use crate::queue::now;
use lightspeed_core::json::{ValueExt, py_str};
use serde_json::{Map, Value, json};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

pub const AUTO_UPDATE_DEFAULT_SECS: f64 = 5.;
pub const AUTO_UPDATE_MIN_SECS: f64 = 3.;
pub const NEXT_SET_DEFAULT_DELAY_SECS: f64 = 5.;
pub const COMPLETED_SETS_DEFAULT_SECS: f64 = 60.;
pub const COMPLETED_SETS_MIN_SECS: f64 = 30.;

#[derive(Clone, Debug, Default)]
pub struct Tracking {
    /// What's kept updated: the selection ({id, auto_update: set|stream|station, ...}), None when nothing is
    pub data: Option<Value>,
    /// The stream or station followed: {id, identifier, type, wait_for_next}
    pub station: Option<Value>,
    /// Its queue's set ids, as last fetched
    pub known: Vec<Value>,
    /// The set on the stream or station when it was picked counts as loaded: the next one loads
    pub wait_for_next: bool,
    /// A set of the stream or station was loaded already (the first one loads at once)
    pub tracked: bool,
    /// The stream's or station's next set: its data, when it loads, and whether it's held
    pub next: Option<(Value, f64, bool)>,
    /// When the next update runs; None while one runs, or without updates
    pub next_run: Option<f64>,
}

impl Tracking {
    /// "set", "stream" or "station" while kept updated.
    pub fn mode(&self) -> Option<&str> {
        self.data.as_ref().map(|d| d["auto_update"].as_str().unwrap_or("set"))
    }
}

fn same(a: Option<&Value>, b: &Value) -> bool {
    a.is_some_and(|a| py_str(a) == py_str(b))
}

fn is_tracking(mode: &Value) -> bool {
    mode == "stream" || mode == "station"
}

impl Hub {
    fn interval(&self) -> f64 {
        let s = &self.ctx.settings;
        s.get_f64("general.scoreboard_auto_update_interval", AUTO_UPDATE_DEFAULT_SECS)
            .max(AUTO_UPDATE_MIN_SECS)
    }

    /// A set picked for a scoreboard (NewSetSelected): {id, auto_update, keep_updated, no_mains, load_now}.
    pub fn select_set(&self, n: i64, data: Value) {
        let s = self.ctx.settings.clone();
        let id = data["id"].clone();
        let interval = self.interval();
        let load = self.with(n, |b| {
            let t = &mut b.track;
            if t.wait_for_next && is_tracking(&data["auto_update"]) {
                t.wait_for_next = false;
                b.set_id = (!id.is_null()).then(|| id.clone());
                t.tracked = false;
            }
            // A stream's or station's next set waits a while, so the one on the scoreboard can be held
            if is_tracking(&data["auto_update"]) && !data["load_now"].truthy() && !id.is_null() && !same(b.set_id.as_ref(), &id) {
                let delay = s.get_f64("general.tracking_next_set_delay", NEXT_SET_DEFAULT_DELAY_SECS);
                if t.tracked && delay > 0. {
                    if !t.next.as_ref().is_some_and(|(d, ..)| same(Some(&d["id"]), &id)) {
                        let held = t.next.as_ref().is_some_and(|n| n.2);
                        t.next = Some((data.clone(), if held { f64::INFINITY } else { now() + delay }, held));
                    }
                    return None;
                }
            }
            t.next = None;
            let keep = data
                .get("keep_updated")
                .filter(|k| !k.is_null())
                .map_or(!s.get_bool("general.disable_autoupdate"), Value::truthy);
            let new = !id.is_null() && !same(b.set_id.as_ref(), &id);
            t.data = keep.then(|| data.clone());
            t.next_run = (keep && !new).then(|| now() + interval);
            if !new {
                return None;
            }
            let no_mains = data
                .get("no_mains")
                .filter(|v| !v.is_null())
                .map_or(s.get_bool("general.force_no_mains_on_new_set_loads"), Value::truthy);
            t.tracked = true;
            let station = t.station.as_ref().map_or(Value::Null, |st| st["identifier"].clone());
            b.sb.clear_all(no_mains);
            b.strike.initialize();
            b.set_id = Some(id.clone());
            b.sb.new_set(Some(&id));
            for (key, value) in [
                ("set_id", id.clone()),
                ("auto_update", data["auto_update"].clone()),
                ("station", station),
            ] {
                self.ctx.state.set(&b.sb.key(key), value);
            }
            Some(no_mains)
        });
        if let Ok(Some(no_mains)) = load {
            let me = self.me.clone();
            self.fetch_set(n, id, true, no_mains, move || {
                // Updates start once it's in, unless another set was picked meanwhile
                if let Some(h) = me.upgrade() {
                    let _ = h.with(n, |b| {
                        if b.track.data.as_ref() == Some(&data) {
                            b.track.next_run = Some(now() + interval);
                        }
                    });
                }
            });
        }
    }

    /// Loads a set from the tournament on a scoreboard, kept updated unless the settings say not to.
    pub fn load_set(&self, n: i64, set_id: Value, no_mains: bool) {
        self.select_set(n, json!({"id": set_id, "auto_update": "set", "no_mains": no_mains}));
    }

    /// Fetches the set on a scoreboard and applies it, if it's still the one there.
    fn fetch_set(&self, n: i64, id: Value, overwrite: bool, no_mains: bool, done: impl FnOnce() + Send + 'static) {
        let Some(manager) = &self.manager else { return done() };
        let me = self.me.clone();
        manager.get_match(n as u32, id.clone(), overwrite, no_mains, move |data| {
            if let (Some(hub), Some(data)) = (me.upgrade(), data) {
                hub.apply_set(n, &id, data);
            }
            done();
        });
    }

    fn apply_set(&self, n: i64, id: &Value, data: Map<String, Value>) {
        let finished = self.with(n, |b| {
            if !same(b.set_id.as_ref(), id) {
                return false;
            }
            let finished = data.get("state").and_then(Value::as_i64) == Some(3) && !b.finished.iter().any(|f| same(Some(f), id));
            if finished {
                b.finished.push(id.clone());
            }
            let mut data = Value::from(data);
            if b.sb.hold_provider_results() {
                // The score here is ahead of start.gg's
                data.as_object_mut().map(|d| ["team1score", "team2score"].map(|k| d.remove(k)));
            }
            b.sb.applying = true;
            b.sb.change_set_data(&data);
            b.sb.apply_set_data(&data);
            b.sb.applying = false;
            finished
        });
        if finished == Ok(true) {
            self.set_over(n, id);
        }
        self.export_queue();
    }

    /// Follows a stream or station ({id, identifier, type, wait_for_next}) on a scoreboard.
    pub fn track_station(&self, n: i64, station: Value) {
        let started = self.with(n, |b| {
            b.set_id = None;
            b.track = super::Tracking {
                wait_for_next: station["wait_for_next"].truthy(),
                station: Some(station),
                ..Default::default()
            };
            self.ctx.state.unset(&b.sb.key("station_queue"));
            self.ctx.state.set(&b.sb.key("station_queue"), json!({}));
        });
        if started.is_ok() {
            self.fetch_station(n, || {});
        }
    }

    /// The set on the scoreboard's stream or station (selected) and its queue, when it changed.
    fn fetch_station(&self, n: i64, done: impl FnOnce() + Send + 'static) {
        let followed = self.with(n, |b| b.track.station.clone().map(|s| (s, b.track.known.clone())));
        let (Some(m), Ok(Some((station, known)))) = (&self.manager, followed) else {
            return done();
        };
        let me = self.me.clone();
        m.load_station_sets(n as u32, station.clone(), known, move |result| {
            if let (Some(h), Some(r)) = (me.upgrade(), result)
                && h.with(n, |b| b.track.station.as_ref() == Some(&station)) == Ok(true)
            {
                if r.queue.is_some() {
                    let _ = h.with(n, |b| b.track.known = r.ids.clone());
                }
                let mut set = r.set.filter(Value::is_object).unwrap_or(json!({}));
                set["auto_update"] = station["type"].clone();
                h.select_set(n, set);
                if let Some(queue) = r.queue {
                    let key = format!("score.{n}.station_queue");
                    h.ctx.state.unset(&key);
                    h.ctx.state.set(&key, queue);
                }
            }
            done();
        });
    }

    /// Stops the updates; `clear` also forgets the set and what was followed.
    pub fn stop_tracking(&self, n: i64, clear: bool) {
        let _ = self.with(n, |b| {
            if clear {
                b.track = Default::default();
                b.clear_set();
                for key in ["auto_update", "set_id", "station"] {
                    self.ctx.state.set(&b.sb.key(key), Value::Null);
                }
            } else {
                (b.track.data, b.track.next_run, b.track.next) = (None, None, None);
            }
        });
    }

    /// Holds the next set (it waits until loaded by hand), or loads it now.
    pub fn next_set(&self, n: i64, load: bool) {
        let next = self.with(n, |b| match &mut b.track.next {
            Some((data, ..)) if load => Some(data.clone()),
            Some((_, due, held)) => {
                (*due, *held) = (f64::INFINITY, true);
                None
            }
            None => None,
        });
        if let Ok(Some(mut data)) = next {
            data["load_now"] = true.into();
            self.select_set(n, data);
        }
    }

    /// Every second: the scoreboards' updates and next sets, and the completed sets' auto pull.
    pub(super) fn tracking_tick(&self) {
        let count = self.boards.lock().len() as i64;
        let interval = self.interval();
        for n in 1..=count {
            let due = self.with(n, |b| {
                let t = &mut b.track;
                if let Some((_, at, false)) = &t.next
                    && now() >= *at
                {
                    return Some(None);
                }
                match (&t.data, t.next_run) {
                    (Some(d), Some(at)) if now() >= at => {
                        t.next_run = None;
                        Some(Some(d.clone()))
                    }
                    _ => None,
                }
            });
            match due {
                Ok(Some(None)) => self.next_set(n, true),
                Ok(Some(Some(data))) => self.run_update(n, data, interval),
                _ => {}
            }
        }
        if self.pull_remaining().is_some_and(|r| r <= 0.) {
            self.pull_completed_sets();
        }
    }

    /// Seconds until the completed sets' next auto pull, None when it's off.
    pub fn pull_remaining(&self) -> Option<f64> {
        let s = &self.ctx.settings;
        let every = s
            .get_f64("general.completed_sets_pull_interval", COMPLETED_SETS_DEFAULT_SECS)
            .max(COMPLETED_SETS_MIN_SECS);
        s.get_bool("general.completed_sets_auto_pull")
            .then(|| *self.last_pull.lock() + every - now())
    }

    /// Pulls the completed sets now; false without a tournament.
    pub fn pull_completed_sets(&self) -> bool {
        *self.last_pull.lock() = now();
        let m = self.manager.as_ref().filter(|m| m.provider().is_some());
        m.inspect(|m| m.get_completed_sets()).is_some()
    }

    /// Reloads the scoreboard's set, and its stream's or station's; the next one is due once both are in.
    fn run_update(&self, n: i64, data: Value, interval: f64) {
        let pending = Arc::new(AtomicUsize::new(1));
        let me = self.me.clone();
        let finished = {
            let pending = pending.clone();
            move || {
                if pending.fetch_sub(1, Ordering::SeqCst) == 1
                    && let Some(h) = me.upgrade()
                {
                    let _ = h.with(n, |b| {
                        if b.track.data.is_some() {
                            b.track.next_run = Some(now() + interval);
                        }
                    });
                }
            }
        };
        if !data["id"].is_null() {
            pending.fetch_add(1, Ordering::SeqCst);
            self.fetch_set(n, data["id"].clone(), false, false, finished.clone());
        }
        if is_tracking(&data["auto_update"]) {
            pending.fetch_add(1, Ordering::SeqCst);
            self.fetch_station(n, finished.clone());
        }
        finished();
    }
}
