//! The stream queue: the sets each stream shows next (StreamQueue, SetDurations).
//! start.gg's queue is the base; each stream's queue can be reordered, have sets hidden, or sets
//! added (any start.gg set, or one typed in by hand). Streams can be added by hand too.

use lightspeed_core::json::{ValueExt, py_str};
use serde_json::{Map, Value, json};
use std::collections::BTreeMap;
use std::time::{SystemTime, UNIX_EPOCH};

pub const AFTER_SET_NOTHING: &str = "nothing";
pub const AFTER_SET_LOAD_NEXT: &str = "load_next";
pub const AFTER_SET_ASK: &str = "ask";
pub const SOURCE_STARTGG: &str = "startgg";
/// A start.gg set added by hand
pub const SOURCE_ADDED: &str = "added";
/// A set typed in by hand
pub const SOURCE_CUSTOM: &str = "custom";
const COMPLETED: i64 = 3;
/// Shorter or longer sets are left out of the durations
const MIN_SET_SECS: i64 = 60;
const MAX_SET_SECS: i64 = 3 * 60 * 60;
/// Durations of sets of one length (best of 3...) are used once there are this many
const MIN_SAMPLES: usize = 3;

pub fn now() -> f64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0., |d| d.as_secs_f64())
}

pub fn set_key(id: &Value) -> String {
    format!("set:{}", py_str(id))
}

fn state(set: &Value) -> i64 {
    crate::int(set.get("state"))
}

// ---------------------------------------------------- durations

/// Seconds of completed sets, by best of (None: every set).
pub type Durations = BTreeMap<Option<i64>, Vec<i64>>;

/// Seconds a set took, None when it can't be told or doesn't look like a real set.
pub fn set_duration(started: &Value, completed: &Value) -> Option<i64> {
    let secs = completed.as_i64()? - started.as_i64()?;
    (MIN_SET_SECS..=MAX_SET_SECS).contains(&secs).then_some(secs)
}

/// The durations of sets from the provider's get_set_durations ({startedAt, completedAt, totalGames, dq}).
pub fn durations(sets: &[Value]) -> Durations {
    let mut result = Durations::from([(None, vec![])]);
    for s in sets.iter().filter(|s| s.truthy() && !s["dq"].truthy()) {
        let Some(secs) = set_duration(&s["startedAt"], &s["completedAt"]) else {
            continue;
        };
        result.get_mut(&None).unwrap().push(secs);
        if let Some(best_of) = s["totalGames"].as_i64().filter(|b| *b != 0) {
            result.entry(Some(best_of)).or_default().push(secs);
        }
    }
    result
}

/// How long a set (of that length, with enough data on those) takes, None without data.
pub fn set_seconds(durations: &Durations, best_of: Option<i64>) -> Option<i64> {
    let best_of = best_of.filter(|b| *b != 0);
    let samples = durations.get(&best_of).filter(|s| best_of.is_some() && s.len() >= MIN_SAMPLES);
    let mut samples = samples.or(durations.get(&None)).filter(|s| !s.is_empty())?.clone();
    samples.sort();
    let mid = samples.len() / 2;
    Some(if samples.len() % 2 == 1 {
        samples[mid]
    } else {
        (samples[mid - 1] + samples[mid]) / 2
    })
}

/// When each set of a queue (next first) should start, each taking as long as sets usually do;
/// sets in progress count for what's left of them. (eta, minutes from now), or (None, None).
pub fn estimate_starts(sets: &[Value], durations: &Durations, now: f64) -> Vec<(Option<i64>, Option<i64>)> {
    let mut t = now;
    let mut known = true;
    sets.iter()
        .map(|s| {
            let secs = set_seconds(durations, s["best_of"].as_i64());
            if state(s) == COMPLETED {
                return (None, None);
            }
            known &= secs.is_some();
            if state(s) == 2 {
                // Already started: it ends when a set usually would
                let started = s["started_at"].as_f64().filter(|s| *s != 0.);
                if let Some(secs) = secs {
                    let elapsed = started.map_or(0., |st| (now - st).max(0.));
                    t = t.max(now + (secs as f64 - elapsed).max(0.));
                }
                return (Some(started.unwrap_or(now) as i64), Some(0));
            }
            if !known {
                return (None, None);
            }
            let eta = (Some(t as i64), Some((((t - now) / 60.).round_ties_even() as i64).max(0)));
            t += secs.unwrap() as f64;
            eta
        })
        .collect()
}

