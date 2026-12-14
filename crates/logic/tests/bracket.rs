//! HyperDrive's test_bracket_model.py.
use lightspeed_logic::bracket::*;
use serde_json::{Value, json};
use std::collections::HashSet;

fn make(kind: &str, seeds: Vec<i64>) -> Bracket {
    generate(kind, seeds, true, false, 0, vec![], None)
}

fn seeds(n: i64) -> Vec<i64> {
    (1..=n).collect()
}

/// Plays every match in play order, the better player (lower id by default) winning 2-0.
fn play(b: &mut Bracket, better: fn(i64, i64) -> bool) {
    for _ in 0..=b.matches.len() {
        let next = b.order.iter().find(|id| {
            let m = b.m(id);
            !(m.finished || m.is_bye || m.not_needed || m.players[0] <= 0 || m.players[1] <= 0)
        });
        let Some(id) = next.cloned() else { return };
        let [p1, p2] = b.m(&id).players;
        let m = b.matches.get_mut(&id).unwrap();
        m.score = if better(p1, p2) { [2, 0] } else { [0, 2] };
        m.finished = true;
        b.resolve(false);
    }
}

fn lower(a: i64, b: i64) -> bool {
    a < b
}

fn visible(b: &Bracket, side: &str) -> Vec<usize> {
    b.columns(side, false).iter().map(Vec::len).collect()
}

fn sorted(mut v: Vec<i64>) -> Vec<i64> {
    v.sort();
    v
}

fn find(b: &Bracket, f: impl Fn(&Match) -> bool) -> String {
    b.matches.values().find(|m| f(m)).unwrap().id.clone()
}

#[test]
fn single_elimination_sizes() {
    for n in 2..40 {
        let mut b = make(SINGLE, seeds(n));
        assert_eq!(b.matches.values().filter(|m| !m.is_bye).count() as i64, n - 1, "{n}");
        play(&mut b, lower);
        let results = b.results();
        assert_eq!(results[0], 1, "{n}");
        assert_eq!(sorted(results), seeds(n), "{n}");
        assert!(b.columns(WINNERS, false).iter().flatten().all(|m| !m.is_bye));
    }
}

#[test]
fn double_elimination_sizes() {
    for n in 2..40 {
        let mut b = make(DOUBLE, seeds(n));
        assert_eq!(b.matches.values().filter(|m| !m.is_bye).count() as i64, 2 * (n - 1) + 1, "{n}");
        play(&mut b, lower);
        let results = b.results();
        assert_eq!(results[..2], [1, 2], "{n}");
        assert_eq!(sorted(results), seeds(n), "{n}");
        assert!(b.matches.values().find(|m| m.is_reset).unwrap().not_needed);
    }
}

#[test]
fn double_elimination_no_early_rematches() {
    for n in [8, 16, 32, 64] {
        let mut b = make(DOUBLE, seeds(n));
        play(&mut b, lower);
        let losers_rounds = b.columns(LOSERS, false).len() as i64;
        let mut seen = HashSet::new();
        for id in &b.order {
            let m = b.m(id);
            if m.is_bye || m.players.iter().any(|p| *p <= 0) {
                continue;
            }
            let pair = (m.players[0].min(m.players[1]), m.players[0].max(m.players[1]));
            assert!(
                !(seen.contains(&pair) && m.side == LOSERS && m.column < losers_rounds - 1),
                "{n}: rematch {pair:?} in losers round {}",
                m.column
            );
            seen.insert(pair);
        }
    }
}

#[test]
fn grand_final_reset() {
    let mut b = make(DOUBLE, seeds(4));
    play(&mut b, lower);
    let (gf, reset) = (find(&b, |m| m.is_grand_final), find(&b, |m| m.is_reset));
    assert_eq!(b.m(&gf).players, [1, 2]);
    b.matches.get_mut(&gf).unwrap().score = [1, 3];
    b.resolve(false);
    assert!(!b.m(&reset).not_needed && b.m(&reset).players == [1, 2]);
    let r = b.matches.get_mut(&reset).unwrap();
    (r.score, r.finished) = ([3, 2], true);
    b.resolve(false);
    assert_eq!((b.results()[..2].to_vec(), b.champion()), (vec![1, 2], 1));

    let mut b = generate(DOUBLE, seeds(4), false, false, 0, vec![], None);
    assert!(!b.matches.values().any(|m| m.is_reset));
    play(&mut b, |a, b| a > b);
    assert_eq!(b.results()[..2], [4, 3]);
}

