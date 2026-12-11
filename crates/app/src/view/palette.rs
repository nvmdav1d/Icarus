//! Command palette (Cmd-K): jump to a game, page or action from the keyboard.
//! The candidate list is built once when the palette opens; typing only re-filters it.
use super::*;
use crate::field::FieldEvent;

const MAX_ROWS: usize = 9;
const ROW: f32 = 40.0;

#[derive(Clone, Copy, PartialEq)]
enum Act {
    Game(u32),
    Page(Route),
    Refresh,
    AddGame,
    CheckUpdates,
    SignOut,
    MetalHud,
    ReduceMotion,
    Theme(&'static str),
    Sync(u32),
    Cover(u32),
    Reveal(u32),
}

#[derive(Clone, Copy, PartialEq)]
enum Cat {
    Game,
    Page,
    Action,
}

impl Cat {
    fn label(self) -> &'static str {
        match self {
            Cat::Game => "Game",
            Cat::Page => "Page",
            Cat::Action => "Action",
        }
    }
}

struct Item {
    title: String,
    lower: String,
    kind: Cat,
    icon: &'static str,
    /// Keyboard shortcut shown on the right.
    keys: Option<&'static str>,
    /// Games only: what Cmd-Return does ("Play" / "Install").
    verb: Option<&'static str>,
    hidden: bool,
    act: Act,
}

pub(super) struct Palette {
    items: Vec<Item>,
    /// Indices into `items`, best first.
    shown: Vec<usize>,
    sel: usize,
    /// Lowercase, trimmed text the rows were filtered for.
    query: String,
}

/// How well `query` matches `text` (both lowercase): prefix > word start > subsequence.
/// None when it does not match. Empty query matches everything with 0.
fn score(query: &str, text: &str) -> Option<i32> {
    if query.is_empty() {
        return Some(0);
    }
    if text.starts_with(query) {
        return Some(3000 - text.len().min(500) as i32);
    }
    // A word start: the query begins right after a space or punctuation.
    let mut from = 0;
    while let Some(p) = text[from..].find(query) {
        let at = from + p;
        let prev = text[..at].chars().next_back();
        if prev.is_some_and(|c| !c.is_alphanumeric()) {
            return Some(2000 - at.min(500) as i32);
        }
        from = at + text[at..].chars().next().map_or(1, char::len_utf8);
    }
    // Subsequence: reward consecutive runs and matches at word starts.
    let mut q = query.chars().peekable();
    let (mut s, mut run, mut last_word) = (1000i32, 0i32, true);
    for c in text.chars() {
        let Some(&want) = q.peek() else { break };
        if c == want {
            q.next();
            run += 1;
            s += run * 4 + if last_word { 6 } else { 0 };
        } else {
            run = 0;
        }
        last_word = !c.is_alphanumeric();
    }
    q.peek()
        .is_none()
        .then_some(s - text.len().min(500) as i32 / 10)
}

/// Best rows for `query`, as indices into `items`. Hidden games only show on an exact name.
fn rank(items: &[Item], query: &str) -> Vec<usize> {
    let mut hits: Vec<(i32, usize)> = items
        .iter()
        .enumerate()
        .filter(|(_, it)| !it.hidden || it.lower == query)
        .filter_map(|(i, it)| score(query, &it.lower).map(|s| (s, i)))
        .collect();
    // Higher score first; shorter title, then original order, break ties.
    hits.sort_by(|a, b| {
        b.0.cmp(&a.0)
            .then(items[a.1].lower.len().cmp(&items[b.1].lower.len()))
            .then(a.1.cmp(&b.1))
    });
    hits.into_iter().take(MAX_ROWS).map(|(_, i)| i).collect()
}

impl AppView {
    pub(super) fn new_palette_field(cx: &mut Context<Self>) -> Entity<TextField> {
        cx.new(|cx| {
            TextField::new(cx, "Search games, pages and actions", false).with_icon("search")
        })
    }

    pub(super) fn subscribe_palette(
        field: &Entity<TextField>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        cx.subscribe_in(field, window, |this, _, ev: &FieldEvent, window, cx| {
            if this.palette.is_none() {
                return;
            }
            match ev {
                FieldEvent::Changed => this.palette_refilter(cx),
                FieldEvent::Down | FieldEvent::Tab => this.palette_move(1, cx),
                FieldEvent::Cancel => this.close_palette(window, cx),
                FieldEvent::Submit => {
                    let secondary = window.modifiers().platform;
                    this.palette_run(secondary, window, cx);
                }
            }
        })
        .detach();
    }