/// When a queued set starts, from its estimate: "Now", "~12 min (18:40)" in local time, or "".
pub fn eta_text(eta: Option<i64>, minutes: Option<i64>) -> String {
    match (eta, minutes) {
        (Some(_), Some(0)) => "Now".into(),
        (Some(eta), Some(minutes)) => {
            let at = jiff::Timestamp::from_second(eta).map(|t| t.to_zoned(jiff::tz::TimeZone::system()));
            at.map_or(format!("~{minutes} min"), |at| format!("~{minutes} min ({})", at.strftime("%H:%M")))
        }
        _ => String::new(),
    }
}

// ---------------------------------------------------- model

#[derive(Clone, Debug, Default)]
pub struct Stream {
    pub name: String,
    /// Added by hand rather than coming from start.gg
    pub manual: bool,
    /// Keys in the order put in by hand; empty: start.gg's
    pub order: Vec<String>,
    /// start.gg sets taken out of this queue
    pub hidden: Vec<String>,
    /// Sets added by hand: {key, source, setId, set}
    pub added: Vec<Value>,
    /// The scoreboard showing this stream's sets
    pub scoreboard: Option<i64>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Entry {
    pub key: String,
    pub source: String,
    pub set: Value,
}

pub struct StreamQueue {
    pub streams: Vec<Stream>,
    /// start.gg's queue of each stream
    pub provider: Vec<(String, Vec<Value>)>,
    /// start.gg streams removed by hand, so they don't come back
    pub removed: Vec<String>,
    pub auto_add: bool,
    pub after_set: String,
    pub last_updated: Option<f64>,
}

impl Default for StreamQueue {
    fn default() -> Self {
        Self {
            streams: vec![],
            provider: vec![],
            removed: vec![],
            auto_add: true,
            after_set: AFTER_SET_ASK.into(),
            last_updated: None,
        }
    }
}

fn strings(v: &Value) -> Vec<String> {
    v.items().into_iter().map(py_str).collect()
}

impl StreamQueue {
    fn index(&self, name: &str) -> Option<usize> {
        self.streams.iter().position(|s| s.name.to_lowercase() == name.to_lowercase())
    }

    pub fn stream(&self, name: &str) -> Option<&Stream> {
        self.index(name).map(|i| &self.streams[i])
    }

    fn stream_mut(&mut self, name: &str) -> Option<&mut Stream> {
        self.index(name).map(|i| &mut self.streams[i])
    }

    pub fn add_stream(&mut self, name: &str, manual: bool) -> Option<String> {
        let name = name.trim();
        if name.is_empty() {
            return None;
        }
        if let Some(s) = self.stream(name) {
            return Some(s.name.clone());
        }
        self.removed.retain(|s| s.to_lowercase() != name.to_lowercase());
        self.streams.push(Stream {
            name: name.into(),
            manual,
            ..Default::default()
        });
        Some(name.into())
    }

    pub fn remove_stream(&mut self, name: &str) {
        let Some(i) = self.index(name) else { return };
        let s = self.streams.remove(i);
        if self.provider_queue(name).is_some() {
            self.removed.push(s.name);
        }
    }

    pub fn move_stream(&mut self, name: &str, offset: isize) {
        let Some(i) = self.index(name) else { return };
        let j = (i as isize + offset).clamp(0, self.streams.len() as isize - 1) as usize;
        let s = self.streams.remove(i);
        self.streams.insert(j, s);
    }

    pub fn stream_of_scoreboard(&self, n: i64) -> Option<&Stream> {
        self.streams.iter().find(|s| s.scoreboard == Some(n))
    }

