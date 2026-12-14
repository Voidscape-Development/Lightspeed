//! Players' mains from start.gg, fetched in the background (HyperDrive's PlayerMains): ahead of
//! time for the event's entrants, and for players a bulk load shows without them. They're saved to
//! the player database in batches, so later loads find them there.

use crate::context::AppContext;
use lightspeed_core::json::{Object, ValueExt};
use lightspeed_startgg::StartGG;
use lightspeed_startgg::client::background;
use parking_lot::Mutex;
use serde_json::{Value, json};
use std::collections::{HashSet, VecDeque};
use std::sync::Arc;
use std::time::Duration;

type Key = (String, String);

/// How often the pre-warm checks whether queued players are done
pub const INTERVAL: Duration = Duration::from_millis(1500);
/// Players saved to the player database at once
const PREWARM_BATCH: usize = 25;
const QUEUE_BATCH: usize = 8;

pub struct PlayerMains {
    pub provider: StartGG,
    ctx: Arc<AppContext>,
    is_current: Box<dyn Fn() -> bool + Send + Sync>,
    on_updated: Box<dyn Fn() + Send + Sync>,
    queue: Mutex<Queue>,
}

#[derive(Default)]
struct Queue {
    players: VecDeque<(Key, Object)>,
    queued: HashSet<Key>,
    running: bool,
}

impl PlayerMains {
    /// `is_current()`: whether the provider is still the event's. `on_updated()`: called from a
    /// background thread when queued mains were saved.
    pub fn new(
        provider: StartGG,
        ctx: Arc<AppContext>,
        is_current: impl Fn() -> bool + Send + Sync + 'static,
        on_updated: impl Fn() + Send + Sync + 'static,
    ) -> Arc<Self> {
        Arc::new(PlayerMains {
            provider,
            ctx,
            is_current: Box::new(is_current),
            on_updated: Box::new(on_updated),
            queue: Mutex::default(),
        })
    }

    /// The player database already has their mains for the game.
    fn saved(&self, player: &Object, game: Option<&str>) -> bool {
        let saved = self
            .ctx
            .db
            .get(&lightspeed_db::tag_of(player))
            .and_then(|p| p.get("mains").cloned())
            .unwrap_or_default();
        let saved = match saved {
            Value::String(s) => serde_json::from_str(&s).unwrap_or_default(),
            v => v,
        };
        game.is_some_and(|g| saved[g].truthy())
    }

    fn entry(player: &Object, mains: Value) -> Object {
        let entry = json!({"prefix": player.get("prefix"), "gamerTag": player.get("gamerTag"), "mains": mains});
        entry.as_object().unwrap().clone()
    }

    fn fetch(&self, key: &Key) -> Option<Value> {
        background(|| self.provider.fetch_mains(key)).filter(|m| m.truthy())
    }

    /// Fetches the mains of the event's entrants, in a background thread.
    pub fn prewarm(self: &Arc<Self>, players: Vec<Object>) {
        let this = self.clone();
        std::thread::Builder::new()
            .name("MainsPrewarm".into())
            .spawn(move || this.run_prewarm(players))
            .expect("thread");
    }

    pub fn run_prewarm(&self, players: Vec<Object>) {
        let Some(game) = self.ctx.game_codename() else { return };
        let todo: Vec<(Key, &Object)> = players
            .iter()
            .filter_map(|p| Some((self.provider.mains_key(p)?, p)))
            .filter(|(k, p)| !self.provider.is_mains_cached(k) && !self.saved(p, Some(&game)))
            .collect();
        log::info!("Pre-warming mains for {} players", todo.len());
        let mut found = vec![];
        for (key, player) in todo {
            // Players a bulk load is waiting on go first; both share the same request budget
            while !self.queue.lock().players.is_empty() {
                std::thread::sleep(INTERVAL);
            }
            // Stop if the user switched tournament or game meanwhile
            if !(self.is_current)() || self.ctx.game_codename().as_deref() != Some(&game) {
                break;
            }
            if self.provider.is_mains_cached(&key) {
                continue;
            }
            if let Some(mains) = self.fetch(&key) {
                found.push(Self::entry(player, mains));
            }
            // Saved in batches so progress survives a closed app
            if found.len() >= PREWARM_BATCH {
                self.ctx.add_players(std::mem::take(&mut found));
            }
        }
        if !found.is_empty() {
            self.ctx.add_players(found);
        }
        log::info!("Mains pre-warm finished");
    }

    /// Fetches a player's mains in the background, unless they're already known.
    pub fn queue(self: &Arc<Self>, player: &Object) {
        let Some(key) = self.provider.mains_key(player) else { return };
        if self.provider.is_mains_cached(&key) || self.saved(player, self.ctx.game_codename().as_deref()) {
            return;
        }
        let mut q = self.queue.lock();
        if !q.queued.insert(key.clone()) {
            return;
        }
        let who = json!({"prefix": player.get("prefix"), "gamerTag": player.get("gamerTag")});
        q.players.push_back((key, who.as_object().unwrap().clone()));
        if !q.running {
            q.running = true;
            let this = self.clone();
            std::thread::Builder::new()
                .name("MainsQueue".into())
                .spawn(move || this.run_queue())
                .expect("thread");
        }
    }

    fn run_queue(&self) {
        let (mut found, mut fetched) = (vec![], 0);
        loop {
            let Some((key, player)) = ({
                let mut q = self.queue.lock();
                let next = q.players.pop_front();
                q.running = next.is_some();
                next
            }) else {
                break;
            };
            if !self.provider.is_mains_cached(&key) {
                if let Some(mains) = self.fetch(&key) {
                    found.push(Self::entry(&player, mains));
                }
                fetched += 1;
            }
            let empty = {
                let mut q = self.queue.lock();
                q.queued.remove(&key);
                q.players.is_empty()
            };
            // Whoever is waiting on these picks them up in batches
            if fetched >= QUEUE_BATCH || empty {
                fetched = 0;
                if !found.is_empty() {
                    self.ctx.add_players(std::mem::take(&mut found));
                }
                (self.on_updated)();
            }
        }
    }
}
