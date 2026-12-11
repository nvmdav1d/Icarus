//! Right-click menus and the Filter / Sort popovers, drawn like native macOS menus.
//!
//! A menu is plain data first (`Row`s built from AppView state), then a small element tree.
//! Highlight, keyboard focus and the open submenu live in a tiny per-menu state entity, so the
//! menu never needs a field in AppView beyond `menu`. Placement is computed from the fixed row
//! heights, so the panel flips left/up near the window edges and the submenu opens beside its
//! row on whichever side has room. Keys: Up/Down move, Right/Enter open a submenu, Left/Esc
//! close it, Enter/Space choose, Esc closes the menu.
use super::*;
use engine::{OS_LINUX, OS_MAC, OS_WINDOWS};
use gpui::{App, ClickEvent, ClipboardItem, KeystrokeEvent, RenderOnce, Subscription, WeakEntity};

/// Row heights. Fixed so the panel size is known before layout (used for edge flipping).
const ROW: f32 = 24.0;
const SEP: f32 = S2 + 1.0;
const LABEL: f32 = 22.0;
/// Panel padding plus its 1px border, per side.
const INSET: f32 = S1 + 1.0;
/// Keep this far from the window edges.
const EDGE: f32 = S1;

const GAME_W: f32 = 236.0;
const SUB_W: f32 = 220.0;

#[derive(Clone, Copy, PartialEq)]
enum Act {
    Primary,
    Pause,
    Fav,
    /// Opens the Add to Collection submenu.
    Collections,
    Hide,
    Reveal,
    CopyId,
    Store,
    Uninstall,
    ToggleColl(usize),
    NewColl,
    Rename,
    DeleteColl,
    Plat(Option<u8>),
    OnlyInstalled,
    OnlyUnplayed,
    OnlyFavs,
    ClearFilters,
    SortBy(Sort),
    /// Install the pending update.
    Update,
    RenameGame,
    SetCover,
    ChangeCover,
    /// Opens the Genre submenu of the Filter popover.
    Genres,
    Genre(usize),
    AnyGenre,
    Deck(u8),
    GroupBy(Group),
}

impl Act {
    /// Rows that open a submenu instead of acting.
    fn opens_sub(self) -> bool {
        matches!(self, Act::Collections | Act::Genres)
    }
}

struct Item {
    act: Act,
    icon: Option<&'static str>,
    label: SharedString,
    check: bool,
    danger: bool,
    enabled: bool,
}

enum Row {
    Item(Item),
    Sep,
    Label(&'static str),
}

impl Row {
    fn height(&self) -> f32 {
        match self {
            Row::Item(_) => ROW,
            Row::Sep => SEP,
            Row::Label(_) => LABEL,
        }
    }

    fn enabled_item(&self) -> Option<&Item> {
        match self {
            Row::Item(it) if it.enabled => Some(it),
            _ => None,
        }
    }
}

fn item(act: Act, icon: Option<&'static str>, label: impl Into<SharedString>) -> Row {
    Row::Item(Item {
        act,
        icon,
        label: label.into(),
        check: false,
        danger: false,
        enabled: true,
    })
}

fn check_item(act: Act, label: impl Into<SharedString>, check: bool) -> Row {
    Row::Item(Item {
        act,
        icon: None,
        label: label.into(),
        check,
        danger: false,
        enabled: true,
    })
}

fn with(row: Row, f: impl FnOnce(&mut Item)) -> Row {
    let mut row = row;
    if let Row::Item(it) = &mut row {
        f(it);
    }
    row
}

/// One panel's content. `checks` reserves a leading column for check marks (radio/toggle menus).
struct Panel {
    w: f32,
    checks: bool,
    rows: Vec<Row>,
}

impl Panel {
    fn height(&self) -> f32 {
        self.rows.iter().map(Row::height).sum::<f32>() + 2.0 * INSET
    }

    /// Top of row `i`, relative to the panel's top edge.
    fn row_top(&self, i: usize) -> f32 {
        INSET + self.rows.iter().take(i).map(Row::height).sum::<f32>()
    }

