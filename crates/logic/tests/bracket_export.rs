//! HyperDrive's test_bracket_placement.py, on an exported bracket.
mod common;

use lightspeed_logic::bracket::*;
use lightspeed_logic::bracket_export::*;
use serde_json::{Value, json};
use std::collections::{HashMap, HashSet};

fn f(v: &Value) -> f64 {
    v.as_f64().unwrap()
}

fn exported(kind: &str, n: i64, out: usize) -> Value {
    let (_dir, ctx) = common::ctx();
    ctx.state.set("bracket.rosters.local.slot.1", json!({"name": "Pat"}));
    ctx.state.set(
        "bracket.rosters.local.slot.2",
        json!({"player": {"1": {"name": "A"}, "2": {"name": "B"}}}),
    );
    let mut b = generate(kind, (1..=n).collect(), true, false, out, vec![], None);
    export(
        &mut b,
        "Top 8",
        None,
        &roster_path("local"),
        &HashMap::from([(1, "Pools B".into())]),
        true,
        &ctx.state,
    )
}

#[test]
fn export_data() {
    let e = exported(DOUBLE, 8, 0);
    assert_eq!((e["type"].clone(), e["name"].clone()), (json!(DOUBLE), json!("Top 8")));
    let sides: Vec<&String> = e["sides"].as_object().unwrap().keys().collect();
    assert_eq!(sides, ["winners", "grand_final", "losers"]);
    let first = &e["sets"][e["sides"]["winners"][0]["sets"][0].as_str().unwrap()];
    assert_eq!(
        (first["players"][0]["name"].clone(), first["players"][0]["seed"].clone()),
        (json!("Pat"), json!(1))
    );
    assert_eq!(first["roundName"], "Winners Quarter-Final");
    // Projected: the grand final shows seeds 1 and 2
    let gf = e["sets"].as_object().unwrap().values().find(|s| s["isGrandFinal"] == true).unwrap();
    assert_eq!(gf["players"][1]["name"], "A / B");
    assert!(gf["projected"] == true && gf["players"][0]["projected"] == true);
    assert!(e["results"].as_array().unwrap().is_empty());

    let e = exported(SINGLE, 8, 2);
    let outs: Vec<&Value> = e["sets"]
        .as_object()
        .unwrap()
        .values()
        .filter(|s| s.get("progressesTo").is_some())
        .collect();
    assert_eq!(outs.len(), 2);
    assert!(outs.iter().any(|s| s["progressesTo"] == "Pools B"));
}

#[test]
fn none() {
    assert!(place(&Value::Null).is_null() && place(&json!({})).is_null());
}

#[test]
fn elimination() {
    let bracket = exported(DOUBLE, 12, 0);
    let placed = place(&bracket);
    let sets = bracket["sets"].as_object().unwrap();
    let ids: HashSet<&String> = placed["sets"].as_object().unwrap().keys().collect();
    assert_eq!(
        ids,
        sets.iter().filter(|(_, s)| s["resetNeeded"] != false).map(|(i, _)| i).collect()
    );
    for (i, b) in placed["sets"].as_object().unwrap() {
        assert_eq!((f(&b["w"]), f(&b["h"])), (380., 82.));
        let fed: Vec<f64> = sets
            .iter()
            .filter(|(f, s)| s["nextWin"]["set"] == i.as_str() && s["side"] == sets[i]["side"] && placed["sets"].get(*f).is_some())
            .map(|(f, _)| self::f(&placed["sets"][f]["y"]))
            .collect();
        if fed.len() == 2 {
            assert_eq!(f(&b["y"]), 96f64.max(fed.iter().sum::<f64>() / 2.), "{i}");
        }
    }
    for side in bracket["sides"].as_object().unwrap().values() {
        for column in side.as_array().unwrap() {
            let header = &placed["headers"][column["key"].as_str().unwrap()];
            let first = &placed["sets"][column["sets"][0].as_str().unwrap()];
            if first.is_null() {
                continue; // a reset that isn't needed
            }
            assert!(f(&header["x"]) == f(&first["x"]) && f(&header["y"]) + 56. <= f(&first["y"]) + 1.);
        }
    }
    for b in placed["sets"]
        .as_object()
        .unwrap()
        .values()
        .chain(placed["headers"].as_object().unwrap().values())
    {
        assert!(f(&b["x"]) + f(&b["w"]) <= f(&placed["width"]) && f(&b["y"]) + f(&b["h"]) <= f(&placed["height"]));
    }
    // Lines go from a set's right side to the middle of the next one, straight segments only
    assert!(!placed["lines"].as_array().unwrap().is_empty());
    for line in placed["lines"].as_array().unwrap() {
        let (a, b) = (
            &placed["sets"][line["from"].as_str().unwrap()],
            &placed["sets"][line["to"].as_str().unwrap()],
        );
        let points: Vec<[f64; 2]> = line["points"].as_array().unwrap().iter().map(|p| [f(&p[0]), f(&p[1])]).collect();
        assert_eq!(points[0], [f(&a["x"]) + f(&a["w"]), f(&a["y"]) + f(&a["h"]) / 2.]);
        assert_eq!(*points.last().unwrap(), [f(&b["x"]), f(&b["y"]) + f(&b["h"]) / 2.]);
        assert!(points.windows(2).all(|w| w[0][0] == w[1][0] || w[0][1] == w[1][1]));
    }
}

#[test]
fn arrows() {
    let bracket = exported(SINGLE, 8, 2);
    let placed = place(&bracket);
    let arrows: Vec<&Value> = placed["lines"].as_array().unwrap().iter().filter(|l| l["arrow"] == true).collect();
    assert_eq!(arrows.len(), 2);
    for a in &arrows {
        assert!(a["to"].is_null() && f(&a["points"][1][0]) - f(&a["points"][0][0]) == 45.);
    }
    let labeled = arrows.iter().find(|a| a["label"] == "Pools B").unwrap();
    assert!(f(&placed["width"]) >= f(&labeled["points"][1][0]) + 10. + 7. * 12. + 24. + 40.);
}

#[test]
fn pool() {
    let bracket = json!({
        "type": "ROUND_ROBIN",
        "sides": {"pool": [{"key": "pool:1", "name": "Round 1", "sets": ["a", "b"]}, {"key": "pool:2", "name": "Round 2", "sets": ["c"]}]},
        "sets": {"a": {"id": "a"}, "b": {"id": "b"}, "c": {"id": "c"}},
    });
    let placed = place(&bracket);
    assert_eq!(f(&placed["sets"]["b"]["y"]), f(&placed["sets"]["a"]["y"]) + 82. + 24.);
    assert_eq!(f(&placed["sets"]["c"]["x"]), 40. + 380. + 100.);
    assert_eq!(
        placed["byes"]["pool:1"],
        json!({"x": 40., "y": f(&placed["sets"]["b"]["y"]) + 82. + 24., "w": 380.})
    );
    assert_eq!(f(&placed["standings"]["x"]), 40. + 2. * 480.);
    assert_eq!(placed["lines"], json!([]));
}
