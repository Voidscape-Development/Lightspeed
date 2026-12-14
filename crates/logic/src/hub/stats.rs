//! The scoreboards' player stats (StatsUtil): head-to-head, last sets, past events and upset factor,
//! fetched again when the players change; and the commentary dashboard's preview (CommentaryPreview).

use super::Hub;
use crate::media;
use crate::stats::{head_to_head, history_set_entry, last_set_entry};
use lightspeed_core::json::{ValueExt, py_str};
use lightspeed_core::placement::{DOUBLE_ELIMINATION, placement_rounds};
use parking_lot::Mutex;
use serde_json::{Value, json};
use std::collections::HashMap;
use std::sync::LazyLock;
use std::time::{Duration, Instant};

const CACHE: Duration = Duration::from_secs(300);
static PREVIEW_CACHE: LazyLock<Mutex<HashMap<String, (Instant, Value)>>> = LazyLock::new(Default::default);

/// What the stats depend on: each team's players (ids) and first player's seed.
pub(super) type Seen = [(Value, Value); 2];

impl Hub {
    fn get(&self, key: &str) -> Value {
        self.ctx.state.get(key).unwrap_or_default()
    }

    /// One player on each side: the stats are only for 1v1s.
    fn singles(&self, n: i64) -> bool {
        self.boards
            .lock()
            .get(n as usize - 1)
            .is_some_and(|b| b.sb.teams[0].players.len() == 1)
    }

    fn provider_ok(&self) -> bool {
        self.manager.as_ref().is_some_and(|m| m.provider().is_some())
    }

    pub fn stats_recent_sets(&self, n: i64) {
        let key = format!("score.{n}.recent_sets");
        let (p1, p2, game) = (
            self.get(&format!("score.{n}.team.1.player.1.id")),
            self.get(&format!("score.{n}.team.2.player.1.id")),
            self.get("provider_videogame.id"),
        );
        if !(self.singles(n) && self.provider_ok() && p1.truthy() && p2.truthy() && p1 != p2 && game.truthy()) {
            return self.ctx.state.set(&key, json!({"state": "done", "sets": []}));
        }
        self.ctx.state.set(&key, json!({"state": "loading", "sets": []}));
        let me = self.me.clone();
        self.manager.as_ref().unwrap().get_recent_sets(p1, p2, game, move |data| {
            let Some(hub) = me.upgrade() else { return };
            let last = hub.get(&format!("{key}.request_time")).as_f64().unwrap_or(0.);
            if data["request_time"].as_f64().unwrap_or(0.) > last {
                let sets = data["sets"].as_array().cloned().unwrap_or_default();
                hub.ctx.state.unset(&key);
                hub.ctx.state.set(
                    &key,
                    json!({"state": "done", "h2h": head_to_head(&sets), "sets": sets, "request_time": data["request_time"]}),
                );
            }
        });
    }

    /// Player `p`'s ("1" or "2") last sets in the event, or their placements in past events (`history`).
    pub fn stats_player(&self, n: i64, p: &str, history: bool) {
        let (kind, field) = if history {
            ("history_sets", "history_sets")
        } else {
            ("last_sets", "last_sets")
        };
        if !self.singles(n) || (history && !self.provider_ok()) {
            return;
        }
        let Some(m) = self.manager.clone() else { return };
        let id = self.get(&format!("score.{n}.team.{p}.player.1.id"));
        let path = format!("score.{n}.{kind}.{p}");
        if !id.truthy() {
            return self.ctx.state.set(&path, json!({}));
        }
        let me = self.me.clone();
        let done = move |data: Value| {
            let entries = data[field].items();
            let Some(hub) = me.upgrade().filter(|_| !entries.is_empty()) else {
                return;
            };
            let mut sets = hub.get(&path).as_object().cloned().unwrap_or_default();
            for (i, s) in entries.into_iter().enumerate() {
                sets.insert((i + 1).to_string(), if history { history_set_entry(s) } else { last_set_entry(s) });
            }
            hub.ctx.state.unset(&path);
            hub.ctx.state.set(&path, sets);
        };
        if history {
            m.get_player_history_standings(id[0].clone(), p.into(), self.get("provider_videogame.id"), done);
        } else {
            m.get_last_sets(id[0].clone(), p.into(), done);
        }
    }

    pub fn stats_upset_factor(&self, n: i64) {
        if !self.singles(n) {
            return self.ctx.state.set(&format!("score.{n}.upset_factor"), 0);
        }
        let kind = py_str(self.get("score.bracket_type").or(&json!(DOUBLE_ELIMINATION)));
        let seed = |t: i64| crate::int(Some(&self.get(&format!("score.{n}.team.{t}.player.1.seed"))));
        let (s1, s2) = (seed(1), seed(2));
        if s1 > 0 && s2 > 0 {
            self.ctx.state.set(
                &format!("score.{n}.upset_factor"),
                (placement_rounds(&kind, s1) - placement_rounds(&kind, s2)).abs(),
            );
        }
    }

    pub fn stats_refresh(&self, n: i64) {
        self.stats_recent_sets(n);
        for p in ["1", "2"] {
            self.stats_player(n, p, false);
            self.stats_player(n, p, true);
        }
        self.stats_upset_factor(n);
    }

