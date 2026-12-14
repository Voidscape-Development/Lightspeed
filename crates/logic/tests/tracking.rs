//! A scoreboard following its set, a stream or a station (test_scoreboard_auto_update), and the
//! completed sets' auto pull (test_scheduler).
mod common;

use lightspeed_logic::hub::Hub;
use serde_json::{Value, json};

#[test]
fn follow_sets_and_streams() {
    let (_dir, ctx) = common::ctx();
    let hub = Hub::new(ctx.clone(), None);
    hub.add_scoreboard();
    let get = |k: &str| ctx.state.get(&format!("score.1.{k}")).unwrap_or(Value::Null);
    let track = || hub.with(1, |b| b.track.clone()).unwrap();
    let set = |id: i64, mode: &str| hub.select_set(1, json!({"id": id, "auto_update": mode}));

    // A set picked by hand is kept updated, unless the settings say not to
    hub.load_set(1, json!("5"), false);
    assert_eq!((get("set_id"), get("auto_update")), (json!("5"), json!("set")));
    assert_eq!(track().mode(), Some("set"));
    assert!(track().next_run.is_some());
    ctx.settings.set("general.disable_autoupdate", true.into());
    hub.load_set(1, json!("6"), false);
    assert!(track().data.is_none() && track().next_run.is_none());
    ctx.settings.set("general.disable_autoupdate", false.into());

    // A stream: its first set loads at once, the next one after a countdown
    hub.track_station(1, json!({"id": 1, "identifier": "main", "type": "stream"}));
    set(7, "stream");
    assert_eq!(
        (get("set_id"), get("station"), get("auto_update")),
        (json!(7), json!("main"), json!("stream"))
    );
    set(8, "stream");
    assert_eq!(get("set_id"), json!(7));
    assert_eq!(track().next.map(|n| n.0["id"].clone()), Some(json!(8)));
    // Held: it waits until loaded by hand
    hub.next_set(1, false);
    set(8, "stream");
    assert!(track().next.is_some_and(|n| n.2 && n.1.is_infinite()));
    hub.next_set(1, true);
    assert_eq!(get("set_id"), json!(8));
    assert!(track().next.is_none());
    // The set on the scoreboard back on top: nothing waits
    set(9, "stream");
    set(8, "stream");
    assert!(track().next.is_none());
    // No delay: at once
    ctx.settings.set("general.tracking_next_set_delay", 0.into());
    set(9, "stream");
    assert_eq!(get("set_id"), json!(9));

    // Waiting for the next set: the one on the station now counts as loaded
    hub.track_station(1, json!({"id": 2, "identifier": "3", "type": "station", "wait_for_next": true}));
    ctx.settings.set("general.tracking_next_set_delay", 5.into());
    set(10, "station");
    assert_eq!(get("set_id"), json!(9));
    set(11, "station");
    assert_eq!((get("set_id"), get("station")), (json!(11), json!("3")));

    // Stopping keeps the set; stopping for good forgets it
    hub.stop_tracking(1, false);
    assert!(track().data.is_none() && track().station.is_some());
    assert_eq!(get("set_id"), json!(11));
    hub.stop_tracking(1, true);
    assert_eq!(
        (get("set_id"), get("station"), get("auto_update")),
        (Value::Null, Value::Null, Value::Null)
    );
    assert!(track().station.is_none());
}

#[test]
fn completed_sets_auto_pull() {
    let (_dir, ctx) = common::ctx();
    let hub = Hub::new(ctx.clone(), None);
    assert!(hub.pull_remaining().is_none());
    ctx.settings.set("general.completed_sets_auto_pull", true.into());
    ctx.settings.set("general.completed_sets_pull_interval", 5.into());
    // Not more often than every 30 seconds
    assert!(hub.pull_remaining().is_some_and(|r| r > 29. && r <= 30.));
    assert!(!hub.pull_completed_sets(), "pulled without a tournament");
}
