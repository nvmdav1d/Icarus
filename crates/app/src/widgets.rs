//! Shared pieces: icons, buttons, cards, rows, page header, badges, empty states, menus.
use crate::theme::*;
use gpui::{
    div, ease_out_quint, point, prelude::*, px, relative, svg, Animation, AnimationExt, AnyElement,
    App, BoxShadow, ClickEvent, ElementId, FontWeight, Hsla, MouseButton, SharedString, Stateful,
    Window,
};
use std::time::Duration;

/// Fade (and slide `dy` px) an element in once, when `id` first appears. Runs ~10 frames, then
/// costs nothing; a new `id` plays it again. `reduce` skips it (Reduce motion).
pub fn appear<E>(id: impl Into<ElementId>, el: E, dy: f32, reduce: bool) -> AnyElement
where
    E: IntoElement + Styled + 'static,
{
    if reduce {
        return el.into_any_element();
    }
    el.with_animation(
        id,
        Animation::new(Duration::from_millis(170)).with_easing(ease_out_quint()),
        move |el, d| el.opacity(d).mt(px((1.0 - d) * dy)),
    )
    .into_any_element()
}

pub fn icon(name: &str, size: f32, color: Hsla) -> impl IntoElement {
    svg_icon(name, size, color)
}

/// macOS keyboard focus ring: a 3px halo outside the control, no layout shift.
pub fn focus_ring(t: &Theme) -> Vec<BoxShadow> {
    vec![BoxShadow {
        color: t.focus_ring,
        offset: point(px(0.), px(0.)),
        blur_radius: px(0.),
        spread_radius: px(3.),
    }]
}

/// Faint drop shadow under a raised control face (push button, switch knob, segment).
fn control_shadow(strong: bool) -> Vec<BoxShadow> {
    vec![BoxShadow {
        color: gpui::hsla(0., 0., 0., if strong { 0.3 } else { 0.12 }),
        offset: point(px(0.), px(0.5)),
        blur_radius: px(if strong { 1.5 } else { 1. }),
        spread_radius: px(0.),
    }]
}

/// Like AppKit buttons, a click does not take keyboard focus (so no focus ring after a click,
/// and a focused text field keeps its focus). Tab still reaches the control.
fn keep_focus<E: InteractiveElement>(e: E) -> E {
    e.on_mouse_down(MouseButton::Left, |_, window, _| window.prevent_default())
}

#[derive(Clone, Copy, PartialEq)]
pub enum Kind {
    /// Filled with the accent colour (the default action).
    Primary,
    /// Bordered push button.
    Secondary,
    /// Bordered push button with red text (destructive action).
    Danger,
}

/// Standard clickable control: hover, pressed, disabled and keyboard focus states.
/// A disabled button is inert; do not attach `on_click` to it.
pub fn button(
    id: impl Into<gpui::ElementId>,
    label: &str,
    kind: Kind,
    enabled: bool,
    t: &Theme,
) -> Stateful<gpui::Div> {
    let (bg, fg, hover, pressed, border) = match kind {
        Kind::Primary => (
            t.accent,
            t.accent_text,
            t.accent.opacity(0.9),
            t.accent.opacity(0.75),
            gpui::transparent_black(),
        ),
        Kind::Secondary => (
            t.control,
            t.text,
            t.control,
            t.control_pressed,
            t.control_border,
        ),
        Kind::Danger => (
            t.control,
            t.danger,
            t.control,
            t.control_pressed,
            t.control_border,
        ),
    };
    let ring = focus_ring(t);
    let mut b = div()
        .id(id)
        .h(px(H_CONTROL))
        .px(px(S3 + 2.0))
        .rounded(px(R_MD))
        .border_1()
        .border_color(border)
        .flex()
        .flex_none()
        .items_center()
        .justify_center()
        .bg(bg)
        .text_color(fg)
        .text_size(px(T_BODY))
        .font_weight(FontWeight::MEDIUM)
        .shadow(control_shadow(false))
        .child(label.to_string());
    if enabled {
        b = keep_focus(b)
            .cursor_default()
            .focusable()
            .tab_stop(true)
            .hover(move |s| s.bg(hover))
            .active(move |s| s.bg(pressed))
            .focus(move |s| s.shadow(ring));
    } else {
        b = b.opacity(0.45).cursor_default();
    }
    b
}