#[test]
fn placements() {
    let places = |b: &Bracket, byes: bool| {
        let mut p: Vec<i64> = b
            .matches
            .values()
            .filter(|m| byes || !m.is_bye)
            .filter_map(|m| m.loser_placement)
            .collect();
        p.sort();
        p.dedup();
        p
    };
    assert_eq!(places(&make(DOUBLE, seeds(16)), true), [2, 3, 4, 5, 7, 9, 13]);
    let mut b = generate(SINGLE, seeds(8), true, true, 0, vec![], None);
    let third = find(&b, |m| m.side == THIRD_PLACE);
    play(&mut b, lower);
    assert_eq!(sorted(b.m(&third).players.to_vec()), [3, 4]);
    assert_eq!(b.results(), seeds(8));
    assert_eq!(places(&make(DOUBLE, seeds(6)), false), [2, 3, 4, 5]);
}

#[test]
fn top_n() {
    let b = make(DOUBLE, seeds(32));
    assert_eq!(b.matches.values().filter(|m| b.in_top_n(m, Some(8)) && !m.is_bye).count(), 11);
}

#[test]
fn progressions_out() {
    let mut b = generate(DOUBLE, seeds(16), true, false, 4, vec![], None);
    assert!(!b.matches.values().any(|m| m.side == GRAND_FINAL));
    play(&mut b, lower);
    assert_eq!(sorted(b.results()), [1, 2, 3, 4]);
    let mut b = generate(SINGLE, seeds(16), true, false, 4, vec![], None);
    play(&mut b, lower);
    assert_eq!(sorted(b.results()), [1, 2, 3, 4]);
}

#[test]
fn losers_seeds() {
    let mut b = generate(DOUBLE, seeds(4), true, false, 0, vec![5, 6, 7, 8], None);
    assert_eq!(visible(&b, WINNERS), [2, 1]);
    assert_eq!(visible(&b, LOSERS), [2, 2, 1, 1]);
    assert_eq!(
        sorted(b.columns(LOSERS, false)[0].iter().flat_map(|m| m.players).collect()),
        [5, 6, 7, 8]
    );
    play(&mut b, lower);
    assert_eq!(b.results()[..2], [1, 2]);
    assert_eq!(sorted(b.results()), seeds(8));
}

#[test]
fn round_names() {
    let mut b = make(DOUBLE, seeds(8));
    let names = |b: &Bracket, side: &str, hidden: bool| {
        b.columns(side, hidden)
            .iter()
            .map(|c| b.round_name(side, c[0].column))
            .collect::<Vec<_>>()
    };
    assert_eq!(
        names(&b, WINNERS, false),
        ["Winners Quarter-Final", "Winners Semi-Final", "Winners Final"]
    );
    assert_eq!(
        names(&b, LOSERS, false)[names(&b, LOSERS, false).len() - 3..],
        ["Losers Quarter-Final", "Losers Semi-Final", "Losers Final"]
    );
    assert_eq!(names(&b, GRAND_FINAL, true), ["Grand Final", "Grand Final Reset"]);
    b.round_names.insert(Bracket::round_key(WINNERS, 1), "Top 8".into());
    assert_eq!(b.round_name(WINNERS, 1), "Top 8");
    let b = make(DOUBLE, seeds(5));
    assert!(["Losers Round 1", "Losers Quarter-Final"].contains(&names(&b, LOSERS, false)[0].as_str()));
}

#[test]
fn editing() {
    let mut b = make(SINGLE, seeds(4));
    let first: Vec<String> = b.columns(WINNERS, false)[0].iter().map(|m| m.id.clone()).collect();
    let (a, c) = (&first[0], &first[1]);
    assert!(b.m(a).players == [1, 4] && b.m(c).players == [2, 3]);
    b.set_winner(a, Some(1));
    let last = b.columns(WINNERS, false)[1][0].id.clone();
    assert_eq!(b.m(&last).players[0], 4);
    b.swap_slots(a, 0, c, 0);
    assert!(b.m(a).players == [2, 4] && b.m(c).players == [1, 3] && b.has_overrides());
    b.clear_overrides();
    assert_eq!(b.m(a).players, [1, 4]);
    b.set_slot_player(&last, 1, Some(3));
    assert_eq!(b.m(&last).players, [4, 3]);
    b.set_score(c, 0, -1);
    b.set_finished(c, true);
    assert_eq!(b.m(c).winner_slot, Some(1));
    b.clear_result(a);
    assert!(b.m(a).winner_slot.is_none() && b.m(&last).players[0] == PENDING);
}

