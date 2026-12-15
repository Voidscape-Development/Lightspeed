use lightspeed_logic::queue::*;
use serde_json::{Value, json};

const MIN: i64 = 60;

fn set(id: i64, state: i64) -> Value {
    json!({"id": id, "state": state, "match": format!("Set {id}"), "team": {}})
}

fn keys(q: &StreamQueue, name: &str) -> Vec<String> {
    q.queue(name).into_iter().map(|e| e.key).collect()
}

fn names(q: &StreamQueue) -> Vec<&str> {
    q.streams.iter().map(|s| s.name.as_str()).collect()
}

#[test]
fn provider_queues() {
    let mut q = StreamQueue::default();
    q.set_provider_queues(&json!({"main": {"1": set(1, 1), "2": set(2, 1)}, "side": [set(3, 1)]}));
    assert_eq!(names(&q), ["main", "side"]);
    assert_eq!(keys(&q, "main"), ["set:1", "set:2"]);
    assert_eq!(keys(&q, "MAIN"), ["set:1", "set:2"]);

    // Removed streams don't come back, unless added again by hand
    q.remove_stream("side");
    q.set_provider_queues(&json!({"main": [set(1, 1)], "side": [set(3, 1)]}));
    assert_eq!(names(&q), ["main"]);
    q.add_stream("side", true);
    assert_eq!(keys(&q, "side"), ["set:3"]);

    q.auto_add = false;
    q.set_provider_queues(&json!({"main": [set(1, 1)], "new": [set(4, 1)]}));
    assert!(q.stream("new").is_none());
}

#[test]
fn editing() {
    let mut q = StreamQueue::default();
    q.set_provider_queues(&json!({"main": [set(1, 1), set(2, 1), set(3, 1)]}));
    q.move_by("main", "set:3", -2);
    assert_eq!(keys(&q, "main"), ["set:3", "set:1", "set:2"]);
    q.remove("main", "set:1");
    assert_eq!(keys(&q, "main"), ["set:3", "set:2"]);

    q.add_startgg_set("main", &json!(9), Some(set(9, 1)), Some(1));
    assert_eq!(keys(&q, "main"), ["set:3", "set:9", "set:2"]);
    let custom = q.add_custom_set("main", "Team A", "Team B", "Exhibition", "").unwrap();
    assert_eq!(keys(&q, "main").last(), Some(&custom));
    assert_eq!(q.queue("main").last().unwrap().set["team"]["2"]["teamName"], "Team B");

    // New start.gg sets go after the ones placed by hand, finished ones leave
    q.set_provider_queues(&json!({"main": [set(2, 1), set(3, 1), set(4, 1)]}));
    assert_eq!(keys(&q, "main"), ["set:3", "set:9", "set:2", &custom, "set:4"]);

    // Added start.gg sets are refreshed and leave once finished
    assert_eq!(q.added_set_ids(), ["9"]);
    q.set_added_set_data(&json!({"9": set(9, 3)}));
    assert!(!keys(&q, "main").contains(&"set:9".into()));

    q.remove("main", &custom);
    q.reset_order("main");
    assert_eq!(keys(&q, "main"), ["set:2", "set:3", "set:4"]);
}

#[test]
fn next_and_finished() {
    let mut q = StreamQueue::default();
    q.set_provider_queues(&json!({"main": [set(1, 1), set(2, 1)]}));
    q.set_scoreboard("main", Some(1));
    assert_eq!(q.stream_of_scoreboard(1).unwrap().name, "main");
    assert_eq!(q.next_entry("main", None).unwrap().key, "set:1");
    assert_eq!(q.next_entry("main", Some(&json!(1))).unwrap().key, "set:2");
    q.add_startgg_set("main", &json!(5), Some(set(5, 1)), None);
    q.set_finished(&json!(5));
    assert!(!keys(&q, "main").contains(&"set:5".into()));
}

#[test]
fn save_and_export() {
    let mut q = StreamQueue::default();
    q.set_provider_queues(&json!({"main": [set(1, 1), set(2, 1)]}));
    q.add_stream("offline", true);
    q.add_custom_set("offline", "A", "B", "", "");
    q.move_by("main", "set:2", -1);
    q.after_set = AFTER_SET_LOAD_NEXT.into();

    let mut copy = StreamQueue::from_json(&q.to_json());
    copy.set_provider_queues(&json!({"main": [set(1, 1), set(2, 1)]}));
    assert_eq!(keys(&copy, "main"), ["set:2", "set:1"]);
    assert_eq!(copy.after_set, AFTER_SET_LOAD_NEXT);
    assert_eq!(copy.queue("offline").len(), 1);

    let exported = copy.export(&[("main".into(), json!(2))], &Durations::new(), now());
    let main = exported["byName"]["main"].as_array().unwrap();
    assert_eq!((main[0]["position"].clone(), main[1]["position"].clone()), (json!(1), json!(2)));
    assert!(main[0]["onStream"] == true && main[1]["onStream"] == false);
    assert_eq!(exported["streams"][1]["manual"], true);
}

