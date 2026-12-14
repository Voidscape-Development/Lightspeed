//! The images the program shows for skins and stages, made as HyperDrive's PIL code made them.

use crate::{Games, Json, Truth};
use image::{RgbaImage, imageops::FilterType};
use serde_json::Value;

/// Up to two letters standing for a character, e.g. "BL" for Baby Luigi.
pub fn initials(name: &str) -> String {
    let name = name.replace(['_', '-'], " ");
    let words: Vec<&str> = name.split_whitespace().collect();
    match words.as_slice() {
        [] => "?".into(),
        [one] => one.chars().take(2).collect::<String>().to_uppercase(),
        [a, b, ..] => format!("{}{}", a.chars().next().unwrap(), b.chars().next().unwrap()).to_uppercase(),
    }
}

impl Games {
    /// A 64px stage icon, from the stage's "path".
    pub fn stage_icon(&self, stage: &Value) -> Option<RgbaImage> {
        let img = image::open(self.path(stage.at("path").as_str()?)).ok()?.to_rgba8();
        let k = 64.0 / img.width().max(img.height()) as f64;
        Some(image::imageops::resize(
            &img,
            (img.width() as f64 * k) as u32,
            (img.height() as f64 * k) as u32,
            FilterType::Triangle,
        ))
    }

    /// A skin's 128x96 picture (a skin item's data), zoomed on the character's eyesight without
    /// showing past a cropped edge.
    pub fn skin_icon(&self, skin: &Value) -> Option<RgbaImage> {
        let pack = self.loaded().biggest_complete_pack.clone();
        let assets = &skin["assets"];
        let asset = [pack.as_str(), "full", "base_files/icon"]
            .iter()
            .map(|k| &assets[*k])
            .find(|a| a.truthy())?;
        let img = image::open(self.path(asset.at("asset").as_str()?)).ok()?.to_rgba8();
        let (tw, th) = (128.0, 96.0);
        let (w, h) = (img.width() as f64, img.height() as f64);
        let num = |v: &Value| v.as_f64().unwrap_or(0.0);
        let average = &asset["average_size"];
        let proportional = if average.truthy() {
            0f64.max(tw / num(&average["x"]) * 1.2).max(th / num(&average["y"]) * 1.2)
        } else {
            1.0
        };
        let (zoom_x, zoom_y) = (tw / w, th / h);
        let rescaling = asset["rescaling_factor"].as_f64().filter(|r| *r != 0.0).unwrap_or(1.0);
        let edges: String = asset["uncropped_edge"].items().filter_map(Value::as_str).collect();
        let has = |e: char| edges.contains(e);
        let mut custom = 1.0;
        let min_zoom = if edges.is_empty() {
            zoom_x.max(zoom_y)
        } else if "udlr".chars().all(has) {
            custom = if asset["type"].items().any(|t| t == "icon") || asset["type"] == "icon" {
                0.5
            } else {
                1.2
            };
            custom * proportional * rescaling
        } else if !has('l') && !has('r') {
            zoom_x
        } else if !has('u') && !has('d') {
            zoom_y
        } else {
            custom * proportional * rescaling
        };
        let zoom = min_zoom.max(custom * min_zoom);
        let (ex, ey) = match &asset["eyesight"] {
            Value::Object(e) => (num(&e["x"]), num(&e["y"])),
            _ => (w / 2.0, h / 2.0),
        };
        let mut xx = -ex * zoom + tw / 2.0;
        if !has('l') {
            xx = xx.min(0.0);
        }
        if !has('r') {
            xx = xx.max(tw - w * zoom);
        }
        let mut yy = -ey * zoom + th / 2.0;
        if !has('u') {
            yy = yy.min(0.0);
        }
        if !has('d') {
            yy = yy.max(th - h * zoom);
        }
        let resized = image::imageops::resize(&img, ((w * zoom) as u32).max(1), ((h * zoom) as u32).max(1), FilterType::Triangle);
        // A crop past the image's edges is transparent, as with PIL
        let mut out = RgbaImage::new(128, 96);
        image::imageops::overlay(&mut out, &resized, -((-xx) as i64), -((-yy) as i64));
        Some(out)
    }
}
