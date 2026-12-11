//! The game page: a hero with the title, one action bar, then a grid of widgets
//! (two columns when there is room, one when narrow).
use super::*;
use engine::{AppMeta, Build, Graphics};
use std::cell::RefCell;

thread_local! {
    /// Games whose screenshots were asked for, so FetchImages goes out once per game.
    static SHOTS_ASKED: RefCell<HashSet<u32>> = RefCell::new(HashSet::new());
    /// Games whose Settings widget is open (the gear in the action bar).
    static SETTINGS_OPEN: RefCell<HashSet<u32>> = RefCell::new(HashSet::new());
}

/// Centres page content and caps its width.
pub(super) fn page_column(children: Vec<AnyElement>) -> gpui::Div {
    column(PAGE_MAX_W, children)
}

fn column(max_w: f32, children: Vec<AnyElement>) -> gpui::Div {
    div().w_full().flex().justify_center().px(px(PAD)).child(
        div()
            .w_full()
            .max_w(px(max_w))
            .flex()
            .flex_col()
            .gap(px(S4))
            .children(children),
    )
}

/// The game page is wider than the settings-style pages: it is a grid.
const DETAIL_MAX_W: f32 = 1040.0;
/// Width of the right-hand column in the two-column layout.
const SIDE_W: f32 = 320.0;
/// Narrowest a widget gets; below two of these side by side the page is one column.
const MIN_WIDGET: f32 = 300.0;
const HERO_H: f32 = 300.0;

impl AppView {
    pub(super) fn detail_view(&mut self, id: u32, t: &Theme, cx: &mut Context<Self>) -> AnyElement {
        let back = self.back;
        #[allow(clippy::type_complexity)]
        let back_btn: Box<dyn Fn(&gpui::ClickEvent, &mut Window, &mut gpui::App)> =
            Box::new(cx.listener(move |this, _, _, cx| {
                this.route = back;
                cx.notify();
            }));
        let header = page_header("", 0, Some((self.back_label(), back_btn)), None, t);
        let local = engine::is_local(id);
        // Ask for store details once: an empty placeholder marks the request as sent,
        // and Event::Meta replaces it when the answer arrives.
        if !local && self.by_id.contains_key(&id) && !self.meta.contains_key(&id) {
            self.engine.send(Command::Meta(id));
            self.meta.insert(id, AppMeta::default());
        }
        // Screenshots come as local files: ask for the first few once per game.
        if let Some(m) = self.meta.get(&id) {
            let first = &m.screenshots[..m.screenshots.len().min(MAX_SHOTS)];
            if !first.is_empty()
                && !first.iter().any(|u| self.url_images.contains_key(u))
                && SHOTS_ASKED.with(|s| s.borrow_mut().insert(id))
            {
                self.engine.send(Command::FetchImages(first.to_vec()));
            }
        }
        let Some(game) = self.game(id) else {
            return div()
                .size_full()
                .flex()
                .flex_col()
                .child(header)
                .child(empty_state(
                    "alert",
                    "Game not found",
                    "It is no longer in your library.",
                    t,
                ))
                .into_any_element();
        };
        // Copy out only what the page needs; never clone the whole Game or settings per frame.
        let (name, playtime_min, last_played) =
            (game.name.clone(), game.playtime_min, game.last_played);
        let state = self.state(id).clone();
        let run = self.runs.get(&id).cloned().unwrap_or(RunState::Stopped);
        let settings_open = SETTINGS_OPEN.with(|s| s.borrow().contains(&id));

        // Two columns once the page (last frame's width) fits a widget beside the side column.
        let avail = f32::from(self.page_scroll.bounds().size.width).min(DETAIL_MAX_W + 2.0 * PAD)
            - 2.0 * PAD;
        let two = avail <= 0.0 || avail >= MIN_WIDGET + SIDE_W + S4;

        let mut top: Vec<AnyElement> =
            vec![self.action_bar(id, &state, &run, settings_open, t, cx)];
        if settings_open {
            top.push(self.settings_widget(id, &run, t, cx));
        }

        // Store details: None while loading (an empty placeholder) or for local games.
        let meta = self.meta.get(&id).filter(|m| **m != AppMeta::default());
        let loading = !local && meta.is_none();
        let stats = Some(self.stats_widget(id, playtime_min, last_played, t));
        let install = Some(self.install_widget(id, &state, &run, t, cx));
        let achs = (!local).then(|| self.achievements_widget(id, t, cx));
        let compat = if loading {
            Some(skeleton_card(
                "check-circle",
                "Compatibility & Reviews",
                2,
                t,
            ))
        } else {
            meta.map(|m| compat_reviews_widget(m, t))
        };
        let about = if loading {
            Some(skeleton_card("info", "About", 4, t))
        } else {
            meta.map(|m| self.about_widget(id, m, t, cx))
        };
        let shots = meta
            .filter(|m| !m.screenshots.is_empty())
            .map(|m| self.screenshots_widget(&m.screenshots, t));
        let dlc = meta
            .filter(|m| !m.dlc.is_empty())
            .map(|m| self.dlc_widget(id, &m.dlc, t, cx));
        let mac_build = self.installed_build.get(&id) == Some(&engine::OS_MAC);
        let req = meta
            .filter(|m| !m.requirements.is_empty() && !mac_build)
            .map(|m| self.requirements_widget(id, &m.requirements, t, cx));
        let news = self
            .news
            .get(&id)
            .filter(|n| !n.is_empty())
            .map(|items| self.news_widget(items, t, cx));

        let col = |items: Vec<Option<AnyElement>>| {
            div()
                .flex()
                .flex_col()
                .gap(px(S4))
                .children(items.into_iter().flatten())
        };
        let grid = if two {
            div()
                .w_full()
                .flex()
                .items_start()
                .gap(px(S4))
                .child(col(vec![stats, achs, about, shots]).flex_1().min_w(px(0.)))
                .child(
                    col(vec![install, compat, dlc, news, req])
                        .w(px(SIDE_W))
                        .flex_none(),
                )
        } else {
            col(vec![
                stats, install, achs, compat, about, shots, dlc, news, req,
            ])
            .w_full()
        };
        top.push(grid.into_any_element());

        div()
            .size_full()
            .flex()
            .flex_col()
            .child(header)
            .child(
                div()
                    .id("page")
                    .flex_1()
                    .min_h(px(0.))
                    .overflow_y_scroll()
                    .track_scroll(&self.page_scroll)
                    .child(self.hero_banner(id, name, meta, t))
                    .child(div().pb(px(S6 + S2)).child(column(DETAIL_MAX_W, top))),
            )
            .into_any_element()
    }

