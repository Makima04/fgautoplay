//! Reusable single-line GPUI text input entity supporting typing, Backspace, and Cmd+C/V/A.

use gpui::{
    App, ClipboardItem, Context, EventEmitter, FocusHandle, Focusable, KeyDownEvent, MouseButton,
    MouseDownEvent, ParentElement, Render, Styled, Window, div, prelude::*, px,
};

use crate::theme::{
    accent_blue, bg_elevated, bg_surface, border_subtle, text_muted, text_primary,
};

#[derive(Debug, Clone)]
pub struct TextInputChanged(pub String);

pub struct TextInput {
    value: String,
    placeholder: String,
    focus_handle: FocusHandle,
}

impl EventEmitter<TextInputChanged> for TextInput {}

impl Focusable for TextInput {
    fn focus_handle(&self, _cx: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl TextInput {
    pub fn new(
        initial: impl Into<String>,
        placeholder: impl Into<String>,
        cx: &mut Context<Self>,
    ) -> Self {
        Self {
            value: initial.into(),
            placeholder: placeholder.into(),
            focus_handle: cx.focus_handle(),
        }
    }

    pub fn set_value(&mut self, value: impl Into<String>, cx: &mut Context<Self>) {
        self.value = value.into();
        cx.notify();
    }

    fn handle_key_down(&mut self, ev: &KeyDownEvent, _window: &mut Window, cx: &mut Context<Self>) {
        let ks = &ev.keystroke;
        if ks.modifiers.platform || ks.modifiers.control {
            match ks.key.as_str() {
                "v" => {
                    if let Some(item) = cx.read_from_clipboard() {
                        if let Some(text) = item.text() {
                            let clean = text.replace(['\r', '\n'], "");
                            self.value.push_str(&clean);
                            cx.emit(TextInputChanged(self.value.clone()));
                            cx.notify();
                        }
                    }
                    return;
                }
                "c" => {
                    cx.write_to_clipboard(ClipboardItem::new_string(self.value.clone()));
                    return;
                }
                "a" | "u" => {
                    // Quick clear shortcut when editing compact config fields.
                    if ks.key == "u" {
                        self.value.clear();
                        cx.emit(TextInputChanged(self.value.clone()));
                        cx.notify();
                    }
                    return;
                }
                _ => return,
            }
        }

        match ks.key.as_str() {
            "backspace" => {
                if self.value.pop().is_some() {
                    cx.emit(TextInputChanged(self.value.clone()));
                    cx.notify();
                }
            }
            "escape" | "enter" | "tab" => {}
            _ => {
                if let Some(ch) = &ks.key_char {
                    if !ch.chars().any(|c| c.is_control()) {
                        self.value.push_str(ch);
                        cx.emit(TextInputChanged(self.value.clone()));
                        cx.notify();
                    }
                }
            }
        }
    }
}

impl Render for TextInput {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let focused = self.focus_handle.is_focused(window);
        let display = if self.value.is_empty() {
            self.placeholder.clone()
        } else if focused {
            format!("{}│", self.value)
        } else {
            self.value.clone()
        };
        let is_empty = self.value.is_empty();

        div()
            .track_focus(&self.focus_handle)
            .w_full()
            .px(px(9.0))
            .py(px(5.0))
            .rounded(px(8.0))
            .bg(if focused { bg_surface() } else { bg_elevated() })
            .border_1()
            .border_color(if focused {
                accent_blue()
            } else {
                border_subtle()
            })
            .text_xs()
            .text_color(if is_empty {
                text_muted()
            } else {
                text_primary()
            })
            .cursor_text()
            .overflow_hidden()
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _ev: &MouseDownEvent, window, cx| {
                    window.focus(&this.focus_handle);
                    cx.notify();
                }),
            )
            .on_key_down(cx.listener(Self::handle_key_down))
            .child(div().truncate().child(display))
    }
}
