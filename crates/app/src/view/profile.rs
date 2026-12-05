//! Profile page: who you are on Steam (Web API) and what your library says about you.
use super::detail::page_column;
use super::friends::{avatar as friend_avatar, persona_label, status_color};
use super::*;

/// Calendar year of a Unix time (UTC), using Howard Hinnant's days-to-civil algorithm.
fn year_of(unix: u32) -> i64 {
    let z = unix as i64 / 86_400 + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    yoe + era * 400 + i64::from(month <= 2)
}

impl AppView {
    pub(super) fn profile_view(&mut self, t: &Theme, cx: &mut Context<Self>) -> AnyElement {
        let account = match &self.session {
            Session::SignedIn { account } => account.clone(),
            _ => String::new(),
        };
        let p = self.profile.clone().flatten();
        let no_key = matches!(self.profile, Some(None));

        // ---- identity card ----
        let name = p
            .as_ref()
            .map(|p| p.persona.clone())
            .filter(|n| !n.is_empty())
            .unwrap_or_else(|| account.clone());
        let initial = name
            .chars()
            .next()
            .map(|c| c.to_uppercase().to_string())
            .unwrap_or_default();
        let avatar = div()
            .size(px(88.))
            .flex_none()
            .rounded(px(R_LG))
            .overflow_hidden()
            .bg(t.accent.opacity(0.2))
            .flex()
            .items_center()
            .justify_center()
            .text_size(px(36.))
            .font_weight(FontWeight::BOLD)
            .text_color(t.accent)
            .child(match &self.avatar {
                Some(path) => img(path.clone())
                    .size_full()
                    .object_fit(ObjectFit::Cover)
                    .into_any_element(),
                None => div().child(initial).into_any_element(),
            });
        let mut sub: Vec<String> = Vec::new();
        if let Some(p) = &p {
            if !p.real_name.is_empty() {
                sub.push(p.real_name.clone());
            }
            if !p.country.is_empty() {
                sub.push(p.country.clone());
            }
            if p.created > 0 {
                sub.push(format!("Member since {}", year_of(p.created)));
            }
        }
        // Signed in, our own connection and chosen status are the truth; the Web API value
        // lags by minutes and only matters when we are not signed in.
        let (dot, state) = if matches!(self.session, Session::SignedIn { .. }) {
            self.my_status(t)
        } else {
            match &p {
                Some(p) if p.state > 0 => (status_color(p.state, false, t), persona_label(p.state)),
                Some(_) => (t.text3, "Offline"),
                None => (t.text3, "Signed out"),
            }
        };
        let mut who = div()
            .flex_1()
            .min_w(px(0.))
            .flex()
            .flex_col()
            .gap(px(S1))
            .child(
                div()
                    .truncate()
                    .text_size(px(T_TITLE + 4.0))
                    .font_weight(FontWeight::BOLD)
                    .child(name),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(S2))
                    .text_size(px(T_SMALL))
                    .text_color(t.text2)
                    .child(div().size(px(8.)).rounded_full().bg(dot))
                    .child(state)
                    .children((!sub.is_empty()).then(|| {
                        div()
                            .text_color(t.text3)
                            .child(format!("· {}", sub.join(" · ")))
                    })),
            );
        if let Some(p) = &p {
            if let (Some(level), Some(xp)) = (p.level, p.xp) {
                let next = p.xp_to_next.unwrap_or(0);
                // Steam levels cost 100 XP each for 0-9, 200 for 10-19, and so on.
                let per_level = 100 * (level / 10 + 1);
                let frac = 1.0 - (next as f32 / per_level as f32).min(1.0);
                who = who.child(
                    div()
                        .pt(px(S2))
                        .flex()
                        .items_center()
                        .gap(px(S3))
                        .child(
                            div()
                                .size(px(34.))
                                .flex_none()
                                .rounded_full()
                                .border_2()
                                .border_color(t.accent)
                                .flex()
                                .items_center()
                                .justify_center()
                                .font_weight(FontWeight::BOLD)
                                .text_color(t.accent)
                                .child(level.to_string()),
                        )
                        .child(
                            div()
                                .flex_1()
                                .flex()
                                .flex_col()
                                .gap(px(S1))
                                .child(div().text_size(px(T_SMALL)).text_color(t.text2).child(
                                    format!(
                                        "Level {level} · {xp} XP · {next} XP to level {}",
                                        level + 1
                                    ),
                                ))
                                .child(div().w(px(240.)).child(progress(frac, t))),
                        ),
                );
            }
        }
        let mut actions = div().flex().gap(px(S2)).pt(px(S2));
        if let Some(url) = p.as_ref().map(|p| p.url.clone()).filter(|u| !u.is_empty()) {
            actions = actions.child(
                button("open-community", "View on Steam", Kind::Secondary, true, t)
                    .on_click(cx.listener(move |_, _, _, cx| cx.open_url(&url))),
            );
        }
        actions = actions.child(
            button("profile-refresh", "Refresh", Kind::Secondary, !no_key, t)
                .on_click(cx.listener(|this, _, _, _| this.engine.send(Command::Profile))),
        );
        let identity = div()
            .p(px(S5))
            .rounded(px(R_LG))
            .bg(t.card)
            .border_1()
            .border_color(t.line)
            .flex()
            .gap(px(S5))
            .child(avatar)
            .child(who.child(actions));

