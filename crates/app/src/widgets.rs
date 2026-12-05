//! Shared pieces: icons, buttons, cards, rows, page header, badges, empty states, menus.
use crate::theme::*;
use gpui::{
    div, ease_out_quint, point, prelude::*, px, relative, svg, Animation, AnimationExt, AnyElement,
    App, BoxShadow, ClickEvent, ElementId, FontWeight, Hsla, MouseButton, SharedString, Stateful,
    Window,
};
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::time::{Duration, Instant};

// ---- motion ----
//
// Every animation in the app uses these values, so the whole UI moves with one rhythm.
// Rules (learned the hard way, see STEAMAC_PERF):
// - Each animation runs once (at most 250 ms), then the element is static and costs nothing.
//   Nothing loops and nothing asks for frames while idle (a loading skeleton stays static).
// - Animations restart only when their element id changes, so ids carry what the animation
//   is about (page key, toggle state, filter key), never something that changes per keystroke.
// - Reduce motion (Prefs.reduce_motion) turns every one of them off: elements render at
//   their final state immediately.
// - Easing is always `ease_out_quint`: fast start, soft landing.

/// Durations and distances for all UI motion.
pub struct Motion {
    /// Small state changes: toggle knob, press, hover lift, selection.
    pub fast: Duration,
    /// Page transitions and fade-ups.
    pub base: Duration,
    /// How far a hovered tile rises (px).
    pub lift: f32,
    /// How far a page slides in on navigation (px).
    pub slide: f32,
}

pub const MOTION: Motion = Motion {
    fast: Duration::from_millis(120),
    base: Duration::from_millis(180),
    lift: 3.0,
    slide: 20.0,
};

/// A one-shot animation of `d` with the standard easing.
pub fn motion(d: Duration) -> Animation {
    Animation::new(d).with_easing(ease_out_quint())
}

thread_local! {
    /// Prefs.reduce_motion, set once per frame by the shell (see `set_reduce_motion`).
    static REDUCE: Cell<bool> = const { Cell::new(false) };
    /// The hovered tile (see `hover_track`).
    static HOVER: Cell<Option<u64>> = const { Cell::new(None) };
    /// The tile the pointer just left, and when: it settles back down for `fast`.
    static UNHOVER: Cell<Option<(u64, Instant)>> = const { Cell::new(None) };
    /// Current page key, whether it was a game page, and the direction it came in from.
    static PAGE: Cell<(u64, bool, Dir)> = const { Cell::new((u64::MAX, false, Dir::Up)) };
    /// Last seen value of stateful controls (toggles, segmented), and when it last changed.
    static FLIPS: RefCell<HashMap<ElementId, (u64, Option<Instant>)>> =
        RefCell::new(HashMap::new());
}

/// Call once per frame before building views: helpers without a `reduce` argument read it.
pub fn set_reduce_motion(on: bool) {
    REDUCE.with(|r| r.set(on));
}

pub fn reduce_motion() -> bool {
    REDUCE.with(Cell::get)
}

/// True while a control whose value is `value` changed within the last `fast` (it should
/// animate). The first sighting never animates, so opening a page does not play every switch.
fn recently_changed(id: &ElementId, value: u64) -> bool {
    if reduce_motion() {
        return false;
    }
    FLIPS.with(|f| {
        let mut f = f.borrow_mut();
        match f.get_mut(id) {
            None => {
                f.insert(id.clone(), (value, None));
                false
            }
            Some(e) if e.0 != value => {
                *e = (value, Some(Instant::now()));
                true
            }
            Some(e) => e.1.is_some_and(|at| at.elapsed() < MOTION.fast),
        }
    })
}

/// Fade (and slide `dy` px) an element in once, when `id` first appears. Runs ~10 frames, then
/// costs nothing; a new `id` plays it again. `reduce` skips it (Reduce motion).
pub fn appear<E>(id: impl Into<ElementId>, el: E, dy: f32, reduce: bool) -> AnyElement
where
    E: IntoElement + Styled + 'static,
{
    if reduce {
        return el.into_any_element();
    }
    el.with_animation(id, motion(MOTION.base), move |el, d| {
        el.opacity(d).mt(px((1.0 - d) * dy))
    })
    .into_any_element()
}

#[derive(Clone, Copy, PartialEq)]
enum Dir {
    /// Sideways navigation (sidebar): a short fade-up.
    Up,
    /// Into a game page: slides in from the right.
    Forward,
    /// Back out of a game page: slides in from the left.
    Back,
}

