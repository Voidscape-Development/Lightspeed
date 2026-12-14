//! The scoreboards' games reported to start.gg: the reporter's news, live updates and stage strike stages.

use super::{Board, Hub};
use crate::report::{Event, now};
use std::sync::mpsc::Receiver;

impl Board {
    /// No set loaded anymore.
    pub fn clear_set(&mut self) {
        self.set_id = None;
        self.sb.new_set(None);
    }

    /// The stage strike's stages on the games.
    pub(super) fn sync_stages(&mut self) {
        let s = self.strike.current();
        let mut stages: Vec<(usize, String)> = s.picked.iter().enumerate().filter_map(|(i, p)| Some((i, p.clone()?))).collect();
        stages.extend(s.selected.clone().map(|st| (s.game, st)));
        for (i, stage) in stages {
            self.sb.set_game_stage(i, Some(&stage));
        }
    }
}

impl Hub {
    /// Applies what the reporter tells, on its own thread.
    pub(super) fn follow_reporter(&self, events: Receiver<Event>) {
        let me = self.me.clone();
        std::thread::spawn(move || {
            while let Ok((n, finished)) = events.recv() {
                let Some(hub) = me.upgrade() else { return };
                let status = hub.reporter.status(n);
                let reported = hub.with(n, |b| {
                    let reported = b.sb.reporter_event(status, finished.as_ref().map(|(r, ok)| (&**r, *ok)));
                    let id = b.set_id.clone().filter(|id| reported && !b.finished.contains(id))?;
                    b.finished.push(id.clone());
                    Some(id)
                });
                if let Ok(Some(id)) = reported {
                    hub.set_over(n, &id);
                }
            }
        });
    }

    /// Sends the live updates that are due.
    pub(super) fn report_tick(&self) {
        for b in self.boards.lock().iter_mut() {
            if b.sb.games.live_at.is_some_and(|at| at <= now()) {
                b.sb.send_live_update();
            }
        }
    }
}