    /// Next enabled item from `from` in direction `dir` (+1/-1), wrapping like AppKit.
    fn step(&self, from: Option<usize>, dir: isize) -> Option<usize> {
        let n = self.rows.len() as isize;
        if n == 0 {
            return None;
        }
        let mut i = match from {
            Some(i) => i as isize,
            None if dir > 0 => -1,
            None => n,
        };
        for _ in 0..n {
            i = (i + dir).rem_euclid(n);
            if self.rows[i as usize].enabled_item().is_some() {
                return Some(i as usize);
            }
        }
        None
    }

    fn act_at(&self, i: Option<usize>) -> Option<Act> {
        i.and_then(|i| self.rows.get(i))
            .and_then(Row::enabled_item)
            .map(|it| it.act)
    }
}

/// Highlight and keyboard position. `sub_hi` is Some while keys go to the submenu.
#[derive(Clone, Copy, PartialEq, Default)]
struct Nav {
    hi: Option<usize>,
    sub_hi: Option<usize>,
}

/// Per-menu state, kept by gpui only while the menu is drawn. Dropping it removes the key hook.
struct NavState {
    nav: Nav,
    _keys: Subscription,
}

impl AppView {
    pub(super) fn menu_overlay(&mut self, t: &Theme, cx: &mut Context<Self>) -> Option<AnyElement> {
        let m = self.menu?;
        let main = self.menu_panel_rows(m.kind);
        let sub = self.menu_sub_rows(m.kind);
        let (name, n) = kind_key(m.kind);
        // A new key per menu, so opening another one fades in again.
        let anim = gpui::ElementId::NamedInteger(format!("menu-{name}").into(), n as u64);
        let el = div().absolute().top_0().left_0().size_full().child(MenuEl {
            view: cx.entity().downgrade(),
            kind: m.kind,
            sub_open: m.page == MenuPage::Collections,
            pos: m.pos,
            main,
            sub,
            t: *t,
        });
        Some(appear(anim, el, -3.0, self.prefs.reduce_motion))
    }

    fn menu_panel_rows(&self, kind: MenuKind) -> Panel {
        match kind {
            MenuKind::Game(id) => self.game_rows(id),
            MenuKind::Collection(_) => Panel {
                w: 196.,
                checks: false,
                rows: vec![
                    item(Act::Rename, Some("pencil"), "Rename"),
                    Row::Sep,
                    with(
                        item(Act::DeleteColl, Some("trash"), "Delete Collection…"),
                        |it| it.danger = true,
                    ),
                ],
            },
            MenuKind::Filter => self.filter_rows(),
            MenuKind::Sort => Panel {
                w: 196.,
                checks: true,
                rows: sort_options()
                    .into_iter()
                    .map(|(s, label)| check_item(Act::SortBy(s), label, self.sort == s))
                    .collect(),
            },
            MenuKind::Group => Panel {
                w: 196.,
                checks: true,
                rows: group_options()
                    .into_iter()
                    .map(|(g, label)| check_item(Act::GroupBy(g), label, self.group == g))
                    .collect(),
            },
        }
    }

    /// The Add to Collection submenu (game menus) or the Genre submenu (Filter).
    fn menu_sub_rows(&self, kind: MenuKind) -> Option<Panel> {
        if kind == MenuKind::Filter {
            let mut rows = vec![with(
                check_item(Act::AnyGenre, "Any Genre", self.genre_sel.is_empty()),
                |it| it.enabled = !self.genre_sel.is_empty(),
            )];
            if !self.genres_all.is_empty() {
                rows.push(Row::Sep);
            }
            rows.extend(
                self.genres_all
                    .iter()
                    .enumerate()
                    .map(|(i, g)| check_item(Act::Genre(i), g.clone(), self.genre_sel.contains(g))),
            );
            return Some(Panel {
                w: SUB_W,
                checks: true,
                rows,
            });
        }
        let MenuKind::Game(id) = kind else {
            return None;
        };
        let colls = &self.shelves.collections;
        let mut rows: Vec<Row> = colls
            .iter()
            .enumerate()
            .map(|(i, c)| check_item(Act::ToggleColl(i), c.name.clone(), c.appids.contains(&id)))
            .collect();
        if !rows.is_empty() {
            rows.push(Row::Sep);
        }
        rows.push(check_item(Act::NewColl, "New Collection…", false));
        Some(Panel {
            w: SUB_W,
            checks: true,
            rows,
        })
    }

