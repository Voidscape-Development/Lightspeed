//! HyperDrive's look on gpui-component: the palette, accent, corner radius and scale of the
//! "appearance" settings (HyperDrive's Theme.py), so a theme picked there carries over.

use gpui_kit::component::{Theme, ThemeMode};
use gpui_kit::*;
use lightspeed_core::Settings;

/// window, surface, raised, border, text, muted, accent
type Palette = [u32; 7];
const KEYS: [&str; 7] = ["window", "surface", "raised", "border", "text", "muted", "accent"];
const DARK: Palette = [0x14151b, 0x1c1e26, 0x262935, 0x353a4a, 0xe9eaf0, 0x9298ab, 0xffb800];
const LIGHT: Palette = [0xf2f3f7, 0xffffff, 0xe7e9f0, 0xc9cdd9, 0x1b1d27, 0x5c6275, 0xf0a500];
const PRESETS: [(&str, Palette, f32); 9] = [
    (
        "midnight",
        [0x0b1020, 0x121a2e, 0x1b2540, 0x2a3658, 0xe6ebf7, 0x8f9bbd, 0x4f8cff],
        8.,
    ),
    (
        "graphite",
        [0x1a1a1a, 0x232323, 0x2e2e2e, 0x3d3d3d, 0xececec, 0xa3a3a3, 0xff7a1a],
        4.,
    ),
    ("oled", [0x000000, 0x0a0a0a, 0x161616, 0x2a2a2a, 0xf2f2f2, 0x9a9a9a, 0xffb800], 6.),
    (
        "synthwave",
        [0x1a1029, 0x231538, 0x2f1d4a, 0x4a2d6e, 0xf3e8ff, 0xb49ad6, 0xff4fd8],
        10.,
    ),
    ("forest", [0x0f1a14, 0x15231b, 0x1d3026, 0x2c4638, 0xe4f2e9, 0x93b3a0, 0x4ade80], 6.),
    ("paper", [0xf4efe6, 0xfbf8f2, 0xebe4d6, 0xd4c9b4, 0x2b2620, 0x665d50, 0xc2410c], 6.),
    (
        "soft_blue",
        [0xeef3fb, 0xffffff, 0xe1e9f6, 0xc3d0e6, 0x1a2433, 0x526077, 0x2563eb],
        8.,
    ),
    (
        "high_contrast_dark",
        [0x000000, 0x000000, 0x1a1a1a, 0xffffff, 0xffffff, 0xe0e0e0, 0xffff00],
        0.,
    ),
    (
        "high_contrast_light",
        [0xffffff, 0xffffff, 0xf0f0f0, 0x000000, 0x000000, 0x262626, 0x0033cc],
        0.,
    ),
];
/// A status light that's on
pub const STATUS_OK: u32 = 0x3fbf6f;
const INFO: u32 = 0x4f8cff;

/// The color of "#rrggbb".
pub fn hex(s: &str) -> Option<u32> {
    let s = s.strip_prefix('#')?;
    (s.len() == 6).then(|| u32::from_str_radix(s, 16).ok())?
}

fn light(color: u32) -> bool {
    Hsla::from(rgb(color)).l >= 0.5
}

pub fn mix(a: Hsla, b: Hsla, amount: f32) -> Hsla {
    let (a, b) = (Rgba::from(a), Rgba::from(b));
    let f = |x: f32, y: f32| x + (y - x) * amount;
    Rgba {
        r: f(a.r, b.r),
        g: f(a.g, b.g),
        b: f(a.b, b.b),
        a: 1.,
    }
    .into()
}

/// WCAG contrast ratio, from 1 to 21
fn contrast(a: Hsla, b: Hsla) -> f32 {
    let lum = |c: Hsla| {
        let c = Rgba::from(c);
        let f = |v: f32| if v <= 0.03928 { v / 12.92 } else { ((v + 0.055) / 1.055).powf(2.4) };
        0.2126 * f(c.r) + 0.7152 * f(c.g) + 0.0722 * f(c.b)
    };
    let (x, y) = (lum(a), lum(b));
    (x.max(y) + 0.05) / (x.min(y) + 0.05)
}

/// The theme picked in the settings: its colors, corner radius and font.
fn picked(settings: &Settings, system_dark: bool) -> (Palette, f32, String) {
    let mode = settings.get_str("appearance.theme").unwrap_or_default();
    if let Some(p) = mode.strip_prefix("preset:").and_then(|key| PRESETS.iter().find(|p| p.0 == key)) {
        return (p.1, p.2, String::new());
    }
    let themes = settings.get("appearance.custom_themes").unwrap_or_default();
    if let Some(t) = mode.strip_prefix("custom:").and_then(|name| themes.get(name)) {
        // Missing colors come from the built-in theme closest to it
        let colors = KEYS.map(|k| hex(t["colors"][k].as_str()?));
        let base = if colors[0].is_some_and(light) { LIGHT } else { DARK };
        let radius = t["radius"].as_f64().map_or(6., |r| r.clamp(0., 16.) as f32);
        let font = t["font"].as_str().unwrap_or("").trim().to_string();
        return (std::array::from_fn(|i| colors[i].unwrap_or(base[i])), radius, font);
    }
    // Before the Appearance settings, light mode was a menu toggle
    let is_light = match mode.as_str() {
        "light" => true,
        "system" => !system_dark,
        "dark" => false,
        _ => settings.get_bool("light_mode"),
    };
    let mut colors = if is_light { LIGHT } else { DARK };
    if let Some(accent) = settings
        .get_str("appearance.accent_color")
        .and_then(|a| hex(&a))
        .filter(|a| *a != DARK[6])
    {
        colors[6] = accent;
    }
    (colors, 6., String::new())
}