#[test]
fn save_and_load() {
    let mut b = make(DOUBLE, seeds(10));
    play(&mut b, lower);
    b.round_names.insert("winners:1".into(), "Pools".into());
    let copy = Bracket::from_json(&b.to_json()).unwrap();
    assert_eq!(copy.results(), b.results());
    assert_eq!(copy.round_names, b.round_names);
    let ids = |b: &Bracket| b.order.iter().map(|id| b.m(id).identifier.clone()).collect::<Vec<_>>();
    assert_eq!(ids(&copy), ids(&b));
}

fn seed(p: i64) -> Value {
    json!({"prereqType": "seed", "prereqId": format!("seed{p}"), "player": p})
}
fn winner(id: &str) -> Value {
    json!({"prereqType": "set", "prereqId": id, "placement": 1})
}
fn loser(id: &str) -> Value {
    json!({"prereqType": "set", "prereqId": id, "placement": 2})
}
fn set(id: &str, round: i64, ident: &str, slots: Vec<Value>, score: [Value; 2], finished: bool, name: Value) -> Value {
    json!({"id": id, "round": round, "identifier": ident, "name": name, "slots": slots, "score": score, "finished": finished, "winnerSlot": null})
}
const N: [Value; 2] = [Value::Null, Value::Null];

fn double4(a1: Value, a2: Value) -> Vec<Value> {
    let s = |a: i64, b: i64| [json!(a), json!(b)];
    vec![
        set("90", 1, "B", vec![seed(2), seed(3)], s(0, 2), true, "Winners Semi-Final".into()),
        set("95", 1, "A", vec![a1, a2], s(2, 0), true, "Winners Semi-Final".into()),
        set(
            "80",
            2,
            "C",
            vec![winner("95"), winner("90")],
            s(2, 1),
            true,
            "Winners Final".into(),
        ),
        set(
            "70",
            -1,
            "D",
            vec![loser("95"), loser("90")],
            s(0, 2),
            true,
            "Losers Semi-Final".into(),
        ),
        set("60", -2, "E", vec![loser("80"), winner("70")], s(0, 2), true, "Losers Final".into()),
        set("50", 3, "F", vec![winner("80"), winner("60")], N, false, "Grand Final".into()),
        set("51", 3, "G", vec![winner("50"), loser("50")], N, false, "Grand Final Reset".into()),
    ]
}

fn by_provider(b: &Bracket, id: &str) -> String {
    find(b, |m| m.provider_id.as_deref() == Some(id))
}

fn players(b: &Bracket, id: &str) -> [i64; 2] {
    b.m(&by_provider(b, id)).players
}

#[test]
fn provider_double_elimination() {
    let mut b = from_provider_sets(DOUBLE, &double4(seed(1), seed(4)), 4, &[], 0).unwrap();
    assert!(b.from_provider);
    assert_eq!((visible(&b, WINNERS), visible(&b, LOSERS)), (vec![2, 1], vec![1, 1]));
    assert_eq!(
        b.columns(WINNERS, false)[0].iter().map(|m| m.players).collect::<Vec<_>>(),
        [[1, 4], [2, 3]]
    );
    assert_eq!((players(&b, "80"), players(&b, "70"), players(&b, "60")), ([1, 3], [4, 2], [3, 2]));
    let (gf, reset) = (by_provider(&b, "50"), by_provider(&b, "51"));
    assert!(b.m(&gf).is_grand_final && b.m(&reset).is_reset);
    assert_eq!(b.m(&gf).players, [1, 2]);
    assert_eq!(b.m(&gf).next_win.as_ref().unwrap().0, reset);
    assert_eq!(b.round_name(GRAND_FINAL, b.m(&gf).column), "Grand Final");
    assert_eq!(b.round_name(LOSERS, 2), "Losers Final");
    let m = b.matches.get_mut(&gf).unwrap();
    (m.score, m.finished) = ([1, 3], true);
    b.resolve(false);
    assert!(b.m(&reset).players == [1, 2] && !b.m(&reset).not_needed);

    let mut sets = double4(seed(1), seed(4));
    (sets[5]["score"], sets[5]["finished"]) = (json!([1, 3]), json!(true));
    (sets[6]["score"], sets[6]["finished"]) = (json!([3, 0]), json!(true));
    assert!(apply_provider_update(&mut b, &sets));
    assert_eq!(b.results()[..2], [1, 2]);
    assert!(!apply_provider_update(&mut b, &[json!({"id": "new", "score": [0, 0]})]));
    assert!(apply_provider_update(&mut b, &double4(seed(1), seed(4))));
    assert!(!apply_provider_update(&mut b, &double4(seed(1), seed(3))));
}

