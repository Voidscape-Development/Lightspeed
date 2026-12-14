mod common;

use lightspeed_logic::battle::{Mode, TeamBattle};
use serde_json::{Value, json};

fn get(b: &TeamBattle, key: &str) -> Value {
    b.ctx.state.get(&format!("team_battle.{key}")).unwrap_or(Value::Null)
}

fn stocks(b: &TeamBattle, t: usize) -> Vec<i64> {
    b.teams[t].players.iter().map(|p| p.spinner).collect()
}

fn dead(b: &TeamBattle, t: usize) -> Vec<bool> {
    b.teams[t].players.iter().map(|p| p.dead).collect()
}

fn active(b: &TeamBattle, t: usize) -> Vec<bool> {
    b.teams[t].players.iter().map(|p| p.active).collect()
}

fn status(b: &TeamBattle, t: usize) -> Vec<Value> {
    (1..=b.teams[t].players.len())
        .map(|i| get(b, &format!("team.{}.player.{i}.status", t + 1)))
        .collect()
}

fn order(b: &TeamBattle, t: usize) -> Vec<Value> {
    (1..=b.teams[t].players.len())
        .map(|i| get(b, &format!("team.{}.player.{i}.play_order", t + 1)))
        .collect()
}

/// The other team scores until the team's active player is out.
fn kill(b: &mut TeamBattle, t: usize) {
    (0..3).for_each(|_| b.team_scored(1 - t));
}