pub fn apply(settings: &Settings, cx: &mut App) {
    let system_dark = matches!(cx.window_appearance(), WindowAppearance::Dark | WindowAppearance::VibrantDark);
    let (colors, radius, font) = picked(settings, system_dark);
    let dark = !light(colors[0]);
    let [window, surface, raised, border, text, muted, accent] = colors.map(|c| Hsla::from(rgb(c)));
    let (white, black) = (Hsla::from(rgb(0xffffff)), Hsla::from(rgb(0x111111)));
    let on_accent = if contrast(accent, white) >= contrast(accent, black) {
        white
    } else {
        black
    };
    let raised_hover = mix(raised, text, 0.08);
    let accent_hover = mix(accent, white, 0.15);
    let accent_soft = mix(surface, accent, 0.22);
    // The accent, readable as text on the window
    let mut accent_text = if dark { mix(accent, text, 0.25) } else { accent };
    while contrast(accent_text, window) < 4.5 && accent_text != text {
        accent_text = mix(accent_text, text, 0.12);
    }
    let scale = settings.get_f64("appearance.ui_scale", 100.).clamp(80., 200.) as f32 / 100.;
    Theme::change(if dark { ThemeMode::Dark } else { ThemeMode::Light }, None, cx);
    Theme::update(cx, |t| {
        t.radius = px(radius);
        t.radius_lg = px(radius + 2.);
        t.font_size = px(14. * scale);
        if !font.is_empty() {
            t.font_family = font.into();
        }
        t.shadow = false;
        let c = &mut t.colors;
        (c.background, c.foreground, c.border, c.input) = (window, text, border, border);
        (c.muted, c.muted_foreground) = (raised, muted);
        (c.accent, c.accent_foreground) = (accent_soft, text);
        (c.primary, c.primary_hover, c.primary_active, c.primary_foreground) = (accent, accent_hover, accent, on_accent);
        (
            c.button_primary,
            c.button_primary_hover,
            c.button_primary_active,
            c.button_primary_foreground,
        ) = (accent, accent_hover, accent, on_accent);
        (c.button, c.button_hover, c.button_active, c.button_foreground) = (raised, raised_hover, accent_soft, text);
        (c.secondary, c.secondary_hover, c.secondary_active, c.secondary_foreground) = (raised, raised_hover, accent_soft, text);
        (
            c.button_secondary,
            c.button_secondary_hover,
            c.button_secondary_active,
            c.button_secondary_foreground,
        ) = (raised, raised_hover, accent_soft, text);
        (c.popover, c.popover_foreground) = (surface, text);
        (c.list, c.list_hover, c.list_active, c.list_active_border) = (surface, raised, accent_soft, accent);
        (c.list_even, c.list_head) = (mix(surface, raised, 0.5), raised);
        (c.table, c.table_hover, c.table_active, c.table_active_border) = (surface, raised, accent_soft, accent);
        (c.table_even, c.table_head, c.table_head_foreground, c.table_row_border) = (mix(surface, raised, 0.5), raised, muted, border);
        (c.tab_bar, c.tab, c.tab_active, c.tab_foreground, c.tab_active_foreground) = (window, window, window, muted, text);
        c.tab_bar_segmented = surface;
        (c.group_box, c.group_box_foreground) = (surface, text);
        (c.sidebar, c.sidebar_foreground, c.sidebar_border) = (surface, text, border);
        (c.sidebar_accent, c.sidebar_accent_foreground) = (accent_soft, accent_text);
        (c.title_bar, c.title_bar_border, c.status_bar, c.status_bar_border) = (surface, border, window, border);
        (c.ring, c.caret, c.selection) = (accent, text, accent.opacity(0.35));
        (c.link, c.link_hover, c.link_active) = (accent_text, accent_hover, accent_text);
        (c.scrollbar, c.scrollbar_thumb, c.scrollbar_thumb_hover) = (window.opacity(0.), border, muted);
        (c.switch, c.slider_bar, c.slider_thumb, c.progress_bar) = (border, accent, accent, accent);
        (c.drag_border, c.drop_target, c.skeleton) = (accent, accent.opacity(0.2), raised);
        (c.accordion, c.description_list_label) = (surface, raised);
        (c.info, c.info_foreground) = (mix(border, rgb(INFO).into(), 0.55), text);
    });
}
