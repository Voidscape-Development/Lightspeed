//! What turns one state into another: the changes the clients get as a
//! delta and the out/ files follow. Same output as HyperDrive's DiffStates.

use crate::json::Object;
use indexmap::IndexMap;
use serde_json::Value;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Action {
    Added,
    Changed,
    Removed,
}

impl Action {
    /// The names the layouts, the web app and the Stream Deck plugin know.
    pub fn as_str(self) -> &'static str {
        match self {
            Action::Added => "dictionary_item_added",
            Action::Changed => "values_changed",
            Action::Removed => "dictionary_item_removed",
        }
    }
}

pub type Path = Vec<String>;

/// A difference at `path`. `old` is Null for an addition, `new` Null for a
/// removal (and for a whole object in a delta, `old` is Null too).
#[derive(Clone, Debug, PartialEq)]
pub struct Change {
    pub path: Path,
    pub action: Action,
    pub old: Value,
    pub new: Value,
}

/// The paths to compare, None where everything from there on is.
enum Tree {
    All,
    Keys(IndexMap<String, Tree>),
}

struct Diff {
    changes: Vec<Change>,
    /// Objects with too many changes: (start, end in changes, path, object)
    whole: Vec<(usize, usize, Path, Value)>,
    max_delta: Option<usize>,
    stop: Option<usize>,
}

/// `(changes, delta)` turning `old` into `new`.
///
/// Only objects are gone into: anything else (a list too) changes as a
/// whole. The delta is the changes, except that an object with more than
/// `max_delta` changes is one change of the whole object. `changed_paths`
/// limits the comparison to these paths (empty or containing `[]`: all).
/// With `every_change` false, changes is None and the work is cut short.
pub fn diff_states(
    old: &Object,
    new: &Object,
    changed_paths: &[Path],
    max_delta: Option<usize>,
    every_change: bool,
) -> (Option<Vec<Change>>, Vec<Change>) {
    let mut d = Diff {
        changes: vec![],
        whole: vec![],
        max_delta,
        stop: if every_change { None } else { max_delta },
    };
    if changed_paths.is_empty() || changed_paths.iter().any(Vec::is_empty) {
        if old != new {
            d.dict(old, new, &[]);
        }
    } else {
        let mut tree = IndexMap::new();
        'paths: for path in changed_paths {
            let mut node = &mut tree;
            for key in &path[..path.len() - 1] {
                match node.entry(key.clone()).or_insert_with(|| Tree::Keys(IndexMap::new())) {
                    Tree::All => continue 'paths,
                    Tree::Keys(child) => node = child,
                }
            }
            node.insert(path.last().unwrap().clone(), Tree::All);
        }
        d.tree(old, new, &[], &tree);
    }

    let Diff { changes, whole, .. } = d;
    if whole.is_empty() {
        return if every_change {
            (Some(changes.clone()), changes)
        } else {
            (None, changes)
        };
    }
    // From the end, where an object comes before the objects in it
    let mut parts = vec![];
    let mut position = changes.len();
    for (start, end, path, value) in whole.into_iter().rev() {
        if end > position {
            continue; // in an object that's sent whole itself
        }
        parts.push(changes[end..position].to_vec());
        parts.push(vec![Change {
            path,
            action: Action::Changed,
            old: Value::Null,
            new: value,
        }]);
        position = start;
    }
    parts.push(changes[..position].to_vec());
    let delta = parts.into_iter().rev().flatten().collect();
    (every_change.then_some(changes), delta)
}

fn join(path: &[String], key: &str) -> Path {
    let mut p = path.to_vec();
    p.push(key.to_owned());
    p
}

impl Diff {
    fn push(&mut self, path: Path, action: Action, old: &Value, new: &Value) -> usize {
        self.changes.push(Change {
            path,
            action,
            old: old.clone(),
            new: new.clone(),
        });
        1
    }

    fn finish(&mut self, start: usize, count: usize, path: &[String], new: &Object) -> usize {
        if self.max_delta.is_some_and(|m| count > m) && !path.is_empty() {
            self.whole
                .push((start, self.changes.len(), path.to_vec(), Value::Object(new.clone())));
            return 1;
        }
        count
    }

