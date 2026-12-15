//! Small helpers over gpui-component: inputs and selects kept in step with the model.

use gpui_kit::component::color_picker::{ColorPickerEvent, ColorPickerState};
use gpui_kit::component::input::{InputEvent, InputState};
use gpui_kit::component::label::Label;
use gpui_kit::component::link::Link;
use gpui_kit::component::select::{SelectEvent, SelectState};
use gpui_kit::component::{ActiveTheme, Icon, IconName, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::*;
use std::rc::Rc;

pub type Picker = Entity<SelectState<Vec<SharedString>>>;

/// A text input calling `on_change` with its text as it's typed.
pub fn text<V: 'static>(
    placeholder: &str,
    window: &mut Window,
    cx: &mut Context<V>,
    on_change: impl Fn(&mut V, String, &mut Window, &mut Context<V>) + 'static,
) -> Entity<InputState> {
    let placeholder = SharedString::from(placeholder.to_string());
    let input = cx.new(|cx| InputState::new(window, cx).placeholder(placeholder));
    cx.subscribe_in(&input, window, move |this, input, e: &InputEvent, window, cx| {
        if let InputEvent::Change = e {
            let value = input.read(cx).value().to_string();
            on_change(this, value, window, cx);
        }
    })
    .detach();
    input
}

/// Shows the model's value, unless it's being typed in.
pub fn sync(input: &Entity<InputState>, value: &str, window: &mut Window, cx: &mut App) {
    if input.read(cx).value() != value && !input.focus_handle(cx).is_focused(window) {
        let value = value.to_string();
        input.update(cx, |s, cx| s.set_value(value, window, cx));
    }
}

/// A searchable dropdown calling `on_pick` with the picked item ("" for none).
pub fn picker<V: 'static>(
    items: Vec<SharedString>,
    window: &mut Window,
    cx: &mut Context<V>,
    on_pick: impl Fn(&mut V, SharedString, &mut Window, &mut Context<V>) + 'static,
) -> Picker {
    let select = cx.new(|cx| SelectState::new(items, None, window, cx).searchable(true));
    cx.subscribe_in(&select, window, move |this, _, e: &SelectEvent<Vec<SharedString>>, window, cx| {
        let SelectEvent::Confirm(value) = e;
        on_pick(this, value.clone().unwrap_or_default(), window, cx);
    })
    .detach();
    select
}

/// Shows `value` as picked ("" for nothing).
pub fn sync_pick(select: &Picker, value: &str, window: &mut Window, cx: &mut App) {
    let current = select.read(cx).selected_value().map_or("", |v| v.as_ref());
    if current != value {
        let value = SharedString::from(value.to_string());
        select.update(cx, |s, cx| {
            if value.is_empty() {
                s.set_selected_index(None, window, cx)
            } else {
                s.set_selected_value(&value, window, cx)
            }
        });
    }
}

pub fn set_items(select: &Picker, items: Vec<SharedString>, window: &mut Window, cx: &mut App) {
    select.update(cx, |s, cx| s.set_items(items, window, cx));
}

/// One of HyperDrive's own icons (assets/icons/<name>.svg), in the text color.
pub fn icon(name: &str) -> Icon {
    Icon::default().path(format!("hd/{name}.svg"))
}

/// A bold small caption, like the scoreboard's PHASE and MATCH.
pub fn caption(text: &str) -> Label {
    Label::new(text.to_string()).text_xs().font_weight(FontWeight::BOLD)
}

/// A bordered frame with its title on the border, like HyperDrive's group boxes ("" for none).
pub fn group(title: &str, cx: &App) -> Div {
    let t = cx.theme();
    // GPUI draws an element's border over its children: the border is a child, so the title covers it
    let border = div()
        .absolute()
        .inset_0()
        .border_1()
        .border_color(t.border)
        .rounded(t.radius + px(2.));
    let frame = v_flex().relative().p_2().gap_1().child(border);
    if title.is_empty() {
        return frame;
    }
    frame.mt_2().pt_3().child(
        div()
            .absolute()
            .top(px(-8.))
            .left(px(10.))
            .px_1()
            .bg(t.background)
            .text_color(t.muted_foreground)
            .child(caption(title)),
    )
}

/// A panel in the surface color with a bold title and a muted note next to it.
pub fn card(title: &str, note: &str, cx: &App) -> Div {
    let t = cx.theme();
    v_flex()
        .p_4()
        .gap_2()
        .bg(t.popover)
        .border_1()
        .border_color(t.border)
        .rounded(t.radius + px(4.))
        .when(!title.is_empty(), |c| {
            c.child(
                h_flex()
                    .gap_2()
                    .child(Label::new(title.to_string()).text_sm().font_weight(FontWeight::BOLD))
                    .child(Label::new(note.to_string()).text_sm().text_color(t.muted_foreground)),
            )
        })
}

