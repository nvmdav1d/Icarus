//! Custom theme editor: a modal with a live preview (the draft is applied to the whole window).
use super::*;
use crate::theme::{contrast_ratio, parse_hex, CustomThemes, ThemeChoice, DRAFT_ID, MIN_CONTRAST};
use engine::CustomTheme;
use gpui::{App, Subscription};

const ROWS: [&str; 6] = [
    "Background",
    "Sidebar",
    "Cards",
    "Posters",
    "Accent",
    "Text",
];

/// State of the open editor. Dropping it drops the field subscriptions.
pub(crate) struct ThemeEditor {
    draft: CustomTheme,
    /// An existing theme being edited (keeps its id) rather than a new one.
    editing: bool,
    name: Entity<TextField>,
    hex: [Entity<TextField>; 6],
    bad: [bool; 6],
    _subs: Vec<Subscription>,
}

impl ThemeEditor {
    fn color(&self, i: usize) -> u32 {
        let d = &self.draft;
        [d.bg, d.sidebar, d.card, d.poster, d.accent, d.text][i]
    }

    fn set_color(&mut self, i: usize, c: u32) {
        let d = &mut self.draft;
        *[
            &mut d.bg,
            &mut d.sidebar,
            &mut d.card,
            &mut d.poster,
            &mut d.accent,
            &mut d.text,
        ][i] = c;
    }
}

/// An id for a new theme: the name lowercased with dashes, unique among `taken`.
pub(crate) fn slug_id(name: &str, taken: &[String]) -> String {
    let mut base = String::new();
    for c in name.to_lowercase().chars() {
        if c.is_ascii_alphanumeric() {
            base.push(c);
        } else if !base.ends_with('-') {
            base.push('-');
        }
    }
    base.truncate(32);
    let base = base.trim_matches('-');
    let base = if base.is_empty() { "theme" } else { base };
    let mut id = base.to_string();
    let mut n = 2;
    while taken.contains(&id) || id == DRAFT_ID {
        id = format!("{base}-{n}");
        n += 1;
    }
    id
}

fn hex(c: u32) -> String {
    format!("{c:06x}")
}

/// Replace the saved themes in the global, keeping the editor's draft if one is live.
pub(crate) fn set_saved_themes(list: Vec<CustomTheme>, cx: &mut App) {
    let g = cx.default_global::<CustomThemes>();
    let draft = g.0.iter().find(|t| t.id == DRAFT_ID).cloned();
    g.0 = list;
    g.0.extend(draft);
}

impl AppView {
    /// Saved (non-draft) custom themes.
    fn saved_themes(&self, cx: &App) -> Vec<CustomTheme> {
        cx.try_global::<CustomThemes>()
            .map(|g| g.0.iter().filter(|t| t.id != DRAFT_ID).cloned().collect())
            .unwrap_or_default()
    }