/// Square icon-only control. `on` tints the icon with the accent (toggled state).
pub fn icon_button(
    id: impl Into<gpui::ElementId>,
    name: &str,
    on: bool,
    enabled: bool,
    t: &Theme,
) -> Stateful<gpui::Div> {
    let (hover, pressed, ring) = (t.fill, t.fill_hover, focus_ring(t));
    let mut b = div()
        .id(id)
        .size(px(H_CONTROL))
        .flex_none()
        .rounded(px(R_MD))
        .flex()
        .items_center()
        .justify_center()
        .when(on, |d| d.bg(t.fill))
        .child(icon(name, 16., if on { t.accent } else { t.text2 }));
    if enabled {
        b = keep_focus(b)
            .cursor_default()
            .focusable()
            .tab_stop(true)
            .hover(move |s| s.bg(hover))
            .active(move |s| s.bg(pressed))
            .focus(move |s| s.shadow(ring));
    } else {
        b = b.opacity(0.45).cursor_default();
    }
    b
}

/// Control with a label, optional icon and optional count chip, for toolbars (Filter, Sort).
pub fn tool_button(
    id: impl Into<gpui::ElementId>,
    name: &str,
    label: &str,
    active_count: usize,
    open: bool,
    t: &Theme,
) -> Stateful<gpui::Div> {
    let (hover, pressed, ring) = (t.fill_hover, t.line, focus_ring(t));
    keep_focus(div().id(id))
        .h(px(H_CONTROL))
        .px(px(S2 + 2.0))
        .rounded(px(R_MD))
        .flex()
        .flex_none()
        .items_center()
        .gap(px(S1 + 2.0))
        .bg(if open { t.fill_hover } else { t.fill })
        .text_size(px(T_SMALL))
        .text_color(t.text)
        .focusable()
        .tab_stop(true)
        .hover(move |s| s.bg(hover))
        .active(move |s| s.bg(pressed))
        .focus(move |s| s.shadow(ring))
        .child(icon(name, 14., t.text2))
        .child(label.to_string())
        .children((active_count > 0).then(|| {
            div()
                .min_w(px(16.))
                .h(px(16.))
                .px(px(S1))
                .rounded_full()
                .bg(t.accent)
                .text_color(t.accent_text)
                .text_size(px(T_CAPTION))
                .flex()
                .items_center()
                .justify_center()
                .child(active_count.to_string())
        }))
}

/// macOS switch (NSSwitch, regular size 38x22): accent track when on, white knob with a soft shadow.
pub fn toggle(id: impl Into<gpui::ElementId>, on: bool, t: &Theme) -> Stateful<gpui::Div> {
    let track = if on { t.accent } else { t.fill_hover };
    let ring = focus_ring(t);
    keep_focus(div().id(id))
        .w(px(38.))
        .h(px(22.))
        .flex_none()
        .rounded(px(11.))
        .bg(track)
        .p(px(2.))
        .flex()
        .items_center()
        .focusable()
        .tab_stop(true)
        .focus(move |s| s.shadow(ring))
        .when(on, |d| d.justify_end())
        .child(
            div()
                .size(px(18.))
                .rounded(px(9.))
                .bg(gpui::white())
                .shadow(control_shadow(true)),
        )
}

pub fn progress(frac: f32, t: &Theme) -> impl IntoElement {
    div()
        .h(px(4.))
        .w_full()
        .rounded(px(2.))
        .bg(t.fill_hover)
        .child(
            div()
                .h_full()
                .rounded(px(2.))
                .bg(t.accent)
                .w(relative(frac.clamp(0.0, 1.0))),
        )
}

/// Icon-only segmented control; returns the segments so the caller can attach handlers.
pub fn segmented(id: &str, icons: &[&str], selected: usize, t: &Theme) -> Vec<Stateful<gpui::Div>> {
    icons
        .iter()
        .enumerate()
        .map(|(i, name)| {
            let sel = i == selected;
            div()
                .id(SharedString::from(format!("{id}-{i}")))
                .h(px(H_CONTROL - 6.))
                .w(px(H_CONTROL))
                .rounded(px(R_SM + 2.0))
                .flex()
                .items_center()
                .justify_center()
                .when(sel, |d| d.bg(t.control).shadow(control_shadow(false)))
                .when(!sel, |d| {
                    let h = t.fill;
                    d.hover(move |s| s.bg(h))
                })
                .child(icon(name, 14., if sel { t.text } else { t.text2 }))
        })
        .collect()
}