#[test]
fn provider_byes_and_missing_sets() {
    let b = from_provider_sets(DOUBLE, &double4(seed(1), json!({"prereqType": "bye"})), 3, &[], 0).unwrap();
    assert_eq!((players(&b, "95"), players(&b, "70")), ([1, BYE], [BYE, 2]));
    assert_eq!((players(&b, "60"), players(&b, "80")), ([3, 2], [1, 3]));
    let sets = [
        set("1", 1, "A", vec![winner("missing"), seed(1)], N, false, Value::Null),
        set("2", -1, "B", vec![loser("missing"), seed(2)], N, false, Value::Null),
    ];
    let b = from_provider_sets(DOUBLE, &sets, 2, &[], 0).unwrap();
    assert_eq!((players(&b, "1"), players(&b, "2")), ([PENDING, 1], [BYE, 2]));
}

#[test]
fn provider_single_elimination_third_place() {
    let mut first = set("1", 1, "A", vec![seed(1), seed(4)], N, true, Value::Null);
    first["winnerSlot"] = 1.into();
    let sets = [
        first,
        set("2", 1, "B", vec![seed(2), seed(3)], [json!(3), json!(1)], true, Value::Null),
        set("3", 2, "D", vec![loser("1"), loser("2")], N, false, "3rd Place Match".into()),
        set("4", 2, "C", vec![winner("1"), winner("2")], N, false, "Final".into()),
    ];
    let b = from_provider_sets(SINGLE, &sets, 4, &[], 0).unwrap();
    assert_eq!(b.m(&by_provider(&b, "3")).side, THIRD_PLACE);
    assert_eq!((players(&b, "4"), players(&b, "3")), ([4, 2], [1, 3]));
}

#[test]
fn provider_invalid() {
    for sets in [
        vec![],
        vec![set("1", 0, "A", vec![seed(1), seed(2)], N, false, Value::Null)],
        vec![
            set("1", 1, "A", vec![winner("2"), seed(1)], N, false, Value::Null),
            set("2", 1, "B", vec![winner("1"), seed(2)], N, false, Value::Null),
        ],
    ] {
        assert!(from_provider_sets(DOUBLE, &sets, 2, &[], 0).is_err(), "{sets:?}");
    }
}

#[test]
fn round_robin() {
    for n in 2..10 {
        let mut b = make(ROUND_ROBIN, seeds(n));
        let pairs: HashSet<[i64; 2]> = b.matches.values().map(|m| sorted(m.players.to_vec()).try_into().unwrap()).collect();
        assert_eq!(
            (pairs.len() as i64, b.matches.len() as i64),
            (n * (n - 1) / 2, n * (n - 1) / 2),
            "{n}"
        );
        play(&mut b, lower);
        assert!(b.pool_finished());
        assert_eq!(b.results(), seeds(n), "{n}");
    }
}

#[test]
fn swiss() {
    let mut b = generate(SWISS, seeds(9), true, false, 0, vec![], Some(4));
    for _ in 0..4 {
        play(&mut b, lower);
        if b.can_pair_next_round() {
            b.pair_next_round();
        }
    }
    assert_eq!(b.pool_rounds().len(), 4);
    let pairs: HashSet<Vec<i64>> = b.matches.values().map(|m| sorted(m.players.to_vec())).collect();
    assert_eq!(pairs.len(), b.matches.len(), "rematch");
    assert!(b.byes.values().all(|b| b.len() == 1));
    assert_eq!(b.results()[0], 1);
    assert!(b.unpair_last_round());
    assert_eq!(b.pool_rounds().len(), 3);
}