    pub(super) fn open_palette(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !matches!(self.session, Session::SignedIn { .. }) {
            return;
        }
        if self.palette.is_some() {
            self.close_palette(window, cx);
            return;
        }
        self.menu = None;
        let items = self.palette_items();
        let mut p = Palette {
            items,
            shown: Vec::new(),
            sel: 0,
            query: String::new(),
        };
        p.shown = self.recent_rows(&p.items);
        self.palette = Some(p);
        self.palette_field.update(cx, |f, cx| f.set("", cx));
        self.palette_field.read(cx).focus(window);
        cx.notify();
    }

    fn close_palette(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.palette.take().is_some() {
            window.focus(&self.focus);
            cx.notify();
        }
    }

    fn palette_refilter(&mut self, cx: &mut Context<Self>) {
        let q = self.palette_field.read(cx).value().trim().to_lowercase();
        let Some(p) = &self.palette else { return };
        if p.query == q {
            return;
        }
        let shown = if q.is_empty() {
            self.recent_rows(&p.items)
        } else {
            rank(&p.items, &q)
        };
        if let Some(p) = &mut self.palette {
            p.query = q;
            p.shown = shown;
            p.sel = 0;
        }
        cx.notify();
    }

    fn palette_move(&mut self, by: isize, cx: &mut Context<Self>) {
        if let Some(p) = &mut self.palette {
            let n = p.shown.len() as isize;
            if n > 0 {
                p.sel = (p.sel as isize + by).rem_euclid(n) as usize;
            }
            cx.notify();
        }
    }

    /// Empty query: recently played games, then the common pages.
    fn recent_rows(&self, items: &[Item]) -> Vec<usize> {
        let mut games: Vec<(u32, usize)> = items
            .iter()
            .enumerate()
            .filter_map(|(i, it)| match it.act {
                Act::Game(id) if !it.hidden => {
                    let lp = self.game(id).map_or(0, |g| g.last_played);
                    (lp > 0).then_some((lp, i))
                }
                _ => None,
            })
            .collect();
        games.sort_by_key(|g| std::cmp::Reverse(g.0));
        let mut out: Vec<usize> = games.into_iter().take(5).map(|(_, i)| i).collect();
        for want in [
            Route::Home,
            Route::Library(Filter::All),
            Route::Downloads,
            Route::Settings,
        ] {
            if let Some(i) = items.iter().position(|it| it.act == Act::Page(want)) {
                out.push(i);
            }
        }
        out.truncate(MAX_ROWS);
        out
    }

