//! First-run / beta setup wizard (3 steps: Welcome & environment, Preferences, Ready).
use super::detail::kv;
use super::*;

impl AppView {
    pub(super) fn setup_view(&mut self, t: &Theme, cx: &mut Context<Self>) -> AnyElement {
        let step = self.setup_step.unwrap_or(0).min(2);
        let p = self.prefs.clone();

        let steps = ["Welcome", "Preferences", "Ready"];
        let stepper =
            div()
                .flex()
                .items_center()
                .justify_between()
                .pb(px(S4))
                .child(div().flex().items_center().gap(px(S2)).children(
                    steps.iter().enumerate().map(|(i, label)| {
                        let active = i as u8 == step;
                        let done = (i as u8) < step;
                        div()
                            .flex()
                            .items_center()
                            .gap(px(S1 + 2.0))
                            .child(
                                div()
                                    .size(px(20.))
                                    .rounded_full()
                                    .bg(if active || done { t.accent } else { t.fill })
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .text_size(px(10.))
                                    .font_weight(FontWeight::BOLD)
                                    .text_color(if active || done {
                                        t.accent_text
                                    } else {
                                        t.text3
                                    })
                                    .child(if done {
                                        "\u{2713}".to_string()
                                    } else {
                                        format!("{}", i + 1)
                                    }),
                            )
                            .child(
                                div()
                                    .text_size(px(T_SMALL))
                                    .font_weight(if active {
                                        FontWeight::SEMIBOLD
                                    } else {
                                        FontWeight::NORMAL
                                    })
                                    .text_color(if active { t.text } else { t.text3 })
                                    .child(*label),
                            )
                            .into_any_element()
                    }),
                ))
                .child(
                    div()
                        .text_size(px(T_SMALL))
                        .text_color(t.text3)
                        .child(format!("Step {} of 3", step + 1)),
                );

        let content: AnyElement = match step {
            0 => self.setup_welcome(t),
            1 => self.setup_prefs(&p, t, cx),
            _ => self.setup_ready(&p, t),
        };

        let left_btn = if step == 0 {
            button("setup-skip", "Skip Setup", Kind::Secondary, true, t).on_click(cx.listener(
                |this, _, _, cx| {
                    this.set_prefs(|p| p.setup_done = true);
                    this.setup_step = None;
                    cx.notify();
                },
            ))
        } else {
            button("setup-back", "Back", Kind::Secondary, true, t).on_click(cx.listener(
                move |this, _, _, cx| {
                    this.setup_step = Some(step.saturating_sub(1));
                    cx.notify();
                },
            ))
        };

        let right_btn = if step < 2 {
            button("setup-next", "Continue", Kind::Primary, true, t).on_click(cx.listener(
                move |this, _, _, cx| {
                    this.setup_step = Some((step + 1).min(2));
                    cx.notify();
                },
            ))
        } else {
            let label = if matches!(self.session, Session::SignedIn { .. }) {
                "Finish Setup"
            } else {
                "Continue to Sign In"
            };
            button("setup-done", label, Kind::Primary, true, t).on_click(cx.listener(
                |this, _, _, cx| {
                    this.set_prefs(|p| p.setup_done = true);
                    this.setup_step = None;
                    cx.notify();
                },
            ))
        };

        let card = div()
            .w(px(540.))
            .bg(t.card)
            .border_1()
            .border_color(t.line)
            .rounded(px(R_LG + 4.0))
            .shadow_lg()
            .p(px(S6))
            .flex()
            .flex_col()
            .gap(px(S4))
            .child(stepper)
            .child(div().h(px(1.)).bg(t.line))
            .child(content)
            .child(div().h(px(1.)).bg(t.line))
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(left_btn)
                    .child(right_btn),
            );