    /// Art with the title and developer · publisher · release over a scrim.
    fn hero_banner(&self, id: u32, name: String, meta: Option<&AppMeta>, t: &Theme) -> AnyElement {
        let sub = match meta {
            Some(m) => {
                let mut parts: Vec<&str> = Vec::new();
                for s in [&m.developer, &m.publisher, &m.release] {
                    if !s.is_empty() && !parts.contains(&s.as_str()) {
                        parts.push(s);
                    }
                }
                parts.join("  \u{b7}  ")
            }
            None if engine::is_local(id) => "Added from this Mac".to_string(),
            None => String::new(),
        };
        let title = div()
            .flex()
            .flex_col()
            .gap(px(S1))
            .child(
                div()
                    .truncate()
                    .text_size(px(T_DISPLAY + S1))
                    .font_weight(FontWeight::BOLD)
                    .child(name),
            )
            .when(!sub.is_empty(), |d| {
                d.child(
                    div()
                        .truncate()
                        .text_size(px(T_LEAD))
                        .text_color(t.text2)
                        .child(sub),
                )
            });
        div()
            .w_full()
            .h(px(HERO_H))
            .flex_none()
            .relative()
            .bg(t.poster)
            .overflow_hidden()
            .child(
                match self.hero.get(&id).or(self.art.get(&id).map(|(p, _)| p)) {
                    Some(p) => img(p.clone())
                        .w_full()
                        .h_full()
                        .object_fit(ObjectFit::Cover)
                        .into_any_element(),
                    None => div().into_any_element(),
                },
            )
            .child(
                div()
                    .absolute()
                    .bottom(px(0.))
                    .left(px(0.))
                    .w_full()
                    .h(px(HERO_H * 0.7))
                    .bg(gpui::linear_gradient(
                        180.,
                        gpui::linear_color_stop(t.content.opacity(0.), 0.),
                        gpui::linear_color_stop(t.content, 0.92),
                    )),
            )
            .child(
                div()
                    .absolute()
                    .bottom(px(S4))
                    .left(px(0.))
                    .w_full()
                    .child(column(DETAIL_MAX_W, vec![title.into_any_element()])),
            )
            .into_any_element()
    }