pub fn segmented_box(items: Vec<Stateful<gpui::Div>>, t: &Theme) -> impl IntoElement {
    div()
        .flex()
        .flex_none()
        .p(px(2.))
        .gap(px(2.))
        .rounded(px(R_MD))
        .bg(t.fill)
        .children(items.into_iter().map(IntoElement::into_any_element))
}

/// Rounded group whose rows are separated by hairlines.
pub fn card_group(rows: Vec<AnyElement>, t: &Theme) -> gpui::Div {
    let mut g = div()
        .w_full()
        .rounded(px(R_LG))
        .bg(t.fill)
        .overflow_hidden()
        .flex()
        .flex_col();
    for (i, r) in rows.into_iter().enumerate() {
        if i > 0 {
            g = g.child(div().h(px(1.)).ml(px(S4)).bg(t.line));
        }
        g = g.child(r);
    }
    g
}

/// Label (and optional sub-label) on the left, control on the right.
pub fn setting_row(label: &str, sub: &str, control: impl IntoElement, t: &Theme) -> gpui::Div {
    div()
        .min_h(px(H_ROW + 6.))
        .px(px(S4))
        .py(px(S2 - 2.0))
        .flex()
        .items_center()
        .justify_between()
        .gap(px(S3))
        .child(
            div()
                .flex_1()
                .min_w(px(0.))
                .flex()
                .flex_col()
                .child(div().child(label.to_string()))
                .children((!sub.is_empty()).then(|| {
                    div()
                        .text_size(px(T_SMALL))
                        .text_color(t.text3)
                        .child(sub.to_string())
                })),
        )
        .child(div().flex_none().child(control))
}

/// Section title used on pages (Options, News, Achievements).
pub fn section_title(text: &str, aside: Option<String>, t: &Theme) -> gpui::Div {
    div()
        .pt(px(S2))
        .flex()
        .items_baseline()
        .gap(px(S2))
        .child(
            div()
                .text_size(px(T_LEAD))
                .font_weight(FontWeight::SEMIBOLD)
                .child(text.to_string()),
        )
        .children(aside.map(|a| div().text_color(t.text3).child(a)))
}

type Handler = Box<dyn Fn(&ClickEvent, &mut Window, &mut App) + 'static>;

/// The one 52px top bar every route uses. `back` shows a chevron and the destination's name.
pub fn page_header(
    title: &str,
    count: usize,
    back: Option<(String, Handler)>,
    right: Option<AnyElement>,
    t: &Theme,
) -> AnyElement {
    let mut left = div().flex().items_center().gap(px(S3)).min_w(px(0.));
    if let Some((label, on)) = back {
        left = left.child(
            keep_focus(div().id("back"))
                .h(px(H_CONTROL))
                .pl(px(S1))
                .pr(px(S2 + 2.0))
                .rounded(px(R_MD))
                .flex()
                .items_center()
                .gap(px(2.))
                .text_color(t.accent)
                .focusable()
                .tab_stop(true)
                .hover({
                    let h = t.fill;
                    move |s| s.bg(h)
                })
                .active({
                    let h = t.fill_hover;
                    move |s| s.bg(h)
                })
                .focus({
                    let r = focus_ring(t);
                    move |s| s.shadow(r)
                })
                .on_click(on)
                .child(icon("back", 16., t.accent))
                .child(label),
        );
    }
    if !title.is_empty() {
        left = left.child(
            div()
                .flex()
                .items_baseline()
                .gap(px(S2))
                .min_w(px(0.))
                .child(
                    div()
                        .truncate()
                        .text_size(px(T_LEAD + 2.0))
                        .font_weight(FontWeight::SEMIBOLD)
                        .child(title.to_string()),
                )
                .children((count > 0).then(|| div().text_color(t.text3).child(count.to_string()))),
        );
    }
    div()
        .h(px(H_TOOLBAR))
        .w_full()
        .flex_none()
        .px(px(S5))
        .flex()
        .items_center()
        .justify_between()
        .gap(px(S3))
        .window_control_area(gpui::WindowControlArea::Drag)
        .child(left)
        .children(right)
        .into_any_element()
}

#[derive(Clone, Copy, PartialEq)]
pub enum Tone {
    Neutral,
    Accent,
    Success,
    Warn,
    Danger,
    /// On top of cover art.
    Overlay,
}