/// The page transition. `key` names the page (a new key plays it); `detail` marks game pages,
/// so going into one slides forward and leaving one slides back. Uses a relative offset, so
/// nothing is laid out again; the caller clips (overflow hidden) so the slide never covers
/// the sidebar.
pub fn page_in<E>(key: u64, detail: bool, el: E, reduce: bool) -> AnyElement
where
    E: IntoElement + Styled + 'static,
{
    let dir = PAGE.with(|p| {
        let (last, was_detail, dir) = p.get();
        if last == key {
            return dir;
        }
        // A new page: whatever was hovered on the old one is gone.
        HOVER.with(|h| h.set(None));
        UNHOVER.with(|h| h.set(None));
        let dir = match (detail, was_detail) {
            (true, _) => Dir::Forward,
            (false, true) => Dir::Back,
            _ => Dir::Up,
        };
        p.set((key, detail, dir));
        dir
    });
    if reduce {
        return el.into_any_element();
    }
    let s = MOTION.slide;
    el.with_animation(
        ElementId::NamedInteger("page".into(), key),
        motion(MOTION.base),
        move |el, d| {
            let r = 1.0 - d;
            let el = el.relative().opacity(d);
            match dir {
                Dir::Up => el.top(px(r * 8.0)),
                Dir::Forward => el.left(px(r * s)),
                Dir::Back => el.left(px(-r * s)),
            }
        },
    )
    .into_any_element()
}

/// Record a tile's hover change (from `on_hover`). Returns whether to redraw: only when
/// motion is on, since the lift is the only thing that depends on it.
pub fn hover_track(key: u64, hovered: bool) -> bool {
    if hovered {
        HOVER.with(|h| h.set(Some(key)));
    } else if HOVER.with(Cell::get) == Some(key) {
        HOVER.with(|h| h.set(None));
        UNHOVER.with(|h| h.set(Some((key, Instant::now()))));
    }
    !reduce_motion()
}

/// Hover lift for a tile's poster: rises `MOTION.lift` px while hovered, settles back after.
/// `el` must be `relative()`. A relative offset moves only the painted box, never the layout;
/// leave `MOTION.lift` of room above it so the rise is not clipped.
pub fn lift<E>(key: u64, el: E) -> AnyElement
where
    E: IntoElement + Styled + 'static,
{
    if reduce_motion() {
        return el.into_any_element();
    }
    let l = MOTION.lift;
    if HOVER.with(Cell::get) == Some(key) {
        return el
            .with_animation(
                ElementId::NamedInteger("lift-on".into(), key),
                motion(MOTION.fast),
                move |el, d| el.top(px(-l * d)),
            )
            .into_any_element();
    }
    let settling = UNHOVER
        .with(Cell::get)
        .is_some_and(|(k, at)| k == key && at.elapsed() < MOTION.base);
    if settling {
        return el
            .with_animation(
                ElementId::NamedInteger("lift-off".into(), key),
                motion(MOTION.fast),
                move |el, d| el.top(px(-l * (1.0 - d))),
            )
            .into_any_element();
    }
    el.into_any_element()
}