    fn game_rows(&self, id: u32) -> Panel {
        let state = self.state(id);
        let running = self.runs.get(&id).is_some_and(|r| *r != RunState::Stopped);
        let installed = matches!(state, InstallState::Installed { .. });
        let fav = self.fav.contains(&id);
        let hidden = self.hidden.contains(&id);
        let mut rows = Vec::with_capacity(14);

        let primary: Option<(&'static str, &'static str)> = match (state, running) {
            (_, true) => None,
            (InstallState::Installed { .. }, _) => Some(("play", "Play")),
            (InstallState::NotInstalled, _) => Some(("download", "Install")),
            (InstallState::Paused { .. }, _) => Some(("download", "Resume")),
            (InstallState::Failed(_), _) => Some(("download", "Try Again")),
            _ => None,
        };
        if let Some((ic, label)) = primary {
            rows.push(item(Act::Primary, Some(ic), label));
            rows.push(Row::Sep);
        } else if matches!(state, InstallState::Downloading { .. }) {
            rows.push(item(Act::Pause, Some("pause"), "Pause Download"));
            rows.push(Row::Sep);
        } else if running {
            rows.push(with(item(Act::Primary, Some("play"), "Running"), |it| {
                it.enabled = false
            }));
            rows.push(Row::Sep);
        }
        if self.updates.contains(&id) && !engine::is_local(id) {
            // Below Play, so the separator above it belongs to the group just pushed.
            let at = rows.len().saturating_sub(usize::from(!rows.is_empty()));
            rows.insert(
                at,
                with(item(Act::Update, Some("download"), "Update"), |it| {
                    it.enabled = !running
                }),
            );
            if at == 0 {
                rows.insert(1, Row::Sep);
            }
        }
        rows.push(item(
            Act::Fav,
            Some(if fav { "star-fill" } else { "star" }),
            if fav {
                "Remove from Favorites"
            } else {
                "Add to Favorites"
            },
        ));
        rows.push(item(Act::Collections, Some("tag"), "Add to Collection"));
        rows.push(item(
            Act::Hide,
            Some("hidden"),
            if hidden { "Unhide" } else { "Hide" },
        ));
        rows.push(Row::Sep);
        if engine::is_local(id) {
            rows.push(item(Act::RenameGame, Some("pencil"), "Rename\u{2026}"));
        }
        rows.push(item(Act::ChangeCover, Some("grid"), "Change Cover\u{2026}"));
        rows.push(item(Act::SetCover, Some("grid"), "Set Cover\u{2026}"));
        rows.push(Row::Sep);
        rows.push(with(
            item(Act::Reveal, Some("folder"), "Show in Finder"),
            |it| it.enabled = installed,
        ));
        if !engine::is_local(id) {
            rows.push(item(Act::CopyId, Some("copy"), "Copy App ID"));
            rows.push(item(Act::Store, Some("external"), "Open Store Page"));
        }
        if installed {
            rows.push(Row::Sep);
            rows.push(with(
                item(
                    Act::Uninstall,
                    Some("trash"),
                    if engine::is_local(id) {
                        "Remove from Library…"
                    } else {
                        "Uninstall…"
                    },
                ),
                |it| {
                    it.danger = true;
                    it.enabled = !running;
                },
            ));
        }
        Panel {
            w: GAME_W,
            checks: false,
            rows,
        }
    }

    fn filter_rows(&self) -> Panel {
        let n = self.narrow;
        let mut rows = vec![Row::Label("Platform")];
        for (bit, label) in [
            (None, "Any"),
            (Some(OS_MAC), "Mac"),
            (Some(OS_WINDOWS), "Windows"),
            (Some(OS_LINUX), "Linux"),
        ] {
            rows.push(check_item(Act::Plat(bit), label, n.plat == bit));
        }
        rows.push(Row::Sep);
        rows.push(Row::Label("Show"));
        rows.push(check_item(
            Act::OnlyInstalled,
            "Installed only",
            n.installed,
        ));
        rows.push(check_item(Act::OnlyUnplayed, "Unplayed only", n.unplayed));
        rows.push(check_item(Act::OnlyFavs, "Favorites only", n.favs));
        rows.push(Row::Sep);
        rows.push(Row::Label("Steam Deck"));
        for (d, label) in [
            (0, "Any"),
            (2, "Verified or Playable"),
            (3, "Verified only"),
        ] {
            rows.push(check_item(Act::Deck(d), label, n.deck == d));
        }
        rows.push(Row::Sep);
        let genre = match self.genre_sel.as_slice() {
            [] => "Genre".to_string(),
            [one] => format!("Genre: {one}"),
            many => format!("Genres ({})", many.len()),
        };
        rows.push(with(check_item(Act::Genres, genre, false), |it| {
            it.check = !self.genre_sel.is_empty();
            it.enabled = !self.genres_all.is_empty();
        }));
        rows.push(Row::Sep);
        rows.push(with(
            check_item(Act::ClearFilters, "Clear Filters", false),
            |it| it.enabled = self.filter_count() > 0,
        ));
        Panel {
            w: 216.,
            checks: true,
            rows,
        }
    }

