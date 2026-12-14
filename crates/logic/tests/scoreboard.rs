mod common;

use lightspeed_logic::scoreboard::Scoreboard;
use serde_json::{Value, json};

fn board() -> (tempfile::TempDir, Scoreboard) {
    let (dir, ctx) = common::ctx();
    (dir, Scoreboard::new(1, ctx, None))
}

fn get(sb: &Scoreboard, key: &str) -> Value {
    sb.ctx.state.get(&sb.key(key)).unwrap_or(Value::Null)
}

#[test]
fn players_and_set_data() {
    let (_dir, mut sb) = board();
    sb.set_characters_per_player(2);
    sb.change_set_data(&json!({
        "overwrite": true, "bestOf": 5, "round_name": "Winners Final", "team1score": 1, "team2score": 2, "team1losers": true,
        "entrants": [[{"gamerTag": "Pat", "prefix": "LS", "mains": {"ssbu": [["Mario", 3]]}}], [{"gamerTag": "Sam"}]]
    }));
    assert_eq!(get(&sb, "team.1.player.1.mergedName"), "LS | Pat [L]");
    assert_eq!(get(&sb, "team.1.mergedTeamName"), "LS | Pat [L]");
    assert_eq!(get(&sb, "team.1.player.1.character.1.en_name"), "Mario");
    assert_eq!(get(&sb, "team.1.player.1.character.1.skin"), 3);
    assert_eq!(get(&sb, "team.1.player.1.character.2.name"), "");
    assert_eq!(get(&sb, "match"), "Winners Final");
    assert_eq!((get(&sb, "best_of_text"), get(&sb, "first_to")), (json!("Best of 5"), json!(3)));
    assert_eq!((get(&sb, "team.1.score"), get(&sb, "team.2.score")), (json!(1), json!(2)));

    // Swapping moves players, names and scores, not colors; set data then follows the teams
    sb.edit_team(0, |t| t.color = "#ff0000".into());
    sb.swap_teams();
    assert_eq!(get(&sb, "team.1.player.1.name"), "Sam");
    assert_eq!(get(&sb, "team.2.mergedTeamName"), "LS | Pat [L]");
    assert_eq!((get(&sb, "team.1.score"), get(&sb, "team.1.color")), (json!(2), json!("#ff0000")));
    sb.change_set_data(&json!({"team1score": 3}));
    assert_eq!(get(&sb, "team.2.score"), 3);
    sb.change_set_data(&json!({"team1score": 0, "as_displayed": true}));
    assert_eq!(get(&sb, "team.1.score"), 0);

    // Mains already in a slot keep it, a set's character goes first
    sb.apply_mains(1, 0, &json!(["Fox", 1]));
    assert_eq!(get(&sb, "team.2.player.1.character.1.en_name"), "Fox");
    assert_eq!(get(&sb, "team.2.player.1.character.2.en_name"), "Mario");

    sb.save_player(1, 0);
    assert_eq!(
        sb.ctx.db.get("LS Pat").unwrap()["mains"],
        json!({"ssbu": [["Fox", 1, ""], ["Mario", 3, ""]]})
    );
    sb.clear_all(false);
    assert_eq!(get(&sb, "team.2.player.1.name"), "");
    assert_eq!(get(&sb, "team.2.losers"), false);
}