    fn stopped(&self, count: usize, path: &[String]) -> bool {
        self.stop.is_some_and(|s| count > s) && !path.is_empty()
    }

    fn tree(&mut self, old: &Object, new: &Object, path: &[String], tree: &IndexMap<String, Tree>) -> usize {
        let start = self.changes.len();
        let mut count = 0;
        for (key, subtree) in tree {
            let p = || join(path, key);
            match (old.get(key), new.get(key)) {
                (None, None) => {}
                (Some(o), None) => count += self.push(p(), Action::Removed, o, &Value::Null),
                (None, Some(n)) => count += self.push(p(), Action::Added, &Value::Null, n),
                (Some(Value::Object(o)), Some(Value::Object(n))) => {
                    match subtree {
                        Tree::Keys(sub) => count += self.tree(o, n, &p(), sub),
                        Tree::All if o != n => count += self.dict(o, n, &p()),
                        Tree::All => {}
                    }
                    if self.stopped(count, path) {
                        break;
                    }
                }
                (Some(o), Some(n)) if o != n => count += self.push(p(), Action::Changed, o, n),
                _ => {}
            }
        }
        self.finish(start, count, path, new)
    }

    fn dict(&mut self, old: &Object, new: &Object, path: &[String]) -> usize {
        let start = self.changes.len();
        let mut count = 0;
        for (key, o) in old {
            if !new.contains_key(key) {
                count += self.push(join(path, key), Action::Removed, o, &Value::Null);
            }
        }
        for (key, n) in new {
            match (old.get(key), n) {
                (None, _) => count += self.push(join(path, key), Action::Added, &Value::Null, n),
                (Some(Value::Object(o)), Value::Object(n)) => {
                    if o != n {
                        count += self.dict(o, n, &join(path, key));
                        if self.stopped(count, path) {
                            break;
                        }
                    }
                }
                (Some(o), n) if o != n => count += self.push(join(path, key), Action::Changed, o, n),
                _ => {}
            }
        }
        self.finish(start, count, path, new)
    }
}