#[test]
fn team_battle() {
    let (dir, ctx) = common::ctx();
    ctx.settings.set("team_battle.first_player_starts", true.into());
    let mut b = TeamBattle::new(ctx);
    let (f, t) = (false, true);

    // Stock Pool
    assert!(b.mode == Mode::StockPool && b.value == 3);
    b.set_players(3);
    assert_eq!((stocks(&b, 0), stocks(&b, 1)), (vec![3; 3], vec![3; 3]));
    assert!(
        !active(&b, 0).contains(&t) && !active(&b, 1).contains(&t),
        "nobody plays until the team picks"
    );
    assert_eq!((get(&b, "limited"), get(&b, "plays")), (json!(false), json!(3)));
    b.set_active_player(0, 0);
    b.set_active_player(1, 0);
    assert_eq!(active(&b, 0), [t, f, f]);
    assert_eq!(get(&b, "team.1.active_player"), 1);
    assert_eq!((get(&b, "team1_spinner-total"), get(&b, "battle_value")), (json!(9), json!(3)));

    (0..3).for_each(|_| b.team_scored(0));
    assert_eq!(
        (stocks(&b, 1), dead(&b, 1), active(&b, 1)),
        (vec![0, 3, 3], vec![t, f, f], vec![f, t, f])
    );
    b.undo_team_scored(0);
    assert_eq!(
        (stocks(&b, 1), dead(&b, 1), active(&b, 1)),
        (vec![1, 3, 3], vec![f; 3], vec![t, f, f]),
        "undo brings them back"
    );
    b.team_scored(0);
    b.team_scored(0);
    b.undo_team_scored(0);
    assert_eq!(stocks(&b, 1), [0, 3, 3], "undo after the next player lost a stock is theirs");

    assert!(b.next_active(1));
    assert_eq!(active(&b, 1), [f, f, t]);
    b.next_active(1);
    assert_eq!(active(&b, 1), [f, t, f], "wraps around past eliminated players");
    b.set_active_player(0, 2);
    assert_eq!(active(&b, 0), [f, f, t]);
    b.set_active_player(0, 0);
    b.move_player((0, 0), 1);
    assert_eq!(
        (active(&b, 0), b.teams[0].active),
        (vec![f, t, f], Some(1)),
        "the active player moves"
    );

    b.auto_advance = false;
    (0..3).for_each(|_| b.team_scored(0));
    assert!(dead(&b, 1)[1] && active(&b, 1) == [f, t, f], "auto advance can be turned off");
    b.auto_advance = true;
    b.reset_all_stocks();
    assert_eq!((stocks(&b, 1), dead(&b, 1)), (vec![3; 3], vec![f; 3]));
    b.clear_player((0, 0));
    assert!(stocks(&b, 0)[0] == 3 && !dead(&b, 0)[0]);

    // First To
    b.switch_mode(Mode::FirstTo, false);
    assert_eq!((b.value, get(&b, "battle_value")), (2, json!(2)));
    assert_eq!((stocks(&b, 0), dead(&b, 1)), (vec![0; 3], vec![f; 3]));
    b.reset_everything();
    assert!(!active(&b, 0).contains(&t), "nobody plays after reset everything");
    b.set_active_player(0, 0);
    b.set_active_player(1, 0);
    b.auto_advance = false;
    b.team_scored(0);
    b.team_scored(0);
    assert_eq!(
        (stocks(&b, 0)[0], dead(&b, 1)),
        (2, vec![t, f, f]),
        "reaching First To eliminates the opponent"
    );
    b.undo_team_scored(0);
    assert_eq!(dead(&b, 1), [f; 3]);
    b.team_scored(0);
    b.next_active(1);
    assert_eq!(stocks(&b, 0)[0], 0, "the winner starts over against the next opponent");
    b.auto_advance = true;
    b.team_scored(0);
    b.team_scored(0);
    assert_eq!((active(&b, 1), stocks(&b, 0)[0]), (vec![f, f, t], 0), "auto advance in First To");
    b.set_players(2);
    assert!(get(&b, "team.1.player").get("3").is_none(), "removed players' data");

    // Limited plays
    b.switch_mode(Mode::StockPool, false);
    b.set_players(7);
    assert_eq!(get(&b, "plays"), 7);
    b.switch_mode(Mode::StockPool, true);
    assert_eq!(
        (b.plays(), get(&b, "battle_mode"), get(&b, "limited")),
        (6, json!("STOCK_POOL"), json!(true))
    );
    b.set_plays(4);
    assert_eq!(get(&b, "plays"), 4);
    b.reset_everything();
    let on_deck = |n| vec![json!("on_deck"); n];
    assert_eq!(status(&b, 1), [vec![json!("playing")], on_deck(6)].concat());
    assert_eq!(
        (get(&b, "team2_spinner-total"), get(&b, "team.2.plays_left")),
        (json!(12), json!(4))
    );
    assert_eq!(order(&b, 1), [vec![json!(1)], vec![Value::Null; 6]].concat());

    kill(&mut b, 1);
    assert!(dead(&b, 1)[0] && active(&b, 1)[0], "the team picks who's next");
    assert_eq!(status(&b, 1)[..2], [json!("out"), json!("on_deck")]);
    assert_eq!(get(&b, "team2_spinner-total"), 9);
    b.next_active(1);
    assert!(active(&b, 1)[1]);
    b.undo_team_scored(0);
    assert!(
        active(&b, 1)[0] && !dead(&b, 1)[0] && stocks(&b, 1)[0] == 1,
        "undo brings back the player"
    );
    assert_eq!(order(&b, 1)[1], Value::Null, "an undone pick goes back on deck");

    b.team_scored(0);
    b.set_active_player(1, 4);
    assert_eq!(order(&b, 1)[4], 2);
    b.team_scored(0);
    assert_eq!(stocks(&b, 1)[4], 2);
    for pick in [5, 6] {
        kill(&mut b, 1);
        b.set_active_player(1, pick);
    }
    kill(&mut b, 1);
    assert!(b.team_is_out(1));
    let st = |s: &[&str]| s.iter().map(|s| json!(s)).collect::<Vec<_>>();
    assert_eq!(status(&b, 1), st(&["out", "unused", "unused", "unused", "out", "out", "out"]));
    assert_eq!(get(&b, "team2_spinner-total"), 0);
    assert!(!b.next_active(1));

    b.switch_mode(Mode::StockPool, false);
    assert_eq!(status(&b, 1)[1], "on_deck");
    b.switch_mode(Mode::StockPool, true);
    b.set_plays(7);
    assert_eq!(get(&b, "plays"), 7);
    b.set_players(5);
    assert_eq!(b.plays(), 5);
    b.set_players(6);
    assert_eq!(b.plays(), 5, "plays don't follow the players");
    b.set_plays(3);

    b.first_starts = false;
    b.reset_everything();
    assert!(!active(&b, 1).contains(&t) && get(&b, "team.2.active_player").is_null());
    assert_eq!(status(&b, 1), on_deck(6));
    b.team_scored(0);
    assert_eq!(stocks(&b, 1), [3; 6], "scoring does nothing before the team picks");
    b.set_active_player(1, 2);
    b.team_scored(0);
    assert_eq!((status(&b, 1)[2].clone(), stocks(&b, 1)[2]), (json!("playing"), 2));
    b.first_starts = true;
    b.reset_everything();
    assert!(active(&b, 1)[0]);

    b.switch_mode(Mode::FirstTo, true);
    assert_eq!((b.plays(), b.value), (3, 2));
    b.reset_everything();
    b.team_scored(0);
    b.team_scored(0);
    assert!(dead(&b, 1)[0] && active(&b, 1)[0], "First To: the team picks too");
    b.set_active_player(1, 3);
    assert_eq!(stocks(&b, 0)[0], 0);

    // Team name and logo
    b.edit_team(0, |t| t.name = "No Logo Team".into());
    b.edit_team(1, |t| t.short_name = " NCAT ".into());
    assert_eq!(
        (get(&b, "team.1.sponsor"), get(&b, "team.2.short_name")),
        (json!("No Logo Team"), json!("NCAT"))
    );
    assert!(get(&b, "team.1.logo").is_null());
    let logo = dir.path().join("user_data/team_logo/test battle team.png");
    std::fs::create_dir_all(logo.parent().unwrap()).unwrap();
    std::fs::write(&logo, b"").unwrap();
    b.edit_team(0, |t| t.name = "Test Battle Team".into());
    assert_eq!(get(&b, "team.1.logo"), "./user_data/team_logo/test battle team.png");
    std::fs::remove_file(logo).unwrap();
    b.export_team(0);
    assert!(get(&b, "team.1.logo").is_null());
}