    /// Open the editor on `edit`, or on a copy of the active theme when None.
    pub(crate) fn open_theme_editor(
        &mut self,
        edit: Option<CustomTheme>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let editing = edit.is_some();
        let draft = edit.unwrap_or_else(|| self.duplicate_active(window, cx));
        let name = cx.new(|cx| TextField::new(cx, "Theme name", false));
        name.update(cx, |f, cx| f.set(&draft.name, cx));
        let hex_fields: [Entity<TextField>; 6] =
            std::array::from_fn(|_| cx.new(|cx| TextField::new(cx, "rrggbb", false)));
        let mut subs = Vec::new();
        subs.push(
            cx.subscribe_in(&name, window, |this, f, ev: &FieldEvent, _, cx| match ev {
                FieldEvent::Changed => {
                    let v = f.read(cx).value().to_string();
                    if let Some(e) = this.theme_editor.as_mut() {
                        e.draft.name = v;
                    }
                    cx.notify();
                }
                FieldEvent::Cancel => this.cancel_theme_editor(cx),
                FieldEvent::Submit => this.save_theme_editor(cx),
                _ => {}
            }),
        );
        let mut bad = [false; 6];
        for (i, f) in hex_fields.iter().enumerate() {
            let c = [
                draft.bg,
                draft.sidebar,
                draft.card,
                draft.poster,
                draft.accent,
                draft.text,
            ][i];
            f.update(cx, |f, cx| f.set(&hex(c), cx));
            bad[i] = false;
            subs.push(cx.subscribe_in(
                f,
                window,
                move |this, f, ev: &FieldEvent, _, cx| match ev {
                    FieldEvent::Changed => {
                        let v = f.read(cx).value().to_string();
                        if let Some(e) = this.theme_editor.as_mut() {
                            match parse_hex(&v) {
                                Some(c) => {
                                    e.set_color(i, c);
                                    e.bad[i] = false;
                                }
                                None => e.bad[i] = true,
                            }
                        }
                        this.apply_theme_draft(cx);
                    }
                    FieldEvent::Cancel => this.cancel_theme_editor(cx),
                    FieldEvent::Submit => this.save_theme_editor(cx),
                    _ => {}
                },
            ));
        }
        self.theme_editor = Some(ThemeEditor {
            draft,
            editing,
            name: name.clone(),
            hex: hex_fields,
            bad,
            _subs: subs,
        });
        self.apply_theme_draft(cx);
        name.read(cx).focus(window);
    }

    /// A copy of whichever theme is active, as the starting point for a new one.
    fn duplicate_active(&self, window: &Window, cx: &App) -> CustomTheme {
        let id = cx
            .try_global::<ThemeChoice>()
            .map(|c| c.0.clone())
            .unwrap_or_default();
        if let Some(cid) = id.strip_prefix("custom:") {
            if let Some(t) = self.saved_themes(cx).into_iter().find(|t| t.id == cid) {
                return CustomTheme {
                    name: format!("{} copy", t.name),
                    ..t
                };
            }
        }
        let dark = matches!(
            window.appearance(),
            gpui::WindowAppearance::Dark | gpui::WindowAppearance::VibrantDark
        );
        let sc = SCHEMES
            .iter()
            .find(|s| s.id == id)
            .unwrap_or(&SCHEMES[if dark { 1 } else { 0 }]);
        sc.to_custom("", &format!("{} copy", sc.name))
    }

    /// Show the draft on the whole window.
    fn apply_theme_draft(&mut self, cx: &mut Context<Self>) {
        let Some(e) = &self.theme_editor else { return };
        let mut d = e.draft.clone();
        d.id = DRAFT_ID.into();
        let g = cx.default_global::<CustomThemes>();
        g.0.retain(|t| t.id != DRAFT_ID);
        g.0.push(d);
        cx.set_global(ThemeChoice(format!("custom:{DRAFT_ID}")));
        cx.notify();
    }

    /// Remove the draft from the global and go back to the saved theme choice.
    fn end_theme_editor(&mut self, cx: &mut Context<Self>) {
        self.theme_editor = None;
        cx.default_global::<CustomThemes>()
            .0
            .retain(|t| t.id != DRAFT_ID);
        cx.set_global(ThemeChoice(self.prefs.theme.clone()));
        cx.notify();
    }

    pub(crate) fn cancel_theme_editor(&mut self, cx: &mut Context<Self>) {
        self.end_theme_editor(cx);
    }

    fn save_theme_editor(&mut self, cx: &mut Context<Self>) {
        let Some(e) = &self.theme_editor else { return };
        if e.bad.iter().any(|b| *b) || e.draft.name.trim().is_empty() {
            return;
        }
        let mut t = e.draft.clone();
        t.name = t.name.trim().chars().take(40).collect();
        if !e.editing {
            let taken: Vec<String> = self.saved_themes(cx).into_iter().map(|t| t.id).collect();
            t.id = slug_id(&t.name, &taken);
        }
        // Show it at once; the engine's Themes event replaces this list a moment later.
        let g = cx.default_global::<CustomThemes>();
        g.0.retain(|x| x.id != DRAFT_ID && x.id != t.id);
        g.0.push(t.clone());
        let choice = format!("custom:{}", t.id);
        self.engine.send(Command::SaveTheme(t));
        self.theme_editor = None;
        self.set_prefs(|p| p.theme = choice.clone());
        cx.set_global(ThemeChoice(choice));
        cx.notify();
    }