    fn close_menu(&mut self, cx: &mut Context<Self>) {
        self.menu = None;
        cx.notify();
    }

    fn set_sub_open(&mut self, open: bool, cx: &mut Context<Self>) {
        if let Some(m) = &mut self.menu {
            let page = if open {
                MenuPage::Collections
            } else {
                MenuPage::Main
            };
            if m.page != page {
                m.page = page;
                cx.notify();
            }
        }
    }

    fn run_menu_act(
        &mut self,
        kind: MenuKind,
        act: Act,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let game = match kind {
            MenuKind::Game(id) => Some(id),
            _ => None,
        };
        let coll = match kind {
            MenuKind::Collection(i) => Some(i),
            _ => None,
        };
        match act {
            Act::Collections | Act::Genres => {
                self.set_sub_open(true, cx);
                return;
            }
            Act::Update => {
                if let Some(id) = game {
                    self.engine.send(Command::Install(id));
                }
            }
            Act::RenameGame => {
                if let Some(id) = game {
                    self.menu = None;
                    self.start_rename(id, window, cx);
                    return;
                }
            }
            Act::SetCover => {
                if let Some(id) = game {
                    self.pick_cover(id, cx);
                }
            }
            Act::ChangeCover => {
                if let Some(id) = game {
                    self.open_cover_picker(id, cx);
                }
            }
            Act::Genre(i) => {
                if let Some(g) = self.genres_all.get(i).cloned() {
                    match self.genre_sel.iter().position(|x| *x == g) {
                        Some(p) => {
                            self.genre_sel.remove(p);
                        }
                        None => {
                            self.genre_sel.push(g);
                            self.genre_sel.sort_by_key(|g| g.to_lowercase());
                        }
                    }
                }
                self.sel = None;
                cx.notify();
                return;
            }
            Act::AnyGenre => {
                self.genre_sel.clear();
                self.sel = None;
                cx.notify();
                return;
            }
            Act::Deck(d) => {
                self.narrow.deck = d;
                self.sel = None;
                cx.notify();
                return;
            }
            Act::GroupBy(g) => {
                if self.group != g {
                    self.group = g;
                    self.collapsed.clear();
                    self.sel = None;
                }
            }
            Act::Primary => {
                if let Some(id) = game {
                    self.play_or_install(id, window, cx);
                }
            }
            Act::Pause => {
                if let Some(id) = game {
                    self.engine.send(Command::Pause(id));
                }
            }
            Act::Fav => {
                if let Some(id) = game {
                    self.toggle_favorite(id);
                }
            }
            Act::Hide => {
                if let Some(id) = game {
                    self.toggle_hidden(id);
                }
            }
            Act::Reveal => {
                if let Some(id) = game {
                    self.engine.send(Command::Reveal(id));
                }
            }
            Act::CopyId => {
                if let Some(id) = game {
                    cx.write_to_clipboard(ClipboardItem::new_string(id.to_string()));
                }
            }
            Act::Store => {
                if let Some(id) = game {
                    cx.open_url(&format!("https://store.steampowered.com/app/{id}"));
                }
            }
            Act::Uninstall => {
                if let Some(id) = game {
                    self.menu = None;
                    self.confirm_uninstall(id, window, cx);
                }
            }
            Act::ToggleColl(i) => {
                if let Some(id) = game {
                    self.toggle_in_collection(i, id);
                }
            }
            Act::NewColl => {
                if let Some(id) = game {
                    self.menu = None;
                    self.start_collection(CollEdit::New(Some(id)), window, cx);
                }
            }
            Act::Rename => {
                if let Some(i) = coll {
                    self.menu = None;
                    self.start_collection(CollEdit::Rename(i), window, cx);
                }
            }
            Act::DeleteColl => {
                if let Some(i) = coll {
                    self.menu = None;
                    self.confirm_delete_collection(i, window, cx);
                }
            }
            // Filter toggles keep the popover open so several can be set in one go.
            Act::Plat(bit) => {
                self.narrow.plat = bit;
                self.sel = None;
                cx.notify();
                return;
            }
            Act::OnlyInstalled | Act::OnlyUnplayed | Act::OnlyFavs => {
                let n = &mut self.narrow;
                match act {
                    Act::OnlyInstalled => n.installed = !n.installed,
                    Act::OnlyUnplayed => n.unplayed = !n.unplayed,
                    _ => n.favs = !n.favs,
                }
                self.sel = None;
                cx.notify();
                return;
            }
            Act::ClearFilters => {
                self.narrow = Narrow::default();
                self.genre_sel.clear();
                self.sel = None;
            }
            Act::SortBy(s) => self.sort = s,
        }
        self.close_menu(cx);
    }