    /// Primary button, live status beside it, then the same icon buttons in every state.
    fn action_bar(
        &self,
        id: u32,
        state: &InstallState,
        run: &RunState,
        settings_open: bool,
        t: &Theme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let installed = matches!(state, InstallState::Installed { .. });
        let has_update = installed && self.updates.contains(&id);
        let queued = self.queue.iter().position(|&q| q == id);
        let plats = self.plats.get(&id).copied().unwrap_or(0);
        let both_builds =
            !engine::is_local(id) && plats & engine::OS_MAC != 0 && plats & engine::OS_WINDOWS != 0;
        let want_mac = self
            .settings
            .get(&id)
            .is_some_and(|s| s.build == Build::Mac);
        let install_label = if both_builds {
            if want_mac {
                "Install (Mac)"
            } else {
                "Install (Windows)"
            }
        } else {
            "Install"
        };
        let (label, kind, cmd, en): (&str, Kind, Command, bool) = match (state, run) {
            (_, RunState::Running) => ("Stop", Kind::Secondary, Command::Stop(id), true),
            (_, RunState::Starting) => {
                ("Starting\u{2026}", Kind::Primary, Command::Stop(id), false)
            }
            (InstallState::Installed { .. }, _) if has_update => {
                ("Update", Kind::Primary, Command::Install(id), true)
            }
            (InstallState::Installed { .. }, _) => ("Play", Kind::Primary, Command::Play(id), true),
            (InstallState::NotInstalled, _) => {
                (install_label, Kind::Primary, Command::Install(id), true)
            }
            (InstallState::Failed(_), _) => {
                ("Try Again", Kind::Primary, Command::Install(id), true)
            }
            (InstallState::Paused { .. }, _) => {
                ("Resume", Kind::Primary, Command::Install(id), true)
            }
            (InstallState::Preparing, _) => (
                "Preparing\u{2026}",
                Kind::Primary,
                Command::Pause(id),
                false,
            ),
            (InstallState::Downloading { .. }, _) => {
                ("Pause", Kind::Secondary, Command::Pause(id), true)
            }
        };
        let mut primary = button("primary", label, kind, en, t)
            .h(px(H_CONTROL + S2))
            .min_w(px(128.))
            .text_size(px(T_LEAD));
        if en {
            if matches!(cmd, Command::Install(_)) {
                primary = primary.on_click(cx.listener(move |this, _, window, cx| {
                    this.start_install(id, window, cx);
                }));
            } else {
                let eng = self.engine.clone();
                primary = primary.on_click(move |_, _, _| eng.send(cmd.clone()));
            }
        }

        // Status: one line of state, one line of detail (or the download bar).
        let size = |s: &InstallState| match s {
            InstallState::Installed { size } if *size > 0 => {
                format!("{} on disk", fmt_bytes(*size))
            }
            _ => String::new(),
        };
        let small = |s: String, c| {
            div()
                .text_size(px(T_SMALL))
                .text_color(c)
                .truncate()
                .child(s)
        };
        let (head, head_color, detail): (String, gpui::Hsla, AnyElement) = match (state, run) {
            (_, RunState::Running) => (
                "Playing now".into(),
                t.success,
                small(size(state), t.text3).into_any_element(),
            ),
            (_, RunState::Starting) => (
                "Starting\u{2026}".into(),
                t.text,
                small(String::new(), t.text3).into_any_element(),
            ),
            (InstallState::Installed { .. }, _) if has_update => (
                "Update available".into(),
                t.accent,
                small(size(state), t.text3).into_any_element(),
            ),
            (InstallState::Installed { .. }, _) => (
                "Ready to play".into(),
                t.text,
                small(size(state), t.text3).into_any_element(),
            ),
            (InstallState::NotInstalled, _) => match queued {
                Some(pos) => (
                    "Queued".into(),
                    t.text,
                    small(
                        format!("{} of {} in downloads", pos + 1, self.queue.len()),
                        t.text3,
                    )
                    .into_any_element(),
                ),
                None => (
                    "Not installed".into(),
                    t.text2,
                    small(self.platforms_text(id), t.text3).into_any_element(),
                ),
            },
            (InstallState::Failed(e), _) => (
                "Install failed".into(),
                t.danger,
                small(e.clone(), t.text3).into_any_element(),
            ),
            (InstallState::Paused { done, total }, _) => (
                format!("Paused at {}", pct(*done, *total)),
                t.text,
                small(
                    format!("{} of {}", fmt_bytes(*done), fmt_bytes(*total)),
                    t.text3,
                )
                .into_any_element(),
            ),
            (InstallState::Preparing, _) => (
                "Preparing download".into(),
                t.text,
                div().w(px(220.)).child(progress(0.0, t)).into_any_element(),
            ),
            (
                InstallState::Downloading {
                    done,
                    total,
                    bytes_per_sec,
                },
                _,
            ) => {
                let frac = if *total > 0 {
                    *done as f32 / *total as f32
                } else {
                    0.0
                };
                let eta = if *bytes_per_sec > 0 {
                    format!(" \u{b7} {} left", fmt_eta((total - done) / bytes_per_sec))
                } else {
                    String::new()
                };
                (
                    format!("Downloading {}", pct(*done, *total)),
                    t.text,
                    div()
                        .flex()
                        .items_center()
                        .gap(px(S2))
                        .child(div().w(px(160.)).flex_none().child(progress(frac, t)))
                        .child(small(
                            format!(
                                "{} of {} \u{b7} {}/s{}",
                                fmt_bytes(*done),
                                fmt_bytes(*total),
                                fmt_bytes(*bytes_per_sec),
                                eta
                            ),
                            t.text3,
                        ))
                        .into_any_element(),
                )
            }
        };
        let status = div()
            .flex_1()
            .min_w(px(0.))
            .flex()
            .flex_col()
            .gap(px(2.))
            .child(
                div()
                    .truncate()
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(head_color)
                    .child(head),
            )
            .child(detail);

        let fav = self.fav.contains(&id);
        let eng = self.engine.clone();
        let mut finder =
            icon_button("reveal", "folder", false, installed, t).tooltip(tip("Show in Finder", t));
        if installed {
            finder = finder.on_click(move |_, _, _| eng.send(Command::Reveal(id)));
        }
        let tools = div()
            .flex()
            .flex_none()
            .items_center()
            .gap(px(S1))
            .child(
                icon_button("fav", if fav { "star-fill" } else { "star" }, fav, true, t)
                    .tooltip(tip(
                        if fav {
                            "Remove from Favorites"
                        } else {
                            "Add to Favorites"
                        },
                        t,
                    ))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.toggle_favorite(id);
                        cx.notify();
                    })),
            )
            .child(
                icon_button("cover", "image", false, true, t)
                    .tooltip(tip("Change Cover", t))
                    .on_click(cx.listener(move |this, _, _, cx| this.open_cover_picker(id, cx))),
            )
            .child(finder)
            .child(
                icon_button("gear", "gear", settings_open, true, t)
                    .tooltip(tip("Game Settings", t))
                    .on_click(cx.listener(move |_, _, _, cx| {
                        toggle_settings(id);
                        cx.notify();
                    })),
            );

        div()
            .pt(px(S2))
            .flex()
            .items_center()
            .gap(px(S4))
            .child(primary)
            .child(status)
            .child(tools)
            .into_any_element()
    }

    /// "Mac and Windows" etc. from the platforms Steam reported.
    fn platforms_text(&self, id: u32) -> String {
        let p = self.plats.get(&id).copied().unwrap_or(0);
        match (p & engine::OS_MAC != 0, p & engine::OS_WINDOWS != 0) {
            (true, true) => "Mac and Windows versions".into(),
            (true, false) => "Mac version".into(),
            (false, true) => "Windows version, runs through Wine".into(),
            _ => String::new(),
        }
    }

    /// Play time, last played and achievement progress, big and at a glance.
    fn stats_widget(&self, id: u32, playtime: u32, last: u32, t: &Theme) -> AnyElement {
        let tile = |value: String, caption: &str| {
            div()
                .flex_1()
                .min_w(px(0.))
                .flex()
                .flex_col()
                .gap(px(2.))
                .child(
                    div()
                        .truncate()
                        .text_size(px(T_TITLE + S1))
                        .font_weight(FontWeight::SEMIBOLD)
                        .child(value),
                )
                .child(
                    div()
                        .text_size(px(T_SMALL))
                        .text_color(t.text3)
                        .child(caption.to_string()),
                )
        };
        let rule = || div().w(px(1.)).h(px(36.)).flex_none().bg(t.line);
        let achs = self
            .achs
            .get(&id)
            .filter(|l| !l.is_empty())
            .map(|l| (l.iter().filter(|a| a.unlocked_at > 0).count(), l.len()));
        let (hours, caption) = match playtime {
            0 => ("0 h".to_string(), "Not played yet"),
            m => (fmt_playtime(m), "Played"),
        };
        let mut row = div()
            .flex()
            .items_center()
            .gap(px(S4))
            .child(tile(hours, caption))
            .child(rule())
            .child(tile(fmt_last_played(last), "Last played"));
        if let Some((done, total)) = achs {
            row = row.child(rule()).child(tile(
                pct(done as u64, total as u64),
                &format!("{done} of {total} achievements"),
            ));
        }
        widget_card("clock", "Your Stats", None, t)
            .child(div().px(px(S4)).pb(px(S4)).child(row))
            .into_any_element()
    }

    /// Status, build, size, location, update and cloud state, plus the remove action.
    fn install_widget(
        &self,
        id: u32,
        state: &InstallState,
        run: &RunState,
        t: &Theme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let local = engine::is_local(id);
        let installed = matches!(state, InstallState::Installed { .. });
        let has_update = installed && self.updates.contains(&id);
        let running = !matches!(run, RunState::Stopped);
        let text = |s: String, c: gpui::Hsla| div().text_color(c).child(s).into_any_element();
        let (status, color) = match state {
            InstallState::Installed { .. } if has_update => ("Update available".into(), t.accent),
            InstallState::Installed { .. } => ("Installed".into(), t.success),
            InstallState::NotInstalled => match self.queue.iter().position(|&q| q == id) {
                Some(p) => (format!("Queued, {} of {}", p + 1, self.queue.len()), t.text),
                None => ("Not installed".into(), t.text2),
            },
            InstallState::Preparing => ("Preparing".into(), t.text),
            InstallState::Downloading { done, total, .. } => {
                (format!("Downloading, {}", pct(*done, *total)), t.accent)
            }
            InstallState::Paused { done, total } => {
                (format!("Paused at {}", pct(*done, *total)), t.warn)
            }
            InstallState::Failed(_) => ("Failed".into(), t.danger),
        };
        let mut rows: Vec<AnyElement> = vec![kv(
            "Status",
            div()
                .flex()
                .items_center()
                .gap(px(S2))
                .child(div().size(px(S2)).rounded_full().bg(color))
                .child(status)
                .into_any_element(),
            t,
        )];
        if let InstallState::Failed(e) = state {
            rows.push(
                div()
                    .px(px(S4))
                    .py(px(S2))
                    .text_size(px(T_SMALL))
                    .text_color(t.danger)
                    .child(e.clone())
                    .into_any_element(),
            );
        }
        let build = self.installed_build.get(&id).copied().filter(|_| installed);
        match build {
            Some(os) => rows.push(kv(
                "Version",
                text(
                    match (os == engine::OS_MAC, local) {
                        (true, true) => "Mac app",
                        (false, true) => "Windows program",
                        (true, false) => "Mac build",
                        (false, false) => "Windows build",
                    }
                    .into(),
                    t.text,
                ),
                t,
            )),
            None if !local => {
                let p = self.plats.get(&id).copied().unwrap_or(0);
                let has_mac = p & engine::OS_MAC != 0;
                let has_win = p & engine::OS_WINDOWS != 0;
                if has_mac && has_win {
                    let want_mac = self
                        .settings
                        .get(&id)
                        .is_some_and(|s| s.build == Build::Mac);
                    rows.push(kv(
                        "Build",
                        self.build_picker(id, "inst-build", want_mac, true, t, cx),
                        t,
                    ));
                } else {
                    let txt = self.platforms_text(id);
                    if !txt.is_empty() {
                        rows.push(kv("Available", text(txt, t.text2), t));
                    }
                }
            }
            None => {}
        }
        if let InstallState::Installed { size } = state {
            if *size > 0 {
                rows.push(kv("Size on disk", text(fmt_bytes(*size), t.text), t));
            }
            let eng = self.engine.clone();
            rows.push(kv(
                "Location",
                div()
                    .id("loc")
                    .flex()
                    .items_center()
                    .gap(px(S1))
                    .text_color(t.accent)
                    .cursor_pointer()
                    .on_click(move |_, _, _| eng.send(Command::Reveal(id)))
                    .child("Show in Finder")
                    .child(icon("chevron-right", 12., t.accent))
                    .into_any_element(),
                t,
            ));
        }
        if let Some(c) = self.cloud.get(&id) {
            let (s, c) = match c {
                CloudState::Syncing => ("Syncing\u{2026}".to_string(), t.text2),
                CloudState::Done {
                    downloaded,
                    uploaded,
                } if downloaded + uploaded > 0 => {
                    (format!("{downloaded} down, {uploaded} up"), t.text)
                }
                CloudState::Done { .. } => ("Up to date".to_string(), t.success),
                CloudState::Failed(e) => (e.clone(), t.danger),
            };
            rows.push(kv("Steam Cloud", text(s, c), t));
        }

        // Secondary actions live here, right-aligned, so the action bar never grows.
        let mut actions: Vec<AnyElement> = Vec::new();
        if has_update && !running {
            let eng = self.engine.clone();
            actions.push(
                button(
                    "play-anyway",
                    "Play Without Updating",
                    Kind::Secondary,
                    true,
                    t,
                )
                .on_click(move |_, _, _| eng.send(Command::Play(id)))
                .into_any_element(),
            );
        }
        if installed && !local {
            let syncing = matches!(self.cloud.get(&id), Some(CloudState::Syncing));
            let enabled = !running && !syncing;
            let label = if syncing {
                "Syncing\u{2026}"
            } else {
                "Sync Cloud Saves"
            };
            let mut b = button("sync-cloud", label, Kind::Secondary, enabled, t);
            if enabled {
                let eng = self.engine.clone();
                b = b.on_click(move |_, _, _| eng.send(Command::SyncCloud(id)));
            }
            actions.push(b.into_any_element());
        }
        if matches!(state, InstallState::Paused { .. }) {
            let eng = self.engine.clone();
            actions.push(
                button("remove-partial", "Remove Download", Kind::Danger, true, t)
                    .on_click(move |_, _, _| eng.send(Command::Uninstall(id)))
                    .into_any_element(),
            );
        }
        if installed {
            let label = if local {
                "Remove from Library\u{2026}"
            } else {
                "Uninstall\u{2026}"
            };
            let mut b = button("uninstall", label, Kind::Danger, !running, t);
            if !running {
                b =
                    b.on_click(cx.listener(move |this, _, window, cx| {
                        this.confirm_uninstall(id, window, cx)
                    }));
            }
            actions.push(b.into_any_element());
        }
        widget_card(
            if local { "folder" } else { "download" },
            if local { "On This Mac" } else { "Install" },
            None,
            t,
        )
        .child(lined(rows, t))
        .child(
            div()
                .px(px(S4))
                .pt(px(S2))
                .pb(px(if actions.is_empty() { 0. } else { S4 }))
                .flex()
                .flex_wrap()
                .justify_end()
                .gap(px(S2))
                .children(actions),
        )
        .into_any_element()
    }

    /// Progress, the 3 rarest unlocked and 3 next to unlock; "Show all" lists every one.
    fn achievements_widget(&self, id: u32, t: &Theme, cx: &mut Context<Self>) -> AnyElement {
        let Some(list) = self.achs.get(&id) else {
            return skeleton_card("trophy", "Achievements", 3, t);
        };
        if list.is_empty() {
            return widget_card("trophy", "Achievements", None, t)
                .child(empty_line("No achievements for this game", t))
                .into_any_element();
        }
        let expanded = self.ach_expanded.contains(&id);
        let rarest = self.ach_expanded.contains(&(id | ACH_RAREST));
        let has_rarity = list.iter().any(|a| a.rarity.is_some());
        let done = list.iter().filter(|a| a.unlocked_at > 0).count();
        let rar = |a: &AchievementInfo| a.rarity.unwrap_or(f32::INFINITY);

        let mut body: Vec<AnyElement> = Vec::new();
        if expanded {
            let mut order: Vec<&AchievementInfo> = list.iter().collect();
            if rarest && has_rarity {
                // Rarest first; unknown rarity last, in Steam's order.
                order.sort_by(|a, b| rar(a).total_cmp(&rar(b)));
            } else {
                // Stable: locked ones (0) keep Steam's order at the end.
                order.sort_by_key(|a| std::cmp::Reverse(a.unlocked_at));
            }
            body.extend(order.into_iter().map(|a| ach_row(a, t)));
        } else {
            let mut got: Vec<&AchievementInfo> =
                list.iter().filter(|a| a.unlocked_at > 0).collect();
            if has_rarity {
                got.sort_by(|a, b| rar(a).total_cmp(&rar(b)));
            } else {
                got.sort_by_key(|a| std::cmp::Reverse(a.unlocked_at));
            }
            // Next to unlock: the most common locked ones (the likeliest), visible ones first.
            let mut next: Vec<&AchievementInfo> =
                list.iter().filter(|a| a.unlocked_at == 0).collect();
            next.sort_by(|a, b| {
                a.hidden
                    .cmp(&b.hidden)
                    .then(b.rarity.unwrap_or(0.).total_cmp(&a.rarity.unwrap_or(0.)))
            });
            if !got.is_empty() {
                body.push(sub_caption(
                    if has_rarity {
                        "Rarest unlocked"
                    } else {
                        "Recently unlocked"
                    },
                    t,
                ));
                body.extend(got.into_iter().take(3).map(|a| ach_row(a, t)));
            }
            if !next.is_empty() {
                body.push(sub_caption("Next to unlock", t));
                body.extend(next.into_iter().take(3).map(|a| ach_row(a, t)));
            }
        }
        let sort = (expanded && has_rarity).then(|| {
            div()
                .id("ach-sort")
                .h(px(H_CONTROL_SM))
                .px(px(S2))
                .rounded(px(R_SM + 1.0))
                .flex()
                .items_center()
                .gap(px(S1))
                .text_size(px(T_SMALL))
                .text_color(t.accent)
                .cursor_pointer()
                .hover(|s| s.bg(t.fill_hover))
                .on_click(cx.listener(move |this, _, _, cx| {
                    toggle_flag(this, id | ACH_RAREST);
                    cx.notify();
                }))
                .child(icon("sort", 12., t.accent))
                .child(if rarest {
                    "Rarest first"
                } else {
                    "Recent first"
                })
                .into_any_element()
        });
        widget_card("trophy", "Achievements", sort, t)
            .child(
                div()
                    .px(px(S4))
                    .pb(px(S2))
                    .flex()
                    .items_center()
                    .gap(px(S3))
                    .child(
                        div()
                            .flex_none()
                            .text_size(px(T_TITLE))
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(format!("{done}")),
                    )
                    .child(
                        div()
                            .flex_none()
                            .text_color(t.text3)
                            .child(format!("of {}", list.len())),
                    )
                    .child(
                        div()
                            .flex_1()
                            .child(progress(done as f32 / list.len() as f32, t)),
                    )
                    .child(
                        div()
                            .flex_none()
                            .text_size(px(T_SMALL))
                            .text_color(t.text2)
                            .child(pct(done as u64, list.len() as u64)),
                    ),
            )
            .children(body)
            .child(more_row(
                "ach-more",
                if expanded {
                    "Show fewer".to_string()
                } else {
                    format!("Show all {}", list.len())
                },
                id,
                t,
                cx,
            ))
            .into_any_element()
    }

    /// Description (clamped until expanded), facts and tags.
    fn about_widget(&self, id: u32, m: &AppMeta, t: &Theme, cx: &mut Context<Self>) -> AnyElement {
        let mut card = widget_card("info", "About", None, t);
        if !m.description.is_empty() {
            let open = self.ach_expanded.contains(&(id | DESC_OPEN));
            // Rough guess at "more than five lines" without measuring text.
            let long = m.description.len() > 400 || m.description.lines().count() > 5;
            card = card.child(
                div()
                    .px(px(S4))
                    .pb(px(if long { 0. } else { S3 }))
                    .text_color(t.text2)
                    .line_height(gpui::relative(1.45))
                    .when(long && !open, |d| d.line_clamp(5))
                    .child(m.description.clone()),
            );
            if long {
                card = card.child(more_row(
                    "about-more",
                    if open { "Less" } else { "More" }.to_string(),
                    id | DESC_OPEN,
                    t,
                    cx,
                ));
            }
        }
        let mut facts: Vec<AnyElement> = Vec::new();
        let value = |s: String| div().text_color(t.text).child(s).into_any_element();
        if !m.developer.is_empty() {
            facts.push(kv("Developer", value(m.developer.clone()), t));
        }
        if !m.publisher.is_empty() && m.publisher != m.developer {
            facts.push(kv("Publisher", value(m.publisher.clone()), t));
        }
        if !m.release.is_empty() {
            facts.push(kv("Released", value(m.release.clone()), t));
        }
        if !m.genres.is_empty() {
            facts.push(kv("Genres", value(m.genres.join(", ")), t));
        }
        if !m.drm.is_empty() {
            let drm_badges = div()
                .flex()
                .flex_wrap()
                .gap(px(S1))
                .children(m.drm.iter().map(|d| {
                    let low = d.to_ascii_lowercase();
                    let tone = if low.contains("denuvo")
                        || low.contains("anti-cheat")
                        || low.contains("battleye")
                        || low.contains("vmprotect")
                    {
                        Tone::Warn
                    } else {
                        Tone::Neutral
                    };
                    badge(d, tone, t)
                }))
                .into_any_element();
            facts.push(kv("DRM", drm_badges, t));
        }
        if facts.is_empty() && m.description.is_empty() {
            card = card.child(empty_line("No store details for this game", t));
        }
        card = card.child(lined(facts, t));
        if !m.tags.is_empty() {
            card = card.child(
                div()
                    .px(px(S4))
                    .pt(px(S2))
                    .flex()
                    .flex_wrap()
                    .gap(px(S1 + 2.0))
                    .children(
                        m.tags
                            .iter()
                            .take(MAX_TAGS)
                            .map(|tag| badge(tag, Tone::Neutral, t)),
                    ),
            );
        }
        card.child(div().h(px(S4))).into_any_element()
    }

    /// Horizontal strip of store screenshots (local files once fetched); a click opens
    /// the full image in the browser.
    fn screenshots_widget(&self, urls: &[String], t: &Theme) -> AnyElement {
        let tiles = urls.iter().take(MAX_SHOTS).enumerate().map(|(i, url)| {
            let open = url.clone();
            div()
                .id(("shot", i))
                .w(px(224.))
                .h(px(126.))
                .flex_none()
                .rounded(px(R_MD))
                .overflow_hidden()
                .bg(t.poster)
                .cursor_pointer()
                .on_click(move |_, _, cx| cx.open_url(&open))
                .child(match self.url_images.get(url) {
                    Some(p) => img(p.clone())
                        .w_full()
                        .h_full()
                        .object_fit(ObjectFit::Cover)
                        .into_any_element(),
                    None => div()
                        .size_full()
                        .flex()
                        .items_center()
                        .justify_center()
                        .child(icon("image", 20., t.text3))
                        .into_any_element(),
                })
        });
        widget_card("camera", "Screenshots", None, t)
            .child(
                div().id("shots").w_full().overflow_x_scroll().child(
                    div()
                        .flex()
                        .gap(px(S2))
                        .px(px(S4))
                        .pb(px(S4))
                        .children(tiles),
                ),
            )
            .into_any_element()
    }

    /// DLC: owned ones by name, others by appid; each opens its store page.
    fn dlc_widget(&self, id: u32, dlc: &[u32], t: &Theme, cx: &mut Context<Self>) -> AnyElement {
        const COLLAPSED: usize = 5;
        let open = self.ach_expanded.contains(&(id | DLC_OPEN));
        let shown = if open {
            dlc.len()
        } else {
            COLLAPSED.min(dlc.len())
        };
        let owned = dlc.iter().filter(|d| self.by_id.contains_key(d)).count();
        let mut rows: Vec<AnyElement> = dlc[..shown]
            .iter()
            .map(|&d| {
                let game = self.game(d);
                let label = game.map_or_else(|| format!("DLC {d}"), |g| g.name.clone());
                let url = format!("https://store.steampowered.com/app/{d}/");
                list_row(("dlc", d as usize), t)
                    .on_click(move |_, _, cx| cx.open_url(&url))
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(0.))
                            .truncate()
                            .text_color(if game.is_some() { t.text } else { t.text2 })
                            .child(label),
                    )
                    .when(game.is_some(), |d| {
                        d.child(badge("Owned", Tone::Success, t))
                    })
                    .child(icon("external", 12., t.text3))
                    .into_any_element()
            })
            .collect();
        if dlc.len() > COLLAPSED {
            rows.push(more_row(
                "dlc-more",
                if open {
                    "Show fewer".to_string()
                } else {
                    format!("Show all {}", dlc.len())
                },
                id | DLC_OPEN,
                t,
                cx,
            ));
        }
        let aside = div()
            .text_size(px(T_SMALL))
            .text_color(t.text3)
            .child(format!("{owned} of {} owned", dlc.len()))
            .into_any_element();
        widget_card("plus", "Downloadable Content", Some(aside), t)
            .children(rows)
            .child(div().h(px(S2)))
            .into_any_element()
    }

    /// Official Steam news: title and date per row, opens in the browser.
    fn news_widget(&self, items: &[NewsItem], t: &Theme, cx: &mut Context<Self>) -> AnyElement {
        const MAX_NEWS: usize = 5;
        let rows = items.iter().take(MAX_NEWS).enumerate().map(|(i, n)| {
            let url = n.url.clone();
            list_row(("news", i), t)
                .h(px(H_ROW + S3))
                .on_click(cx.listener(move |_, _, _, cx| cx.open_url(&url)))
                .child(
                    div()
                        .flex_1()
                        .min_w(px(0.))
                        .flex()
                        .flex_col()
                        .child(div().truncate().child(n.title.clone()))
                        .child(
                            div()
                                .text_size(px(T_SMALL))
                                .text_color(t.text3)
                                .child(fmt_last_played(n.date)),
                        ),
                )
                .child(icon("external", 12., t.text3))
        });
        widget_card("bell", "News", None, t)
            .children(rows)
            .child(div().h(px(S2)))
            .into_any_element()
    }

    /// Minimum Windows requirements, one toggle row until opened.
    fn requirements_widget(
        &self,
        id: u32,
        text: &str,
        t: &Theme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let open = self.ach_expanded.contains(&(id | REQ_OPEN));
        widget_card("shield", "System Requirements", None, t)
            .when(open, |d| {
                d.child(
                    div()
                        .px(px(S4))
                        .text_size(px(T_SMALL))
                        .text_color(t.text2)
                        .child(text.to_string()),
                )
            })
            .child(more_row(
                "req-toggle",
                if open {
                    "Hide"
                } else {
                    "Show minimum (Windows)"
                }
                .to_string(),
                id | REQ_OPEN,
                t,
                cx,
            ))
            .child(div().h(px(S2)))
            .into_any_element()
    }

    /// Segmented `Windows | Mac` build picker shared by the Install and Game Settings cards.
    fn build_picker(
        &self,
        id: u32,
        el_prefix: &'static str,
        want_mac: bool,
        has_mac: bool,
        t: &Theme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let seg = |i: usize, label: &'static str, sel: bool, en: bool| {
            div()
                .id((el_prefix, i))
                .h(px(H_CONTROL - 6.))
                .px(px(S3))
                .rounded(px(R_SM + 1.0))
                .flex()
                .items_center()
                .justify_center()
                .text_size(px(T_SMALL))
                .when(sel, |d| {
                    d.bg(t.card).shadow_sm().font_weight(FontWeight::MEDIUM)
                })
                .text_color(if sel {
                    t.text
                } else if en {
                    t.text2
                } else {
                    t.text3
                })
                .when(en && !sel, |d| d.cursor_pointer())
                .child(label)
        };
        let mut win_seg = seg(0, "Windows", !want_mac, true);
        if want_mac {
            win_seg = win_seg.on_click(cx.listener(move |this, _, _, cx| {
                let mut n = this.settings.get(&id).cloned().unwrap_or_default();
                n.build = Build::Windows;
                this.save_settings(id, n);
                cx.notify();
            }));
        }
        let mut mac_seg = seg(1, "Mac", want_mac, has_mac);
        if has_mac && !want_mac {
            mac_seg = mac_seg.on_click(cx.listener(move |this, _, _, cx| {
                let mut n = this.settings.get(&id).cloned().unwrap_or_default();
                n.build = Build::Mac;
                this.save_settings(id, n);
                cx.notify();
            }));
        }
        segmented_box(vec![win_seg, mac_seg], t).into_any_element()
    }

    /// Settings for this game: build, compatibility layer, graphics, launch options and the
    /// Wine tools. Click handlers read the current settings when clicked, so nothing is
    /// cloned per frame.
    fn settings_widget(
        &mut self,
        id: u32,
        run: &RunState,
        t: &Theme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let installed = matches!(self.state(id), InstallState::Installed { .. });
        let default = GameSettings::default();
        let settings = self.settings.get(&id).unwrap_or(&default);
        let local = engine::is_local(id);
        // A game added from disk is whatever file was picked; its build cannot change.
        let want_mac = if local {
            self.installed_build.get(&id) == Some(&engine::OS_MAC)
        } else {
            settings.build == Build::Mac
        };
        let has_mac = self.plats.get(&id).is_some_and(|p| p & engine::OS_MAC != 0);
        let value = |s: &str| div().text_color(t.text2).child(s.to_string());
        let installed_os = if installed {
            self.installed_build.get(&id).copied()
        } else {
            None
        };
        let build_sub = match installed_os {
            Some(os) if (os == engine::OS_MAC) != want_mac => {
                if os == engine::OS_MAC {
                    "Mac build installed. Reinstall to switch to Windows."
                } else {
                    "Windows build installed. Reinstall to switch to Mac."
                }
            }
            _ if !has_mac => "No Mac version of this game",
            _ => "",
        };

        // The engine swaps builds on Install when the setting and the installed build differ.
        let switch = matches!(installed_os, Some(os) if (os == engine::OS_MAC) != want_mac);
        let can_switch = !matches!(run, RunState::Running);
        let mut rows: Vec<AnyElement> = Vec::new();
        if !local {
            rows.push(
                setting_row(
                    "Build",
                    build_sub,
                    div()
                        .flex()
                        .items_center()
                        .gap(px(S2))
                        .when(switch, |d| {
                            d.child(
                                button("switch-build", "Reinstall", Kind::Secondary, can_switch, t)
                                    .when(can_switch, |b| {
                                        b.on_click(cx.listener(move |this, _, _, _| {
                                            this.engine.send(Command::Install(id))
                                        }))
                                    }),
                            )
                        })
                        .child(self.build_picker(id, "opt-build", want_mac, has_mac, t, cx)),
                    t,
                )
                .into_any_element(),
            );
        }
        if !want_mac {
            let runner_label: &str = if self.runners.is_empty() {
                "None found"
            } else {
                match &settings.runner {
                    Some(r) => self
                        .runners
                        .iter()
                        .find(|x| &x.id == r)
                        .map(|x| x.name.as_str())
                        .unwrap_or(r.as_str()),
                    None => "Automatic",
                }
            };
            let gfx_label = match settings.graphics {
                Graphics::Auto => "Automatic",
                Graphics::D3dMetal => "D3DMetal",
                Graphics::Dxmt => "DXMT",
                Graphics::Dxvk => "DXVK",
            };
            rows.push(
                setting_row(
                    "Compatibility layer",
                    "Click to change",
                    value(runner_label),
                    t,
                )
                .id("opt-runner")
                .cursor_pointer()
                .hover(|s| s.bg(t.fill_hover))
                .on_click(cx.listener(move |this, _, _, cx| {
                    let mut n = this.settings.get(&id).cloned().unwrap_or_default();
                    let count = this.runners.len() + 1;
                    let i = match &n.runner {
                        None => 0,
                        Some(r) => this
                            .runners
                            .iter()
                            .position(|x| &x.id == r)
                            .map_or(0, |p| p + 1),
                    };
                    let next = (i + 1) % count;
                    n.runner = if next == 0 {
                        None
                    } else {
                        this.runners.get(next - 1).map(|r| r.id.clone())
                    };
                    this.save_settings(id, n);
                    cx.notify();
                }))
                .into_any_element(),
            );
            rows.push(
                setting_row("Graphics", "Click to change", value(gfx_label), t)
                    .id("opt-gfx")
                    .cursor_pointer()
                    .hover(|s| s.bg(t.fill_hover))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        let order = [
                            Graphics::Auto,
                            Graphics::D3dMetal,
                            Graphics::Dxmt,
                            Graphics::Dxvk,
                        ];
                        let mut n = this.settings.get(&id).cloned().unwrap_or_default();
                        let i = order.iter().position(|g| *g == n.graphics).unwrap_or(0);
                        n.graphics = order[(i + 1) % order.len()];
                        this.save_settings(id, n);
                        cx.notify();
                    }))
                    .into_any_element(),
            );
            rows.push(
                setting_row(
                    "Retina resolution",
                    "",
                    toggle("opt-retina", settings.retina, t).on_click(cx.listener(
                        move |this, _, _, cx| {
                            let mut n = this.settings.get(&id).cloned().unwrap_or_default();
                            n.retina = !n.retina;
                            this.save_settings(id, n);
                            cx.notify();
                        },
                    )),
                    t,
                )
                .into_any_element(),
            );
        }
        let hud_label = match settings.hud {
            engine::Hud::Default => "Default",
            engine::Hud::On => "On",
            engine::Hud::Off => "Off",
        };
        rows.push(
            setting_row(
                "Metal HUD",
                "FPS and GPU use over the game. Click to change",
                value(hud_label),
                t,
            )
            .id("opt-hud")
            .cursor_pointer()
            .hover(|s| s.bg(t.fill_hover))
            .on_click(cx.listener(move |this, _, _, cx| {
                use engine::Hud;
                let mut n = this.settings.get(&id).cloned().unwrap_or_default();
                n.hud = match n.hud {
                    Hud::Default => Hud::On,
                    Hud::On => Hud::Off,
                    Hud::Off => Hud::Default,
                };
                this.save_settings(id, n);
                cx.notify();
            }))
            .into_any_element(),
        );
        rows.push(
            setting_row(
                "Launch options",
                "",
                div().w(px(260.)).child(self.args.clone()),
                t,
            )
            .into_any_element(),
        );
        if want_mac {
            rows.push(
                div()
                    .px(px(S4))
                    .py(px(S2))
                    .text_size(px(T_SMALL))
                    .text_color(t.text3)
                    .child(
                        "Native Mac builds that need Steam may not start: \
                         steamac only provides Steam to Windows games.",
                    )
                    .into_any_element(),
            );
        }
        let wine = self.compat_rows(id, t, cx);
        let close = icon_button("settings-close", "x", false, true, t)
            .tooltip(tip("Close Settings", t))
            .on_click(cx.listener(move |_, _, _, cx| {
                toggle_settings(id);
                cx.notify();
            }))
            .into_any_element();
        widget_card("gear", "Game Settings", Some(close), t)
            .child(lined(rows, t))
            .when(!wine.is_empty(), |d| {
                d.child(div().h(px(1.)).bg(t.line))
                    .child(sub_caption("Wine tools", t))
                    .child(lined(wine, t))
            })
            .child(div().h(px(S2)))
            .into_any_element()
    }
}