    fn palette_items(&self) -> Vec<Item> {
        let mut v: Vec<Item> = Vec::with_capacity(self.games.len() + 40);
        let page = |title: &str, icon: &'static str, keys: Option<&'static str>, r: Route| Item {
            lower: title.to_lowercase(),
            title: title.to_string(),
            kind: Cat::Page,
            icon,
            keys,
            verb: None,
            hidden: false,
            act: Act::Page(r),
        };
        let action = |title: &str, icon: &'static str, keys: Option<&'static str>, a: Act| Item {
            lower: title.to_lowercase(),
            title: title.to_string(),
            kind: Cat::Action,
            icon,
            keys,
            verb: None,
            hidden: false,
            act: a,
        };
        v.push(page("Home", "home", Some("\u{2318}0"), Route::Home));
        v.push(page(
            "Library",
            "library",
            Some("\u{2318}1"),
            Route::Library(Filter::All),
        ));
        v.push(page(
            "Installed",
            "installed",
            None,
            Route::Library(Filter::Installed),
        ));
        v.push(page(
            "Recently Played",
            "recent",
            None,
            Route::Library(Filter::Recent),
        ));
        v.push(page(
            "Favorites",
            "star",
            None,
            Route::Library(Filter::Favorites),
        ));
        if self.games.iter().any(|g| g.family) {
            v.push(page(
                "Family Shared",
                "friends",
                None,
                Route::Library(Filter::Family),
            ));
        }
        v.push(page(
            "Downloads",
            "download",
            Some("\u{2318}2"),
            Route::Downloads,
        ));
        v.push(page("Bottles", "wine", None, Route::Bottles));
        v.push(page("Settings", "gear", Some("\u{2318},"), Route::Settings));
        v.push(page(
            "Friends",
            "friends",
            Some("\u{2318}3"),
            Route::Friends,
        ));
        v.push(page("Profile", "user", None, Route::Profile));
        for (i, c) in self.shelves.collections.iter().enumerate() {
            v.push(page(
                &c.name,
                "tag",
                None,
                Route::Library(Filter::Collection(i)),
            ));
        }

        v.push(action(
            "Refresh Library",
            "refresh",
            Some("\u{2318}R"),
            Act::Refresh,
        ));
        v.push(action(
            "Add a Game from Disk\u{2026}",
            "plus",
            Some("\u{2318}O"),
            Act::AddGame,
        ));
        v.push(action(
            "Check for Updates",
            "update",
            None,
            Act::CheckUpdates,
        ));
        v.push(action("Sign Out\u{2026}", "lock", None, Act::SignOut));
        v.push(action(
            if self.prefs.metal_hud {
                "Turn Metal HUD Off"
            } else {
                "Turn Metal HUD On"
            },
            "terminal",
            None,
            Act::MetalHud,
        ));
        v.push(action(
            if self.prefs.reduce_motion {
                "Turn Reduce Motion Off"
            } else {
                "Turn Reduce Motion On"
            },
            "pause",
            None,
            Act::ReduceMotion,
        ));
        v.push(action("Theme: System", "moon", None, Act::Theme("system")));
        for s in crate::theme::SCHEMES {
            v.push(action(
                &format!("Theme: {}", s.name),
                "moon",
                None,
                Act::Theme(s.id),
            ));
        }
        if let Route::Detail(id) = self.route {
            let name = self.name_of(id);
            if !engine::is_local(id) {
                v.push(action(
                    &format!("Sync Cloud Saves: {name}"),
                    "cloud",
                    None,
                    Act::Sync(id),
                ));
            }
            v.push(action(
                &format!("Change Cover\u{2026}: {name}"),
                "image",
                None,
                Act::Cover(id),
            ));
            if self.is_installed(id) {
                v.push(action(
                    &format!("Show in Finder: {name}"),
                    "folder",
                    None,
                    Act::Reveal(id),
                ));
            }
        }

        for (g, lower) in self.games.iter().zip(self.lower.iter()) {
            let verb = match self.state(g.appid) {
                InstallState::Installed { .. } => Some("Play"),
                InstallState::NotInstalled
                | InstallState::Paused { .. }
                | InstallState::Failed(_) => Some("Install"),
                _ => None,
            };
            v.push(Item {
                title: g.name.clone(),
                lower: lower.clone(),
                kind: Cat::Game,
                icon: "controller",
                keys: None,
                verb,
                hidden: self.hidden.contains(&g.appid),
                act: Act::Game(g.appid),
            });
        }
        v
    }

    fn palette_run(&mut self, secondary: bool, window: &mut Window, cx: &mut Context<Self>) {
        let Some(act) = self
            .palette
            .as_ref()
            .and_then(|p| p.shown.get(p.sel).map(|&i| p.items[i].act))
        else {
            return;
        };
        self.palette = None;
        window.focus(&self.focus);
        match act {
            Act::Game(id) if secondary => self.play_or_install(id, window, cx),
            Act::Game(id) => {
                self.open(id, cx);
                window.focus(&self.focus);
            }
            Act::Page(r) => self.goto(r, window, cx),
            Act::Refresh => self.engine.send(Command::Refresh),
            Act::AddGame => self.add_games(cx),
            Act::CheckUpdates => self.engine.send(Command::CheckUpdates),
            Act::SignOut => {
                let who = match &self.session {
                    Session::SignedIn { account } => account.clone(),
                    _ => String::new(),
                };
                let answer = window.prompt(
                    PromptLevel::Warning,
                    &format!("Sign out of {who}?"),
                    Some("Installed games stay on this Mac. You need your password and Steam Guard to sign in again."),
                    &["Sign Out", "Cancel"],
                    cx,
                );
                cx.spawn(async move |this, cx| {
                    if answer.await == Ok(0) {
                        let _ = this.update(cx, |this, _| this.engine.send(Command::SignOut));
                    }
                })
                .detach();
            }
            Act::MetalHud => self.set_prefs(|p| p.metal_hud = !p.metal_hud),
            Act::ReduceMotion => self.set_prefs(|p| p.reduce_motion = !p.reduce_motion),
            Act::Theme(id) => {
                self.set_prefs(|p| p.theme = id.to_string());
                cx.set_global(crate::theme::ThemeChoice(id.to_string()));
            }
            Act::Sync(id) => self.engine.send(Command::SyncCloud(id)),
            Act::Cover(id) => self.open_cover_picker(id, cx),
            Act::Reveal(id) => self.engine.send(Command::Reveal(id)),
        }
        cx.notify();
    }

