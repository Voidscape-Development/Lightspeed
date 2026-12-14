//! Small helpers over gpui-component: inputs and selects kept in step with the model.

use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::input::{InputEvent, InputState};
use gpui_kit::component::label::Label;
use gpui_kit::component::select::{SelectEvent, SelectState};
use gpui_kit::component::{Sizable, h_flex};
use gpui_kit::*;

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

/// A value with - and + buttons.
pub fn stepper(
    id: impl Into<SharedString>,
    label: &str,
    value: i64,
    on_step: impl Fn(i64, &mut Window, &mut App) + Clone + 'static,
) -> impl IntoElement {
    let id: SharedString = id.into();
    let down = on_step.clone();
    h_flex()
        .gap_1()
        .items_center()
        .child(Label::new(label.to_string()).text_sm())
        .child(
            Button::new(SharedString::from(format!("{id}-down")))
                .small()
                .ghost()
                .label("−")
                .on_click(move |_, w, cx| down(-1, w, cx)),
        )
        .child(div().min_w(px(24.)).text_center().child(value.to_string()))
        .child(
            Button::new(SharedString::from(format!("{id}-up")))
                .small()
                .ghost()
                .label("+")
                .on_click(move |_, w, cx| on_step(1, w, cx)),
        )
}