/// Page toggles live in `ach_expanded` (the achievements list uses the bare appid),
/// keyed by appid with one of these bits set. Steam appids are far below them, and
/// games added from disk (LOCAL_BIT) never have store details or achievements.
const ACH_RAREST: u32 = 0x4000_0000;
const DESC_OPEN: u32 = 0x2000_0000;
const DLC_OPEN: u32 = 0x1000_0000;
const REQ_OPEN: u32 = 0x0800_0000;
/// Below this global unlock share an achievement gets a "Rare" badge.
const RARE_PCT: f32 = 10.0;
const MAX_TAGS: usize = 12;
const MAX_SHOTS: usize = 6;

fn toggle_flag(this: &mut AppView, key: u32) {
    if !this.ach_expanded.remove(&key) {
        this.ach_expanded.insert(key);
    }
}

fn toggle_settings(id: u32) {
    SETTINGS_OPEN.with(|s| {
        let mut s = s.borrow_mut();
        if !s.remove(&id) {
            s.insert(id);
        }
    });
}

fn fmt_pct(p: f32) -> String {
    if p < 1.0 {
        format!("{p:.1}%")
    } else {
        format!("{p:.0}%")
    }
}

/// Whole percent of `done` in `total`, "0%" when total is 0.
fn pct(done: u64, total: u64) -> String {
    format!("{}%", (done * 100).checked_div(total).unwrap_or(0))
}

