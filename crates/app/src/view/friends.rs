//! Friends page (owned by the friends-UI agent): your status, then friends grouped like Steam's
//! list (In-Game, Online, Offline). Shared bits (status colour/label, avatars) are used by the
//! profile page too.
use super::detail::page_column;
use super::*;
use gpui::Hsla;

/// Page-local UI state. AppView has no field for it, so it lives in a gpui global.
#[derive(Default)]
struct FriendsUi {
    /// None: decide from the size of the offline group (collapsed when it is long).
    show_offline: Option<bool>,
}
impl gpui::Global for FriendsUi {}

/// Offline groups longer than this start collapsed.
const OFFLINE_OPEN_MAX: usize = 12;

/// The status picker: (persona state, label).
const MY_STATES: [(u8, &str); 3] = [(1, "Online"), (3, "Away"), (0, "Invisible")];

pub(super) fn persona_label(state: u8) -> &'static str {
    match state {
        1 => "Online",
        2 => "Busy",
        3 => "Away",
        4 => "Snooze",
        5 => "Looking to trade",
        6 => "Looking to play",
        _ => "Offline",
    }
}

/// Status dot colour, Steam-style: green in a game, accent (blue) online, dimmed when away,
/// grey offline.
pub(super) fn status_color(state: u8, in_game: bool, t: &Theme) -> Hsla {
    match (state, in_game) {
        (0, _) => t.text3,
        (_, true) => t.success,
        (2..=4, _) => t.accent.opacity(0.55),
        _ => t.accent,
    }
}

/// "last online 3 days ago"; plain "Offline" when unknown.
fn last_online(unix: u32) -> String {
    if unix == 0 {
        return "Offline".into();
    }
    let when = fmt_last_played(unix);
    let mut c = when.chars();
    let when = match c.next() {
        Some(f) => f.to_lowercase().chain(c).collect::<String>(),
        None => when,
    };
    format!("Last online {when}")
}

fn initials(name: &str) -> String {
    name.chars()
        .find(|c| c.is_alphanumeric())
        .map(|c| c.to_uppercase().to_string())
        .unwrap_or_else(|| "?".into())
}

/// Square avatar with initials underneath; a remote image (if `url` is set and loads) on top.
/// Without an HTTP client the image fails quietly and the initials stay.
pub(super) fn avatar(url: &str, name: &str, size: f32, t: &Theme) -> AnyElement {
    div()
        .relative()
        .size(px(size))
        .flex_none()
        .rounded(px(R_SM + 1.0))
        .overflow_hidden()
        .bg(t.accent.opacity(0.18))
        .flex()
        .items_center()
        .justify_center()
        .text_size(px((size * 0.42).max(10.0)))
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(t.accent)
        .child(initials(name))
        .children((!url.is_empty()).then(|| {
            img(SharedString::from(url.to_string()))
                .absolute()
                .top_0()
                .left_0()
                .size_full()
                .object_fit(ObjectFit::Cover)
                .with_fallback(|| div().into_any_element())
        }))
        .into_any_element()
}

impl AppView {
    /// Your name for headers: the persona from the Web API, else the account name.
    pub(super) fn my_name(&self) -> String {
        let persona = self
            .profile
            .as_ref()
            .and_then(|p| p.as_ref())
            .map(|p| p.persona.clone())
            .filter(|n| !n.is_empty());
        persona.unwrap_or_else(|| match &self.session {
            Session::SignedIn { account } => account.clone(),
            _ => String::new(),
        })
    }

    /// Your own status as Steam shows it to friends: (dot colour, label).
    pub(super) fn my_status(&self, t: &Theme) -> (Hsla, &'static str) {
        if !self.online {
            return (t.warn, "Reconnecting…");
        }
        match self.prefs.persona_state {
            0 => (t.text3, "Invisible"),
            1 => (t.accent, "Online"),
            3 => (t.accent.opacity(0.55), "Away"),
            s => (status_color(s, false, t), persona_label(s)),
        }
    }