/// Applies a delta's changes to `state`, as the clients do. Returns false
/// when a path doesn't lead anywhere (the caller then copies the state whole).
pub fn apply_delta(state: &mut Object, delta: &[Change]) -> bool {
    for change in delta {
        let (last, parents) = change.path.split_last().unwrap();
        let mut parent = &mut *state;
        for key in parents {
            match parent.get_mut(key) {
                Some(Value::Object(child)) => parent = child,
                _ => return false,
            }
        }
        if change.action == Action::Removed {
            parent.shift_remove(last);
        } else {
            parent.insert(last.clone(), change.new.clone());
        }
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    use Action::*;
    use serde_json::json;

    fn o(v: Value) -> Object {
        v.as_object().unwrap().clone()
    }
    fn paths(ps: &[&str]) -> Vec<Path> {
        ps.iter().map(|p| p.split('.').map(String::from).collect()).collect()
    }
    fn changes(old: Value, new: Value, ps: &[&str]) -> Vec<(String, Action)> {
        let (c, d) = diff_states(&o(old), &o(new), &paths(ps), None, true);
        let c = c.unwrap();
        assert_eq!(c, d);
        c.into_iter().map(|c| (c.path.join("."), c.action)).collect()
    }
    fn ch(list: &[(&str, Action)]) -> Vec<(String, Action)> {
        list.iter().map(|(p, a)| (p.to_string(), *a)).collect()
    }

    #[test]
    fn finds_changes() {
        let old = json!({"a": {"x": 1, "y": {"z": "s"}, "gone": {"k": 1}}, "b": [1, 2], "n": null});
        assert!(changes(old.clone(), old.clone(), &[]).is_empty());
        let new = json!({"a": {"x": 2, "y": {"z": "s", "w": null}, "added": {"k": 1}}, "b": [1, 2, 3], "n": 0});
        assert_eq!(
            changes(old.clone(), new.clone(), &[]),
            ch(&[
                ("a.gone", Removed),
                ("a.x", Changed),
                ("a.y.w", Added),
                ("a.added", Added),
                ("b", Changed),
                ("n", Changed)
            ])
        );
        let (c, _) = diff_states(&o(old), &o(new), &[], None, true);
        assert_eq!(c.unwrap()[0].old, json!({"k": 1}));
    }

    #[test]
    fn types_differ() {
        for (a, b) in [
            (json!(1), json!(1.0)),
            (json!(1), json!(true)),
            (json!(0), json!(false)),
            (json!(1.0), json!(true)),
        ] {
            assert_eq!(
                changes(json!({"k": {"v": a}}), json!({"k": {"v": b}}), &[]),
                ch(&[("k.v", Changed)])
            );
            assert_eq!(changes(json!({"k": [a]}), json!({"k": [b]}), &[]), ch(&[("k", Changed)]));
        }
        assert_eq!(changes(json!({"k": 1}), json!({"k": null}), &[]), ch(&[("k", Changed)]));
        assert_eq!(changes(json!({}), json!({"k": null}), &[]), ch(&[("k", Added)]));
        assert_eq!(changes(json!({"k": null}), json!({}), &[]), ch(&[("k", Removed)]));
        assert_eq!(changes(json!({"k": {"a": 1}}), json!({"k": [1]}), &[]), ch(&[("k", Changed)]));
    }

    #[test]
    fn narrowed_paths() {
        let old = json!({"a": {"x": 1, "y": {"z": 1}}, "b": {"k": 1}, "c": 1});
        let new = json!({"a": {"x": 2, "y": {"z": 2, "w": 3}}, "b": {"k": 1}, "c": 1});
        assert_eq!(changes(old.clone(), new.clone(), &["a.x"]), ch(&[("a.x", Changed)]));
        assert_eq!(changes(old.clone(), new.clone(), &["a.y.w", "b", "c"]), ch(&[("a.y.w", Added)]));
        for ps in [&["a", "a.x"][..], &["a.x", "a"], &["a.y.z", "a", "a"]] {
            assert_eq!(
                changes(old.clone(), new.clone(), ps),
                ch(&[("a.x", Changed), ("a.y.z", Changed), ("a.y.w", Added)])
            );
        }
        assert!(changes(old, new, &["nope.k", "b.k", "c.k.j"]).is_empty());
        assert_eq!(
            changes(json!({"a": null}), json!({"a": {"b": {"c": 1}}}), &["a.b.c"]),
            ch(&[("a", Changed)])
        );
        assert_eq!(changes(json!({}), json!({"a": {"b": {"c": 1}}}), &["a.b.c"]), ch(&[("a", Added)]));
        assert_eq!(changes(json!({"a": {"b": {"c": 1}}}), json!({}), &["a.b.c"]), ch(&[("a", Removed)]));
    }

    fn dict(n: usize, v: i64) -> Value {
        Value::Object((0..n).map(|i| (i.to_string(), json!(v))).collect())
    }

    #[test]
    fn collapses_big_objects() {
        let old = o(json!({"top": {"small": dict(5, 0), "big": dict(30, 0), "same": dict(30, 0)}}));
        let new = o(json!({"top": {"small": dict(5, 1), "big": dict(30, 1), "same": dict(30, 0)}}));
        let (c, d) = diff_states(&old, &new, &[], Some(10), true);
        assert_eq!(c.unwrap().len(), 35);
        assert_eq!(d.len(), 6);
        assert_eq!(d[5].path, vec!["top", "big"]);
        assert_eq!(d[5].new, dict(30, 1));
        let mut applied = old.clone();
        assert!(apply_delta(&mut applied, &d));
        assert_eq!(applied, new);

        let nested = |v| o(json!({"top": (0..10).map(|i| (i.to_string(), dict(11, v))).collect::<Object>()}));
        let (old, new) = (nested(0), nested(1));
        let top = |d: &[Change]| d.iter().map(|c| c.path.join(".")).collect::<Vec<_>>();
        let (_, d) = diff_states(&old, &new, &[], Some(10), true);
        assert_eq!(top(&d), (0..10).map(|i| format!("top.{i}")).collect::<Vec<_>>());
        let (_, d) = diff_states(&old, &new, &[], Some(9), true);
        assert_eq!(top(&d), vec!["top"]);
        let (_, d) = diff_states(&old, &new, &paths(&["top.3", "top.4.1"]), Some(10), true);
        assert_eq!(top(&d), vec!["top.3", "top.4.1"]);
        let (c, fast) = diff_states(&old, &new, &[], Some(9), false);
        assert!(c.is_none());
        assert_eq!(top(&fast), vec!["top"]);

        // The root has no path: everything is in the delta
        let (_, d) = diff_states(&o(dict(30, 0)), &o(dict(30, 1)), &[], Some(10), true);
        assert_eq!(d.len(), 30);
    }

    /// A tiny deterministic generator, so the random test needs no crate.
    struct Rng(u64);
    impl Rng {
        fn next(&mut self) -> f64 {
            self.0 ^= self.0 << 13;
            self.0 ^= self.0 >> 7;
            self.0 ^= self.0 << 17;
            (self.0 % 10_000) as f64 / 10_000.0
        }
        fn pick<T: Clone>(&mut self, items: &[T]) -> T {
            items[(self.next() * items.len() as f64) as usize].clone()
        }
        fn upto(&mut self, n: usize) -> usize {
            (self.next() * (n + 1) as f64) as usize
        }
    }
    const KEYS: [&str; 6] = ["a", "b", "c", "1", "x y", "sl/ash"];

    fn random_value(r: &mut Rng, depth: u32) -> Value {
        let x = r.next();
        if depth < 3 && x < 0.4 {
            return Value::Object((0..r.upto(4)).map(|_| (r.pick(&KEYS).into(), random_value(r, depth + 1))).collect());
        }
        if x < 0.5 {
            return Value::Array((0..r.upto(3)).map(|_| random_value(r, depth + 1)).collect());
        }
        r.pick(&[
            json!(null),
            json!(0),
            json!(1),
            json!(1.0),
            json!(true),
            json!("s"),
            json!(""),
            json!(2.5),
        ])
    }

    #[test]
    fn random_states() {
        use crate::json::{deep_set, deep_unset};
        let mut r = Rng(0x9E3779B97F4A7C15);
        for _ in 0..3000 {
            let old = o(json!({"score": random_value(&mut r, 0), "game": random_value(&mut r, 0), "x": random_value(&mut r, 0)}));
            let mut new = old.clone();
            let mut ps = vec![];
            for _ in 0..r.upto(7) {
                let mut p = vec![r.pick(&["score", "game", "x", "new"]).to_string()];
                p.extend((0..r.upto(3)).map(|_| r.pick(&KEYS).to_string()));
                let key = p.join(".");
                if r.next() < 0.8 {
                    deep_set(&mut new, &key, random_value(&mut r, 1))
                } else {
                    deep_unset(&mut new, &key)
                }
                ps.push(p);
            }
            let limit = r.pick(&[None, Some(1), Some(3), Some(100)]);
            let whole = diff_states(&old, &new, &[], limit, true);
            let narrowed = diff_states(&old, &new, &ps, limit, true);
            for (used, (c, d)) in [(&[][..], &whole), (&ps[..], &narrowed)] {
                let mut applied = old.clone();
                assert!(apply_delta(&mut applied, d));
                assert_eq!(applied, new);
                let seen: Vec<_> = c.as_ref().unwrap().iter().map(|c| &c.path).collect();
                assert!(!seen.iter().any(|a| seen.iter().any(|b| a != b && b.starts_with(a))));
                assert_eq!(diff_states(&old, &new, used, limit, false).1, *d);
            }
            let mut a: Vec<_> = whole.0.unwrap().into_iter().map(|c| format!("{c:?}")).collect();
            let mut b: Vec<_> = narrowed.0.unwrap().into_iter().map(|c| format!("{c:?}")).collect();
            a.sort();
            b.sort();
            assert_eq!(a, b);
        }
    }
}
