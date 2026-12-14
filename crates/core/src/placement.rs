//! Placement math for the Upset Factor and the Seed Performance Rating:
//! the "placement rounds" above a seed or placement (in double elimination
//! 1st, 2nd, 3rd, 4th, 5th, 7th, 9th, 13th... are 0, 1, 2, 3, 4, 5, 6, 7...).

pub const SINGLE_ELIMINATION: &str = "SINGLE_ELIMINATION";
pub const DOUBLE_ELIMINATION: &str = "DOUBLE_ELIMINATION";

/// Placement rounds above seed or placement `x` (0 for other bracket types).
pub fn placement_rounds(bracket_type: &str, x: i64) -> i64 {
    if x <= 1 {
        return 0;
    }
    let single = ((x - 1) as f64).log2().floor() as i64;
    let double = (2.0 * x as f64 / 3.0).log2().ceil() as i64;
    match bracket_type {
        DOUBLE_ELIMINATION => single + double,
        SINGLE_ELIMINATION => single,
        _ => 0,
    }
}

/// The type to rate an event's placements with, from its phases' types.
pub fn event_bracket_type<'a>(phase_types: impl IntoIterator<Item = &'a str>) -> &'static str {
    let types: Vec<&str> = phase_types.into_iter().collect();
    if !types.contains(&DOUBLE_ELIMINATION) && types.contains(&SINGLE_ELIMINATION) {
        SINGLE_ELIMINATION
    } else {
        DOUBLE_ELIMINATION
    }
}

fn rated(bracket_type: &str) -> &str {
    if bracket_type == SINGLE_ELIMINATION {
        SINGLE_ELIMINATION
    } else {
        DOUBLE_ELIMINATION
    }
}

/// Rounds better (positive) or worse than their seed a player placed.
pub fn seed_performance(bracket_type: &str, seed: i64, placement: i64) -> Option<i64> {
    (seed >= 1 && placement >= 1).then(|| placement_rounds(rated(bracket_type), seed) - placement_rounds(rated(bracket_type), placement))
}

/// Rounds the winner was expected to finish below the loser (0 if the better seed won).
pub fn upset_factor(bracket_type: &str, winner_seed: Option<i64>, loser_seed: Option<i64>) -> i64 {
    match (winner_seed, loser_seed) {
        (Some(w), Some(l)) if w > 0 && l > 0 && w > l => {
            (placement_rounds(rated(bracket_type), w) - placement_rounds(rated(bracket_type), l)).max(0)
        }
        _ => 0,
    }
}

#[test]
fn rounds() {
    let de: Vec<i64> = [1, 2, 3, 4, 5, 7, 9, 13]
        .iter()
        .map(|x| placement_rounds(DOUBLE_ELIMINATION, *x))
        .collect();
    assert_eq!(de, [0, 1, 2, 3, 4, 5, 6, 7]);
    assert_eq!(upset_factor("ROUND_ROBIN", Some(9), Some(1)), 6);
    assert_eq!(seed_performance(SINGLE_ELIMINATION, 1, 5), Some(-2));
    assert_eq!(event_bracket_type(["SINGLE_ELIMINATION", "ROUND_ROBIN"]), SINGLE_ELIMINATION);
}
