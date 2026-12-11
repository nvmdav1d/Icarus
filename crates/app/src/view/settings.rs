//! Settings and Downloads pages.
use super::detail::page_column;
use super::*;
use engine::KeyKind;

/// Titled group of rows, like a section in macOS System Settings.
fn group(title: &str, note: &str, rows: Vec<AnyElement>, t: &Theme) -> AnyElement {
    div()
        .flex()
        .flex_col()
        .gap(px(S2))
        .child(section_title(title, None, t))
        .child(card_group(rows, t))
        .children((!note.is_empty()).then(|| {
            div()
                .px(px(S4))
                .text_size(px(T_SMALL))
                .text_color(t.text3)
                .child(note.to_string())
        }))
        .into_any_element()
}

/// "1 h 5 min", "3 min", "under a minute".
fn fmt_eta(secs: u64) -> String {
    if secs < 60 {
        "under a minute".into()
    } else if secs < 3600 {
        format!("{} min", secs.div_ceil(60))
    } else {
        format!("{} h {} min", secs / 3600, (secs % 3600) / 60)
    }
}

fn frac(done: u64, total: u64) -> f32 {
    if total > 0 {
        done as f32 / total as f32
    } else {
        0.0
    }
}

impl AppView {
    pub(super) fn settings_view(&mut self, t: &Theme, cx: &mut Context<Self>) -> AnyElement {
        let p = self.prefs.clone();
        let flip = |id: &'static str, on: bool, f: fn(&mut Prefs), cx: &mut Context<Self>| {
            toggle(id, on, t).on_click(cx.listener(move |this, _, _, cx| {
                this.set_prefs(f);
                cx.notify();
            }))
        };
        let key_row = |id: &'static str,
                       label: &str,
                       set: bool,
                       field: &Entity<TextField>,
                       kind: KeyKind,
                       url: &'static str,
                       cx: &mut Context<Self>| {
            let f = field.clone();
            let mut control = div()
                .flex()
                .items_center()
                .gap(px(S2))
                .child(div().w(px(190.)).child(field.clone()))
                .child(
                    button(id, "Save", Kind::Primary, true, t).on_click(cx.listener(
                        move |this, _, _, cx| {
                            let v = f.read(cx).value().trim().to_string();
                            if !v.is_empty() {
                                this.engine.send(Command::SetKey(kind, v));
                                f.update(cx, |f, cx| f.set("", cx));
                            }
                        },
                    )),
                );
            if set {
                control = control.child(
                    button(
                        SharedString::from(format!("{id}-rm")),
                        "Remove",
                        Kind::Danger,
                        true,
                        t,
                    )
                    .on_click(cx.listener(move |this, _, _, _| {
                        this.engine.send(Command::SetKey(kind, String::new()))
                    })),
                );
            }
            let status = div()
                .flex()
                .items_center()
                .gap(px(S2))
                .child(badge(
                    if set { "Key saved" } else { "No key" },
                    if set { Tone::Success } else { Tone::Neutral },
                    t,
                ))
                .child(
                    div()
                        .id(SharedString::from(format!("{id}-link")))
                        .text_size(px(T_SMALL))
                        .text_color(t.accent)
                        .cursor_pointer()
                        .hover(|s| s.opacity(0.8))
                        .on_click(cx.listener(move |_, _, _, cx| cx.open_url(url)))
                        .child("Get a free key"),
                );
            let left = div()
                .flex_1()
                .min_w(px(0.))
                .flex()
                .flex_col()
                .gap(px(S1))
                .child(div().child(label.to_string()))
                .child(status);
            div()
                .min_h(px(H_ROW + 6.))
                .px(px(S4))
                .py(px(S2))
                .flex()
                .items_center()
                .justify_between()
                .gap(px(S3))
                .child(left)
                .child(div().flex_none().child(control))
                .into_any_element()
        };

        let mut col = Vec::new();

