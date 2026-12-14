//! HyperDrive's test_stream_queue_refresh.py: refreshing the queue from a fake start.gg.
mod common;

use lightspeed_logic::hub::Hub;
use lightspeed_startgg::client::{Client, Request, Response, SleptClock, Transport, TransportError};
use lightspeed_tournament::Manager;
use parking_lot::Mutex;
use serde_json::{Value, json};
use std::sync::Arc;
use std::time::{Duration, Instant};

/// Answers the stream queue query with its (status, queues); everything else with an event.
struct Fake(Mutex<(u16, Value)>);

impl Transport for Fake {
    fn send(&self, r: &Request, _: Duration) -> Result<Response, TransportError> {
        let op = r
            .json
            .as_ref()
            .map_or(String::new(), |b| b["operationName"].as_str().unwrap_or("").into());
        let (status, data) = match op.as_str() {
            "StreamQueueQuery" => self.0.lock().clone(),
            "TournamentSlugQuery" => (200, json!({"event": {"slug": "tournament/t/event/e"}})),
            _ => (200, json!({"event": {"name": "Singles", "tournament": {"name": "T"}}})),
        };
        Ok(Response {
            status,
            retry_after: None,
            text: json!({"data": data}).to_string(),
        })
    }
}

fn queues(ids: &[i64]) -> (u16, Value) {
    let sets: Vec<Value> = ids.iter().map(|id| json!({"id": id, "state": 1})).collect();
    let queue = if ids.is_empty() {
        json!([])
    } else {
        json!([{"stream": {"streamName": "main"}, "sets": sets}])
    };
    (
        200,
        json!({"event": {"slug": "tournament/t/event/e", "tournament": {"streamQueue": queue}}}),
    )
}

fn wait(what: &str, ok: impl Fn() -> bool) {
    let start = Instant::now();
    while !ok() {
        assert!(start.elapsed() < Duration::from_secs(10), "timed out waiting for {what}");
        std::thread::sleep(Duration::from_millis(5));
    }
}

#[test]
fn refresh() {
    let (_dir, ctx) = common::ctx();
    let fake = Arc::new(Fake(Mutex::new(queues(&[1, 2]))));
    let manager = Manager::new(ctx.clone(), Client::with(fake.clone(), Arc::new(SleptClock::default())), |_| {});
    let hub = Hub::new(ctx, Some(manager.clone()));
    hub.add_scoreboard();
    manager.set_tournament("https://www.start.gg/tournament/t/event/e", false);
    wait("the event", || manager.provider().is_some());
    let keys = || hub.queue.lock().model.queue("main").into_iter().map(|e| e.key).collect::<Vec<_>>();
    let refresh = || {
        hub.refresh_queue();
        wait("the update", || !hub.queue.lock().updating);
    };

    refresh();
    assert_eq!(keys(), ["set:1", "set:2"]);
    let updated = hub.queue.lock().model.last_updated;
    assert!(updated.is_some() && hub.queue.lock().last_error.is_none());

    // The update fails: the queues stay, and so does when they were updated
    *fake.0.lock() = (400, Value::Null);
    refresh();
    assert_eq!(keys(), ["set:1", "set:2"], "a failed update emptied the queue");
    assert_eq!(hub.queue.lock().model.last_updated, updated, "a failed update counted as an update");
    assert!(hub.queue.lock().last_error.is_some());
    assert_eq!(hub.ctx.state.get("stream_queue.stale"), Some(json!(true)));

    // It works again
    *fake.0.lock() = queues(&[2, 3]);
    refresh();
    assert_eq!(keys(), ["set:2", "set:3"]);
    assert!(hub.queue.lock().last_error.is_none() && hub.queue.lock().model.last_updated > updated);

    // Nothing queued anymore is an answer: the queue empties
    *fake.0.lock() = queues(&[]);
    refresh();
    assert!(keys().is_empty());

    // Loading the next set needs the stream's scoreboard
    *fake.0.lock() = queues(&[4]);
    refresh();
    let next = |q: Value| {
        lightspeed_server::actions::run_action(
            &*hub,
            lightspeed_server::actions::by_name("stream_queue_load_next"),
            &lightspeed_server::actions::Source {
                query: q.as_object().unwrap().clone(),
                ..Default::default()
            },
        )
        .map(|r| (r.body, r.status))
        .unwrap()
    };
    assert_eq!(next(json!({"stream": "nope"})), (json!("NO_STREAM"), Some(404)));
    assert_eq!(next(json!({"stream": "main"})), (json!("NO_SCOREBOARD"), Some(409)));
    hub.queue.lock().model.set_scoreboard("main", Some(1));
    assert_eq!(next(json!({"scoreboard": 1})).0, "OK");
}