/// Label on the left, value on the right, inside a widget.
pub(super) fn kv(label: &str, value: AnyElement, t: &Theme) -> AnyElement {
    div()
        .min_h(px(H_ROW - S1))
        .px(px(S4))
        .py(px(S2 - 2.0))
        .flex()
        .items_center()
        .justify_between()
        .gap(px(S3))
        .child(
            div()
                .flex_none()
                .text_color(t.text3)
                .child(label.to_string()),
        )
        .child(
            div()
                .min_w(px(0.))
                .flex()
                .justify_end()
                .text_right()
                .child(value),
        )
        .into_any_element()
}

/// Rows separated by inset hairlines, without a background of their own.
fn lined(rows: Vec<AnyElement>, t: &Theme) -> gpui::Div {
    let mut g = div().w_full().flex().flex_col();
    for (i, r) in rows.into_iter().enumerate() {
        if i > 0 {
            g = g.child(div().h(px(1.)).mx(px(S4)).bg(t.line));
        }
        g = g.child(r);
    }
    g
}

/// Small grey label above a group of rows in a widget.
fn sub_caption(text: &str, t: &Theme) -> AnyElement {
    div()
        .px(px(S4))
        .pt(px(S3))
        .pb(px(S1))
        .text_size(px(T_CAPTION))
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(t.text3)
        .child(text.to_uppercase())
        .into_any_element()
}

