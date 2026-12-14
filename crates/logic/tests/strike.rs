use lightspeed_logic::strike::{Picks, Ruleset, StageStrike};
use lightspeed_logic::{MemStore, Store};
use serde_json::{Value, json};
use std::sync::Arc;

fn strings(v: &[&str]) -> Vec<String> {
    v.iter().map(|s| s.to_string()).collect()
}

fn logic(f: impl FnOnce(&mut Ruleset)) -> (StageStrike, Arc<MemStore>) {
    let store = Arc::new(MemStore::default());
    let mut ruleset = Ruleset {
        neutral: strings(&["bf", "fd", "sv", "ps2", "tc"]),
        strike_order: vec![1, 2, 1],
        ..Default::default()
    };
    f(&mut ruleset);
    let mut l = StageStrike::new(1, store.clone());
    l.set_ruleset(ruleset);
    (l, store)
}

fn strike_game1(l: &mut StageStrike, strikes: &[&[&str]]) {
    l.rps_result(0);
    for step in strikes {
        step.iter().for_each(|s| l.stage_clicked(s));
        l.confirm_clicked(false);
    }
}

const STRIKES: &[&[&str]] = &[&["bf"], &["fd", "sv"], &["ps2"]];

fn some(v: &[&str]) -> Vec<Option<String>> {
    v.iter().map(|s| Some(s.to_string())).collect()
}

fn report(l: &StageStrike) -> Vec<(usize, String)> {
    l.report_stages()
}

#[test]
fn game1_leaves_one_stage() {
    let (mut l, store) = logic(|_| {});
    strike_game1(&mut l, STRIKES);
    let s = l.current();
    assert_eq!(s.selected.as_deref(), Some("tc"));
    assert!(s.picked.is_empty());
    assert_eq!(s.striked_by, [strings(&["bf", "ps2"]), strings(&["fd", "sv"])]);
    assert_eq!(store.get("score.1.stage_strike").unwrap()["selectedStage"], "tc");

    // Clicks once the stage is decided change nothing
    let before = l.history_len();
    l.stage_clicked("bf");
    l.confirm_clicked(false);
    assert_eq!(l.current().selected.as_deref(), Some("tc"));
    assert_eq!(l.history_len(), before);
}

#[test]
fn game_report_stages() {
    let (mut l, _) = logic(|r| {
        r.counterpick = strings(&["kalos"]);
        r.ban_count = 2;
        r.use_dsr = true;
    });
    strike_game1(&mut l, STRIKES);
    l.match_winner(0);
    assert_eq!(l.current().picked, some(&["tc"]));
    l.stage_clicked("bf");
    l.stage_clicked("fd");
    l.confirm_clicked(false);
    l.stage_clicked("tc");
    assert_eq!(l.current().selected, None);
    l.stage_clicked("kalos");
    assert_eq!(l.current().selected.as_deref(), Some("kalos"));
    l.match_winner(1);
    assert_eq!(l.current().picked, some(&["tc", "kalos"]));
    assert_eq!(report(&l), vec![(0, "tc".into()), (1, "kalos".into())]);
}

#[test]
fn gentlemans() {
    let (mut l, _) = logic(|_| {});
    l.rps_result(0);
    l.set_gentlemans(true);
    l.stage_clicked("fd");
    l.match_winner(0);
    l.set_gentlemans(true);
    l.stage_clicked("sv");
    l.match_winner(1);
    assert_eq!(l.current().picked, some(&["fd", "sv"]));
    assert_eq!(report(&l), vec![(0, "fd".into()), (1, "sv".into())]);

    // After strikes, the unplayed stage isn't kept
    let (mut l, _) = logic(|r| r.use_dsr = true);
    strike_game1(&mut l, STRIKES);
    l.set_gentlemans(true);
    l.stage_clicked("bf");
    l.match_winner(0);
    assert_eq!(l.current().picked, some(&["bf"]));
    assert!(!l.is_banned("tc"));
}