#[test]
fn set_durations() {
    let sets = [
        json!({"startedAt": 0, "completedAt": 10 * MIN, "totalGames": 3}),
        json!({"startedAt": 0, "completedAt": 12 * MIN, "totalGames": 3}),
        json!({"startedAt": 0, "completedAt": 14 * MIN, "totalGames": 3}),
        json!({"startedAt": 0, "completedAt": 30 * MIN, "totalGames": 5}),
        // Left out: a DQ, a set with no start, one reported hours later
        json!({"startedAt": 0, "completedAt": 5 * MIN, "totalGames": 3, "dq": true}),
        json!({"startedAt": null, "completedAt": 5 * MIN, "totalGames": 3}),
        json!({"startedAt": 0, "completedAt": 600 * MIN, "totalGames": 3}),
    ];
    let d = durations(&sets);
    assert_eq!(d[&None], [10 * MIN, 12 * MIN, 14 * MIN, 30 * MIN]);
    assert_eq!(set_seconds(&d, Some(3)), Some(12 * MIN));
    // Not enough best of 5s yet: every set's
    assert_eq!(set_seconds(&d, Some(5)), Some(13 * MIN));
    assert_eq!(set_seconds(&d, None), Some(13 * MIN));
    assert_eq!(set_seconds(&Durations::new(), Some(3)), None);
}

#[test]
fn estimate() {
    let d = Durations::from([
        (None, vec![10 * MIN; 3]),
        (Some(3), vec![10 * MIN; 3]),
        (Some(5), vec![20 * MIN; 3]),
    ]);
    let now = 100000;
    let sets = [
        // Started 4 minutes ago: 6 minutes left
        json!({"state": 2, "best_of": 3, "started_at": now - 4 * MIN}),
        json!({"state": 1, "best_of": 3}),
        json!({"state": 3, "best_of": 3}),
        json!({"state": 1, "best_of": 5}),
        json!({"state": 1, "best_of": 3}),
    ];
    let r = estimate_starts(&sets, &d, now as f64);
    assert_eq!(r[0], (Some(now - 4 * MIN), Some(0)));
    assert_eq!(r[1], (Some(now + 6 * MIN), Some(6)));
    assert_eq!(r[2], (None, None), "finished sets take no time");
    assert_eq!(r[3], (Some(now + 16 * MIN), Some(16)));
    assert_eq!(r[4], (Some(now + 36 * MIN), Some(36)));
    assert_eq!(estimate_starts(&sets[1..2], &Durations::new(), now as f64), [(None, None)]);

    let mut q = StreamQueue::default();
    q.set_provider_queues(&json!({"main": [{"id": 1, "state": 1, "best_of": 3}, {"id": 2, "state": 1, "best_of": 3}]}));
    let d = Durations::from([(None, vec![10 * MIN; 3])]);
    let exported = q.export(&[("main".into(), json!(1))], &d, 1000.);
    let main = &exported["byName"]["main"];
    // The set on the stream's scoreboard is being played
    assert_eq!((main[0]["eta_minutes"].clone(), main[0]["state"].clone()), (json!(0), json!(1)));
    assert_eq!(
        (main[1]["eta_minutes"].clone(), exported["average_set_minutes"].clone()),
        (json!(10), json!(10))
    );
    assert!(q.export(&[], &Durations::new(), 1000.)["byName"]["main"][1]["eta"].is_null());
}

#[test]
fn start_estimates_read_as_text() {
    use lightspeed_logic::queue::eta_text;
    assert_eq!(eta_text(None, None), "");
    assert_eq!(eta_text(Some(1_700_000_000), Some(0)), "Now");
    let text = eta_text(Some(1_700_000_000), Some(12));
    // The clock time is the machine's local one
    assert!(
        text.starts_with("~12 min (") && text.ends_with(')') && text.len() == "~12 min (00:00)".len(),
        "{text}"
    );
}