    /// Keyboard handling while a menu is open. Returns false for keys it leaves alone.
    fn menu_key(
        &mut self,
        kind: MenuKind,
        key: &str,
        nav: &mut Nav,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(m) = self.menu.filter(|m| m.kind == kind) else {
            return false;
        };
        let main = self.menu_panel_rows(kind);
        let sub = self.menu_sub_rows(kind);
        let parent_is_sub = main.act_at(nav.hi).is_some_and(Act::opens_sub);
        let in_sub = m.page == MenuPage::Collections && nav.sub_hi.is_some() && sub.is_some();
        match key {
            "up" | "down" => {
                let dir = if key == "up" { -1 } else { 1 };
                match (&sub, in_sub) {
                    (Some(s), true) => nav.sub_hi = s.step(nav.sub_hi, dir),
                    _ => {
                        nav.hi = main.step(nav.hi, dir);
                        self.set_sub_open(false, cx);
                    }
                }
            }
            "right" if !in_sub && parent_is_sub => {
                self.set_sub_open(true, cx);
                nav.sub_hi = sub.as_ref().and_then(|s| s.step(None, 1));
            }
            "left" if in_sub => {
                nav.sub_hi = None;
                self.set_sub_open(false, cx);
            }
            "left" | "right" => {}
            "escape" => {
                if m.page == MenuPage::Collections {
                    nav.sub_hi = None;
                    self.set_sub_open(false, cx);
                } else {
                    self.close_menu(cx);
                }
            }
            "enter" | "space" => {
                if in_sub {
                    if let Some(act) = sub.as_ref().and_then(|s| s.act_at(nav.sub_hi)) {
                        self.run_menu_act(kind, act, window, cx);
                    }
                } else if parent_is_sub {
                    self.set_sub_open(true, cx);
                    nav.sub_hi = sub.as_ref().and_then(|s| s.step(None, 1));
                } else if let Some(act) = main.act_at(nav.hi) {
                    self.run_menu_act(kind, act, window, cx);
                }
            }
            _ => return false,
        }
        true
    }
}

/// Places a span of `size` at `start`, or ending at `alt_end` if it would cross `limit`,
/// clamped inside the window.
fn place(start: f32, alt_end: f32, size: f32, limit: f32) -> f32 {
    let v = if start + size <= limit - EDGE {
        start
    } else if alt_end - size >= EDGE {
        alt_end - size
    } else {
        limit - EDGE - size
    };
    v.min(limit - EDGE - size).max(EDGE)
}

#[derive(IntoElement)]
struct MenuEl {
    view: WeakEntity<AppView>,
    kind: MenuKind,
    sub_open: bool,
    pos: Point<Pixels>,
    main: Panel,
    sub: Option<Panel>,
    t: Theme,
}

fn kind_key(kind: MenuKind) -> (&'static str, usize) {
    match kind {
        MenuKind::Game(id) => ("menu-game", id as usize),
        MenuKind::Collection(i) => ("menu-coll", i),
        MenuKind::Filter => ("menu-filter", 0),
        MenuKind::Sort => ("menu-sort", 0),
        MenuKind::Group => ("menu-group", 0),
    }
}

impl RenderOnce for MenuEl {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let MenuEl {
            view,
            kind,
            sub_open,
            pos,
            main,
            sub,
            t,
        } = self;
        let key_view = view.clone();
        let state = window.use_keyed_state(kind_key(kind), cx, move |_, cx| {
            let me: WeakEntity<NavState> = cx.weak_entity();
            let keys = cx.intercept_keystrokes(move |ev: &KeystrokeEvent, window, cx| {
                let m = &ev.keystroke.modifiers;
                if m.platform || m.control || m.alt || m.function {
                    return;
                }
                let Some(me) = me.upgrade() else {
                    return;
                };
                let mut nav = me.read(cx).nav;
                let key = ev.keystroke.key.clone();
                let handled = key_view
                    .update(cx, |this, cx| {
                        this.menu_key(kind, &key, &mut nav, window, cx)
                    })
                    .unwrap_or(false);
                if handled {
                    cx.stop_propagation();
                    me.update(cx, |s, cx| {
                        if s.nav != nav {
                            s.nav = nav;
                            cx.notify();
                        }
                    });
                }
            });
            NavState {
                nav: Nav::default(),
                _keys: keys,
            }
        });
        let nav = state.read(cx).nav;