    fn seen(&self, n: i64) -> Seen {
        [1, 2].map(|t| {
            let players = self.get(&format!("score.{n}.team.{t}.player"));
            let ids: Vec<Value> = players
                .as_object()
                .into_iter()
                .flat_map(|p| p.values())
                .map(|p| p["id"].clone())
                .collect();
            (json!(ids), self.get(&format!("score.{n}.team.{t}.player.1.seed")))
        })
    }

    /// Fetches the stats again for the players that changed on each scoreboard (a swap moves them instead).
    pub(super) fn stats_tick(&self) {
        let count = self.boards.lock().len();
        for n in 1..=count as i64 {
            let now = self.seen(n);
            let old = std::mem::replace(&mut self.boards.lock()[n as usize - 1].stats_seen, now.clone());
            if old == now || old == [now[1].clone(), now[0].clone()] {
                continue;
            }
            if old[0].0 != now[0].0 || old[1].0 != now[1].0 {
                self.stats_recent_sets(n);
            }
            for (t, p) in [(0, "1"), (1, "2")] {
                if old[t].0[0] != now[t].0[0] {
                    self.stats_player(n, p, false);
                    self.stats_player(n, p, true);
                }
            }
            if old[0].1 != now[0].1 || old[1].1 != now[1].1 {
                self.stats_upset_factor(n);
            }
        }
    }

    /// The players of a set that isn't on a scoreboard (e.g. the stream queue's next), for the
    /// commentary dashboard: their avatar, custom data and, for 1v1s, their stats. Kept a few minutes.
    pub fn commentary_preview(&self, teams: &Value) -> Value {
        let teams: Vec<Vec<Value>> = teams
            .as_array()
            .into_iter()
            .flatten()
            .take(2)
            .map(|t| t.as_array().into_iter().flatten().filter(|p| p.is_object()).cloned().collect())
            .collect();
        let provider = self.manager.as_ref().and_then(|m| m.provider());
        let singles = teams.len() == 2 && teams.iter().all(|t| t.len() == 1);
        let root = media::root(&self.ctx);
        let mut result = json!({
            "stats": provider.is_some() && singles,
            "teams": teams.iter().map(|t| t.iter().map(|p| {
                let name = py_str(p["gamerTag"].or(&p["name"]).or(&json!("")));
                let team = py_str(p["prefix"].or(&p["team"]).or(&json!("")));
                json!({"avatar": media::find_avatar(&root, &team, &name), "custom": media::custom_data(&self.ctx, &name, &team)})
            }).collect::<Vec<_>>()).collect::<Vec<_>>(),
            "recent_sets": null,
        });
        let Some(provider) = provider.filter(|_| singles) else {
            return result;
        };
        let ids: Vec<Option<Value>> = teams
            .iter()
            .map(|t| Some(t[0]["id"].clone()).filter(|id| id.as_array().is_some_and(|a| a.first().is_some_and(Value::truthy))))
            .collect();
        let (game, url) = (
            self.get("provider_videogame.id"),
            self.ctx.settings.get("TOURNAMENT_URL").unwrap_or_default(),
        );
        let cached = |key: Value, fetch: &(dyn Fn() -> Value + Sync)| -> Value {
            let key = key.to_string();
            if let Some((_, v)) = PREVIEW_CACHE.lock().get(&key).filter(|(t, _)| t.elapsed() < CACHE) {
                return v.clone();
            }
            let v = fetch();
            let mut cache = PREVIEW_CACHE.lock();
            cache.retain(|_, (t, _)| t.elapsed() < CACHE);
            cache.insert(key, (Instant::now(), v.clone()));
            v
        };
        let entries = |v: Value, field: &str, f: fn(&Value) -> Value| json!(v[field].items().into_iter().map(f).collect::<Vec<_>>());
        std::thread::scope(|scope| {
            let mut jobs = vec![];
            for (t, id) in ids.iter().enumerate() {
                let Some(id) = id else { continue };
                let (p, c, u) = (&provider, &cached, &url);
                jobs.push((
                    Some(t),
                    "last_sets",
                    scope.spawn(move || {
                        c(json!(["last_sets", u, id]), &|| {
                            entries(p.get_last_sets(&id[0], "1"), "last_sets", last_set_entry)
                        })
                    }),
                ));
                if game.truthy() {
                    let g = &game;
                    jobs.push((
                        Some(t),
                        "history_sets",
                        scope.spawn(move || {
                            c(json!(["history_sets", id, g]), &|| {
                                entries(p.get_player_history_standings(&id[0], "1", g), "history_sets", history_set_entry)
                            })
                        }),
                    ));
                }
            }
            if let [Some(a), Some(b)] = &ids[..]
                && a != b
                && game.truthy()
            {
                let (p, c, g) = (&provider, &cached, &game);
                jobs.push((
                    None,
                    "recent_sets",
                    scope.spawn(move || {
                        c(json!(["recent_sets", a, b, g]), &|| {
                            p.get_recent_sets(a, b, g, &json!(0), None)
                                .map_or(Value::Null, |d| d["sets"].clone())
                        })
                    }),
                ));
            }
            for (t, key, job) in jobs {
                let value = job.join().unwrap_or_default();
                match t {
                    Some(t) => result["teams"][t][0][key] = value,
                    None => result[key] = value,
                }
            }
        });
        result
    }
}