    pub(super) fn palette_overlay(&self, t: &Theme, cx: &mut Context<Self>) -> Option<AnyElement> {
        let p = self.palette.as_ref()?;
        let t = *t;
        let mut list = div().flex().flex_col().p(px(S1)).gap(px(1.));
        for (row, &i) in p.shown.iter().enumerate() {
            let it = &p.items[i];
            let on = row == p.sel;
            let right: Option<String> = match (on, it.verb, it.keys) {
                (true, Some(v), _) => Some(format!("\u{2318}\u{21a9} {v}")),
                (_, _, Some(k)) => Some(k.to_string()),
                _ => None,
            };
            list = list.child(
                div()
                    .id(("palette-row", row))
                    .h(px(ROW))
                    .px(px(S3))
                    .rounded(px(R_MD))
                    .flex()
                    .items_center()
                    .gap(px(S3))
                    .cursor_pointer()
                    .when(on, |d| d.bg(t.selected))
                    .on_mouse_move(cx.listener(move |this, _, _, cx| {
                        if let Some(p) = &mut this.palette {
                            if p.sel != row {
                                p.sel = row;
                                cx.notify();
                            }
                        }
                    }))
                    .on_click(cx.listener(move |this, ev: &gpui::ClickEvent, window, cx| {
                        if let Some(p) = &mut this.palette {
                            p.sel = row;
                        }
                        this.palette_run(ev.modifiers().platform, window, cx);
                    }))
                    .child(div().flex_none().child(icon(it.icon, 16., t.text2)))
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(0.))
                            .truncate()
                            .child(it.title.clone()),
                    )
                    .child(
                        div()
                            .flex_none()
                            .text_size(px(T_SMALL))
                            .text_color(t.text3)
                            .child(it.kind.label()),
                    )
                    .children(right.map(|r| {
                        div()
                            .flex_none()
                            .min_w(px(56.))
                            .text_right()
                            .text_size(px(T_SMALL))
                            .text_color(t.text2)
                            .child(r)
                    })),
            );
        }
        if p.shown.is_empty() {
            list = list.child(
                div()
                    .h(px(ROW))
                    .px(px(S3))
                    .flex()
                    .items_center()
                    .text_color(t.text3)
                    .child("No matches"),
            );
        }
        let head = if p.query.is_empty() {
            Some(
                div()
                    .px(px(S4))
                    .pt(px(S2))
                    .text_size(px(T_SMALL))
                    .text_color(t.text3)
                    .child("Recent"),
            )
        } else {
            None
        };
        let card = div()
            .id("palette-card")
            .w(px(580.))
            .rounded(px(R_LG))
            .bg(t.card)
            .border_1()
            .border_color(t.line)
            .shadow_lg()
            .flex()
            .flex_col()
            .overflow_hidden()
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            // The field keeps Up for itself; take it first.
            .capture_key_down(cx.listener(|this, ev: &KeyDownEvent, _, cx| {
                if ev.keystroke.key == "up" && !ev.keystroke.modifiers.shift {
                    this.palette_move(-1, cx);
                    cx.stop_propagation();
                }
            }))
            .child(div().p(px(S3)).child(self.palette_field.clone()))
            .children(head)
            .child(list);
        Some(
            div()
                .id("palette-overlay")
                .absolute()
                .top_0()
                .left_0()
                .size_full()
                .occlude()
                .bg(gpui::black().opacity(0.35))
                .flex()
                .justify_center()
                .pt(px(96.))
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|this, _, window, cx| this.close_palette(window, cx)),
                )
                .child(card)
                .into_any_element(),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn prefix_beats_word_start_beats_subsequence() {
        let p = score("half", "half-life").unwrap();
        let w = score("life", "half-life").unwrap();
        let s = score("hlf", "half-life").unwrap();
        assert!(p > w && w > s);
    }

    #[test]
    fn no_match_and_empty() {
        assert_eq!(score("xyz", "half-life"), None);
        assert_eq!(score("", "anything"), Some(0));
        assert_eq!(score("ab", "ba"), None);
    }

    fn item(name: &str, hidden: bool) -> Item {
        Item {
            title: name.into(),
            lower: name.to_lowercase(),
            kind: Cat::Game,
            icon: "controller",
            keys: None,
            verb: None,
            hidden,
            act: Act::Refresh,
        }
    }

    #[test]
    fn ranks_and_hides() {
        let items = vec![
            item("Portal 2", false),
            item("Counter-Strike", false),
            item("Portal", false),
            item("Secret Portal", true),
        ];
        assert_eq!(rank(&items, "portal"), vec![2, 0]);
        assert_eq!(rank(&items, "secret portal"), vec![3]);
        assert_eq!(rank(&items, "cs"), vec![1]);
    }
}