/// One quiet line for a widget with nothing to show.
fn empty_line(text: &str, t: &Theme) -> AnyElement {
    div()
        .px(px(S4))
        .pb(px(S4))
        .text_color(t.text3)
        .child(text.to_string())
        .into_any_element()
}

/// Clickable full-width row inside a widget.
fn list_row(id: impl Into<gpui::ElementId>, t: &Theme) -> gpui::Stateful<gpui::Div> {
    div()
        .id(id)
        .h(px(H_ROW - S1))
        .px(px(S4))
        .flex()
        .items_center()
        .gap(px(S3))
        .cursor_pointer()
        .hover(|s| s.bg(t.fill_hover))
}

/// A widget whose data is still loading: static grey bars, no animation.
fn skeleton_card(icon_name: &str, title: &str, lines: usize, t: &Theme) -> AnyElement {
    widget_card(icon_name, title, None, t)
        .child(
            div()
                .px(px(S4))
                .pb(px(S4))
                .flex()
                .flex_col()
                .gap(px(S2 + 2.0))
                .children((0..lines).map(|i| {
                    div()
                        .h(px(S3))
                        .w(gpui::relative(if i + 1 == lines { 0.6 } else { 1.0 }))
                        .child(skeleton(("sk", i), t))
                })),
        )
        .into_any_element()
}