    pub(super) fn friends_view(&mut self, t: &Theme, cx: &mut Context<Self>) -> AnyElement {
        // ---- groups ----
        let mut in_game: Vec<&engine::Friend> = Vec::new();
        let mut online: Vec<&engine::Friend> = Vec::new();
        let mut offline: Vec<&engine::Friend> = Vec::new();
        for f in &self.friends {
            if f.state == 0 {
                offline.push(f);
            } else if f.appid != 0 || !f.game.is_empty() {
                in_game.push(f);
            } else {
                online.push(f);
            }
        }
        let by_name = |a: &&engine::Friend, b: &&engine::Friend| {
            a.name.to_lowercase().cmp(&b.name.to_lowercase())
        };
        in_game.sort_by(|a, b| a.game.cmp(&b.game).then_with(|| by_name(a, b)));
        // Online first, then away/busy/snooze.
        online.sort_by(|a, b| {
            u8::from(a.state != 1 && a.state < 5)
                .cmp(&u8::from(b.state != 1 && b.state < 5))
                .then_with(|| by_name(a, b))
        });
        offline.sort_by(|a, b| {
            b.last_online
                .cmp(&a.last_online)
                .then_with(|| by_name(a, b))
        });
        let show_offline = cx
            .try_global::<FriendsUi>()
            .and_then(|u| u.show_offline)
            .unwrap_or(offline.len() <= OFFLINE_OPEN_MAX);

        // ---- header: you + status picker ----
        let name = self.my_name();
        let (dot, status) = self.my_status(t);
        let me_avatar = div()
            .size(px(44.))
            .flex_none()
            .rounded(px(R_MD))
            .overflow_hidden()
            .bg(t.accent.opacity(0.18))
            .flex()
            .items_center()
            .justify_center()
            .text_size(px(T_LEAD + 2.0))
            .font_weight(FontWeight::BOLD)
            .text_color(t.accent)
            .child(match &self.avatar {
                Some(path) => img(path.clone())
                    .size_full()
                    .object_fit(ObjectFit::Cover)
                    .into_any_element(),
                None => div().child(initials(&name)).into_any_element(),
            });
        let cur = self.prefs.persona_state;
        let picker = div()
            .flex()
            .flex_none()
            .p(px(2.))
            .gap(px(2.))
            .rounded(px(R_MD))
            .bg(t.fill)
            .children(MY_STATES.iter().map(|&(state, label)| {
                let sel = cur == state;
                let hover = t.fill_hover;
                div()
                    .id(("persona", state as usize))
                    .h(px(H_CONTROL - 6.))
                    .px(px(S3))
                    .rounded(px(R_SM + 2.0))
                    .flex()
                    .items_center()
                    .gap(px(S1 + 2.0))
                    .text_size(px(T_SMALL))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(if sel { t.text } else { t.text2 })
                    .when(sel, |d| d.bg(t.control).shadow_sm())
                    .when(!sel, |d| d.hover(move |s| s.bg(hover)))
                    .child(div().size(px(7.)).rounded_full().bg(match state {
                        0 => t.text3,
                        3 => t.accent.opacity(0.55),
                        _ => t.accent,
                    }))
                    .child(label)
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if this.prefs.persona_state != state {
                            this.prefs.persona_state = state;
                            this.engine.send(Command::SetPersonaState(state));
                            cx.notify();
                        }
                    }))
            }));
        let me = div()
            .p(px(S4))
            .rounded(px(R_LG))
            .bg(t.card)
            .border_1()
            .border_color(t.line)
            .flex()
            .items_center()
            .gap(px(S3))
            .child(me_avatar)
            .child(
                div()
                    .flex_1()
                    .min_w(px(0.))
                    .flex()
                    .flex_col()
                    .gap(px(2.))
                    .child(
                        div()
                            .truncate()
                            .text_size(px(T_LEAD))
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(name),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(S1 + 2.0))
                            .text_size(px(T_SMALL))
                            .text_color(t.text2)
                            .child(div().size(px(7.)).rounded_full().bg(dot))
                            .child(status),
                    ),
            )
            .child(picker);

        let mut col: Vec<AnyElement> = Vec::new();
        if !self.online {
            col.push(
                div()
                    .px(px(S4))
                    .py(px(S2 + 2.0))
                    .rounded(px(R_LG))
                    .bg(t.warn.opacity(0.12))
                    .flex()
                    .items_center()
                    .gap(px(S2))
                    .text_size(px(T_SMALL))
                    .text_color(t.text2)
                    .child(icon("alert", 14., t.warn))
                    .child("Reconnecting to Steam… Friend status may be out of date.")
                    .into_any_element(),
            );
        }
        col.push(me.into_any_element());

        if self.friends.is_empty() {
            col.push(
                div()
                    .h(px(280.))
                    .flex()
                    .child(empty_state(
                        "search",
                        "No friends to show",
                        if self.online {
                            "Your friends appear here once Steam sends the list. Use Refresh if it does not show up."
                        } else {
                            "Your friends appear here once the connection to Steam is back."
                        },
                        t,
                    ))
                    .into_any_element(),
            );
        } else {
            if !in_game.is_empty() {
                col.push(group_title("In-Game", in_game.len(), None, t));
                let rows = in_game.iter().map(|f| self.friend_row(f, t, cx)).collect();
                col.push(card_group(rows, t).into_any_element());
            }
            if !online.is_empty() {
                col.push(group_title("Online", online.len(), None, t));
                let rows = online.iter().map(|f| self.friend_row(f, t, cx)).collect();
                col.push(card_group(rows, t).into_any_element());
            }
            if !offline.is_empty() {
                let toggle = div()
                    .id("offline-toggle")
                    .cursor_pointer()
                    .on_click(cx.listener(move |_, _, _, cx| {
                        cx.set_global(FriendsUi {
                            show_offline: Some(!show_offline),
                        });
                        cx.notify();
                    }))
                    .child(group_title("Offline", offline.len(), Some(show_offline), t));
                col.push(toggle.into_any_element());
                if show_offline {
                    let rows = offline.iter().map(|f| self.friend_row(f, t, cx)).collect();
                    col.push(card_group(rows, t).into_any_element());
                }
            }
        }

        let refresh = button(
            "friends-refresh",
            "Refresh",
            Kind::Secondary,
            self.online,
            t,
        )
        .when(self.online, |b| {
            b.on_click(cx.listener(|this, _, _, _| this.engine.send(Command::Friends)))
        })
        .into_any_element();
        div()
            .size_full()
            .flex()
            .flex_col()
            .child(page_header(
                "Friends",
                self.friends.len(),
                None,
                Some(refresh),
                t,
            ))
            .child(
                div()
                    .id("friends-page")
                    .flex_1()
                    .overflow_y_scroll()
                    .pt(px(S2))
                    .pb(px(S6 + 8.0))
                    .child(page_column(col).gap(px(S3))),
            )
            .into_any_element()
    }

    fn friend_row(&self, f: &engine::Friend, t: &Theme, cx: &mut Context<Self>) -> AnyElement {
        let playing = f.state != 0 && (f.appid != 0 || !f.game.is_empty());
        let owned = playing && f.appid != 0 && self.by_id.contains_key(&f.appid);
        let dot = status_color(f.state, playing, t);
        let group: SharedString = format!("friend-{}", f.steamid).into();
        let url = format!("https://steamcommunity.com/profiles/{}", f.steamid);

        let state_line: AnyElement = if playing {
            let game = if f.game.is_empty() {
                self.game(f.appid)
                    .map(|g| g.name.clone())
                    .unwrap_or_else(|| "In-Game".into())
            } else {
                f.game.clone()
            };
            let appid = f.appid;
            let line = div()
                .id(("friend-game", f.steamid))
                .truncate()
                .text_color(t.success)
                .child(game);
            if owned {
                line.cursor_pointer()
                    .hover(|s| s.underline())
                    .on_click(cx.listener(move |this, _, _, cx| this.open(appid, cx)))
                    .into_any_element()
            } else {
                line.into_any_element()
            }
        } else if f.state == 0 {
            div()
                .truncate()
                .text_color(t.text3)
                .child(last_online(f.last_online))
                .into_any_element()
        } else {
            div()
                .truncate()
                .text_color(t.text2)
                .child(persona_label(f.state))
                .into_any_element()
        };

        let open_url = url.clone();
        let profile_btn = button(
            ("friend-profile", f.steamid),
            "View Profile",
            Kind::Secondary,
            true,
            t,
        )
        .h(px(H_CONTROL_SM))
        .px(px(S2 + 2.0))
        .text_size(px(T_SMALL))
        .opacity(0.)
        .group_hover(group.clone(), |s| s.opacity(1.))
        .on_click(cx.listener(move |_, _, _, cx| cx.open_url(&open_url)));

        div()
            .id(("friend", f.steamid))
            .group(group)
            .h(px(52.))
            .px(px(S3))
            .flex()
            .items_center()
            .gap(px(S3))
            .hover(|s| s.bg(t.fill_hover))
            // Right-click is the quick way to the profile, like Steam's context menu.
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(move |_, _: &MouseDownEvent, _, cx| cx.open_url(&url)),
            )
            .child(
                div()
                    .relative()
                    .flex_none()
                    .child(avatar(&f.avatar, &f.name, 34., t))
                    .child(
                        div()
                            .absolute()
                            .bottom(px(-2.))
                            .right(px(-2.))
                            .size(px(10.))
                            .rounded_full()
                            .border_2()
                            .border_color(t.content)
                            .bg(dot),
                    ),
            )
            .child(
                div()
                    .flex_1()
                    .min_w(px(0.))
                    .flex()
                    .flex_col()
                    .text_size(px(T_SMALL))
                    .child(
                        div()
                            .truncate()
                            .text_size(px(T_BODY))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(if f.state == 0 { t.text2 } else { t.text })
                            .child(f.name.clone()),
                    )
                    .child(state_line),
            )
            .child(profile_btn)
            .into_any_element()
    }
}

/// Group heading with its count; `open` adds a disclosure chevron (collapsible group).
fn group_title(text: &str, count: usize, open: Option<bool>, t: &Theme) -> AnyElement {
    div()
        .pt(px(S2))
        .flex()
        .items_center()
        .gap(px(S2))
        .children(open.map(|o| {
            icon(
                if o { "chevron-down" } else { "chevron-right" },
                12.,
                t.text3,
            )
        }))
        .child(
            div()
                .text_size(px(T_SMALL))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(t.text2)
                .child(text.to_uppercase()),
        )
        .child(
            div()
                .text_size(px(T_SMALL))
                .text_color(t.text3)
                .child(count.to_string()),
        )
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::{initials, last_online};

    #[test]
    fn labels() {
        assert_eq!(last_online(0), "Offline");
        assert!(last_online(1).starts_with("Last online "));
        assert_eq!(initials("  ana"), "A");
        assert_eq!(initials(""), "?");
    }
}