/// Straight blend of two colours (for short cross-fades between two states).
fn mix(a: Hsla, b: Hsla, d: f32) -> Hsla {
    // A grey has no meaningful hue: take the other colour's so the blend does not swing.
    let h = if a.s < 0.01 {
        b.h
    } else if b.s < 0.01 {
        a.h
    } else {
        a.h + (b.h - a.h) * d
    };
    gpui::hsla(
        h,
        a.s + (b.s - a.s) * d,
        a.l + (b.l - a.l) * d,
        a.a + (b.a - a.a) * d,
    )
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
            // Pressed: the face sinks (its drop shadow goes) as well as darkening.
            .active(move |s| s.bg(pressed).shadow(Vec::new()))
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
/// When flipped, the knob slides and the track cross-fades (`MOTION.fast`, once).
pub fn toggle(id: impl Into<gpui::ElementId>, on: bool, t: &Theme) -> Stateful<gpui::Div> {
    let id: ElementId = id.into();
    let (from, to) = if on {
        (t.fill_hover, t.accent)
    } else {
        (t.accent, t.fill_hover)
    };
    let ring = focus_ring(t);
    let knob = div()
        .relative()
        .size(px(18.))
        .rounded(px(9.))
        .bg(gpui::white())
        .shadow(control_shadow(true));
    // Travel of the knob: track 38 - padding 4 - knob 18.
    const TRAVEL: f32 = 16.0;
    let animate = recently_changed(&id, u64::from(on));
    let track = keep_focus(div().id(id))
        .w(px(38.))
        .h(px(22.))
        .flex_none()
        .rounded(px(11.))
        .p(px(2.))
        .flex()
        .items_center()
        .focusable()
        .tab_stop(true)
        .focus(move |s| s.shadow(ring))
        .when(on, |d| d.justify_end());
    if !animate {
        return track.bg(to).child(knob);
    }
    // Ids by state: flipping again restarts the slide (ids are scoped to this toggle's id).
    let fill = div()
        .absolute()
        .top_0()
        .left_0()
        .size_full()
        .rounded(px(11.))
        .with_animation(
            if on { "track-on" } else { "track-off" },
            motion(MOTION.fast),
            move |el, d| el.bg(mix(from, to, d)),
        );
    let knob = knob.with_animation(
        if on { "knob-on" } else { "knob-off" },
        motion(MOTION.fast),
        move |el, d| {
            let r = (1.0 - d) * TRAVEL;
            el.left(px(if on { -r } else { r }))
        },
    );
    track.relative().child(fill).child(knob)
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
/// A newly selected segment fades its raised face in (`MOTION.fast`, once).
pub fn segmented(id: &str, icons: &[&str], selected: usize, t: &Theme) -> Vec<Stateful<gpui::Div>> {
    let fade = recently_changed(
        &ElementId::Name(SharedString::from(format!("seg-{id}"))),
        selected as u64,
    );
    icons
        .iter()
        .enumerate()
        .map(|(i, name)| {
            let sel = i == selected;
            let (pressed, hover) = (t.fill_hover, t.fill);
            div()
                .id(SharedString::from(format!("{id}-{i}")))
                .h(px(H_CONTROL - 6.))
                .w(px(H_CONTROL))
                .rounded(px(R_SM + 2.0))
                .flex()
                .items_center()
                .justify_center()
                .when(sel && !fade, |d| {
                    d.bg(t.control).shadow(control_shadow(false))
                })
                .when(sel && fade, |d| {
                    d.relative()
                        .child(selection_face(R_SM + 2.0, t.control, "seg-face"))
                })
                .when(!sel, |d| {
                    d.hover(move |s| s.bg(hover)).active(move |s| s.bg(pressed))
                })
                .child(icon(name, 14., if sel { t.text } else { t.text2 }))
        })
        .collect()
}

/// The raised face of a just-selected segment, fading in once. Put it first in a
/// `relative()` segment; later children paint over it.
pub fn selection_face(radius: f32, bg: Hsla, id: &'static str) -> AnyElement {
    div()
        .absolute()
        .top_0()
        .left_0()
        .size_full()
        .rounded(px(radius))
        .bg(bg)
        .shadow(control_shadow(false))
        .with_animation(id, motion(MOTION.fast), |el, d| el.opacity(d))
        .into_any_element()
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

/// Bento card (game page widgets): icon + caption title, optional control on the right.
/// Add the body as children; pad it with `px(S4)` and end it with `pb(px(S4))`.
pub fn widget_card(
    icon_name: &str,
    title: &str,
    aside: Option<AnyElement>,
    t: &Theme,
) -> gpui::Div {
    div()
        .w_full()
        .rounded(px(R_LG))
        .bg(t.fill)
        .border_1()
        .border_color(t.line)
        .overflow_hidden()
        .flex()
        .flex_col()
        .child(
            div()
                .h(px(H_ROW))
                .px(px(S4))
                .flex()
                .flex_none()
                .items_center()
                .justify_between()
                .gap(px(S2))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(S2))
                        .child(icon(icon_name, 14., t.text3))
                        .child(
                            div()
                                .text_size(px(T_SMALL))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(t.text2)
                                .child(title.to_string()),
                        ),
                )
                .children(aside),
        )
}

/// Hover label for icon-only controls: `.tooltip(tip("Show in Finder", t))`.
pub fn tip(text: &'static str, t: &Theme) -> impl Fn(&mut Window, &mut App) -> gpui::AnyView {
    let t = *t;
    move |_, cx| cx.new(|_| Tip(text, t)).into()
}

struct Tip(&'static str, Theme);

impl gpui::Render for Tip {
    fn render(&mut self, _: &mut Window, _: &mut gpui::Context<Self>) -> impl IntoElement {
        let t = &self.1;
        div()
            .mt(px(S1))
            .px(px(S2))
            .py(px(S1))
            .rounded(px(R_SM + 1.0))
            .bg(t.card)
            .border_1()
            .border_color(t.line)
            .shadow_md()
            .text_size(px(T_SMALL))
            .text_color(t.text)
            .child(self.0)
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