        div()
            .size_full()
            .bg(t.content)
            .flex()
            .flex_col()
            .child(self.drag_strip())
            .child(
                div()
                    .flex_1()
                    .flex()
                    .items_center()
                    .justify_center()
                    .pb(px(S6))
                    .child(card),
            )
            .into_any_element()
    }

    fn setup_welcome(&self, t: &Theme) -> AnyElement {
        let runner_rows: Vec<AnyElement> = if self.runners.is_empty() {
            vec![kv(
                "Wine Runners",
                badge("None detected", Tone::Neutral, t).into_any_element(),
                t,
            )]
        } else {
            self.runners
                .iter()
                .map(|r| {
                    kv(
                        &r.name,
                        badge("Detected", Tone::Success, t).into_any_element(),
                        t,
                    )
                })
                .collect()
        };

        div()
            .flex()
            .flex_col()
            .gap(px(S4))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(S3))
                    .child(
                        div()
                            .size(px(48.))
                            .rounded(px(R_LG))
                            .bg(t.accent)
                            .flex()
                            .items_center()
                            .justify_center()
                            .child(icon("controller", 24., t.accent_text)),
                    )
                    .child(
                        div()
                            .flex_1()
                            .flex()
                            .flex_col()
                            .gap(px(2.))
                            .child(
                                div()
                                    .text_size(px(T_TITLE))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .child("Welcome to Icarus"),
                            )
                            .child(
                                div()
                                    .text_color(t.text2)
                                    .child("Native macOS Steam client — fast, lightweight, no Chromium."),
                            ),
                    ),
            )
            .child(card_group(runner_rows, t))
            .child(
                div()
                    .text_size(px(T_SMALL))
                    .text_color(t.text3)
                    .line_height(gpui::relative(1.4))
                    .child(if self.runners.is_empty() {
                        "Native Mac games work out of the box. Install CrossOver or Wine anytime to run Windows games."
                    } else {
                        "Detected runners will be used automatically for Windows games, with per-game overrides in Settings."
                    }),
            )
            .into_any_element()
    }

    fn setup_prefs(&self, p: &Prefs, t: &Theme, cx: &mut Context<Self>) -> AnyElement {
        let current = p.theme.clone();
        let swatch = |id: String, name: String, look: Theme, cx: &mut Context<Self>| {
            let on = current == id;
            div()
                .id(SharedString::from(format!("setup-theme-{id}")))
                .w(px(96.))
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
                        .h(px(48.))
                        .rounded(px(R_MD))
                        .overflow_hidden()
                        .border_2()
                        .border_color(if on { t.accent } else { t.line })
                        .bg(look.content)
                        .flex()
                        .child(div().w(px(24.)).h_full().bg(look.sidebar))
                        .child(
                            div()
                                .flex_1()
                                .p(px(S1 + 2.0))
                                .flex()
                                .flex_col()
                                .justify_between()
                                .child(div().h(px(5.)).w(px(36.)).rounded(px(2.)).bg(look.text3))
                                .child(div().h(px(8.)).w(px(26.)).rounded(px(3.)).bg(look.accent)),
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
        for sc in crate::theme::SCHEMES.iter().take(3) {
            swatches.push(swatch(sc.id.into(), sc.name.into(), Theme::scheme(sc), cx));
        }

        let flip = |id: &'static str, on: bool, f: fn(&mut Prefs), cx: &mut Context<Self>| {
            toggle(id, on, t).on_click(cx.listener(move |this, _, _, cx| {
                this.set_prefs(f);
                cx.notify();
            }))
        };

        div()
            .flex()
            .flex_col()
            .gap(px(S3))
            .child(
                div()
                    .text_size(px(T_TITLE - 2.0))
                    .font_weight(FontWeight::SEMIBOLD)
                    .child("Appearance & Gameplay"),
            )
            .child(div().flex().flex_wrap().gap(px(S2)).children(swatches))
            .child(card_group(
                vec![
                    setting_row(
                        "Sync saves with Steam Cloud",
                        "Download saves before launch and upload on exit",
                        flip(
                            "setup-cloud",
                            p.cloud_sync,
                            |p| p.cloud_sync = !p.cloud_sync,
                            cx,
                        ),
                        t,
                    )
                    .into_any_element(),
                    setting_row(
                        "Achievement notifications",
                        "Show a macOS notification when an achievement unlocks",
                        flip(
                            "setup-notify",
                            p.notifications,
                            |p| p.notifications = !p.notifications,
                            cx,
                        ),
                        t,
                    )
                    .into_any_element(),
                    setting_row(
                        "Metal HUD",
                        "Show Apple's FPS and GPU overlay over games",
                        flip("setup-hud", p.metal_hud, |p| p.metal_hud = !p.metal_hud, cx),
                        t,
                    )
                    .into_any_element(),
                ],
                t,
            ))
            .into_any_element()
    }

    fn setup_ready(&self, p: &Prefs, t: &Theme) -> AnyElement {
        let runner_summary = if self.runners.is_empty() {
            "Native Mac only".to_string()
        } else {
            self.runners
                .iter()
                .map(|r| r.name.as_str())
                .collect::<Vec<_>>()
                .join(", ")
        };
        let on_off = |b: bool| {
            if b {
                badge("On", Tone::Success, t)
            } else {
                badge("Off", Tone::Neutral, t)
            }
            .into_any_element()
        };

        div()
            .flex()
            .flex_col()
            .gap(px(S3))
            .child(
                div()
                    .text_size(px(T_TITLE - 2.0))
                    .font_weight(FontWeight::SEMIBOLD)
                    .child("Ready for Beta"),
            )
            .child(
                div()
                    .text_color(t.text2)
                    .child("Your preferences are saved. You can change any of these later in Settings."),
            )
            .child(card_group(
                vec![
                    kv(
                        "Wine Runners",
                        div().text_color(t.text).child(runner_summary).into_any_element(),
                        t,
                    ),
                    kv("Cloud Saves", on_off(p.cloud_sync), t),
                    kv("Notifications", on_off(p.notifications), t),
                    kv("Metal HUD", on_off(p.metal_hud), t),
                ],
                t,
            ))
            .child(
                div()
                    .text_size(px(T_SMALL))
                    .text_color(t.text3)
                    .child("Tip: Press \u{2318}K anytime for the command palette (games, Bottles, Downloads, Settings)."),
            )
            .into_any_element()
    }
}