    pub fn set_scoreboard(&mut self, name: &str, n: Option<i64>) {
        if let Some(s) = self.stream_mut(name) {
            s.scoreboard = n;
        }
    }

    fn provider_queue(&self, name: &str) -> Option<&Vec<Value>> {
        self.provider
            .iter()
            .find(|(n, _)| n.to_lowercase() == name.to_lowercase())
            .map(|(_, q)| q)
    }

    /// start.gg's stream queue: {stream name: [set] or {"1": set}}.
    pub fn set_provider_queues(&mut self, queues: &Value) {
        let mut result = vec![];
        for (name, sets) in queues.as_object().cloned().unwrap_or_default() {
            if name.is_empty() {
                continue;
            }
            let sets: Vec<Value> = match sets {
                Value::Object(m) => {
                    let mut keys: Vec<_> = m.keys().cloned().collect();
                    keys.sort_by_key(|k| k.parse::<i64>().unwrap_or(0));
                    keys.iter().map(|k| m[k].clone()).collect()
                }
                v => v.items().into_iter().cloned().collect(),
            };
            result.push((name, sets.into_iter().filter(|s| s.truthy()).collect()));
        }
        self.provider = result;
        self.last_updated = Some(now());
        if self.auto_add {
            let names: Vec<String> = self.provider.iter().map(|(n, _)| n.clone()).collect();
            for name in names {
                if !self.removed.iter().any(|r| r.to_lowercase() == name.to_lowercase()) && self.stream(&name).is_none() {
                    self.add_stream(&name, false);
                }
            }
        }
    }

    /// start.gg sets added by hand, whose data has to be fetched.
    pub fn added_set_ids(&self) -> Vec<String> {
        let mut ids: Vec<String> = vec![];
        for e in self.streams.iter().flat_map(|s| &s.added) {
            if e["source"] == SOURCE_ADDED && !e["setId"].is_null() && !ids.contains(&py_str(&e["setId"])) {
                ids.push(py_str(&e["setId"]));
            }
        }
        ids
    }

    /// Fresh data of the start.gg sets added by hand ({id: set}); finished ones leave.
    pub fn set_added_set_data(&mut self, data: &Value) {
        for s in &mut self.streams {
            for e in s.added.clone() {
                let fresh = &data[py_str(&e["setId"]).as_str()];
                if e["source"] != SOURCE_ADDED || e["setId"].is_null() || !fresh.truthy() {
                    continue;
                }
                if state(fresh) == COMPLETED {
                    drop_key(s, e["key"].as_str().unwrap_or(""));
                } else if let Some(entry) = s.added.iter_mut().find(|a| a["key"] == e["key"]) {
                    entry["set"] = fresh.clone();
                }
            }
        }
    }

    /// The stream's queue, next set first.
    pub fn queue(&self, name: &str) -> Vec<Entry> {
        let Some(s) = self.stream(name) else { return vec![] };
        let mut entries: Vec<Entry> = vec![];
        for set in self.provider_queue(name).into_iter().flatten() {
            let key = set_key(&set["id"]);
            if !s.hidden.contains(&key) && !entries.iter().any(|e| e.key == key) {
                entries.push(Entry {
                    key,
                    source: SOURCE_STARTGG.into(),
                    set: set.clone(),
                });
            }
        }
        for a in &s.added {
            let key = py_str(&a["key"]);
            // Also in start.gg's queue now
            if !entries.iter().any(|e| e.key == key) {
                let set = if a["set"].truthy() { a["set"].clone() } else { json!({}) };
                entries.push(Entry {
                    key,
                    source: py_str(&a["source"]),
                    set,
                });
            }
        }
        let mut order: Vec<Entry> = s
            .order
            .iter()
            .filter_map(|k| entries.iter().find(|e| e.key == *k).cloned())
            .collect();
        for e in entries {
            if !order.iter().any(|o| o.key == e.key) {
                order.push(e);
            }
        }
        order
    }

    /// The set to show after `current` on this stream.
    pub fn next_entry(&self, name: &str, current: Option<&Value>) -> Option<Entry> {
        let current = current.map(set_key);
        self.queue(name)
            .into_iter()
            .find(|e| Some(&e.key) != current.as_ref() && state(&e.set) != COMPLETED)
    }