pub fn badge(text: &str, tone: Tone, t: &Theme) -> gpui::Div {
    let (bg, fg) = match tone {
        Tone::Neutral => (t.fill_hover, t.text2),
        Tone::Accent => (t.accent.opacity(0.18), t.accent),
        Tone::Success => (t.success.opacity(0.18), t.success),
        Tone::Warn => (t.warn.opacity(0.18), t.warn),
        Tone::Danger => (t.danger.opacity(0.18), t.danger),
        Tone::Overlay => (t.badge_bg, gpui::white()),
    };
    div()
        .h(px(18.))
        .px(px(S2 - 2.0))
        .rounded(px(R_SM + 1.0))
        .flex()
        .flex_none()
        .items_center()
        .bg(bg)
        .text_color(fg)
        .text_size(px(T_CAPTION))
        .font_weight(FontWeight::MEDIUM)
        .child(text.to_string())
}

pub fn empty_state(icon_name: &str, title: &str, hint: &str, t: &Theme) -> AnyElement {
    div()
        .flex_1()
        .w_full()
        .flex()
        .flex_col()
        .items_center()
        .justify_center()
        .gap(px(S2))
        .pb(px(S6))
        .child(icon(icon_name, 36., t.text3))
        .child(
            div()
                .pt(px(S1))
                .text_size(px(T_LEAD))
                .font_weight(FontWeight::MEDIUM)
                .child(title.to_string()),
        )
        .children((!hint.is_empty()).then(|| {
            div()
                .max_w(px(360.))
                .text_center()
                .text_color(t.text3)
                .child(hint.to_string())
        }))
        .into_any_element()
}

/// Neutral block that stands in for content that is still loading.
/// Static on purpose: an animation here would redraw the whole window every frame while the
/// library loads. `id` is kept for API compatibility.
pub fn skeleton(_id: impl Into<gpui::ElementId>, t: &Theme) -> impl IntoElement {
    div().size_full().rounded(px(R_MD)).bg(t.fill)
}

// ---- popover menus ----

/// Floating panel for context menus and popovers.
pub fn menu_panel(width: f32, t: &Theme) -> gpui::Div {
    div()
        .w(px(width))
        .p(px(S1))
        .rounded(px(R_MD + 2.0))
        .bg(t.card)
        .border_1()
        .border_color(t.line)
        .shadow_lg()
        .occlude()
        .flex()
        .flex_col()
        .text_size(px(T_BODY))
}

/// `icon` with its concrete type, for callers that add interaction styles.
fn svg_icon(name: &str, size: f32, color: Hsla) -> gpui::Svg {
    let path: SharedString = match crate::assets::icon_path(name) {
        Some(p) => p.into(),
        None => format!("icons/{name}.svg").into(),
    };
    svg()
        .path(path)
        .size(px(size))
        .flex_none()
        .text_color(color)
}

pub fn fmt_bytes(b: u64) -> String {
    const U: [&str; 4] = ["B", "KB", "MB", "GB"];
    let (mut v, mut i) = (b as f64, 0);
    while v >= 1000.0 && i < 3 {
        v /= 1000.0;
        i += 1;
    }
    if i >= 3 || (i > 0 && v < 10.0) {
        format!("{v:.1} {}", U[i])
    } else {
        format!("{v:.0} {}", U[i])
    }
}

pub fn fmt_playtime(min: u32) -> String {
    match min {
        0 => "Never played".into(),
        1..=59 => format!("{min} min"),
        _ => format!("{:.1} h", min as f32 / 60.0).replace(".0 h", " h"),
    }
}

pub fn fmt_last_played(unix: u32) -> String {
    if unix == 0 {
        return "Never".into();
    }
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    match now.saturating_sub(unix as u64) / 86_400 {
        0 => "Today".into(),
        1 => "Yesterday".into(),
        d @ 2..=13 => format!("{d} days ago"),
        d @ 14..=59 => format!("{} weeks ago", d / 7),
        d => format!("{} months ago", d / 30),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formats() {
        assert_eq!(fmt_bytes(0), "0 B");
        assert_eq!(fmt_bytes(1_900_000), "1.9 MB");
        assert_eq!(fmt_bytes(45_000_000), "45 MB");
        assert_eq!(fmt_bytes(12_300_000_000), "12.3 GB");
        assert_eq!(fmt_playtime(0), "Never played");
        assert_eq!(fmt_playtime(45), "45 min");
        assert_eq!(fmt_playtime(120), "2 h");
        assert_eq!(fmt_playtime(150), "2.5 h");
        assert_eq!(fmt_last_played(0), "Never");
    }
}
