//! Dotted-path access to JSON objects, and helpers shared by the stores.

use serde_json::{Map, Value};
use std::{fs, io, path::Path};

pub type Object = Map<String, Value>;

/// The value at the dotted path `keys`, or None when a key on the way is
/// missing or its parent isn't an object.
pub fn deep_get<'a>(map: &'a Object, keys: &str) -> Option<&'a Value> {
    let mut parts = keys.split('.');
    let mut value = map.get(parts.next()?)?;
    for key in parts {
        value = value.as_object()?.get(key)?;
    }
    Some(value)
}

/// Sets the value at `keys`, creating the objects on the way. A value on the
/// way that isn't an object is replaced by one, the way the layouts apply it.
pub fn deep_set(map: &mut Object, keys: &str, value: Value) {
    let (path, last) = split_last(keys);
    let mut map = map;
    for key in path {
        let child = map.entry(key).or_insert(Value::Null);
        if !child.is_object() {
            *child = Value::Object(Object::new());
        }
        map = child.as_object_mut().unwrap();
    }
    map.insert(last.to_owned(), value);
}

/// Removes the key at `keys`. Missing objects on the way are created; a
/// value on the way that isn't an object is left as it is.
pub fn deep_unset(map: &mut Object, keys: &str) {
    let (path, last) = split_last(keys);
    let mut map = map;
    for key in path {
        match map.entry(key).or_insert_with(|| Value::Object(Object::new())) {
            Value::Object(child) => map = child,
            _ => return,
        }
    }
    map.shift_remove(last);
}

fn split_last(keys: &str) -> (impl Iterator<Item = &str>, &str) {
    let (path, last) = keys.rsplit_once('.').unwrap_or(("", keys));
    (path.split('.').filter(move |_| !path.is_empty()), last)
}

/// `value` if it's an object, else an empty one (APIs send null for missing objects).
pub fn as_object(value: Option<&Value>) -> Object {
    value.and_then(Value::as_object).cloned().unwrap_or_default()
}