#[test]
fn strikes_and_rps() {
    let (mut l, _) = logic(|_| {});
    l.stage_clicked("bf");
    l.confirm_clicked(false);
    assert_eq!(l.current().striked, vec![Vec::<String>::new()]);
    assert_eq!(l.current().step, 0);

    l.rps_result(0);
    l.stage_clicked("bf");
    assert_eq!(l.current().striked[0], strings(&["bf"]));
    l.rps_result(1);
    assert_eq!(l.current().player, 0);
    assert_eq!(l.current().striked_by, [strings(&["bf"]), vec![]]);
    l.stage_clicked("bf");
    assert!(l.current().striked[0].is_empty());
    assert_eq!(l.current().striked_by, [Vec::<String>::new(), vec![]]);

    // Undo / redo
    l.undo();
    assert_eq!(l.current().striked[0], strings(&["bf"]));
    assert!(l.can_redo(None) && !l.can_redo(Some(1)));
    l.redo();
    assert!(l.current().striked[0].is_empty());
}

#[test]
fn too_few_strikes_lets_next_player_pick() {
    let (mut l, _) = logic(|r| r.strike_order = vec![1, 1]);
    strike_game1(&mut l, &[&["bf"], &["fd"]]);
    assert_eq!(l.current().selected, None);
    assert!(l.is_picking());
    l.stage_clicked("bf");
    l.stage_clicked("kalos");
    assert_eq!(l.current().selected, None);
    l.stage_clicked("ps2");
    assert_eq!(l.current().selected.as_deref(), Some("ps2"));
}

#[test]
fn no_bans_skips_to_pick() {
    let (mut l, _) = logic(|_| {});
    strike_game1(&mut l, STRIKES);
    l.match_winner(0);
    assert_eq!((l.current().step, l.current().player), (1, 1));
    l.set_gentlemans(true);
    l.set_gentlemans(false);
    assert_eq!((l.current().step, l.current().player), (1, 1));
}

#[test]
fn winners() {
    let (mut l, _) = logic(|_| {});
    strike_game1(&mut l, STRIKES);
    assert!(!l.report_winner(2, None));
    assert!(!l.report_winner(-1, None));
    assert_eq!(l.current().game, 0);
    assert!(!l.report_winner(0, Some(1)));
    assert_eq!(l.pending, Some((0, 1)));
    assert!(l.report_winner(0, Some(2)));
    assert_eq!(l.current().won, [some(&["tc"]), vec![]]);
}

fn set_score(store: &MemStore, a: i64, b: i64) {
    store.set("score.1.team.1.score", a.into());
    store.set("score.1.team.2.score", b.into());
}

fn pick(team: &str, character: &str) -> Value {
    json!({team: {"1": [[character, 0]]}})
}

#[test]
fn character_select_once_per_score() {
    let (mut l, store) = logic(|_| {});
    set_score(&store, 0, 0);
    let (p1, p2) = (pick("1", "Mario"), pick("2", "Fox"));
    let both = Picks::from([(1, p1["1"].clone()), (2, p2["2"].clone())]);

    assert_eq!(l.select_characters(&p1, Some(1)), (true, None));
    assert!(l.characters_locked([0, 0], 1) && !l.characters_locked([0, 0], 2));
    assert_eq!(l.select_characters(&p1, Some(1)), (false, None));
    assert_eq!(
        store.get("score.1.stage_strike").unwrap()["characterLock"]["locked"],
        json!({"1": true, "2": false})
    );
    assert_eq!(l.select_characters(&p2, Some(2)), (true, Some(both.clone())));
    assert_eq!(l.select_characters(&p2, Some(2)), (false, None));

    set_score(&store, 1, 0);
    assert!(!l.characters_locked(l.score(), 1));
    assert_eq!(l.select_characters(&p1, Some(1)), (true, None));

    // A page for both teams locks both
    let (mut l, store) = logic(|_| {});
    set_score(&store, 0, 0);
    let all = json!({"1": p1["1"], "2": p2["2"]});
    assert_eq!(l.select_characters(&all, None), (true, Some(both)));
    assert_eq!(l.select_characters(&all, None), (false, None));
    assert_eq!(l.select_characters(&p1, Some(1)), (false, None));

    // Picks from an earlier score are dropped
    let (mut l, store) = logic(|_| {});
    set_score(&store, 0, 0);
    l.select_characters(&p1, Some(1));
    set_score(&store, 0, 1);
    assert_eq!(l.select_characters(&p2, Some(2)), (true, None));
    assert_eq!(l.character_select.unwrap().teams, [None, Some(p2["2"].clone())]);
}
