//! The game page.
use super::*;
use engine::{Build, Graphics};

/// Centres page content and caps its width.
pub(super) fn page_column(children: Vec<AnyElement>) -> gpui::Div {
    div().w_full().flex().justify_center().px(px(PAD)).child(
        div()
            .w_full()
            .max_w(px(PAGE_MAX_W))
            .flex()
            .flex_col()
            .gap(px(S4))
            .children(children),
    )
}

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
        // Ask for store details once: an empty placeholder marks the request as sent,
        // and Event::Meta replaces it when the answer arrives.
        if !engine::is_local(id) && self.by_id.contains_key(&id) && !self.meta.contains_key(&id) {
            self.engine.send(Command::Meta(id));
            self.meta.insert(id, engine::AppMeta::default());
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
        let installed = matches!(state, InstallState::Installed { .. });
        let fav = self.fav.contains(&id);
        let has_update = installed && self.updates.contains(&id);
        let (deck, metacritic) = self
            .meta
            .get(&id)
            .map_or((0, 0), |m| (m.deck, m.metacritic));

        // Title over the bottom of the hero, with platform/Deck/Metacritic badges.
        let mut title = div().flex().items_center().gap(px(S3)).child(
            div()
                .min_w(px(0.))
                .truncate()
                .text_size(px(T_DISPLAY))
                .font_weight(FontWeight::BOLD)
                .child(name),
        );
        if installed {
            match self.installed_build.get(&id) {
                Some(&os) if os == engine::OS_MAC => {
                    title = title.child(badge("Mac", Tone::Neutral, t));
                }
                Some(_) => title = title.child(badge("Windows", Tone::Neutral, t)),
                None => {}
            }
        }
        match deck {
            3 => title = title.child(badge("Steam Deck Verified", Tone::Success, t)),
            2 => title = title.child(badge("Steam Deck Playable", Tone::Warn, t)),
            _ => {}
        }
        if metacritic > 0 {
            let tone = match metacritic {
                75.. => Tone::Success,
                50..=74 => Tone::Warn,
                _ => Tone::Danger,
            };
            title = title.child(badge(&format!("Metacritic {metacritic}"), tone, t));
        }

        let hero = div()
            .w_full()
            .h(px(260.))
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
                    .h(px(120.))
                    .bg(gpui::linear_gradient(
                        180.,
                        gpui::linear_color_stop(t.content.opacity(0.), 0.),
                        gpui::linear_color_stop(t.content, 1.),
                    )),
            )
            .child(
                div()
                    .absolute()
                    .bottom(px(S3))
                    .left(px(0.))
                    .w_full()
                    .child(page_column(vec![title.into_any_element()])),
            );

        // main action
        let mut actions = div().flex().items_center().gap(px(S2 + 2.0));
        let mut info: Option<AnyElement> = None;
        let eng = self.engine.clone();
        let act = |label: &str, k: Kind, name: &'static str, cmd: Command, en: bool| {
            let b = button(name, label, k, en, t);
            if en {
                let eng = eng.clone();
                b.on_click(move |_, _, _| eng.send(cmd.clone()))
                    .into_any_element()
            } else {
                b.into_any_element()
            }
        };
        match (&state, &run) {
            (_, RunState::Running) => {
                actions = actions.child(act(
                    "Stop",
                    Kind::Secondary,
                    "stop",
                    Command::Stop(id),
                    true,
                ))
            }
            (_, RunState::Starting) => {
                actions = actions.child(act(
                    "Starting…",
                    Kind::Primary,
                    "starting",
                    Command::Stop(id),
                    false,
                ))
            }
            (InstallState::Installed { .. }, _) if has_update => {
                actions = actions
                    .child(act(
                        "Update",
                        Kind::Primary,
                        "update",
                        Command::Install(id),
                        true,
                    ))
                    .child(act(
                        "Play",
                        Kind::Secondary,
                        "play",
                        Command::Play(id),
                        true,
                    ))
            }
            (InstallState::Installed { .. }, _) => {
                actions = actions.child(act("Play", Kind::Primary, "play", Command::Play(id), true))
            }
            (InstallState::NotInstalled, _) => {
                actions = actions.child(act(
                    "Install",
                    Kind::Primary,
                    "install",
                    Command::Install(id),
                    true,
                ))
            }
            (InstallState::Failed(e), _) => {
                actions = actions.child(act(
                    "Try again",
                    Kind::Primary,
                    "retry",
                    Command::Install(id),
                    true,
                ));
                info = Some(
                    div()
                        .text_size(px(T_SMALL))
                        .text_color(t.danger)
                        .child(e.clone())
                        .into_any_element(),
                );
            }
            (InstallState::Paused { .. }, _) => {
                actions = actions
                    .child(act(
                        "Resume",
                        Kind::Primary,
                        "resume",
                        Command::Install(id),
                        true,
                    ))
                    .child(act(
                        "Remove",
                        Kind::Danger,
                        "remove-partial",
                        Command::Uninstall(id),
                        true,
                    ));
            }
            (InstallState::Preparing, _) => {
                actions = actions.child(act(
                    "Preparing…",
                    Kind::Primary,
                    "prep",
                    Command::Pause(id),
                    false,
                ))
            }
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
                actions = actions.child(act(
                    "Pause",
                    Kind::Secondary,
                    "pause",
                    Command::Pause(id),
                    true,
                ));
                let eta = if *bytes_per_sec > 0 {
                    format!(" · {} left", fmt_eta((total - done) / bytes_per_sec))
                } else {
                    String::new()
                };
                info = Some(
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(S2 - 2.0))
                        .w(px(360.))
                        .child(progress(frac, t))
                        .child(
                            div()
                                .text_size(px(T_SMALL))
                                .text_color(t.text2)
                                .child(format!(
                                    "{} of {} · {}/s{}",
                                    fmt_bytes(*done),
                                    fmt_bytes(*total),
                                    fmt_bytes(*bytes_per_sec),
                                    eta
                                )),
                        )
                        .into_any_element(),
                );
            }
        }
        actions = actions.child(
            icon_button("fav", if fav { "star-fill" } else { "star" }, fav, true, t).on_click(
                cx.listener(move |this, _, _, cx| {
                    this.toggle_favorite(id);
                    cx.notify();
                }),
            ),
        );
        if installed {
            let eng = self.engine.clone();
            actions = actions.child(
                button("reveal", "Show in Finder", Kind::Secondary, true, t)
                    .on_click(move |_, _, _| eng.send(Command::Reveal(id))),
            );
        }

        // Summary chips: play time, last played, size, achievements.
        let chip = |ic: &str, text: String| {
            div()
                .h(px(24.))
                .px(px(S2 + 2.0))
                .rounded(px(12.))
                .bg(t.fill)
                .flex()
                .flex_none()
                .items_center()
                .gap(px(S1 + 2.0))
                .text_size(px(T_SMALL))
                .text_color(t.text2)
                .child(icon(ic, 12., t.text3))
                .child(text)
        };
        let mut chips = div()
            .flex()
            .flex_wrap()
            .items_center()
            .gap(px(S2))
            .child(chip(
                "controller",
                format!("{} played", fmt_playtime(playtime_min)),
            ))
            .child(chip(
                "recent",
                format!("Last played {}", fmt_last_played(last_played)),
            ));
        if let InstallState::Installed { size } = &state {
            chips = chips.child(chip("folder", fmt_bytes(*size)));
        }
        if let Some(list) = self.achs.get(&id).filter(|l| !l.is_empty()) {
            let done = list.iter().filter(|a| a.unlocked_at > 0).count();
            chips = chips.child(
                chip("check", format!("{done} / {} achievements", list.len())).child(
                    div()
                        .w(px(60.))
                        .child(progress(done as f32 / list.len() as f32, t)),
                ),
            );
        }

        let mut col: Vec<AnyElement> = vec![actions.into_any_element()];
        if let Some(i) = info {
            col.push(i);
        }
        let downloading = matches!(
            state,
            InstallState::Downloading { .. } | InstallState::Preparing
        );
        if let Some(pos) = self
            .queue
            .iter()
            .position(|&q| q == id)
            .filter(|_| !downloading)
        {
            col.push(
                div()
                    .flex()
                    .items_center()
                    .gap(px(S2))
                    .text_size(px(T_SMALL))
                    .text_color(t.text2)
                    .child(icon("download", 14., t.text3))
                    .child(format!(
                        "In download queue: {} of {}",
                        pos + 1,
                        self.queue.len()
                    ))
                    .into_any_element(),
            );
        }
        col.push(chips.into_any_element());
        if let Some(c) = self.cloud.get(&id) {
            let (text, color) = match c {
                CloudState::Syncing => ("Syncing saves with Steam Cloud…".to_string(), t.text2),
                CloudState::Done {
                    downloaded,
                    uploaded,
                } if downloaded + uploaded > 0 => (
                    format!("Steam Cloud: {downloaded} downloaded, {uploaded} uploaded"),
                    t.text2,
                ),
                CloudState::Done { .. } => {
                    ("Saves are up to date with Steam Cloud".to_string(), t.text3)
                }
                CloudState::Failed(e) => (e.clone(), t.danger),
            };
            col.push(
                div()
                    .text_size(px(T_SMALL))
                    .text_color(color)
                    .child(text)
                    .into_any_element(),
            );
        }
        if let Some(m) = self.meta.get(&id) {
            if let Some(about) = self.about_section(id, m, t, cx) {
                col.push(about);
            }
            if !m.screenshots.is_empty() {
                col.push(screenshots_section(&m.screenshots, t));
            }
        }
        col.push(self.options_section(id, installed, &run, t, cx));
        col.push(self.compat_section(id, t, cx));
        if let Some(list) = self.achs.get(&id).filter(|l| !l.is_empty()) {
            col.push(self.achievements_section(id, list, t, cx));
        }
        if let Some(m) = self.meta.get(&id) {
            if !m.dlc.is_empty() {
                col.push(self.dlc_section(id, &m.dlc, t, cx));
            }
            if !m.requirements.is_empty() {
                col.push(self.requirements_section(id, &m.requirements, t, cx));
            }
        }
        if let Some(items) = self.news.get(&id).filter(|n| !n.is_empty()) {
            col.push(self.news_section(items, t, cx));
        }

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
                    .child(hero)
                    .child(div().pb(px(S6 + 8.0)).child(page_column(col))),
            )
            .into_any_element()
    }

    /// The Options card. Click handlers read the current settings when clicked,
    /// so nothing is cloned per frame.
    fn options_section(
        &self,
        id: u32,
        installed: bool,
        run: &RunState,
        t: &Theme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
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

        // Build picker: Windows / Mac. Auto counts as Windows.
        let seg = |i: usize, label: &'static str, sel: bool, en: bool| {
            div()
                .id(("opt-build", i))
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
        let mut rows: Vec<AnyElement> =
            vec![setting_row(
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
                    .child(segmented_box(vec![win_seg, mac_seg], t)),
                t,
            )
            .into_any_element()];

        if local {
            rows.clear();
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
        rows.push(
            setting_row(
                "Launch options",
                "",
                div().w(px(260.)).child(self.args.clone()),
                t,
            )
            .into_any_element(),
        );
        if installed {
            rows.push(
                setting_row(
                    if local { "Remove" } else { "Uninstall" },
                    if local {
                        "Takes it out of your library; the files stay where they are"
                    } else {
                        "Removes the game files from this Mac"
                    },
                    button(
                        "uninstall",
                        if local {
                            "Remove from Library"
                        } else {
                            "Remove from Mac"
                        },
                        Kind::Danger,
                        !matches!(run, RunState::Running),
                        t,
                    )
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.confirm_uninstall(id, window, cx)
                    })),
                    t,
                )
                .into_any_element(),
            );
        }

        div()
            .flex()
            .flex_col()
            .gap(px(S2 + 2.0))
            .child(section_title("Options", None, t))
            .child(card_group(rows, t))
            .when(want_mac, |d| {
                d.child(
                    div()
                        .px(px(S4))
                        .text_size(px(T_SMALL))
                        .text_color(t.text3)
                        .child(
                            "Native Mac builds that need Steam may not start: \
                             steamac only provides Steam to Windows games.",
                        ),
                )
            })
            .into_any_element()
    }

    /// Official Steam news: title and date per row, opens in the browser.
    fn news_section(&self, items: &[NewsItem], t: &Theme, cx: &mut Context<Self>) -> AnyElement {
        const MAX_NEWS: usize = 8;
        let rows = items
            .iter()
            .take(MAX_NEWS)
            .enumerate()
            .map(|(i, n)| {
                let url = n.url.clone();
                div()
                    .id(("news", i))
                    .min_h(px(H_ROW))
                    .px(px(S4))
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(S3))
                    .cursor_pointer()
                    .hover(|s| s.bg(t.fill_hover))
                    .on_click(cx.listener(move |_, _, _, cx| cx.open_url(&url)))
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(0.))
                            .truncate()
                            .child(n.title.clone()),
                    )
                    .child(
                        div()
                            .flex_none()
                            .text_size(px(T_SMALL))
                            .text_color(t.text3)
                            .child(fmt_last_played(n.date)),
                    )
                    .into_any_element()
            })
            .collect();
        div()
            .flex()
            .flex_col()
            .gap(px(S2 + 2.0))
            .child(section_title("Steam News", None, t))
            .child(card_group(rows, t))
            .into_any_element()
    }

    /// Unlocked first (newest first), then locked. Shows a few unless expanded;
    /// rows are single-line (no text wrapping) to keep layout cheap.
    fn achievements_section(
        &self,
        id: u32,
        list: &[AchievementInfo],
        t: &Theme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        const COLLAPSED: usize = 12;
        let expanded = self.ach_expanded.contains(&id);
        let rarest = self.ach_expanded.contains(&(id | ACH_RAREST));
        let has_rarity = list.iter().any(|a| a.rarity.is_some());
        let done = list.iter().filter(|a| a.unlocked_at > 0).count();
        let mut order: Vec<&AchievementInfo> = list.iter().collect();
        if rarest && has_rarity {
            // Rarest first; unknown rarity last, in Steam's order.
            order.sort_by(|a, b| {
                a.rarity
                    .unwrap_or(f32::INFINITY)
                    .total_cmp(&b.rarity.unwrap_or(f32::INFINITY))
            });
        } else {
            // Stable: locked ones (0) keep Steam's order at the end.
            order.sort_by_key(|a| std::cmp::Reverse(a.unlocked_at));
        }
        let shown = if expanded {
            order.len()
        } else {
            COLLAPSED.min(order.len())
        };
        let mut rows: Vec<AnyElement> = order[..shown]
            .iter()
            .map(|a| {
                let unlocked = a.unlocked_at > 0;
                let secret = a.hidden && !unlocked;
                let title = if secret {
                    "Hidden achievement".to_string()
                } else {
                    a.display.clone()
                };
                div()
                    .h(px(H_ROW + 8.0))
                    .px(px(S4))
                    .flex()
                    .items_center()
                    .gap(px(S3))
                    .child(if unlocked {
                        icon("check", 14., t.success).into_any_element()
                    } else {
                        div()
                            .size(px(8.))
                            .mx(px(3.))
                            .flex_none()
                            .rounded(px(4.))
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
                                    .w(px(48.))
                                    .flex()
                                    .justify_end()
                                    .text_size(px(T_SMALL))
                                    .text_color(t.text2)
                                    .child(fmt_pct(r)),
                            )
                    })
                    .when(unlocked, |d| {
                        d.child(
                            div()
                                .flex_none()
                                .text_size(px(T_SMALL))
                                .text_color(t.text3)
                                .child(fmt_last_played(a.unlocked_at)),
                        )
                    })
                    .into_any_element()
            })
            .collect();
        if order.len() > COLLAPSED {
            let label = if expanded {
                "Show fewer".to_string()
            } else {
                format!("Show all {}", order.len())
            };
            rows.push(
                div()
                    .id("ach-more")
                    .h(px(H_ROW))
                    .px(px(S4))
                    .flex()
                    .items_center()
                    .text_color(t.accent)
                    .cursor_pointer()
                    .hover(|s| s.bg(t.fill_hover))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if !this.ach_expanded.remove(&id) {
                            this.ach_expanded.insert(id);
                        }
                        cx.notify();
                    }))
                    .child(label)
                    .into_any_element(),
            );
        }
        div()
            .flex()
            .flex_col()
            .gap(px(S2 + 2.0))
            .child(
                div()
                    .flex()
                    .items_end()
                    .justify_between()
                    .child(section_title(
                        "Achievements",
                        Some(format!("{done} of {}", list.len())),
                        t,
                    ))
                    .when(has_rarity, |d| {
                        d.child(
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
                                }),
                        )
                    }),
            )
            .child(card_group(rows, t))
            .into_any_element()
    }

    /// Description (clamped until expanded) and the store facts.
    fn about_section(
        &self,
        id: u32,
        m: &engine::AppMeta,
        t: &Theme,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let mut rows: Vec<AnyElement> = Vec::new();
        if !m.description.is_empty() {
            let open = self.ach_expanded.contains(&(id | DESC_OPEN));
            // Rough guess at "more than six lines" without measuring text.
            let long = m.description.len() > 480 || m.description.lines().count() > 6;
            rows.push(
                div()
                    .px(px(S4))
                    .py(px(S3))
                    .text_color(t.text2)
                    .when(long && !open, |d| d.line_clamp(6))
                    .child(m.description.clone())
                    .into_any_element(),
            );
            if long {
                rows.push(more_row(
                    "about-more",
                    if open { "Less" } else { "More" }.to_string(),
                    id | DESC_OPEN,
                    t,
                    cx,
                ));
            }
        }
        let fact = |label: &str, value: String| {
            div()
                .min_h(px(H_ROW - 8.0))
                .px(px(S4))
                .py(px(S2))
                .flex()
                .gap(px(S3))
                .child(
                    div()
                        .w(px(110.))
                        .flex_none()
                        .text_color(t.text3)
                        .child(label.to_string()),
                )
                .child(div().flex_1().min_w(px(0.)).child(value))
                .into_any_element()
        };
        if !m.developer.is_empty() {
            rows.push(fact("Developer", m.developer.clone()));
        }
        if !m.publisher.is_empty() && m.publisher != m.developer {
            rows.push(fact("Publisher", m.publisher.clone()));
        }
        if !m.release.is_empty() {
            rows.push(fact("Released", m.release.clone()));
        }
        if !m.genres.is_empty() {
            rows.push(fact("Genres", m.genres.join(", ")));
        }
        if !m.tags.is_empty() {
            rows.push(
                div()
                    .px(px(S4))
                    .py(px(S2 + 2.0))
                    .flex()
                    .flex_wrap()
                    .gap(px(S1 + 2.0))
                    .children(
                        m.tags
                            .iter()
                            .take(MAX_TAGS)
                            .map(|tag| badge(tag, Tone::Neutral, t)),
                    )
                    .into_any_element(),
            );
        }
        if rows.is_empty() {
            return None;
        }
        Some(
            div()
                .flex()
                .flex_col()
                .gap(px(S2 + 2.0))
                .child(section_title("About", None, t))
                .child(card_group(rows, t))
                .into_any_element(),
        )
    }

    /// DLC: owned ones by name, others by appid; each opens its store page.
    fn dlc_section(&self, id: u32, dlc: &[u32], t: &Theme, cx: &mut Context<Self>) -> AnyElement {
        const COLLAPSED: usize = 8;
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
                div()
                    .id(("dlc", d as usize))
                    .h(px(H_ROW))
                    .px(px(S4))
                    .flex()
                    .items_center()
                    .gap(px(S3))
                    .cursor_pointer()
                    .hover(|s| s.bg(t.fill_hover))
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
        div()
            .flex()
            .flex_col()
            .gap(px(S2 + 2.0))
            .child(section_title(
                "Downloadable Content",
                Some(format!("{owned} of {} owned", dlc.len())),
                t,
            ))
            .child(card_group(rows, t))
            .into_any_element()
    }

    /// Minimum Windows requirements, collapsed to one toggle row until opened.
    fn requirements_section(
        &self,
        id: u32,
        text: &str,
        t: &Theme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let open = self.ach_expanded.contains(&(id | REQ_OPEN));
        let mut rows = vec![more_row(
            "req-toggle",
            if open {
                "Hide"
            } else {
                "Show minimum requirements"
            }
            .to_string(),
            id | REQ_OPEN,
            t,
            cx,
        )];
        if open {
            rows.insert(
                0,
                div()
                    .px(px(S4))
                    .py(px(S3))
                    .text_size(px(T_SMALL))
                    .text_color(t.text2)
                    .child(text.to_string())
                    .into_any_element(),
            );
        }
        div()
            .flex()
            .flex_col()
            .gap(px(S2 + 2.0))
            .child(section_title(
                "System Requirements",
                Some("Windows".into()),
                t,
            ))
            .child(card_group(rows, t))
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
const MAX_SHOTS: usize = 8;

fn toggle_flag(this: &mut AppView, key: u32) {
    if !this.ach_expanded.remove(&key) {
        this.ach_expanded.insert(key);
    }
}

fn fmt_pct(p: f32) -> String {
    if p < 1.0 {
        format!("{p:.1}%")
    } else {
        format!("{p:.0}%")
    }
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
        .h(px(H_ROW))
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

/// Horizontal strip of store screenshots; a click opens the full image in the browser.
fn screenshots_section(urls: &[String], t: &Theme) -> AnyElement {
    let (w, h) = (256., 144.);
    let tiles = urls.iter().take(MAX_SHOTS).enumerate().map(|(i, url)| {
        let open = url.clone();
        let (bg, fg) = (t.poster, t.text3);
        div()
            .id(("shot", i))
            .w(px(w))
            .h(px(h))
            .flex_none()
            .rounded(px(R_MD))
            .overflow_hidden()
            .bg(t.poster)
            .cursor_pointer()
            .on_click(move |_, _, cx| cx.open_url(&open))
            .child(
                img(url.clone())
                    .w_full()
                    .h_full()
                    .object_fit(ObjectFit::Cover)
                    .with_fallback(move || {
                        div()
                            .size_full()
                            .bg(bg)
                            .flex()
                            .items_center()
                            .justify_center()
                            .child(icon("external", 16., fg))
                            .into_any_element()
                    }),
            )
    });
    div()
        .flex()
        .flex_col()
        .gap(px(S2 + 2.0))
        .child(section_title("Screenshots", None, t))
        .child(
            div()
                .id("shots")
                .w_full()
                .overflow_x_scroll()
                .child(div().flex().gap(px(S2)).pb(px(S1)).children(tiles)),
        )
        .into_any_element()
}
