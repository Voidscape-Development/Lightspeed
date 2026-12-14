//! Countries and their states (assets/countries.json), and finding a city's state.

use crate::json::Object;
use indexmap::IndexMap;
use serde_json::{Value, json};
use std::{collections::HashMap, fs, path::PathBuf};
use unicode_normalization::{UnicodeNormalization, char::is_combining_mark};

#[derive(Default)]
pub struct Countries {
    /// {iso2: {name, display_name, en_name, code, latitude, longitude, states: {iso2: state}}}
    pub countries: IndexMap<String, Object>,
    /// {iso2: {city, lowercase without accents: state code}}
    cities: HashMap<String, HashMap<String, String>>,
    assets: PathBuf,
}

/// Lowercase, without accents, for comparing names.
pub fn fold(s: &str) -> String {
    s.nfkd().filter(|c| !is_combining_mark(*c)).collect::<String>().to_lowercase()
}

impl Countries {
    /// Loads `assets`/countries.json; empty if it can't be read.
    pub fn load(assets: impl Into<PathBuf>) -> Self {
        let assets = assets.into();
        let list: Vec<Value> = fs::read(assets.join("countries.json"))
            .ok()
            .and_then(|b| serde_json::from_slice(&b).ok())
            .unwrap_or_else(|| {
                log::error!("Couldn't read countries.json");
                vec![]
            });
        let mut c = Countries {
            assets,
            ..Default::default()
        };
        for country in list {
            let Some(iso2) = country["iso2"].as_str().map(String::from) else {
                continue;
            };
            let name = country["name"].as_str().unwrap_or("").to_owned();
            let code = if iso2.chars().all(|ch| ch.is_ascii_digit()) {
                name.split(|ch: char| ch.is_whitespace() || ch == '-')
                    .filter_map(|w| w.chars().next())
                    .collect()
            } else {
                iso2.clone()
            };
            let states: Object = country["states"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|s| {
                    let code = s["iso2"].as_str()?;
                    Some((code.to_owned(), json!({"name": s["name"], "code": code, "original_code": code, "latitude": s["latitude"], "longitude": s["longitude"]})))
                })
                .collect();
            let cities = country["cities"]
                .as_object()
                .map(|m| m.iter().filter_map(|(k, v)| Some((k.clone(), v.as_str()?.to_owned()))).collect());
            c.cities.insert(iso2.clone(), cities.unwrap_or_default());
            let info = json!({"name": name, "display_name": name, "en_name": name, "code": code,
                "latitude": country["latitude"], "longitude": country["longitude"], "states": states});
            c.countries.insert(iso2, info.as_object().unwrap().clone());
        }
        c
    }

    /// The country as the layouts get it, with its flag; {} if unknown.
    pub fn basic_info(&self, code: &str) -> Object {
        let Some(c) = self.countries.get(code) else { return Object::new() };
        let mut info: Object = ["name", "display_name", "en_name", "code", "latitude", "longitude"]
            .iter()
            .map(|k| (k.to_string(), c[*k].clone()))
            .collect();
        info.insert("asset".into(), format!("./assets/country_flag/{}.svg", code.to_lowercase()).into());
        info
    }

    /// The code of the country whose English name is `name`.
    pub fn code_by_name(&self, name: &str) -> Option<String> {
        self.countries
            .values()
            .find(|c| c["en_name"] == name)
            .and_then(|c| c["code"].as_str().map(String::from))
    }

    /// A state with its flag ("asset", null when there's no file); {} if unknown.
    pub fn state_info(&self, country: &str, state: &str) -> Object {
        let Some(Value::Object(s)) = self.countries.get(country).map(|c| &c["states"][state]) else {
            return Object::new();
        };
        let mut s = s.clone();
        // Windows can't have a file named CON.png
        let file = format!("{country}/{}.png", if state == "CON" { "_CON" } else { state });
        let asset = self
            .assets
            .join("state_flag")
            .join(&file)
            .exists()
            .then(|| format!("./assets/state_flag/{file}"));
        s.insert("asset".into(), asset.into());
        s
    }

    /// The state of a city ("Springfield, IL"): an explicit state code or
    /// name in it, else the state the city is in.
    pub fn find_state(&self, country: Option<&str>, city: &str) -> Option<String> {
        let country = country.unwrap_or("");
        let normalized = city.replace(" - ", ",");
        let parts: Vec<String> = normalized.split(',').rev().map(|p| fold(p.trim())).collect();
        let states = self.countries.get(country).and_then(|c| c["states"].as_object());
        for part in &parts {
            for key in ["code", "name"] {
                if let Some(s) = states
                    .into_iter()
                    .flat_map(|s| s.values())
                    .find(|s| fold(s[key].as_str().unwrap_or("")) == *part)
                {
                    return s["original_code"].as_str().map(String::from);
                }
            }
        }
        let cities = self.cities.get(country)?;
        parts.iter().find_map(|p| cities.get(p).cloned())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn countries_and_states() {
        let c = Countries::load(concat!(env!("CARGO_MANIFEST_DIR"), "/../../assets"));
        assert_eq!(c.code_by_name("Brazil").as_deref(), Some("BR"));
        assert_eq!(c.basic_info("BR")["asset"], "./assets/country_flag/br.svg");
        assert_eq!(c.find_state(Some("US"), "Springfield, IL").as_deref(), Some("IL"));
        assert_eq!(c.find_state(Some("US"), "San José, California").as_deref(), Some("CA"));
        assert_eq!(c.find_state(Some("BR"), "São Paulo").as_deref(), Some("SP"));
        assert!(c.state_info("US", "CA")["asset"].is_string());
        assert_eq!(fold("Zürich"), "zurich");
    }
}
