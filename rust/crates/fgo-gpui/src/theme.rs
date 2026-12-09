//! Riyo Manga Light (`FGA · APRIL EDITION`) design tokens & reusable GPUI comic primitives.

use gpui::{BoxShadow, Div, FontWeight, ParentElement, Rgba, Styled, div, hsla, point, px, rgb};

// ── Riyo Manga Light Palette ──────────────────────────────────────────────────
pub fn bg_canvas() -> Rgba {
    rgb(0xF9F3E6)
}
pub fn bg_viewport() -> Rgba {
    rgb(0x1C212C)
}
pub fn bg_chrome() -> Rgba {
    rgb(0xF3EAD6)
}
pub fn bg_surface() -> Rgba {
    rgb(0xFFFDF8)
}
pub fn bg_elevated() -> Rgba {
    rgb(0xF4EDDE)
}
pub fn bg_hover() -> Rgba {
    rgb(0xEFE3CA)
}
pub fn bg_accent_tint() -> Rgba {
    rgb(0xE2EDFF)
}

pub fn ink_outline() -> Rgba {
    rgb(0x362620)
}
pub fn border_subtle() -> Rgba {
    rgb(0xC9B89D)
}
pub fn border_divider() -> Rgba {
    rgb(0xE2D5BE)
}

pub fn text_primary() -> Rgba {
    rgb(0x362620)
}
pub fn text_secondary() -> Rgba {
    rgb(0x6B594F)
}
pub fn text_muted() -> Rgba {
    rgb(0x8F7D71)
}

pub fn accent_blue() -> Rgba {
    rgb(0x2654A6)
}
pub fn ahoge_gold() -> Rgba {
    rgb(0xFCDC80)
}
pub fn accent_amber() -> Rgba {
    rgb(0xA35B0A)
}
pub fn amber_bg() -> Rgba {
    rgb(0xFEF4CE)
}
pub fn accent_green() -> Rgba {
    rgb(0x217A5B)
}
pub fn green_bg() -> Rgba {
    rgb(0xDCF4E8)
}
pub fn accent_red() -> Rgba {
    rgb(0xC9363D)
}
pub fn red_bg() -> Rgba {
    rgb(0xFDE8E8)
}
pub fn accent_purple() -> Rgba {
    rgb(0x6B4AC2)
}

// Command Card Colors (Arts / Quick / Buster)
pub fn card_arts() -> Rgba {
    rgb(0x2B6CB0)
}
pub fn card_quick() -> Rgba {
    rgb(0x2F855A)
}
pub fn card_buster() -> Rgba {
    rgb(0xC53030)
}

/// Hard-offset comic drop shadow matching Riyo Manga Light aesthetic.
pub fn comic_shadow(offset: f32) -> Vec<BoxShadow> {
    vec![BoxShadow {
        color: hsla(0.05, 0.26, 0.17, 0.85),
        offset: point(px(offset), px(offset)),
        blur_radius: px(0.0),
        spread_radius: px(0.0),
    }]
}

/// Standard Riyo Manga comic panel card (thick ink border + hard offset shadow).
pub fn comic_card() -> Div {
    div()
        .bg(bg_surface())
        .border_2()
        .border_color(ink_outline())
        .rounded(px(10.0))
        .shadow(comic_shadow(3.0))
        .p(px(12.0))
        .flex()
        .flex_col()
        .gap(px(10.0))
}

/// Riyo Manga comic panel card with a signature tinted top header band (`#FEF4CE` / `#E2EDFF` / `#FDE8E8`).
pub fn comic_banded_card(
    title: impl Into<String>,
    header_bg: Rgba,
    header_fg: Rgba,
    right_badge: Option<Div>,
) -> (Div, Div) {
    let mut header = div()
        .w_full()
        .px(px(12.0))
        .py(px(7.0))
        .bg(header_bg)
        .border_b_2()
        .border_color(ink_outline())
        .flex()
        .items_center()
        .justify_between()
        .child(
            div()
                .text_sm()
                .font_weight(FontWeight::EXTRA_BOLD)
                .text_color(header_fg)
                .child(title.into()),
        );
    if let Some(b) = right_badge {
        header = header.child(b);
    }

    let outer = div()
        .bg(bg_surface())
        .border_2()
        .border_color(ink_outline())
        .rounded(px(10.0))
        .shadow(comic_shadow(3.0))
        .overflow_hidden()
        .flex()
        .flex_col()
        .child(header);

    let body = div().p(px(12.0)).flex().flex_col().gap(px(9.0));
    (outer, body)
}

/// Compact pill badge with ink border.
pub fn badge(label: impl Into<String>, bg: Rgba, fg: Rgba) -> Div {
    div()
        .px(px(8.0))
        .py(px(2.0))
        .rounded(px(999.0))
        .bg(bg)
        .border_1()
        .border_color(ink_outline())
        .text_xs()
        .font_weight(FontWeight::BOLD)
        .text_color(fg)
        .child(label.into())
}

/// Primary comic action button (bold ink border + hard shadow).
pub fn primary_button(label: impl Into<String>, bg: Rgba, fg: Rgba) -> Div {
    div()
        .px(px(13.0))
        .py(px(6.0))
        .rounded(px(9.0))
        .bg(bg)
        .border_2()
        .border_color(ink_outline())
        .shadow(comic_shadow(2.0))
        .text_sm()
        .font_weight(FontWeight::BOLD)
        .text_color(fg)
        .cursor_pointer()
        .child(label.into())
}

/// Secondary tactile comic button.
pub fn secondary_button(label: impl Into<String>, active: bool) -> Div {
    let bg = if active { ahoge_gold() } else { bg_elevated() };
    let fg = if active { ink_outline() } else { text_primary() };
    div()
        .px(px(9.0))
        .py(px(4.0))
        .rounded(px(8.0))
        .bg(bg)
        .border_1()
        .border_color(if active { ink_outline() } else { border_subtle() })
        .text_xs()
        .font_weight(if active {
            FontWeight::BOLD
        } else {
            FontWeight::SEMIBOLD
        })
        .text_color(fg)
        .cursor_pointer()
        .child(label.into())
}