        let vp = window.viewport_size();
        let (vw, vh) = (f32::from(vp.width), f32::from(vp.height));
        let (px_, py_) = (f32::from(pos.x), f32::from(pos.y));
        let mh = main.height().min(vh - 2.0 * EDGE);
        let mx = place(px_, px_, main.w, vw);
        let my = place(py_, py_, mh, vh);

        // The submenu hangs off its parent row, on the side with room.
        let sub_panel = sub.filter(|_| sub_open).and_then(|s| {
            let parent = main
                .rows
                .iter()
                .position(|r| matches!(r, Row::Item(it) if it.act.opens_sub()))?;
            let top = my + main.row_top(parent) - INSET;
            let sx = place(mx + main.w - S1, mx + S1, s.w, vw);
            let sy = place(
                top,
                top + ROW + 2.0 * INSET,
                s.height().min(vh - 2.0 * EDGE),
                vh,
            );
            Some((s, sx, sy, parent))
        });
        // Keep the parent row lit while its submenu is open.
        let main_hi = match &sub_panel {
            Some((_, _, _, parent)) => Some(*parent),
            None => nav.hi,
        };

        let max_h = vh - 2.0 * EDGE;
        let main_el = render_panel(
            "menu-main",
            &main,
            mx,
            my,
            max_h,
            main_hi,
            false,
            &view,
            &state,
            kind,
            &t,
        );
        let sub_el = sub_panel.map(|(s, sx, sy, _)| {
            render_panel(
                "menu-sub", &s, sx, sy, max_h, nav.sub_hi, true, &view, &state, kind, &t,
            )
        });

        let close = {
            let view = view.clone();
            move |_: &MouseDownEvent, _: &mut Window, cx: &mut App| {
                let _ = view.update(cx, |this, cx| this.close_menu(cx));
            }
        };
        div()
            .id("menu-overlay")
            .absolute()
            .top(px(0.))
            .left(px(0.))
            .size_full()
            .occlude()
            .on_mouse_down(MouseButton::Left, close.clone())
            .on_mouse_down(MouseButton::Right, close)
            .child(main_el)
            .children(sub_el)
    }
}