        // Account
        if let Session::SignedIn { account } = &self.session {
            let name = account.clone();
            let initial = name
                .chars()
                .next()
                .map(|c| c.to_uppercase().to_string())
                .unwrap_or_default();
            let avatar = div()
                .size(px(36.))
                .flex_none()
                .rounded_full()
                .overflow_hidden()
                .bg(t.accent)
                .text_color(t.accent_text)
                .flex()
                .items_center()
                .justify_center()
                .font_weight(FontWeight::SEMIBOLD)
                .child(match &self.avatar {
                    Some(p) => img(p.clone())
                        .size_full()
                        .object_fit(ObjectFit::Cover)
                        .into_any_element(),
                    None => initial.into_any_element(),
                });
            let row = div()
                .min_h(px(H_ROW + 16.))
                .px(px(S4))
                .py(px(S2))
                .flex()
                .items_center()
                .gap(px(S3))
                .child(avatar)
                .child(
                    div()
                        .flex_1()
                        .min_w(px(0.))
                        .flex()
                        .flex_col()
                        .child(
                            div()
                                .truncate()
                                .font_weight(FontWeight::MEDIUM)
                                .child(name.clone()),
                        )
                        .child(
                            div()
                                .text_size(px(T_SMALL))
                                .text_color(t.text3)
                                .child("Signed in to Steam"),
                        ),
                )
                .child(
                    button("sign-out", "Sign Out…", Kind::Secondary, true, t).on_click(
                        cx.listener(move |_, _, window, cx| {
                            let answer = window.prompt(
                                PromptLevel::Warning,
                                &format!("Sign out of {name}?"),
                                Some("Installed games stay on this Mac. You need your password and Steam Guard to sign in again."),
                                &["Sign Out", "Cancel"],
                                cx,
                            );
                            cx.spawn(async move |this, cx| {
                                if answer.await == Ok(0) {
                                    let _ = this.update(cx, |this, _| {
                                        this.engine.send(Command::SignOut)
                                    });
                                }
                            })
                            .detach();
                        }),
                    ),
                )
                .into_any_element();
            col.push(group("Account", "", vec![row], t));
        }

