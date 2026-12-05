//! The Compatibility card on the game page: Wine prefix tools for Windows builds.
use super::*;
use engine::WineAction;

/// One-click Windows components: (label, winetricks verb).
const COMPONENTS: &[(&str, &str)] = &[
    ("Visual C++", "vcrun2022"),
    ("DirectX 9", "d3dx9"),
    ("DirectX Compiler", "d3dcompiler_47"),
    (".NET 4.8", "dotnet48"),
    ("XNA 4", "xna40"),
    ("Fonts", "corefonts"),
];

/// A secondary button that sends one WineAction when enabled.
fn wine_button(
    bid: &'static str,
    label: &str,
    enabled: bool,
    action: WineAction,
    id: u32,
    t: &Theme,
    cx: &mut Context<AppView>,
) -> gpui::Stateful<gpui::Div> {
    let b = button(bid, label, Kind::Secondary, enabled, t);
    if !enabled {
        return b;
    }
    b.on_click(
        cx.listener(move |this, _, _, _| this.engine.send(Command::Wine(id, action.clone()))),
    )
}

impl AppView {
    /// Wine tools for an installed Windows build (Steam or a local .exe).
    /// Empty for games that are not installed; one line for native Mac builds.
    pub(super) fn compat_section(
        &mut self,
        id: u32,
        t: &Theme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        if !matches!(self.state(id), InstallState::Installed { .. }) {
            return div().into_any_element();
        }
        if self.installed_build.get(&id) == Some(&engine::OS_MAC) {
            return div()
                .px(px(S4))
                .text_size(px(T_SMALL))
                .text_color(t.text3)
                .child("Native Mac build: Wine tools do not apply.")
                .into_any_element();
        }
        let en = self.runs.get(&id) != Some(&RunState::Running);
        let chips: Vec<AnyElement> = COMPONENTS
            .iter()
            .enumerate()
            .map(|(i, (label, verb))| {
                let b = button(("wine-dep", i), label, Kind::Secondary, en, t);
                if en {
                    let verb = verb.to_string();
                    b.on_click(cx.listener(move |this, _, _, _| {
                        this.engine.send(Command::Wine(
                            id,
                            WineAction::InstallDeps(vec![verb.clone()]),
                        ))
                    }))
                    .into_any_element()
                } else {
                    b.into_any_element()
                }
            })
            .collect();
        let components = div()
            .px(px(S4))
            .py(px(S2))
            .flex()
            .flex_col()
            .gap(px(S2))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .child(div().child("Windows components"))
                    .child(
                        div()
                            .text_size(px(T_SMALL))
                            .text_color(t.text3)
                            .child("Installs into this game's Wine prefix"),
                    ),
            )
            .child(div().flex().flex_wrap().gap(px(S2)).children(chips));

        let winecfg = wine_button(
            "wine-cfg",
            "Wine Configuration",
            en,
            WineAction::Winecfg,
            id,
            t,
            cx,
        );
        let prefix = wine_button(
            "wine-prefix",
            "Open C: Drive",
            en,
            WineAction::OpenPrefix,
            id,
            t,
            cx,
        );
        // Logs stay available while the game runs.
        let logs = wine_button(
            "wine-logs",
            "Show Logs",
            true,
            WineAction::OpenLogs,
            id,
            t,
            cx,
        );
        let kill = wine_button(
            "wine-kill",
            "Force Quit",
            en,
            WineAction::KillAll,
            id,
            t,
            cx,
        );
        let mut run = button("wine-run", "Choose…", Kind::Secondary, en, t);
        if en {
            run = run.on_click(cx.listener(move |this, _, _, cx| this.pick_and_run(id, cx)));
        }
        let mut reset = button("wine-reset", "Reset Prefix…", Kind::Danger, en, t);
        if en {
            reset =
                reset.on_click(cx.listener(move |this, _, window, cx| {
                    this.confirm_reset_prefix(id, window, cx)
                }));
        }

        let rows: Vec<AnyElement> = vec![
            components.into_any_element(),
            setting_row(
                "Run a program in this prefix…",
                "An installer, a patch or a mod tool (.exe)",
                run,
                t,
            )
            .into_any_element(),
            setting_row(
                "Prefix tools",
                "",
                div()
                    .flex()
                    .gap(px(S2))
                    .child(winecfg)
                    .child(prefix)
                    .child(logs),
                t,
            )
            .into_any_element(),
            setting_row(
                "Force quit",
                "Ends every Windows process in this prefix",
                kill,
                t,
            )
            .into_any_element(),
            setting_row(
                "Reset prefix",
                "Recreates the Windows environment from scratch",
                reset,
                t,
            )
            .into_any_element(),
        ];

        let status = self.wine_msg.get(&id).map(|(msg, done)| {
            let failed = {
                let m = msg.to_lowercase();
                m.contains("fail") || m.contains("error") || m.contains("could not")
            };
            let (text, color) = if !done {
                (format!("\u{2026} {msg}"), t.text2)
            } else if failed {
                (msg.clone(), t.danger)
            } else {
                (msg.clone(), t.success)
            };
            div()
                .px(px(S4))
                .text_size(px(T_SMALL))
                .text_color(color)
                .child(text)
        });

        div()
            .flex()
            .flex_col()
            .gap(px(S2 + 2.0))
            .child(section_title("Compatibility", None, t))
            .child(card_group(rows, t))
            .children(status)
            .into_any_element()
    }

    fn pick_and_run(&mut self, id: u32, cx: &mut Context<Self>) {
        let picked = cx.prompt_for_paths(gpui::PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some("Run".into()),
        });
        cx.spawn(async move |this, cx| {
            if let Ok(Ok(Some(paths))) = picked.await {
                if let Some(p) = paths.into_iter().next() {
                    let _ = this.update(cx, |this, _| {
                        this.engine.send(Command::Wine(id, WineAction::RunExe(p)))
                    });
                }
            }
        })
        .detach();
    }

    fn confirm_reset_prefix(&mut self, id: u32, window: &mut Window, cx: &mut Context<Self>) {
        let name = self.name_of(id);
        let answer = window.prompt(
            PromptLevel::Critical,
            &format!("Reset the Wine prefix for {name}?"),
            Some(
                "The Windows environment for this game is deleted and created again. \
                 Installed components and settings are lost. Saves stored inside the prefix \
                 are moved to the Trash; Steam Cloud saves are not affected.",
            ),
            &["Reset", "Cancel"],
            cx,
        );
        cx.spawn(async move |this, cx| {
            if answer.await == Ok(0) {
                let _ = this.update(cx, |this, _| {
                    this.engine.send(Command::Wine(id, WineAction::ResetPrefix))
                });
            }
        })
        .detach();
    }
}