    /// (eta, minutes) of each set of the queue; the set on its scoreboard is being played.
    pub fn estimates(&self, name: &str, current: Option<&Value>, durations: &Durations, now: f64) -> Vec<(Option<i64>, Option<i64>)> {
        let current = current.map(set_key);
        let sets: Vec<Value> = self
            .queue(name)
            .into_iter()
            .map(|e| {
                let mut set = e.set;
                if Some(&e.key) == current.as_ref() && state(&set) != COMPLETED {
                    set["state"] = 2.into();
                }
                set
            })
            .collect();
        estimate_starts(&sets, durations, now)
    }

    /// A set is over: it leaves every queue it was added to by hand.
    pub fn set_finished(&mut self, id: &Value) {
        let key = set_key(id);
        self.streams.iter_mut().for_each(|s| drop_key(s, &key));
    }

    fn keys(&self, name: &str) -> Vec<String> {
        self.queue(name).into_iter().map(|e| e.key).collect()
    }

    pub fn move_by(&mut self, name: &str, key: &str, offset: isize) {
        let keys = self.keys(name);
        if let Some(i) = keys.iter().position(|k| k == key) {
            let j = (i as isize + offset).clamp(0, keys.len() as isize - 1) as usize;
            self.move_to(name, key, j);
        }
    }

    pub fn move_to(&mut self, name: &str, key: &str, index: usize) {
        let mut keys = self.keys(name);
        let Some(i) = keys.iter().position(|k| k == key) else { return };
        keys.remove(i);
        keys.insert(index.min(keys.len()), key.into());
        self.stream_mut(name).unwrap().order = keys;
    }

    /// Takes a set out of the queue: start.gg's are hidden, added ones removed.
    pub fn remove(&mut self, name: &str, key: &str) {
        let Some(s) = self.stream_mut(name) else { return };
        if s.added.iter().any(|e| e["key"] == key) {
            s.added.retain(|e| e["key"] != key);
        } else if !s.hidden.iter().any(|k| k == key) {
            s.hidden.push(key.into());
        }
        s.order.retain(|k| k != key);
    }

    pub fn add_startgg_set(&mut self, name: &str, id: &Value, data: Option<Value>, index: Option<usize>) -> Option<String> {
        if id.is_null() {
            return None;
        }
        let key = set_key(id);
        let in_queue = self.keys(name).contains(&key);
        let s = self.stream_mut(name)?;
        // Shown again if it was hidden
        s.hidden.retain(|k| *k != key);
        if !s.added.iter().any(|e| e["key"] == key.as_str()) && !in_queue {
            let set = data.unwrap_or_else(|| json!({"id": id}));
            s.added
                .push(json!({"key": key, "source": SOURCE_ADDED, "setId": py_str(id), "set": set}));
            self.keep_place(name, &key);
        }
        if let Some(i) = index {
            self.move_to(name, &key, i);
        }
        Some(key)
    }

    pub fn add_custom_set(&mut self, name: &str, team1: &str, team2: &str, round: &str, phase: &str) -> Option<String> {
        let key = format!("custom:{:012x}", rand_bits() & 0xffff_ffff_ffff);
        let team = |n: &str| json!({"teamName": n, "losers": false, "player": {"1": {"name": n, "team": "", "mergedName": n}}});
        let set = json!({"id": null, "match": round, "phase": phase, "state": 1, "team": {"1": team(team1), "2": team(team2)}});
        self.stream_mut(name)?
            .added
            .push(json!({"key": key, "source": SOURCE_CUSTOM, "setId": null, "set": set}));
        self.keep_place(name, &key);
        Some(key)
    }

    /// Once reordered by hand, sets added stay where they were put, ahead of ones start.gg adds later.
    fn keep_place(&mut self, name: &str, key: &str) {
        let keys = self.keys(name);
        let s = self.stream_mut(name).unwrap();
        if !s.order.is_empty() && !s.order.iter().any(|k| k == key) {
            s.order = keys.into_iter().filter(|k| k != key).chain([key.to_string()]).collect();
        }
    }