        // ---- library stats (local, always available) ----
        let games = self.games.clone();
        let total_min: u64 = games.iter().map(|g| g.playtime_min as u64).sum();
        let played = games.iter().filter(|g| g.playtime_min > 0).count();
        let installed = games.iter().filter(|g| self.is_installed(g.appid)).count();
        let disk: u64 = self
            .installs
            .values()
            .filter_map(|s| match s {
                InstallState::Installed { size } => Some(*size),
                _ => None,
            })
            .sum();
        let unplayed_pct = if games.is_empty() {
            0
        } else {
            (games.len() - played) * 100 / games.len()
        };
        let mut stats: Vec<(String, String)> = vec![
            (games.len().to_string(), "Games".into()),
            (format!("{}", total_min / 60), "Hours played".into()),
            (format!("{unplayed_pct}%"), "Never played".into()),
            (installed.to_string(), "Installed".into()),
            (fmt_bytes(disk), "On disk".into()),
        ];
        let friends_online = self.friends.iter().filter(|f| f.state != 0).count();
        if !self.friends.is_empty() {
            stats.push((
                self.friends.len().to_string(),
                format!("Friends · {friends_online} online"),
            ));
        } else if let Some(f) = p.as_ref().and_then(|p| p.friends) {
            stats.push((f.to_string(), "Friends".into()));
        }
        if let Some(b) = p.as_ref().and_then(|p| p.badges) {
            stats.push((b.to_string(), "Badges".into()));
        }
        let stat_tiles = div()
            .flex()
            .flex_wrap()
            .gap(px(S3))
            .children(stats.into_iter().map(|(v, l)| {
                div()
                    .min_w(px(104.))
                    .flex_1()
                    .p(px(S4))
                    .rounded(px(R_LG))
                    .bg(t.card)
                    .border_1()
                    .border_color(t.line)
                    .flex()
                    .flex_col()
                    .gap(px(2.))
                    .child(
                        div()
                            .text_size(px(T_TITLE + 2.0))
                            .font_weight(FontWeight::BOLD)
                            .child(v),
                    )
                    .child(div().text_size(px(T_SMALL)).text_color(t.text3).child(l))
            }));

        // ---- most played: bars relative to the top game ----
        let mut top: Vec<&Game> = games.iter().filter(|g| g.playtime_min > 0).collect();
        top.sort_by_key(|g| std::cmp::Reverse(g.playtime_min));
        top.truncate(8);
        let max = top.first().map_or(1, |g| g.playtime_min.max(1)) as f32;
        let bars: Vec<AnyElement> = top
            .iter()
            .map(|g| {
                let id = g.appid;
                div()
                    .id(("top", id))
                    .h(px(H_ROW))
                    .px(px(S4))
                    .flex()
                    .items_center()
                    .gap(px(S3))
                    .cursor_pointer()
                    .hover(|s| s.bg(t.fill_hover))
                    .on_click(cx.listener(move |this, _, _, cx| this.open(id, cx)))
                    .child(
                        div()
                            .w(px(200.))
                            .flex_none()
                            .truncate()
                            .child(g.name.clone()),
                    )
                    .child(
                        div().flex_1().h(px(8.)).rounded(px(4.)).bg(t.fill).child(
                            div()
                                .h_full()
                                .rounded(px(4.))
                                .bg(t.accent)
                                .w(gpui::relative(g.playtime_min as f32 / max)),
                        ),
                    )
                    .child(
                        div()
                            .w(px(64.))
                            .flex_none()
                            .text_right()
                            .text_size(px(T_SMALL))
                            .text_color(t.text2)
                            .child(fmt_playtime(g.playtime_min)),
                    )
                    .into_any_element()
            })
            .collect();