#[allow(clippy::too_many_arguments)]
fn render_panel(
    id: &'static str,
    p: &Panel,
    x: f32,
    y: f32,
    max_h: f32,
    hi: Option<usize>,
    is_sub: bool,
    view: &WeakEntity<AppView>,
    state: &Entity<NavState>,
    kind: MenuKind,
    t: &Theme,
) -> AnyElement {
    let leave = state.clone();
    let mut panel = menu_panel(p.w, t)
        .id(id)
        .absolute()
        .left(px(x))
        .top(px(y))
        // Long lists (genres) scroll instead of running off the window.
        .max_h(px(max_h))
        .overflow_y_scroll()
        .text_size(px(T_BODY))
        // Leaving the panel clears the highlight, except a parent row whose submenu is open.
        .on_hover(move |hovered: &bool, _, cx| {
            if !*hovered {
                leave.update(cx, |s, cx| {
                    let mut n = s.nav;
                    if is_sub {
                        n.sub_hi = None;
                    } else {
                        n.hi = None;
                    }
                    if n != s.nav {
                        s.nav = n;
                        cx.notify();
                    }
                });
            }
        });
    for (i, row) in p.rows.iter().enumerate() {
        let el = match row {
            Row::Sep => div()
                .h(px(SEP))
                .flex_none()
                .flex()
                .items_center()
                .px(px(S2))
                .child(div().h(px(1.)).w_full().bg(t.line))
                .into_any_element(),
            Row::Label(text) => div()
                .h(px(LABEL))
                .flex_none()
                .flex()
                .items_end()
                .pb(px(3.))
                .px(px(S2 + 2.0))
                .text_size(px(T_CAPTION))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(t.text3)
                .child(*text)
                .into_any_element(),
            Row::Item(it) => render_item(
                (id, i),
                it,
                p.checks,
                hi == Some(i),
                i,
                is_sub,
                view,
                state,
                kind,
                t,
            ),
        };
        panel = panel.child(el);
    }
    panel.into_any_element()
}