/// One achievement: state mark, name and description, rarity, unlock date. Single-line
/// (no wrapping) to keep layout cheap.
fn ach_row(a: &AchievementInfo, t: &Theme) -> AnyElement {
    let unlocked = a.unlocked_at > 0;
    let secret = a.hidden && !unlocked;
    let title = if secret {
        "Hidden achievement".to_string()
    } else {
        a.display.clone()
    };
    div()
        .h(px(H_ROW + S1))
        .px(px(S4))
        .flex()
        .items_center()
        .gap(px(S3))
        .child(if unlocked {
            icon("check-circle", 16., t.success).into_any_element()
        } else {
            div()
                .size(px(14.))
                .mx(px(1.))
                .flex_none()
                .rounded_full()
                .border_1()
                .border_color(t.text3)
                .into_any_element()
        })
        .child(
            div()
                .flex_1()
                .min_w(px(0.))
                .flex()
                .flex_col()
                .child(
                    div()
                        .truncate()
                        .text_color(if unlocked { t.text } else { t.text2 })
                        .font_weight(FontWeight::MEDIUM)
                        .child(title),
                )
                .when(!secret && !a.desc.is_empty(), |d| {
                    d.child(
                        div()
                            .truncate()
                            .text_size(px(T_SMALL))
                            .text_color(t.text3)
                            .child(a.desc.clone()),
                    )
                }),
        )
        .when_some(a.rarity, |d, r| {
            d.when(r < RARE_PCT, |d| d.child(badge("Rare", Tone::Accent, t)))
                .child(
                    div()
                        .flex_none()
                        .w(px(44.))
                        .flex()
                        .justify_end()
                        .text_size(px(T_SMALL))
                        .text_color(t.text2)
                        .child(fmt_pct(r)),
                )
        })
        .into_any_element()
}