type Step = dyn Fn(i64, &mut Window, &mut App);

/// A number with up and down arrows, like a spin box.
#[derive(IntoElement)]
pub struct Spin {
    id: SharedString,
    value: i64,
    big: bool,
    on_step: Rc<Step>,
}

pub fn spin(id: impl Into<SharedString>, value: i64, on_step: impl Fn(i64, &mut Window, &mut App) + 'static) -> Spin {
    Spin {
        id: id.into(),
        value,
        big: false,
        on_step: Rc::new(on_step),
    }
}

impl Spin {
    /// Large digits, for the score.
    pub fn big(mut self) -> Self {
        self.big = true;
        self
    }
}

impl RenderOnce for Spin {
    fn render(self, _: &mut Window, cx: &mut App) -> impl IntoElement {
        let t = cx.theme();
        let (muted, hover) = (t.muted_foreground, t.secondary_hover);
        let arrow = |d: i64, name: IconName| {
            let step = self.on_step.clone();
            div()
                .id(SharedString::from(format!("{}{d}", self.id)))
                .flex_1()
                .px_1()
                .flex()
                .items_center()
                .text_color(muted)
                .hover(move |s| s.bg(hover))
                .child(Icon::new(name).size_3())
                .on_click(move |_, w, cx| step(d, w, cx))
        };
        h_flex()
            .flex_1()
            .h(px(if self.big { 38. } else { 26. }))
            .min_w(px(64.))
            .border_1()
            .border_color(t.border)
            .rounded(t.radius)
            .bg(t.input_background())
            .overflow_hidden()
            .map(|c| if self.big { c.text_xl().justify_center() } else { c.text_sm() })
            .child(
                div()
                    .flex_1()
                    .px_2()
                    .when(self.big, |c| c.text_center())
                    .child(self.value.to_string()),
            )
            .child(
                v_flex()
                    .h_full()
                    .child(arrow(1, IconName::ChevronUp))
                    .child(arrow(-1, IconName::ChevronDown)),
            )
    }
}

/// A label and its spin box.
pub fn stepper(
    id: impl Into<SharedString>,
    label: &str,
    value: i64,
    on_step: impl Fn(i64, &mut Window, &mut App) + 'static,
) -> impl IntoElement {
    h_flex()
        .gap_2()
        .items_center()
        .child(Label::new(label.to_string()).text_sm())
        .child(div().w(px(74.)).flex().child(spin(id, value, on_step)))
}

/// A link to one of the web pages ("" for the stage strike app at the root).
pub fn web_link(hub: &lightspeed_logic::hub::Hub, path: &str) -> Link {
    let port = hub.ctx.settings.get_f64("general.webserver_port", 5500.);
    let url = format!("http://{}:{port}/{path}", lightspeed_server::local_ip());
    Link::new(SharedString::from(url.clone()))
        .href(url.trim_end_matches('/').to_string())
        .child(url.trim_end_matches('/').to_string())
}

/// A line pointing at one of the web pages, e.g. "Open <link> in a browser to …".
pub fn web_page(hub: &lightspeed_logic::hub::Hub, path: &str, what: &str) -> impl IntoElement {
    h_flex()
        .gap_1()
        .text_sm()
        .child("Open")
        .child(web_link(hub, path))
        .child(format!("in a browser {what}"))
}

/// A color button whose picker calls `on_pick` with the color as "#rrggbb".
pub fn color<V: 'static>(
    window: &mut Window,
    cx: &mut Context<V>,
    on_pick: impl Fn(&mut V, String, &mut Context<V>) + 'static,
) -> Entity<ColorPickerState> {
    let state = cx.new(|cx| ColorPickerState::new(window, cx));
    cx.subscribe(&state, move |this, _, e: &ColorPickerEvent, cx| {
        let ColorPickerEvent::Change(color) = e;
        if let Some(color) = color {
            on_pick(this, hex_of(*color), cx);
        }
    })
    .detach();
    state
}

fn hex_of(color: Hsla) -> String {
    let c = Rgba::from(color);
    let byte = |v: f32| (v * 255.).round() as u8;
    format!("#{:02x}{:02x}{:02x}", byte(c.r), byte(c.g), byte(c.b))
}

/// Shows the model's color ("#rrggbb", else `fallback`).
pub fn sync_color(state: &Entity<ColorPickerState>, hex: &str, fallback: u32, window: &mut Window, cx: &mut App) {
    let color: Hsla = rgb(crate::theme::hex(hex).unwrap_or(fallback)).into();
    if state.read(cx).value().map(hex_of) != Some(hex_of(color)) {
        state.update(cx, |s, cx| s.set_value(color, window, cx));
    }
}

/// HyperDrive's default team colors
pub const TEAM_COLORS: [u32; 2] = [0xfe3636, 0x2e89ff];
