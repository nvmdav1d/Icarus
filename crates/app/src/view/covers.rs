//! SteamGridDB cover picker: a centered modal over a scrim.
use super::*;

const COLS: usize = 4;

impl AppView {
    /// Ask the engine for SteamGridDB covers and show the picker for `id`.
    pub(crate) fn open_cover_picker(&mut self, id: u32, cx: &mut Context<Self>) {
        self.cover_choices.remove(&id);
        self.banner_choices.remove(&id);
        self.cover_banner = false;
        self.cover_picker = Some(id);
        self.engine.send(Command::CoverChoices(id));
        cx.notify();
    }

    /// Switch the open picker between covers and banners, asking for the list on first use.
    fn picker_tab(&mut self, banner: bool, cx: &mut Context<Self>) {
        let Some(id) = self.cover_picker else { return };
        self.cover_banner = banner;
        if banner && !self.banner_choices.contains_key(&id) {
            self.engine.send(Command::BannerChoices(id));
        }
        cx.notify();
    }

    pub(crate) fn close_cover_picker(&mut self, cx: &mut Context<Self>) {
        self.cover_picker = None;
        cx.notify();
    }

    pub(super) fn cover_overlay(
        &mut self,
        t: &Theme,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let id = self.cover_picker?;
        let name = self.name_of(id);
        let t = *t;
        let banner = self.cover_banner;
        let (noun, list) = if banner {
            ("banners", self.banner_choices.get(&id))
        } else {
            ("covers", self.cover_choices.get(&id))
        };
        let body = match list {
            None => hint(&format!("Looking up {noun}\u{2026}"), &t).into_any_element(),
            Some(items) if items.is_empty() => div()
                .flex()
                .flex_col()
                .items_center()
                .gap(px(S3))
                .child(hint(
                    &format!(
                        "No {noun} to show. Add your SteamGridDB key in Settings, or this game has none."
                    ),
                    &t,
                ))
                .child(
                    button("cover-settings", "Open Settings", Kind::Secondary, true, &t).on_click(
                        cx.listener(|this, _, window, cx| {
                            this.cover_picker = None;
                            this.goto(Route::Settings, window, cx);
                        }),
                    ),
                )
                .into_any_element(),
            Some(items) => {
                let mut grid = div().flex().flex_wrap().gap(px(S2));
                // Covers are portrait, four across; banners are wide, two across.
                let (cw, ch) = if banner { (228., 74.) } else { (110., 165.) };
                for (i, c) in items.iter().take(24).enumerate() {
                    let url = c.url.clone();
                    let cell = div()
                        .id(("cover-choice", i))
                        .w(px(cw))
                        .h(px(ch))
                        .rounded(px(R_MD))
                        .overflow_hidden()
                        .bg(t.poster)
                        .border_2()
                        .border_color(gpui::transparent_black())
                        .cursor_pointer()
                        .hover(|s| s.border_color(t.accent))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.engine.send(if banner {
                                Command::UseBanner(id, url.clone())
                            } else {
                                Command::UseCover(id, url.clone())
                            });
                            this.close_cover_picker(cx);
                        }));
                    grid = grid.child(match self.url_images.get(&c.thumb) {
                        Some(p) => cell.child(
                            img(p.clone())
                                .size_full()
                                .object_fit(ObjectFit::Cover),
                        ),
                        None => cell,
                    });
                }
                div()
                    .id("cover-grid")
                    .overflow_y_scroll()
                    .max_h(px(520.))
                    .child(grid)
                    .into_any_element()
            }
        };
        let term: String = name
            .bytes()
            .map(|b| match b {
                b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' => {
                    (b as char).to_string()
                }
                _ => format!("%{b:02X}"),
            })
            .collect();
        let kind = if banner { "heroes" } else { "grids" };
        let link = format!("https://www.steamgriddb.com/search/{kind}?term={term}");
        let card = div()
            .id("cover-card")
            .w(px(110. * COLS as f32
                + S2 * (COLS as f32 - 1.)
                + S4 * 2.
                + 8.))
            .p(px(S4))
            .rounded(px(R_LG))
            .bg(t.card)
            .border_1()
            .border_color(t.line)
            .shadow_lg()
            .flex()
            .flex_col()
            .gap(px(S3))
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(S3))
                    .child(
                        div()
                            .min_w(px(0.))
                            .truncate()
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(format!("Choose artwork \u{2014} {name}")),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_none()
                            .gap(px(S1))
                            .child(
                                button(
                                    "pick-cover",
                                    "Cover",
                                    if banner {
                                        Kind::Secondary
                                    } else {
                                        Kind::Primary
                                    },
                                    true,
                                    &t,
                                )
                                .on_click(cx.listener(|this, _, _, cx| this.picker_tab(false, cx))),
                            )
                            .child(
                                button(
                                    "pick-banner",
                                    "Banner",
                                    if banner {
                                        Kind::Primary
                                    } else {
                                        Kind::Secondary
                                    },
                                    true,
                                    &t,
                                )
                                .on_click(cx.listener(|this, _, _, cx| this.picker_tab(true, cx))),
                            ),
                    ),
            )
            .child(body)
            .child(
                div()
                    .flex()
                    .justify_between()
                    .gap(px(S2))
                    .child(
                        div()
                            .flex()
                            .gap(px(S2))
                            .child(
                                button(
                                    "cover-default",
                                    "Use Steam default",
                                    Kind::Secondary,
                                    true,
                                    &t,
                                )
                                .on_click(cx.listener(
                                    move |this, _, _, cx| {
                                        this.engine.send(if banner {
                                            Command::ResetBanner(id)
                                        } else {
                                            Command::ResetCover(id)
                                        });
                                        this.close_cover_picker(cx);
                                    },
                                )),
                            )
                            .child(
                                button("cover-web", "Open SteamGridDB", Kind::Secondary, true, &t)
                                    .on_click(cx.listener(move |_, _, _, cx| cx.open_url(&link))),
                            ),
                    )
                    .child(
                        button("cover-close", "Close", Kind::Secondary, true, &t)
                            .on_click(cx.listener(|this, _, _, cx| this.close_cover_picker(cx))),
                    ),
            );
        Some(
            div()
                .id("cover-overlay")
                .absolute()
                .top_0()
                .left_0()
                .size_full()
                .occlude()
                .bg(gpui::black().opacity(0.35))
                .flex()
                .items_center()
                .justify_center()
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|this, _, _, cx| this.close_cover_picker(cx)),
                )
                .child(card)
                .into_any_element(),
        )
    }
}

fn hint(text: &str, t: &Theme) -> gpui::Div {
    div().py(px(S4)).text_color(t.text2).child(text.to_string())
}