        // Appearance: a swatch per theme, then motion.
        let current = p.theme.clone();
        let swatch = |id: String, name: String, look: Theme, cx: &mut Context<Self>| {
            let on = current == id;
            div()
                .id(SharedString::from(format!("theme-{id}")))
                .w(px(112.))
                .flex()
                .flex_col()
                .gap(px(S1))
                .cursor_pointer()
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.set_prefs(|p| p.theme = id.clone());
                    cx.set_global(crate::theme::ThemeChoice(id.clone()));
                    cx.notify();
                }))
                .child(
                    div()
                        .h(px(68.))
                        .rounded(px(R_MD))
                        .overflow_hidden()
                        .border_2()
                        .border_color(if on { t.accent } else { t.line })
                        .bg(look.content)
                        .flex()
                        .child(div().w(px(30.)).h_full().bg(look.sidebar))
                        .child(
                            div()
                                .flex_1()
                                .p(px(S2))
                                .flex()
                                .flex_col()
                                .gap(px(S1))
                                .child(div().h(px(6.)).w(px(44.)).rounded(px(3.)).bg(look.text3))
                                .child(
                                    div()
                                        .h(px(6.))
                                        .w(px(30.))
                                        .rounded(px(3.))
                                        .bg(look.text3.opacity(0.5)),
                                )
                                .child(
                                    div()
                                        .mt_auto()
                                        .h(px(12.))
                                        .w(px(36.))
                                        .rounded(px(4.))
                                        .bg(look.accent),
                                ),
                        ),
                )
                .child(
                    div()
                        .text_size(px(T_SMALL))
                        .text_color(if on { t.text } else { t.text2 })
                        .when(on, |d| d.font_weight(FontWeight::MEDIUM))
                        .child(name),
                )
                .into_any_element()
        };
        let system_look = Theme {
            sidebar: t.sidebar,
            ..Theme::scheme(&crate::theme::SCHEMES[0])
        };
        let mut swatches = vec![swatch("system".into(), "System".into(), system_look, cx)];
        for sc in crate::theme::SCHEMES {
            swatches.push(swatch(sc.id.into(), sc.name.into(), Theme::scheme(sc), cx));
        }
        // Custom themes: swatch plus Edit / Export / Delete, then New and Import.
        let mut custom = Vec::new();
        let saved: Vec<engine::CustomTheme> = cx
            .try_global::<crate::theme::CustomThemes>()
            .map(|g| {
                g.0.iter()
                    .filter(|c| c.id != crate::theme::DRAFT_ID)
                    .cloned()
                    .collect()
            })
            .unwrap_or_default();
        for c in saved {
            let sw = swatch(
                format!("custom:{}", c.id),
                c.name.clone(),
                Theme::custom(&c),
                cx,
            );
            let actions = self.custom_theme_actions(c, t, cx);
            custom.push(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(S1))
                    .child(sw)
                    .child(actions)
                    .into_any_element(),
            );
        }
        custom.extend(self.new_theme_tiles(t, cx));
        col.push(
            div()
                .flex()
                .flex_col()
                .gap(px(S2))
                .child(section_title("Appearance", None, t))
                .child(div().flex().flex_wrap().gap(px(S3)).children(swatches))
                .child(section_title("Custom", None, t))
                .child(div().flex().flex_wrap().gap(px(S3)).children(custom))
                .child(card_group(
                    vec![setting_row(
                        "Reduce motion",
                        "Turn off page and menu transitions",
                        flip(
                            "pref-motion",
                            p.reduce_motion,
                            |p| p.reduce_motion = !p.reduce_motion,
                            cx,
                        ),
                        t,
                    )
                    .into_any_element()],
                    t,
                ))
                .into_any_element(),
        );

        // Library
        col.push(group(
            "Library",
            "",
            vec![
                setting_row(
                    "Show Steam news on game pages",
                    "Official announcements from the developer",
                    flip("pref-news", p.show_news, |p| p.show_news = !p.show_news, cx),
                    t,
                )
                .into_any_element(),
                setting_row(
                    "Metal HUD",
                    "Shows FPS and GPU use over games",
                    flip("pref-hud", p.metal_hud, |p| p.metal_hud = !p.metal_hud, cx),
                    t,
                )
                .into_any_element(),
            ],
            t,
        ));

        // Downloads
        let active = self.downloads().len();
        let n_updates = self.updates.len();
        let check = button(
            "settings-check-updates",
            "Check for Updates Now",
            Kind::Secondary,
            self.online,
            t,
        );
        let check = if self.online {
            check.on_click(cx.listener(|this, _, _, _| this.engine.send(Command::CheckUpdates)))
        } else {
            check
        };
        col.push(group(
            "Downloads",
            "",
            vec![
                setting_row(
                    "Download queue",
                    &match active {
                        0 => "Nothing downloading. Your Mac stays awake while a game downloads."
                            .to_string(),
                        1 => "1 game in the queue".to_string(),
                        n => format!("{n} games in the queue"),
                    },
                    button("open-dls", "Show Downloads", Kind::Secondary, true, t).on_click(
                        cx.listener(|this, _, _, cx| {
                            this.route = Route::Downloads;
                            cx.notify();
                        }),
                    ),
                    t,
                )
                .into_any_element(),
                setting_row(
                    "Game updates",
                    &match (self.online, n_updates) {
                        (false, _) => {
                            "Offline. Updates are checked when Steam reconnects.".to_string()
                        }
                        (true, 0) => "All installed games are up to date".to_string(),
                        (true, 1) => "1 game has an update".to_string(),
                        (true, n) => format!("{n} games have updates"),
                    },
                    check,
                    t,
                )
                .into_any_element(),
            ],
            t,
        ));

        // Artwork
        col.push(group(
            "Artwork",
            "SteamGridDB fills in covers and banners Steam does not have. Optional; needs your own free key.",
            vec![
                key_row(
                    "save-sgdb",
                    "SteamGridDB API key",
                    self.sgdb_key_set,
                    &self.sgdb_field,
                    KeyKind::SteamGridDb,
                    "https://www.steamgriddb.com/profile/preferences/api",
                    cx,
                ),
                setting_row(
                    "Prefer SteamGridDB artwork",
                    "Use it even when Steam has its own",
                    flip(
                        "pref-sgdb",
                        p.prefer_steamgriddb,
                        |p| p.prefer_steamgriddb = !p.prefer_steamgriddb,
                        cx,
                    ),
                    t,
                )
                .into_any_element(),
            ],
            t,
        ));

        // Steam Web API
        col.push(group(
            "Steam Web API",
            "Only used to show your profile picture. Everything else works without a key.",
            vec![key_row(
                "save-web",
                "Web API key",
                self.web_key_set,
                &self.web_field,
                KeyKind::WebApi,
                "https://steamcommunity.com/dev/apikey",
                cx,
            )],
            t,
        ));

        // Notifications
        col.push(group(
            "Notifications",
            "",
            vec![setting_row(
                "Achievement notifications",
                "Show a macOS notification when you unlock an achievement",
                flip(
                    "pref-notify",
                    p.notifications,
                    |p| p.notifications = !p.notifications,
                    cx,
                ),
                t,
            )
            .into_any_element()],
            t,
        ));

        // Steam Cloud
        col.push(group(
            "Steam Cloud",
            "",
            vec![setting_row(
                "Sync saves with Steam Cloud",
                "Download saves before you play, upload them when you quit",
                flip(
                    "pref-cloud",
                    p.cloud_sync,
                    |p| p.cloud_sync = !p.cloud_sync,
                    cx,
                ),
                t,
            )
            .into_any_element()],
            t,
        ));

        // Wine Runners
        let mut runner_rows: Vec<AnyElement> = if self.runners.is_empty() {
            vec![setting_row(
                "No Wine runners detected",
                "Install CrossOver, Game Porting Toolkit, Whisky, or Wine — or set a custom binary below",
                badge("None", Tone::Neutral, t),
                t,
            )
            .into_any_element()]
        } else {
            let active_id = p
                .default_runner
                .as_deref()
                .filter(|id| self.runners.iter().any(|r| r.id == *id))
                .or_else(|| self.runners.first().map(|r| r.id.as_str()));
            self.runners
                .iter()
                .enumerate()
                .map(|(i, r)| {
                    let is_def = active_id == Some(r.id.as_str());
                    let rid = r.id.clone();
                    let ctrl = if is_def {
                        badge("Default", Tone::Success, t).into_any_element()
                    } else {
                        button(
                            SharedString::from(format!("def-runner-{i}")),
                            "Use as Default",
                            Kind::Secondary,
                            true,
                            t,
                        )
                        .on_click(cx.listener(move |this, _, _, cx| {
                            let id = rid.clone();
                            this.set_prefs(|p| p.default_runner = Some(id));
                            cx.notify();
                        }))
                        .into_any_element()
                    };
                    setting_row(&r.name, &format!("Runner id: {}", r.id), ctrl, t)
                        .into_any_element()
                })
                .collect()
        };
        let wf = self.wine_field.clone();
        let has_custom = !p.custom_wine.trim().is_empty();
        let mut custom_ctrl = div()
            .flex()
            .items_center()
            .gap(px(S2))
            .child(div().w(px(210.)).child(self.wine_field.clone()))
            .child(
                button("save-custom-wine", "Save", Kind::Primary, true, t).on_click(cx.listener(
                    move |this, _, _, cx| {
                        let v = wf.read(cx).value().trim().to_string();
                        this.set_prefs(|p| p.custom_wine = v);
                        cx.notify();
                    },
                )),
            );
        if has_custom {
            let wf2 = self.wine_field.clone();
            custom_ctrl = custom_ctrl.child(
                button("rm-custom-wine", "Clear", Kind::Danger, true, t).on_click(cx.listener(
                    move |this, _, _, cx| {
                        wf2.update(cx, |f, cx| f.set("", cx));
                        this.set_prefs(|p| {
                            p.custom_wine.clear();
                            if p.default_runner.as_deref() == Some("custom") {
                                p.default_runner = None;
                            }
                        });
                        cx.notify();
                    },
                )),
            );
        }
        runner_rows.push(
            setting_row(
                "Custom Wine binary",
                "Optional path to any wine or wine64 executable (e.g. Homebrew, WineHQ, GPTK)",
                custom_ctrl,
                t,
            )
            .into_any_element(),
        );
        col.push(group(
            "Wine Runners",
            "Per-game runner overrides are available in each game's Settings.",
            runner_rows,
            t,
        ));

        // Setup & Beta
        col.push(group(
            "Setup & Beta",
            "Icarus beta — use Bottles in the sidebar to inspect or reset Wine prefixes.",
            vec![setting_row(
                "Setup wizard",
                "Review detected Wine runners, theme, and gameplay defaults",
                button(
                    "run-setup-wizard",
                    "Open Setup Wizard…",
                    Kind::Secondary,
                    true,
                    t,
                )
                .on_click(cx.listener(|this, _, _, cx| {
                    this.setup_step = Some(0);
                    cx.notify();
                })),
                t,
            )
            .into_any_element()],
            t,
        ));

        div()
            .size_full()
            .flex()
            .flex_col()
            .child(page_header("Settings", 0, None, None, t))
            .child(
                div()
                    .id("settings-page")
                    .flex_1()
                    .overflow_y_scroll()
                    .pt(px(S2))
                    .pb(px(S6 + 8.0))
                    .child(page_column(col).gap(px(S5))),
            )
            .into_any_element()
    }

    pub(super) fn bottles_view(&mut self, t: &Theme, cx: &mut Context<Self>) -> AnyElement {
        let refresh = button(
            "bottles-refresh",
            if self.bottles_loading {
                "Scanning…"
            } else {
                "Refresh"
            },
            Kind::Secondary,
            !self.bottles_loading,
            t,
        )
        .on_click(cx.listener(|this, _, _, cx| {
            this.bottles_loading = true;
            this.bottle_status = None;
            this.engine.send(Command::ListBottles);
            cx.notify();
        }));

        let total: u64 = self.bottles.iter().map(|b| b.size).sum();
        let body = if self.bottles.is_empty() {
            vec![empty_state(
                "wine",
                if self.bottles_loading {
                    "Scanning Wine bottles…"
                } else {
                    "No Wine bottles"
                },
                "Each Windows game gets its own Wine bottle the first time it launches.",
                t,
            )]
        } else {
            let rows: Vec<AnyElement> = self
                .bottles
                .iter()
                .enumerate()
                .map(|(i, b)| {
                    let title = b
                        .appid
                        .and_then(|id| self.game(id).map(|g| g.name.clone()))
                        .unwrap_or_else(|| b.name.clone());
                    let sub = format!("{} · {}", b.name, fmt_bytes(b.size));
                    let b_name = b.name.clone();
                    let open_name = b.name.clone();
                    let prompt_title = title.clone();
                    let running = b
                        .appid
                        .is_some_and(|id| !matches!(self.runs.get(&id), None | Some(RunState::Stopped)));
                    let open_btn = button(
                        SharedString::from(format!("open-bottle-{i}")),
                        "Open in Finder",
                        Kind::Secondary,
                        true,
                        t,
                    )
                    .on_click(cx.listener(move |this, _, _, _| {
                        this.engine.send(Command::OpenBottle(open_name.clone()));
                    }));
                    let rm = button(
                        SharedString::from(format!("rm-bottle-{i}")),
                        "Remove…",
                        Kind::Danger,
                        !running,
                        t,
                    )
                    .on_click(cx.listener(move |_, _, window, cx| {
                        let answer = window.prompt(
                            PromptLevel::Warning,
                            &format!("Move {prompt_title}'s bottle to the Trash?"),
                            Some("This removes the Wine prefix and any non-cloud saves inside it. A fresh bottle is created on the next launch."),
                            &["Move to Trash", "Cancel"],
                            cx,
                        );
                        let name = b_name.clone();
                        cx.spawn(async move |this, cx| {
                            if answer.await == Ok(0) {
                                let _ = this.update(cx, |this, cx| {
                                    this.bottles_loading = true;
                                    this.engine.send(Command::RemoveBottle(name));
                                    cx.notify();
                                });
                            }
                        })
                        .detach();
                    }));

                    div()
                        .min_h(px(H_ROW + 6.))
                        .px(px(S4))
                        .py(px(S2))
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
                                .gap(px(2.))
                                .child(div().truncate().text_color(t.text).child(title))
                                .child(
                                    div()
                                        .truncate()
                                        .text_size(px(T_SMALL))
                                        .text_color(t.text3)
                                        .child(sub),
                                ),
                        )
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap(px(S2))
                                .child(open_btn)
                                .child(rm),
                        )
                        .into_any_element()
                })
                .collect();

            let note = if let Some(msg) = &self.bottle_status {
                msg.clone()
            } else {
                let n = self.bottles.len();
                let noun = if n == 1 { "bottle" } else { "bottles" };
                format!(
                    "{n} {noun} using {} on disk. Removing a bottle moves it to the Trash.",
                    fmt_bytes(total)
                )
            };

            vec![group("Prefixes", &note, rows, t)]
        };

        div()
            .size_full()
            .flex()
            .flex_col()
            .child(page_header(
                "Bottles",
                self.bottles.len(),
                None,
                Some(refresh.into_any_element()),
                t,
            ))
            .child(
                div()
                    .id("bottles-page")
                    .flex_1()
                    .overflow_y_scroll()
                    .pt(px(S2))
                    .pb(px(S6 + 8.0))
                    .child(page_column(body).gap(px(S5))),
            )
            .into_any_element()
    }

    /// Ask, then have the engine stop the download and delete what was downloaded.
    fn confirm_cancel_download(&mut self, id: u32, window: &mut Window, cx: &mut Context<Self>) {
        let name = self.name_of(id);
        let answer = window.prompt(
            PromptLevel::Warning,
            &format!("Cancel the download of {name}?"),
            Some("The files downloaded so far are deleted."),
            &["Cancel Download", "Keep Downloading"],
            cx,
        );
        cx.spawn(async move |this, cx| {
            if answer.await == Ok(0) {
                let _ = this.update(cx, |this, _| this.engine.send(Command::Cancel(id)));
            }
        })
        .detach();
    }

    fn cover(&self, id: u32, w: f32, t: &Theme) -> gpui::Div {
        let art = self.art.get(&id).map(|(p, _)| p.clone());
        div()
            .w(px(w))
            .h(px(w * 1.5))
            .flex_none()
            .rounded(px(R_SM))
            .bg(t.poster)
            .overflow_hidden()
            .children(art.map(|p| img(p).w_full().h_full().object_fit(ObjectFit::Cover)))
    }

    fn cancel_button(&self, id: u32, t: &Theme, cx: &mut Context<Self>) -> AnyElement {
        button(("dlc", id), "Cancel", Kind::Danger, true, t)
            .on_click(
                cx.listener(move |this, _, window, cx| {
                    this.confirm_cancel_download(id, window, cx)
                }),
            )
            .into_any_element()
    }

    /// Small arrow button that moves a queued download one place up (`dir` < 0) or down.
    fn move_button(&self, id: u32, dir: i32, enabled: bool, t: &Theme) -> AnyElement {
        let label = if dir < 0 { "↑" } else { "↓" };
        let b = button(
            SharedString::from(format!("dlm-{id}-{dir}")),
            label,
            Kind::Secondary,
            enabled,
            t,
        )
        .w(px(H_CONTROL + 4.))
        .px(px(0.));
        if enabled {
            let eng = self.engine.clone();
            b.on_click(move |_, _, _| eng.send(Command::QueueMove(id, dir)))
                .into_any_element()
        } else {
            b.into_any_element()
        }
    }

    /// Big card for the download that is moving bytes (the head of the queue).
    fn hero_card(&self, id: u32, t: &Theme, cx: &mut Context<Self>) -> AnyElement {
        let mut paused = false;
        let (pct, detail, speed, eta, fr) = match self.state(id) {
            InstallState::Downloading {
                done,
                total,
                bytes_per_sec,
            } => {
                let fr = frac(*done, *total);
                let eta = (*bytes_per_sec > 0 && *total > *done)
                    .then(|| format!("{} left", fmt_eta((total - done) / bytes_per_sec)));
                (
                    format!("{:.0}%", fr * 100.0),
                    format!("{} of {}", fmt_bytes(*done), fmt_bytes(*total)),
                    if *bytes_per_sec > 0 {
                        format!("{}/s", fmt_bytes(*bytes_per_sec))
                    } else {
                        "Waiting…".to_string()
                    },
                    eta,
                    fr,
                )
            }
            InstallState::Paused { done, total } => {
                paused = true;
                let fr = frac(*done, *total);
                (
                    format!("{:.0}%", fr * 100.0),
                    if *total > 0 {
                        format!("{} of {}", fmt_bytes(*done), fmt_bytes(*total))
                    } else {
                        String::new()
                    },
                    "Paused".to_string(),
                    None,
                    fr,
                )
            }
            _ => (
                String::new(),
                "Fetching file lists from Steam…".to_string(),
                "Preparing".to_string(),
                None,
                0.0,
            ),
        };
        let kind_badge = if self.updates.contains(&id) {
            badge("Update", Tone::Accent, t)
        } else {
            badge("Install", Tone::Neutral, t)
        };
        let eng = self.engine.clone();
        let bar = div()
            .h(px(8.))
            .w_full()
            .rounded(px(4.))
            .bg(t.fill_hover)
            .child(
                div()
                    .h_full()
                    .rounded(px(4.))
                    .bg(t.accent)
                    .w(gpui::relative(fr.clamp(0.0, 1.0))),
            );
        let stat = |label: &str, value: String| {
            div()
                .flex()
                .flex_col()
                .child(
                    div()
                        .text_size(px(T_CAPTION))
                        .text_color(t.text3)
                        .child(label.to_string()),
                )
                .child(div().font_weight(FontWeight::MEDIUM).child(value))
        };
        let pause_or_resume = if paused {
            button(("dlp", id), "Resume", Kind::Primary, true, t)
                .on_click(move |_, _, _| eng.send(Command::Install(id)))
        } else {
            button(("dlp", id), "Pause", Kind::Secondary, true, t)
                .on_click(move |_, _, _| eng.send(Command::Pause(id)))
        };
        div()
            .id(("dla", id))
            .p(px(S4))
            .rounded(px(R_LG))
            .bg(t.fill)
            .flex()
            .gap(px(S5))
            .child(self.cover(id, 120., t))
            .child(
                div()
                    .flex_1()
                    .min_w(px(0.))
                    .flex()
                    .flex_col()
                    .justify_center()
                    .gap(px(S3))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(S3))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w(px(0.))
                                    .flex()
                                    .items_center()
                                    .gap(px(S2))
                                    .child(
                                        div()
                                            .min_w(px(0.))
                                            .truncate()
                                            .text_size(px(T_TITLE))
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .child(self.name_of(id)),
                                    )
                                    .child(kind_badge),
                            )
                            .child(
                                div()
                                    .flex_none()
                                    .text_size(px(T_TITLE))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(t.accent)
                                    .child(pct),
                            ),
                    )
                    .child(bar)
                    .child(
                        div()
                            .flex()
                            .gap(px(S6))
                            .text_size(px(T_SMALL))
                            .child(stat("Downloaded", detail))
                            .child(stat("Speed", speed))
                            .children(eta.map(|e| stat("Time left", e))),
                    )
                    .child(
                        div()
                            .pt(px(S1))
                            .flex()
                            .gap(px(S2))
                            .child(pause_or_resume)
                            .child(self.cancel_button(id, t, cx)),
                    ),
            )
            .into_any_element()
    }

    /// One row of the "Up Next" list: position, cover, name, reorder and cancel.
    fn queued_row(
        &self,
        id: u32,
        pos: usize,
        count: usize,
        t: &Theme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let line = match self.state(id) {
            InstallState::Paused { done, total } if *total > 0 => format!(
                "Waiting · {} of {} downloaded",
                fmt_bytes(*done),
                fmt_bytes(*total)
            ),
            _ if self.updates.contains(&id) => "Waiting · update".to_string(),
            _ => "Waiting".to_string(),
        };
        div()
            .id(("dlq", id))
            .px(px(S4))
            .py(px(S2))
            .flex()
            .items_center()
            .gap(px(S3))
            .child(
                div()
                    .w(px(20.))
                    .flex_none()
                    .text_color(t.text3)
                    .font_weight(FontWeight::MEDIUM)
                    .child(format!("{pos}")),
            )
            .child(self.cover(id, 28., t))
            .child(
                div()
                    .flex_1()
                    .min_w(px(0.))
                    .flex()
                    .flex_col()
                    .child(
                        div()
                            .truncate()
                            .font_weight(FontWeight::MEDIUM)
                            .child(self.name_of(id)),
                    )
                    .child(
                        div()
                            .truncate()
                            .text_size(px(T_SMALL))
                            .text_color(t.text3)
                            .child(line),
                    ),
            )
            .child(
                div()
                    .flex_none()
                    .flex()
                    .gap(px(S2))
                    .child(self.move_button(id, -1, pos > 1, t))
                    .child(self.move_button(id, 1, pos < count, t))
                    .child(self.cancel_button(id, t, cx)),
            )
            .into_any_element()
    }

    /// Compact row for a paused or failed download that is not in the queue.
    fn waiting_row(&self, id: u32, t: &Theme, cx: &mut Context<Self>) -> AnyElement {
        let (line, fr, failed) = match self.state(id) {
            InstallState::Paused { done, total } if *total > 0 => (
                format!("Paused · {} of {}", fmt_bytes(*done), fmt_bytes(*total)),
                frac(*done, *total),
                false,
            ),
            InstallState::Failed(e) => (format!("Failed: {e}"), 0.0, true),
            _ => ("Paused".to_string(), 0.0, false),
        };
        let eng = self.engine.clone();
        div()
            .id(("dlw", id))
            .px(px(S4))
            .py(px(S3))
            .flex()
            .items_center()
            .gap(px(S3))
            .child(self.cover(id, 32., t))
            .child(
                div()
                    .flex_1()
                    .min_w(px(0.))
                    .flex()
                    .flex_col()
                    .gap(px(S1))
                    .child(
                        div()
                            .truncate()
                            .font_weight(FontWeight::MEDIUM)
                            .child(self.name_of(id)),
                    )
                    .children((fr > 0.0).then(|| progress(fr, t)))
                    .child(
                        div()
                            .truncate()
                            .text_size(px(T_SMALL))
                            .text_color(if failed { t.danger } else { t.text3 })
                            .child(line),
                    ),
            )
            .child(
                div()
                    .flex_none()
                    .flex()
                    .gap(px(S2))
                    .child(
                        button(
                            ("dlr", id),
                            if failed { "Retry" } else { "Resume" },
                            Kind::Primary,
                            true,
                            t,
                        )
                        .on_click(move |_, _, _| eng.send(Command::Install(id))),
                    )
                    .child(self.cancel_button(id, t, cx)),
            )
            .into_any_element()
    }

    /// Installed game with an update waiting; "Update" queues it.
    fn update_row(&self, id: u32, t: &Theme) -> AnyElement {
        let eng = self.engine.clone();
        let size = match self.state(id) {
            InstallState::Installed { size } if *size > 0 => {
                format!("Update available · {} installed", fmt_bytes(*size))
            }
            _ => "Update available".to_string(),
        };
        div()
            .id(("dlu", id))
            .px(px(S4))
            .py(px(S2))
            .flex()
            .items_center()
            .gap(px(S3))
            .child(self.cover(id, 28., t))
            .child(
                div()
                    .flex_1()
                    .min_w(px(0.))
                    .flex()
                    .flex_col()
                    .child(
                        div()
                            .truncate()
                            .font_weight(FontWeight::MEDIUM)
                            .child(self.name_of(id)),
                    )
                    .child(
                        div()
                            .truncate()
                            .text_size(px(T_SMALL))
                            .text_color(t.text3)
                            .child(size),
                    ),
            )
            .child(
                button(("dlub", id), "Update", Kind::Primary, true, t)
                    .on_click(move |_, _, _| eng.send(Command::Install(id))),
            )
            .into_any_element()
    }

    fn offline_banner(t: &Theme) -> AnyElement {
        div()
            .px(px(S4))
            .py(px(S2))
            .rounded(px(R_MD))
            .bg(t.warn.opacity(0.14))
            .flex()
            .items_center()
            .gap(px(S2))
            .text_size(px(T_SMALL))
            .child(icon("alert", 14., t.warn))
            .child(
                div()
                    .text_color(t.text)
                    .child("Offline — downloads resume when Steam reconnects"),
            )
            .into_any_element()
    }

    pub(super) fn downloads_view(&mut self, t: &Theme, cx: &mut Context<Self>) -> AnyElement {
        let all = self.downloads();
        let queue: Vec<u32> = {
            let mut seen = HashSet::new();
            self.queue
                .iter()
                .copied()
                .filter(|id| seen.insert(*id))
                .collect()
        };
        // Head of the queue, plus anything moving bytes the queue does not list (should not happen).
        let mut heroes: Vec<u32> = queue.first().copied().into_iter().collect();
        heroes.extend(all.iter().copied().filter(|&id| {
            !queue.contains(&id)
                && matches!(
                    self.state(id),
                    InstallState::Downloading { .. } | InstallState::Preparing
                )
        }));
        let up_next: Vec<u32> = queue.iter().skip(1).copied().collect();
        let stopped: Vec<u32> = all
            .iter()
            .copied()
            .filter(|id| !queue.contains(id) && !heroes.contains(id))
            .collect();
        let mut updates: Vec<u32> = self
            .updates
            .iter()
            .copied()
            .filter(|id| !queue.contains(id) && !all.contains(id))
            .collect();
        updates.sort_by_key(|&id| self.name_of(id).to_lowercase());

        let online = self.online;
        let check = button(
            "dl-check-updates",
            "Check for Updates",
            Kind::Secondary,
            online,
            t,
        );
        let check = if online {
            check.on_click(cx.listener(|this, _, _, _| this.engine.send(Command::CheckUpdates)))
        } else {
            check
        };
        let count = heroes.len() + up_next.len() + stopped.len();
        let header = page_header("Downloads", count, None, Some(check.into_any_element()), t);

        let mut col = Vec::new();
        if !online {
            col.push(Self::offline_banner(t));
        }
        if count == 0 && updates.is_empty() {
            return div()
                .size_full()
                .flex()
                .flex_col()
                .child(header)
                .children((!online).then(|| {
                    div()
                        .px(px(S5))
                        .pt(px(S2))
                        .child(Self::offline_banner(t))
                }))
                .child(empty_state(
                    "download",
                    "No downloads",
                    "Games you install or update appear here with their progress. Your Mac stays awake until they finish.",
                    t,
                ))
                .into_any_element();
        }

        if !heroes.is_empty() {
            let aside = match self.state(heroes[0]) {
                InstallState::Downloading { bytes_per_sec, .. } if *bytes_per_sec > 0 => {
                    Some(format!("{}/s", fmt_bytes(*bytes_per_sec)))
                }
                _ => None,
            };
            let mut sec =
                div()
                    .flex()
                    .flex_col()
                    .gap(px(S2))
                    .child(section_title("Downloading", aside, t));
            for id in heroes {
                sec = sec.child(self.hero_card(id, t, cx));
            }
            col.push(sec.into_any_element());
        }

        if !up_next.is_empty() {
            let n = up_next.len();
            let rows = up_next
                .iter()
                .enumerate()
                .map(|(i, &id)| self.queued_row(id, i + 1, n, t, cx))
                .collect();
            col.push(group("Up Next", "", rows, t));
        }

        if !updates.is_empty() {
            let eng = self.engine.clone();
            let all_ids = updates.clone();
            let title = div()
                .flex()
                .items_center()
                .justify_between()
                .child(section_title(
                    "Updates Available",
                    Some(format!("{}", updates.len())),
                    t,
                ))
                .child(
                    button("dl-update-all", "Update All", Kind::Secondary, true, t).on_click(
                        move |_, _, _| {
                            for &id in &all_ids {
                                eng.send(Command::Install(id));
                            }
                        },
                    ),
                );
            let rows = updates.iter().map(|&id| self.update_row(id, t)).collect();
            col.push(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(S2))
                    .child(title)
                    .child(card_group(rows, t))
                    .into_any_element(),
            );
        }

        if !stopped.is_empty() {
            let rows = stopped
                .iter()
                .map(|&id| self.waiting_row(id, t, cx))
                .collect();
            col.push(group("Paused / Failed", "", rows, t));
        }

        div()
            .size_full()
            .flex()
            .flex_col()
            .child(header)
            .child(
                div()
                    .id("dls")
                    .flex_1()
                    .overflow_y_scroll()
                    .pt(px(S2))
                    .pb(px(S6))
                    .child(page_column(col).gap(px(S5))),
            )
            .into_any_element()
    }
}