#[test]
fn provider_pool() {
    let mut sets = vec![
        set("1", 1, "A", vec![seed(1), seed(2)], [json!(2), json!(0)], true, Value::Null),
        set("2", 1, "B", vec![seed(3), json!({"prereqType": "bye"})], N, false, Value::Null),
        set("3", 2, "C", vec![seed(1), seed(3)], [json!(1), json!(2)], true, Value::Null),
        set(
            "4",
            2,
            "D",
            vec![
                json!({"prereqType": "set", "prereqId": null}),
                json!({"prereqType": "set", "prereqId": null}),
            ],
            N,
            false,
            Value::Null,
        ),
    ];
    let mut b = from_provider_sets(SWISS, &sets, 3, &[json!("e1"), json!("e2"), json!("e3")], 0).unwrap();
    assert_eq!(b.matches.len(), 3);
    assert_eq!(serde_json::to_value(&b.byes).unwrap(), json!({"1": [3]}));
    sets[3] = json!({"id": "4", "score": [0, 0], "slots": [{"entrantId": "e2"}, {"entrantId": "e3"}]});
    assert!(apply_provider_update(&mut b, &sets));
    assert_eq!(players(&b, "4"), [2, 3]);
    let fewer: Vec<Value> = sets[..2].iter().chain(&sets[3..]).cloned().collect();
    assert!(!apply_provider_update(&mut b, &fewer));
}

#[test]
fn linked_phases() {
    let mut t = Tournament::default();
    let mut pools = vec![];
    for (name, players) in [("A", [1, 3, 5, 7]), ("B", [2, 4, 6, 8])] {
        let mut p = Phase::new(&t.new_phase_id(), name, ROUND_ROBIN);
        p.seed_sources = players.iter().map(|p| json!({"type": "player", "player": p})).collect();
        p.generate(players.to_vec());
        pools.push(p.id.clone());
        t.phases.push(p);
    }
    let mut top = Phase::new(&t.new_phase_id(), "Top 4", SINGLE);
    top.seed_sources = snake_seeding(&pools, 2);
    top.generate(t.seed_players(&top));
    let top_id = top.id.clone();
    t.phases.push(top);
    t.resolve();
    let top_seeds = |t: &Tournament| t.phase(&top_id).unwrap().bracket.as_ref().unwrap().seeds.clone();
    assert_eq!(top_seeds(&t), [PENDING; 4]);
    for id in &pools {
        play(t.phase_mut(id).unwrap().bracket.as_mut().unwrap(), lower);
    }
    t.resolve();
    assert_eq!(top_seeds(&t), [1, 2, 4, 3]);
    let b = t.phase_mut(&top_id).unwrap().bracket.as_mut().unwrap();
    play(b, lower);
    assert_eq!(b.results()[..2], [1, 2]);
    assert!(t.depends_on(&top_id, &pools[0]) && !t.depends_on(&pools[0], &top_id));
    let copy = Tournament::from_json(&t.to_json());
    assert_eq!(copy.phase(&top_id).unwrap().bracket.as_ref().unwrap().seeds, [1, 2, 4, 3]);
    t.remove_phase(&pools[0]);
    assert!(t.phase(&top_id).unwrap().seed_sources[0].is_null());
}

#[test]
fn projected() {
    let mut b = make(DOUBLE, seeds(8));
    let first = b
        .order
        .iter()
        .find(|id| sorted(b.m(id).players.to_vec()) == [1, 8])
        .unwrap()
        .clone();
    let slot = b.m(&first).players.iter().position(|p| *p == 8);
    b.set_winner(&first, slot);
    b.resolve(true);
    let last = b.main_final().unwrap().id.clone();
    let gf = b.reset_grand_final(b.m(&last)).unwrap().id.clone();
    assert!(b.m(&gf).projected && b.m(&gf).players == [2, 1] && b.m(&gf).winner == 1);
    assert!(b.m(&last).projected && !b.m(&last).not_needed && b.champion() == 1);
    assert!(!b.m(&first).projected && b.m(&first).winner == 8);
    b.resolve(false);
    assert!(!b.matches.values().any(|m| m.projected));
    assert!(b.champion() == PENDING && b.m(&gf).players == [PENDING, PENDING]);
}