/// Writes to a temp file next to `path` then replaces it, so readers never
/// see a truncated file. Falls back to writing in place when the replace is
/// refused (Windows, while another program has the file open).
pub fn atomic_write(path: &Path, bytes: &[u8]) -> io::Result<()> {
    if let Some(dir) = path.parent() {
        fs::create_dir_all(dir)?;
    }
    let mut temp = path.as_os_str().to_owned();
    temp.push(".tmp");
    fs::write(&temp, bytes)?;
    for _ in 0..3 {
        if fs::rename(&temp, path).is_ok() {
            return Ok(());
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    fs::write(path, bytes)?;
    let _ = fs::remove_file(&temp);
    Ok(())
}

/// The text Python's `str()` gives for a JSON value: what HyperDrive wrote
/// to the out/ files, kept so scripts reading them see the same.
pub fn py_str(value: &Value) -> String {
    match value {
        Value::String(s) => s.clone(),
        _ => py_repr(value),
    }
}

fn py_repr(value: &Value) -> String {
    match value {
        Value::Null => "None".into(),
        Value::Bool(b) => if *b { "True" } else { "False" }.into(),
        Value::Number(n) if n.is_f64() => py_float(n.as_f64().unwrap()),
        Value::Number(n) => n.to_string(),
        Value::String(s) => py_str_repr(s),
        Value::Array(items) => format!("[{}]", items.iter().map(py_repr).collect::<Vec<_>>().join(", ")),
        Value::Object(map) => format!(
            "{{{}}}",
            map.iter()
                .map(|(k, v)| format!("{}: {}", py_str_repr(k), py_repr(v)))
                .collect::<Vec<_>>()
                .join(", ")
        ),
    }
}

fn py_float(f: f64) -> String {
    if f.is_nan() {
        return "nan".into();
    }
    if f.is_infinite() {
        return if f > 0.0 { "inf" } else { "-inf" }.into();
    }
    // Shortest round-trip digits, laid out the way Python's repr does
    let sci = format!("{f:e}");
    let (mantissa, exp) = sci.split_once('e').unwrap();
    let exp: i32 = exp.parse().unwrap();
    if (-4..16).contains(&exp) {
        let s = format!("{f}");
        if s.contains('.') { s } else { s + ".0" }
    } else {
        format!("{mantissa}e{}{:02}", if exp < 0 { '-' } else { '+' }, exp.abs())
    }
}

fn py_str_repr(s: &str) -> String {
    let quote = if s.contains('\'') && !s.contains('"') { '"' } else { '\'' };
    let mut out = String::from(quote);
    for c in s.chars() {
        match c {
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if c == quote => out.extend(['\\', c]),
            c if (c as u32) < 0x20 || c as u32 == 0x7f => out.push_str(&format!("\\x{:02x}", c as u32)),
            c => out.push(c),
        }
    }
    out.push(quote);
    out
}

static NULL: Value = Value::Null;

/// Python-style reading of start.gg's answers: missing is Null, and values
/// are tested for truth the way Python does.
pub trait ValueExt {
    /// The value at a dotted path, Null when anything on the way is missing.
    fn at(&self, path: &str) -> &Value;
    /// Python's truth: null, false, 0, "", [] and {} are false.
    fn truthy(&self) -> bool;
    /// The text, or "" for anything that isn't text.
    fn text(&self) -> &str;
    /// Python's `str()` of it ("None" for null): how ids are compared.
    fn id_str(&self) -> String;
    /// The items that aren't null if it's a list.
    fn items(&self) -> Vec<&Value>;
    /// `self` if truthy, else `other` (Python's `or`).
    fn or<'a>(&'a self, other: &'a Value) -> &'a Value;
}

impl ValueExt for Value {
    fn at(&self, path: &str) -> &Value {
        path.split('.').try_fold(self, |v, k| v.as_object()?.get(k)).unwrap_or(&NULL)
    }
    fn truthy(&self) -> bool {
        match self {
            Value::Null => false,
            Value::Bool(b) => *b,
            Value::Number(n) => n.as_f64() != Some(0.0),
            Value::String(s) => !s.is_empty(),
            Value::Array(a) => !a.is_empty(),
            Value::Object(o) => !o.is_empty(),
        }
    }
    fn text(&self) -> &str {
        self.as_str().unwrap_or("")
    }
    fn id_str(&self) -> String {
        py_str(self)
    }
    fn items(&self) -> Vec<&Value> {
        self.as_array()
            .map(|a| a.iter().filter(|v| !v.is_null()).collect())
            .unwrap_or_default()
    }
    fn or<'a>(&'a self, other: &'a Value) -> &'a Value {
        if self.truthy() { self } else { other }
    }
}

/// The items of `values` counted, most common first, ties in first-seen
/// order (Python's `Counter.most_common()`).
pub fn most_common<T: PartialEq>(values: impl IntoIterator<Item = T>) -> Vec<(T, usize)> {
    let mut counts: Vec<(T, usize)> = vec![];
    for v in values {
        match counts.iter_mut().find(|(c, _)| *c == v) {
            Some((_, n)) => *n += 1,
            None => counts.push((v, 1)),
        }
    }
    counts.sort_by_key(|c| std::cmp::Reverse(c.1));
    counts
}

/// The value at a dotted path, None when a key is missing or a parent isn't
/// an object (Python's `deep_get` with a default).
pub fn get_path<'a>(v: &'a Value, path: &str) -> Option<&'a Value> {
    path.split('.').try_fold(v, |v, k| v.as_object()?.get(k))
}

/// `deep_get(v, path, default)`: the value, or `default` when it's missing.
pub fn get_or(v: &Value, path: &str, default: Value) -> Value {
    get_path(v, path).cloned().unwrap_or(default)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn obj(v: Value) -> Object {
        v.as_object().unwrap().clone()
    }

    #[test]
    fn deep_access() {
        let mut m = obj(json!({"a": {"b": 1}, "t": "text"}));
        assert_eq!(deep_get(&m, "a.b"), Some(&json!(1)));
        assert_eq!(deep_get(&m, "t.x"), None);
        assert_eq!(deep_get(&m, "nope"), None);
        deep_set(&mut m, "t.x.y", json!(2));
        assert_eq!(m["t"], json!({"x": {"y": 2}}));
        deep_set(&mut m, "top", json!(3));
        assert_eq!(m["top"], json!(3));
        deep_unset(&mut m, "a.b");
        assert_eq!(m["a"], json!({}));
        deep_unset(&mut m, "top.x");
        assert_eq!(m["top"], json!(3));
        deep_unset(&mut m, "new.k");
        assert_eq!(m["new"], json!({}));
    }

    #[test]
    fn python_str() {
        assert_eq!(py_str(&json!("x")), "x");
        assert_eq!(py_str(&json!(true)), "True");
        assert_eq!(py_str(&json!(1.0)), "1.0");
        assert_eq!(py_str(&json!(0.00001)), "1e-05");
        assert_eq!(py_str(&json!(1e16)), "1e+16");
        assert_eq!(py_str(&json!(2.5)), "2.5");
        assert_eq!(py_str(&json!(["a", 1, null, "it's"])), "['a', 1, None, \"it's\"]");
        assert_eq!(py_str(&json!({"k": [true]})), "{'k': [True]}");
    }
}
