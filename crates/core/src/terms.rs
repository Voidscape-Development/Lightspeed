//! Tournament terms (round and phase names), in English with the user's
//! own from user_data/tournament_terms.json over them.

use crate::json::Object;
use serde_json::{Value, json};
use std::{fs, path::PathBuf};

const DEFAULTS: &str = include_str!("../data/tournament_terms_en.json");

pub struct Terms {
    path: PathBuf,
    defaults: Object,
    /// {"match": {key: name}, "phase": {...}, "custom_match": [..], "custom_phase": [..]}
    pub custom: Object,
    pub match_names: Object,
    pub phase_names: Object,
}

impl Terms {
    pub fn load(path: impl Into<PathBuf>) -> Self {
        let path = path.into();
        let custom = fs::read(&path)
            .ok()
            .and_then(|b| serde_json::from_slice(&b).ok())
            .unwrap_or(Value::Null);
        let mut t = Terms {
            path,
            defaults: serde_json::from_str(DEFAULTS).expect("terms"),
            custom: Object::new(),
            match_names: Object::new(),
            phase_names: Object::new(),
        };
        t.apply(&custom);
        t
    }

    /// Keeps the valid entries of the user's terms and applies them.
    pub fn apply(&mut self, terms: &Value) {
        let mut custom = Object::new();
        for kind in ["match", "phase"] {
            let overrides: Object = terms[kind]
                .as_object()
                .into_iter()
                .flatten()
                .filter(|(_, v)| v.as_str().is_some_and(|s| !s.trim().is_empty()))
                .map(|(k, v)| (k.clone(), v.clone()))
                .collect();
            let mut extras: Vec<String> = vec![];
            for s in terms[format!("custom_{kind}")]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(Value::as_str)
            {
                let s = s.trim().to_owned();
                if !s.is_empty() && !extras.contains(&s) {
                    extras.push(s);
                }
            }
            let mut names = self.defaults[kind].as_object().cloned().unwrap_or_default();
            names.extend(overrides.clone());
            *if kind == "match" {
                &mut self.match_names
            } else {
                &mut self.phase_names
            } = names;
            custom.insert(kind.into(), overrides.into());
            custom.insert(format!("custom_{kind}"), json!(extras));
        }
        self.custom = custom;
    }

    /// Saves the user's terms and applies them.
    pub fn save(&mut self, terms: &Value) -> std::io::Result<()> {
        self.apply(terms);
        crate::json::atomic_write(&self.path, &serde_json::to_vec_pretty(&self.custom)?)
    }

    pub fn match_name(&self, key: &str) -> Option<&str> {
        self.match_names.get(key).and_then(Value::as_str)
    }

    pub fn phase_name(&self, key: &str) -> Option<&str> {
        self.phase_names.get(key).and_then(Value::as_str)
    }
}

/// Python's `str.format` for the terms' `{0}`, `{1}` (and `{}`).
pub fn format(template: &str, args: &[&str]) -> String {
    let mut out = template.to_owned();
    for (i, a) in args.iter().enumerate() {
        out = out.replace(&format!("{{{i}}}"), a);
    }
    args.iter().fold(out, |s, a| s.replacen("{}", a, 1))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn custom_terms() {
        let dir = tempfile::tempdir().unwrap();
        let mut t = Terms::load(dir.path().join("tournament_terms.json"));
        assert_eq!(t.match_name("grand_final"), Some("Grand Final"));
        t.save(&json!({"match": {"grand_final": "GF", "round": " "}, "custom_phase": ["Top 6", " Top 6 ", ""]}))
            .unwrap();
        let t = Terms::load(dir.path().join("tournament_terms.json"));
        assert_eq!(t.match_name("grand_final"), Some("GF"));
        assert_eq!(t.match_name("round"), Some("Round {0}"));
        assert_eq!(t.custom["custom_phase"], json!(["Top 6"]));
        assert_eq!(format("{0} Qualifier {1}", &["Top 8", "(W)"]), "Top 8 Qualifier (W)");
    }
}