/// Metacritic score and a placeholder for community compatibility/performance reports.
fn compat_reviews_widget(m: &AppMeta, t: &Theme) -> AnyElement {
    let score = if m.metacritic > 0 {
        let c = match m.metacritic {
            75.. => t.success,
            50..=74 => t.warn,
            _ => t.danger,
        };
        div()
            .size(px(H_CONTROL))
            .rounded(px(R_SM + 2.0))
            .bg(c)
            .flex()
            .items_center()
            .justify_center()
            .text_color(t.accent_text)
            .font_weight(FontWeight::BOLD)
            .child(m.metacritic.to_string())
            .into_any_element()
    } else {
        div()
            .text_color(t.text3)
            .child("No score")
            .into_any_element()
    };
    let placeholder = div()
        .px(px(S4))
        .pt(px(S2))
        .pb(px(S3))
        .flex()
        .flex_col()
        .gap(px(S1))
        .child(
            div()
                .flex()
                .items_center()
                .justify_between()
                .child(
                    div()
                        .text_size(px(T_SMALL))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(t.text2)
                        .child("Community Reports"),
                )
                .child(badge("Coming soon", Tone::Neutral, t)),
        )
        .child(
            div()
                .text_size(px(T_SMALL))
                .text_color(t.text3)
                .line_height(gpui::relative(1.4))
                .child("User-submitted Mac compatibility, launch options, and performance notes will appear here."),
        );
    widget_card("check-circle", "Compatibility & Reviews", None, t)
        .child(lined(vec![kv("Metacritic", score, t)], t))
        .child(placeholder)
        .into_any_element()
}

/// A full-width accent text row that flips a page toggle.
fn more_row(
    el_id: &'static str,
    label: String,
    key: u32,
    t: &Theme,
    cx: &mut Context<AppView>,
) -> AnyElement {
    div()
        .id(el_id)
        .h(px(H_ROW - S1))
        .px(px(S4))
        .flex()
        .items_center()
        .text_color(t.accent)
        .cursor_pointer()
        .hover(|s| s.bg(t.fill_hover))
        .on_click(cx.listener(move |this, _, _, cx| {
            toggle_flag(this, key);
            cx.notify();
        }))
        .child(label)
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::pct;

    #[test]
    fn percent() {
        assert_eq!(pct(0, 0), "0%");
        assert_eq!(pct(1, 3), "33%");
        assert_eq!(pct(5, 5), "100%");
    }
}