    /// Back to start.gg's queue.
    pub fn reset_order(&mut self, name: &str) {
        if let Some(s) = self.stream_mut(name) {
            (s.order, s.hidden, s.added) = Default::default();
        }
    }

    // ---------------------------------------------------- saving and export

    pub fn to_json(&self) -> Value {
        let streams: Vec<Value> = self
            .streams
            .iter()
            .map(|s| json!({"name": s.name, "manual": s.manual, "order": s.order, "hidden": s.hidden, "added": s.added, "scoreboard": s.scoreboard}))
            .collect();
        json!({"streams": streams, "removedStreams": self.removed, "autoAddStreams": self.auto_add, "afterSet": self.after_set})
    }

    pub fn from_json(data: &Value) -> Self {
        let streams = data["streams"]
            .items()
            .iter()
            .filter(|s| s["name"].truthy())
            .map(|s| Stream {
                name: py_str(&s["name"]),
                manual: s["manual"].truthy(),
                order: strings(&s["order"]),
                hidden: strings(&s["hidden"]),
                added: s["added"].items().into_iter().filter(|a| a["key"].truthy()).cloned().collect(),
                scoreboard: s["scoreboard"].as_i64(),
            })
            .collect();
        let after = data["afterSet"]
            .as_str()
            .filter(|a| [AFTER_SET_NOTHING, AFTER_SET_LOAD_NEXT, AFTER_SET_ASK].contains(a));
        Self {
            streams,
            removed: strings(&data["removedStreams"]),
            auto_add: data.get("autoAddStreams").is_none_or(|v| v.truthy()),
            after_set: after.unwrap_or(AFTER_SET_ASK).into(),
            ..Default::default()
        }
    }

    /// For the layouts; `on_stream`: (stream name, set id on its scoreboard).
    pub fn export(&self, on_stream: &[(String, Value)], durations: &Durations, now: f64) -> Value {
        let mut by_name = Map::new();
        let streams: Vec<Value> = self
            .streams
            .iter()
            .map(|s| {
                let current = on_stream.iter().find(|(n, _)| *n == s.name).map(|(_, id)| id);
                let etas = self.estimates(&s.name, current, durations, now);
                let sets: Vec<Value> = self
                    .queue(&s.name)
                    .into_iter()
                    .zip(etas)
                    .enumerate()
                    .map(|(i, (e, (eta, minutes)))| {
                        let mut set = if e.set.is_object() { e.set } else { json!({}) };
                        let on = current.is_some_and(|c| set_key(c) == e.key);
                        for (k, v) in [
                            ("queueKey", e.key.into()),
                            ("source", e.source.into()),
                            ("position", (i + 1).into()),
                            ("onStream", on.into()),
                            ("eta", eta.into()),
                            ("eta_minutes", minutes.into()),
                        ] {
                            set[k] = v;
                        }
                        set
                    })
                    .collect();
                by_name.insert(s.name.clone(), sets.clone().into());
                json!({"name": s.name, "manual": s.manual, "scoreboard": s.scoreboard, "sets": sets})
            })
            .collect();
        let average = set_seconds(durations, None).map(|s| (s as f64 / 60.).round_ties_even() as i64);
        json!({"streams": streams, "byName": by_name, "lastUpdated": self.last_updated, "average_set_minutes": average})
    }
}

fn drop_key(s: &mut Stream, key: &str) {
    s.added.retain(|e| e["key"] != key);
    s.order.retain(|k| k != key);
}

fn rand_bits() -> u64 {
    use std::hash::{BuildHasher, RandomState};
    RandomState::new().hash_one(0u8)
}

/// The queue as the app keeps it: the model, the event's set durations and how the last update went.
#[derive(Default)]
pub struct QueueState {
    pub model: StreamQueue,
    pub durations: Durations,
    pub durations_updated: f64,
    pub last_error: Option<String>,
    pub updating: bool,
    /// A stream whose next set waits for "load it?" to be answered
    pub ask: Option<String>,
}