#[allow(clippy::too_many_arguments)]
fn render_item(
    id: (&'static str, usize),
    it: &Item,
    checks: bool,
    lit: bool,
    index: usize,
    is_sub: bool,
    view: &WeakEntity<AppView>,
    state: &Entity<NavState>,
    kind: MenuKind,
    t: &Theme,
) -> AnyElement {
    let fg = match (it.enabled, lit, it.danger) {
        (false, _, _) => t.text3,
        (true, true, _) => t.accent_text,
        (true, false, true) => t.danger,
        (true, false, false) => t.text,
    };
    let icon_fg = match (it.enabled, lit, it.danger) {
        (false, _, _) => t.text3,
        (true, true, _) => t.accent_text,
        (true, false, true) => t.danger,
        (true, false, false) => t.text2,
    };
    let has_sub = it.act.opens_sub();
    let mut row = div()
        .id(id)
        .h(px(ROW))
        .flex_none()
        .px(px(if checks { S1 + 2.0 } else { S2 + 2.0 }))
        .rounded(px(R_SM + 1.0))
        .flex()
        .items_center()
        .gap(px(S2 - 2.0))
        .text_color(fg)
        .when(lit && it.enabled, |d| d.bg(t.accent));
    if checks {
        row = row.child(
            div()
                .w(px(13.))
                .flex_none()
                .children(it.check.then(|| icon("check", 12., icon_fg))),
        );
    }
    if let Some(n) = it.icon {
        row = row.child(icon(n, 14., icon_fg));
    }
    row = row
        .child(div().flex_1().min_w_0().truncate().child(it.label.clone()))
        .children(has_sub.then(|| icon("chevron-right", 12., icon_fg)));
    if !it.enabled {
        return row.into_any_element();
    }
    let act = it.act;
    let hover_view = view.clone();
    let hover_state = state.clone();
    let click_view = view.clone();
    row.on_hover(move |hovered: &bool, _, cx| {
        if !*hovered {
            return;
        }
        let changed = hover_state.update(cx, |s, cx| {
            let mut n = s.nav;
            if is_sub {
                n.sub_hi = Some(index);
            } else {
                n.hi = Some(index);
                n.sub_hi = None;
            }
            let changed = n != s.nav;
            if changed {
                s.nav = n;
                cx.notify();
            }
            changed
        });
        // Hovering a main row opens its submenu or closes another one.
        if !is_sub && changed {
            let _ = hover_view.update(cx, |this, cx| this.set_sub_open(has_sub, cx));
        }
    })
    .on_click(move |_: &ClickEvent, window, cx| {
        let _ = click_view.update(cx, |this, cx| this.run_menu_act(kind, act, window, cx));
    })
    .into_any_element()
}

pub(super) fn sort_options() -> [(Sort, &'static str); 5] {
    [
        (Sort::NameAsc, "Name A\u{2013}Z"),
        (Sort::NameDesc, "Name Z\u{2013}A"),
        (Sort::Recent, "Recently Played"),
        (Sort::Playtime, "Most Played"),
        (Sort::Size, "Size on Disk"),
    ]
}

pub(super) fn group_options() -> [(Group, &'static str); 5] {
    [
        (Group::None, "No Grouping"),
        (Group::Genre, "Genre"),
        (Group::Install, "Install State"),
        (Group::Alpha, "A\u{2013}Z"),
        (Group::Recent, "Last Played"),
    ]
}

/// Image types `Command::SetCover` takes, by extension.
fn is_image(p: &std::path::Path) -> bool {
    p.extension().and_then(|e| e.to_str()).is_some_and(|e| {
        matches!(
            e.to_ascii_lowercase().as_str(),
            "png" | "jpg" | "jpeg" | "webp" | "gif" | "bmp"
        )
    })
}

impl AppView {
    /// Active Filter-popover choices, for the toolbar count.
    pub(super) fn filter_count(&self) -> usize {
        self.narrow.count() + usize::from(!self.genre_sel.is_empty())
    }

    /// Choose an image file and make it the game's cover.
    fn pick_cover(&mut self, id: u32, cx: &mut Context<Self>) {
        let picked = cx.prompt_for_paths(gpui::PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some("Use as Cover".into()),
        });
        cx.spawn(async move |this, cx| {
            if let Ok(Ok(Some(paths))) = picked.await {
                let _ = this.update(cx, |this, cx| {
                    let Some(p) = paths.into_iter().next() else {
                        return;
                    };
                    if is_image(&p) {
                        this.engine.send(Command::SetCover(id, p));
                    } else {
                        this.show_notice(
                            "Choose a PNG, JPEG, WebP, GIF or BMP image for the cover.".into(),
                            false,
                            cx,
                        );
                        cx.notify();
                    }
                });
            }
        })
        .detach();
    }

    pub(super) fn start_rename(&mut self, id: u32, window: &mut Window, cx: &mut Context<Self>) {
        let name = self.name_of(id);
        self.renaming = Some(id);
        self.rename_field.update(cx, |f, cx| f.set(&name, cx));
        self.rename_field.read(cx).focus(window);
        cx.notify();
    }

    pub(super) fn commit_rename(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let name = self.rename_field.read(cx).value().trim().to_string();
        if let Some(id) = self.renaming {
            if !name.is_empty() && name != self.name_of(id) {
                self.engine.send(Command::RenameLocal(id, name));
            }
        }
        self.cancel_rename(window, cx);
    }

    pub(super) fn cancel_rename(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.renaming = None;
        self.rename_field.update(cx, |f, cx| f.set("", cx));
        window.focus(&self.focus);
        cx.notify();
    }

    /// Small centred sheet with the rename field, over a dimmed window.
    pub(super) fn rename_overlay(&self, t: &Theme, cx: &mut Context<Self>) -> Option<AnyElement> {
        let id = self.renaming?;
        let card = div()
            .id("rename-card")
            .w(px(360.))
            .p(px(S4))
            .rounded(px(R_LG))
            .bg(t.card)
            .border_1()
            .border_color(t.line)
            .shadow_lg()
            .flex()
            .flex_col()
            .gap(px(S3))
            // Clicks inside the card must not reach the backdrop.
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .child(
                div()
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(format!("Rename \u{201c}{}\u{201d}", self.name_of(id))),
            )
            .child(self.rename_field.clone())
            .child(
                div()
                    .flex()
                    .justify_end()
                    .gap(px(S2))
                    .child(
                        button("rename-cancel", "Cancel", Kind::Secondary, true, t).on_click(
                            cx.listener(|this, _, window, cx| this.cancel_rename(window, cx)),
                        ),
                    )
                    .child(
                        button("rename-ok", "Rename", Kind::Primary, true, t).on_click(
                            cx.listener(|this, _, window, cx| this.commit_rename(window, cx)),
                        ),
                    ),
            );
        Some(
            div()
                .id("rename-overlay")
                .absolute()
                .top_0()
                .left_0()
                .size_full()
                .occlude()
                .bg(gpui::black().opacity(0.25))
                .flex()
                .items_center()
                .justify_center()
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|this, _, window, cx| this.cancel_rename(window, cx)),
                )
                .child(card)
                .into_any_element(),
        )
    }
}