        // ---- recently played: the Web API's two-week list, else last-played from the library ----
        let recent: Vec<(u32, String, String)> = match p.as_ref().filter(|p| !p.recent.is_empty()) {
            Some(p) => p
                .recent
                .iter()
                .map(|r| {
                    (
                        r.appid,
                        r.name.clone(),
                        format!("{} past 2 weeks", fmt_playtime(r.minutes_2weeks)),
                    )
                })
                .collect(),
            None => {
                let mut v: Vec<&Game> = games.iter().filter(|g| g.last_played > 0).collect();
                v.sort_by_key(|g| std::cmp::Reverse(g.last_played));
                v.into_iter()
                    .take(6)
                    .map(|g| (g.appid, g.name.clone(), fmt_last_played(g.last_played)))
                    .collect()
            }
        };
        let recent_row =
            div()
                .flex()
                .gap(px(S3))
                .children(recent.into_iter().map(|(id, name, sub)| {
                    div()
                        .id(("recent", id))
                        .w(px(104.))
                        .flex_none()
                        .flex()
                        .flex_col()
                        .gap(px(S1))
                        .cursor_pointer()
                        .on_click(cx.listener(move |this, _, _, cx| this.open(id, cx)))
                        .child(
                            div()
                                .w(px(104.))
                                .h(px(156.))
                                .rounded(px(R_MD))
                                .overflow_hidden()
                                .bg(t.poster)
                                .children(self.art.get(&id).map(|(path, _)| {
                                    img(path.clone()).size_full().object_fit(ObjectFit::Cover)
                                })),
                        )
                        .child(
                            div()
                                .truncate()
                                .text_size(px(T_SMALL))
                                .font_weight(FontWeight::MEDIUM)
                                .child(name),
                        )
                        .child(
                            div()
                                .truncate()
                                .text_size(px(T_CAPTION))
                                .text_color(t.text3)
                                .child(sub),
                        )
                }));

        let mut col: Vec<AnyElement> = vec![identity.into_any_element()];
        if no_key {
            col.push(
                div()
                    .p(px(S4))
                    .rounded(px(R_LG))
                    .bg(t.accent.opacity(0.1))
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(S3))
                    .child(div().text_size(px(T_SMALL)).text_color(t.text2).child(
                        "Add your Steam Web API key in Settings to see your level, badges, friends and recent playtime.",
                    ))
                    .child(button("to-settings", "Open Settings", Kind::Primary, true, t).on_click(
                        cx.listener(|this, _, window, cx| this.goto(Route::Settings, window, cx)),
                    ))
                    .into_any_element(),
            );
        }
        if friends_online > 0 {
            // In-game first, like the friends list.
            let mut on: Vec<&engine::Friend> =
                self.friends.iter().filter(|f| f.state != 0).collect();
            on.sort_by_key(|f| u8::from(f.appid == 0 && f.game.is_empty()));
            let strip = div()
                .id("friends-strip")
                .p(px(S3))
                .rounded(px(R_LG))
                .bg(t.fill)
                .flex()
                .items_center()
                .gap(px(S2))
                .cursor_pointer()
                .hover(|s| s.bg(t.fill_hover))
                .on_click(cx.listener(|this, _, window, cx| this.goto(Route::Friends, window, cx)))
                .children(on.iter().take(8).map(|f| {
                    let playing = f.appid != 0 || !f.game.is_empty();
                    div()
                        .relative()
                        .flex_none()
                        .child(friend_avatar(
                            self.url_images.get(&f.avatar),
                            &f.name,
                            32.,
                            t,
                        ))
                        .child(
                            div()
                                .absolute()
                                .bottom(px(-2.))
                                .right(px(-2.))
                                .size(px(10.))
                                .rounded_full()
                                .border_2()
                                .border_color(t.content)
                                .bg(status_color(f.state, playing, t)),
                        )
                }))
                .child(
                    div()
                        .flex_1()
                        .flex()
                        .justify_end()
                        .items_center()
                        .gap(px(S1))
                        .text_size(px(T_SMALL))
                        .text_color(t.text2)
                        .child(if friends_online > 8 {
                            format!("+{} more", friends_online - 8)
                        } else {
                            "All friends".to_string()
                        })
                        .child(icon("chevron-right", 12., t.text3)),
                );
            col.push(
                section_title("Friends Online", Some(friends_online.to_string()), t)
                    .into_any_element(),
            );
            col.push(strip.into_any_element());
        }
        col.push(section_title("Library", None, t).into_any_element());
        col.push(stat_tiles.into_any_element());
        col.push(section_title("Recently Played", None, t).into_any_element());
        col.push(recent_row.into_any_element());
        if !bars.is_empty() {
            col.push(section_title("Most Played", None, t).into_any_element());
            col.push(card_group(bars, t).into_any_element());
        }

        div()
            .size_full()
            .flex()
            .flex_col()
            .child(page_header("Profile", 0, None, None, t))
            .child(
                div()
                    .id("profile-page")
                    .flex_1()
                    .overflow_y_scroll()
                    .pt(px(S2))
                    .pb(px(S6 + 8.0))
                    .child(page_column(col).gap(px(S4))),
            )
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::year_of;

    #[test]
    fn years() {
        assert_eq!(year_of(0), 1970);
        assert_eq!(year_of(1063407589), 2003); // Sep 2003
        assert_eq!(year_of(1704067199), 2023); // 2023-12-31 23:59:59
        assert_eq!(year_of(1704067200), 2024);
    }
}