    pub(crate) fn confirm_delete_theme(
        &mut self,
        id: String,
        name: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let answer = window.prompt(
            PromptLevel::Warning,
            &format!("Delete the theme \u{201c}{name}\u{201d}?"),
            Some("This cannot be undone."),
            &["Delete", "Cancel"],
            cx,
        );
        cx.spawn(async move |this, cx| {
            if answer.await == Ok(0) {
                let _ = this.update(cx, |this, cx| {
                    if this.prefs.theme == format!("custom:{id}") {
                        this.prefs.theme = "system".into();
                        cx.set_global(ThemeChoice("system".into()));
                    }
                    this.engine.send(Command::DeleteTheme(id));
                    cx.notify();
                });
            }
        })
        .detach();
    }

    pub(crate) fn import_theme(&mut self, cx: &mut Context<Self>) {
        let picked = cx.prompt_for_paths(gpui::PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some("Import".into()),
        });
        cx.spawn(async move |this, cx| {
            if let Ok(Ok(Some(paths))) = picked.await {
                if let Some(p) = paths.into_iter().next() {
                    let _ = this.update(cx, |this, _| this.engine.send(Command::ImportTheme(p)));
                }
            }
        })
        .detach();
    }

    pub(crate) fn export_theme(&mut self, id: String, name: String, cx: &mut Context<Self>) {
        let home = std::env::var_os("HOME")
            .map(PathBuf::from)
            .unwrap_or_default();
        let picked = cx.prompt_for_new_path(&home, Some(&format!("{id}.json")));
        let _ = name;
        cx.spawn(async move |this, cx| {
            if let Ok(Ok(Some(p))) = picked.await {
                let _ = this.update(cx, |this, _| this.engine.send(Command::ExportTheme(id, p)));
            }
        })
        .detach();
    }

    /// Edit / Export / Delete links under a custom theme's swatch.
    pub(crate) fn custom_theme_actions(
        &mut self,
        theme: CustomTheme,
        t: &Theme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let link = |id: String, label: &'static str, color: gpui::Hsla| {
            div()
                .id(SharedString::from(id))
                .text_size(px(T_CAPTION))
                .text_color(color)
                .cursor_pointer()
                .hover(|s| s.opacity(0.7))
                .child(label)
        };
        let (a, b, c) = (theme.clone(), theme.clone(), theme.clone());
        div()
            .flex()
            .gap(px(S2))
            .child(
                link(format!("theme-edit-{}", theme.id), "Edit", t.accent).on_click(cx.listener(
                    move |this, _, window, cx| this.open_theme_editor(Some(a.clone()), window, cx),
                )),
            )
            .child(
                link(
                    format!("theme-export-{}", theme.id),
                    "Export\u{2026}",
                    t.accent,
                )
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.export_theme(b.id.clone(), b.name.clone(), cx)
                })),
            )
            .child(
                link(format!("theme-delete-{}", theme.id), "Delete", t.danger).on_click(
                    cx.listener(move |this, _, window, cx| {
                        this.confirm_delete_theme(c.id.clone(), c.name.clone(), window, cx)
                    }),
                ),
            )
            .into_any_element()
    }

    /// The "+ New Theme" tile and the Import button.
    pub(crate) fn new_theme_tiles(&mut self, t: &Theme, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let tile = div()
            .id("theme-new")
            .w(px(112.))
            .flex()
            .flex_col()
            .gap(px(S1))
            .cursor_pointer()
            .on_click(cx.listener(|this, _, window, cx| this.open_theme_editor(None, window, cx)))
            .child(
                div()
                    .h(px(68.))
                    .rounded(px(R_MD))
                    .border_2()
                    .border_color(t.line)
                    .bg(t.fill)
                    .flex()
                    .items_center()
                    .justify_center()
                    .text_color(t.text2)
                    .child("+ New Theme"),
            )
            .into_any_element();
        let import = div()
            .h(px(68.))
            .flex()
            .items_center()
            .child(
                button("theme-import", "Import\u{2026}", Kind::Secondary, true, t)
                    .on_click(cx.listener(|this, _, _, cx| this.import_theme(cx))),
            )
            .into_any_element();
        vec![tile, import]
    }

    pub(super) fn theme_editor_overlay(
        &mut self,
        t: &Theme,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let e = self.theme_editor.as_ref()?;
        let t = *t;
        let dark = e.draft.dark;
        let low = contrast_ratio(e.draft.text, e.draft.bg) < MIN_CONTRAST;
        let ratio = contrast_ratio(e.draft.text, e.draft.bg);
        let name_ok = !e.draft.name.trim().is_empty();
        let valid = name_ok && !e.bad.iter().any(|b| *b);
        let mut rows = div().flex().flex_col().gap(px(S2));
        for (i, label) in ROWS.iter().enumerate() {
            let bad = e.bad[i];
            rows = rows.child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(S3))
                    .child(div().w(px(96.)).child(*label))
                    .child(
                        div()
                            .size(px(24.))
                            .flex_none()
                            .rounded(px(R_SM))
                            .border_1()
                            .border_color(t.line)
                            .bg(gpui::rgb(e.color(i))),
                    )
                    .child(
                        div()
                            .w(px(120.))
                            .text_color(if bad { t.danger } else { t.text })
                            .child(e.hex[i].clone()),
                    ),
            );
        }
        let base = |id: &'static str, label: &'static str, on: bool, to: bool| {
            button(
                id,
                label,
                if on { Kind::Primary } else { Kind::Secondary },
                true,
                &t,
            )
            .on_click(cx.listener(move |this, _, _, cx| {
                if let Some(e) = this.theme_editor.as_mut() {
                    e.draft.dark = to;
                }
                this.apply_theme_draft(cx);
            }))
        };
        let card = div()
            .id("theme-card")
            .w(px(440.))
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
            .child(div().font_weight(FontWeight::SEMIBOLD).child(if e.editing {
                "Edit Theme"
            } else {
                "New Theme"
            }))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(S3))
                    .child(div().w(px(96.)).child("Name"))
                    .child(div().flex_1().child(e.name.clone())),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(S3))
                    .child(div().w(px(96.)).child("Base"))
                    .child(base("theme-dark", "Dark", dark, true))
                    .child(base("theme-light", "Light", !dark, false)),
            )
            .child(rows)
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(S2))
                    .min_h(px(18.))
                    .text_size(px(T_SMALL))
                    .text_color(t.text3)
                    .child("Changes preview live in this window.")
                    .children(
                        low.then(|| badge(&format!("Low contrast {ratio:.1}:1"), Tone::Warn, &t)),
                    ),
            )
            .child(
                div()
                    .flex()
                    .justify_end()
                    .gap(px(S2))
                    .child(
                        button("theme-cancel", "Cancel", Kind::Secondary, true, &t)
                            .on_click(cx.listener(|this, _, _, cx| this.cancel_theme_editor(cx))),
                    )
                    .child(
                        button("theme-save", "Save", Kind::Primary, valid, &t)
                            .on_click(cx.listener(|this, _, _, cx| this.save_theme_editor(cx))),
                    ),
            );
        Some(
            div()
                .id("theme-overlay")
                .absolute()
                .top_0()
                .left_0()
                .size_full()
                .occlude()
                .bg(gpui::black().opacity(0.35))
                .flex()
                .items_center()
                .justify_center()
                .child(card)
                .into_any_element(),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn slugs() {
        assert_eq!(slug_id("My Theme!", &[]), "my-theme");
        assert_eq!(slug_id("  ", &[]), "theme");
        assert_eq!(slug_id("Rosé  Pine", &[]), "ros-pine");
        assert_eq!(slug_id("a", &["a".into(), "a-2".into()]), "a-3");
        assert_eq!(slug_id("__draft", &[]), "draft");
        assert!(slug_id(&"x".repeat(100), &[]).len() <= 40);
    }
}
