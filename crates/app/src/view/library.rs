//! The library page: toolbar, grid / compact / list views, tiles and rows.
use super::menu::{group_options, sort_options};
use super::*;
use engine::{OS_LINUX, OS_MAC, OS_WINDOWS};
use gpui::{hsla, linear_color_stop, linear_gradient, list, uniform_list, ClickEvent, Hsla};
use std::ops::Range;

// List view column widths (px); the name column takes the rest.
const COL_PLAT: f32 = 92.0;
const COL_PLAY: f32 = 80.0;
const COL_LAST: f32 = 96.0;
const COL_SIZE: f32 = 64.0;
const COL_ACT: f32 = 76.0;
// List thumbnail (portrait capsule proportions).
const THUMB_W: f32 = 32.0;
const THUMB_H: f32 = 44.0;
/// Content width below which the list drops its Last played column.
const LIST_WIDE_MIN: f32 = 760.0;

impl AppView {
    fn library_toolbar(
        &self,
        f: Filter,
        count: usize,
        t: &Theme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let mode = self.prefs.view_mode as usize;
        let views = segmented("view", &["grid", "list", "compact"], mode.min(2), t)
            .into_iter()
            .enumerate()
            .map(|(i, s)| {
                s.on_click(cx.listener(move |this, _, _, cx| {
                    this.set_view_mode(i as u8);
                    cx.notify();
                }))
            })
            .collect();
        let tile = self.prefs.tile_size.clamp(MIN_TILE as u32, MAX_TILE as u32);
        let step =
            |id: &'static str, name: &str, delta: i32, enabled: bool, cx: &mut Context<Self>| {
                let b = icon_button(id, name, false, enabled, t);
                if enabled {
                    b.on_click(cx.listener(move |this, _, _, cx| {
                        let n = (this.prefs.tile_size as i32 + delta)
                            .clamp(MIN_TILE as i32, MAX_TILE as i32)
                            as u32;
                        this.set_prefs(|p| p.tile_size = n);
                        cx.notify();
                    }))
                } else {
                    b
                }
            };
        // Fixed-width controls that never shrink: at the 900px minimum the title gets the rest.
        let right = div()
            .flex()
            .flex_none()
            .items_center()
            .h(px(H_CONTROL))
            .gap(px(S2))
            .children((mode == 0).then(|| {
                div()
                    .flex()
                    .flex_none()
                    .items_center()
                    .h(px(H_CONTROL))
                    .rounded(px(R_MD))
                    .bg(t.fill)
                    .child(step("tile-minus", "minus", -20, tile > MIN_TILE as u32, cx))
                    .child(div().w(px(1.)).h(px(14.)).bg(t.line))
                    .child(step("tile-plus", "plus", 20, tile < MAX_TILE as u32, cx))
            }))
            .child(
                tool_button("add-game", "plus", "Add Game", 0, false, t)
                    .on_click(cx.listener(|this, _, _, cx| this.add_games(cx))),
            )
            .child(
                tool_button(
                    "filter-btn",
                    "filter",
                    "Filter",
                    self.filter_count(),
                    matches!(self.menu, Some(m) if m.kind == MenuKind::Filter),
                    t,
                )
                .on_click(cx.listener(|this, ev: &ClickEvent, window, cx| {
                    this.open_menu(MenuKind::Filter, ev.position(), window, cx)
                })),
            )
            .child(
                tool_button(
                    "group-btn",
                    "list",
                    group_options()
                        .iter()
                        .find(|(g, _)| *g == self.group && *g != Group::None)
                        .map_or("Group", |(_, l)| *l),
                    0,
                    matches!(self.menu, Some(m) if m.kind == MenuKind::Group),
                    t,
                )
                .on_click(cx.listener(|this, ev: &ClickEvent, window, cx| {
                    this.open_menu(MenuKind::Group, ev.position(), window, cx)
                })),
            )
            .child(
                tool_button(
                    "sort-btn",
                    "sort",
                    sort_options()
                        .iter()
                        .find(|(s, _)| *s == self.sort)
                        .map_or("Sort", |(_, l)| *l),
                    0,
                    matches!(self.menu, Some(m) if m.kind == MenuKind::Sort),
                    t,
                )
                .on_click(cx.listener(|this, ev: &ClickEvent, window, cx| {
                    this.open_menu(MenuKind::Sort, ev.position(), window, cx)
                })),
            )
            .child(segmented_box(views, t))
            .into_any_element();
        page_header(&self.filter_title(f), count, None, Some(right), t)
    }

    pub(super) fn library_view(
        &mut self,
        f: Filter,
        t: &Theme,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let idx = self.visible(f, cx);
        let header = self.library_toolbar(f, idx.len(), t, cx);
        let page = |header: AnyElement, body: AnyElement| {
            div()
                .size_full()
                .flex()
                .flex_col()
                .child(header)
                .child(body)
                .into_any_element()
        };

        let mode = self.prefs.view_mode;
        let min_tile = if mode == 2 {
            COMPACT_TILE
        } else {
            (self.prefs.tile_size as f32).clamp(MIN_TILE, MAX_TILE)
        };
        let avail = f32::from(window.viewport_size().width) - SIDEBAR_W - PAD * 2.0;
        let cols = (((avail + GAP) / (min_tile + GAP)).floor() as usize).max(1);
        let tile_w = ((avail - GAP * (cols as f32 - 1.0)) / cols as f32).floor();
        self.cols = cols;

        if idx.is_empty() {
            if !self.lib_loaded {
                let n = cols * 3;
                let mut grid = div()
                    .px(px(PAD))
                    .flex()
                    .flex_wrap()
                    .gap(px(GAP))
                    .overflow_hidden();
                for i in 0..n {
                    grid = grid.child(
                        div()
                            .w(px(tile_w))
                            .h(px((tile_w * 1.5).floor()))
                            .child(skeleton(("sk", i), t)),
                    );
                }
                return page(header, grid.flex_1().into_any_element());
            }
            let q = self.search.read(cx).value().to_string();
            let (ic, msg, hint) = if self.games.is_empty() {
                (
                    "library",
                    "Your library is empty",
                    "Games you own on Steam appear here.",
                )
            } else if !q.is_empty() {
                ("search", "No matches", "Press Escape to clear the search.")
            } else if self.filter_count() > 0 {
                (
                    "filter",
                    "No games match these filters",
                    "Open Filter and choose Clear Filters.",
                )
            } else {
                match f {
                    Filter::Installed => (
                        "installed",
                        "No installed games",
                        "Choose a game in All Games and select Install.",
                    ),
                    Filter::Recent => (
                        "recent",
                        "Nothing played yet",
                        "Games you launch appear here.",
                    ),
                    Filter::Favorites => (
                        "star",
                        "No favorites yet",
                        "Right-click a game and choose Add to Favorites.",
                    ),
                    Filter::Family => (
                        "friends",
                        "No shared games",
                        "Games your Steam Family shares with you appear here.",
                    ),
                    Filter::Hidden => (
                        "hidden",
                        "No hidden games",
                        "Hidden games are kept out of your other lists.",
                    ),
                    Filter::Collection(_) => (
                        "tag",
                        "This collection is empty",
                        "Right-click a game and choose Add to Collection.",
                    ),
                    Filter::All => ("library", "No games", ""),
                }
            };
            return page(header, empty_state(ic, msg, hint, t));
        }

        let tcopy = *t;
        let groups = self
            .list_cache
            .as_ref()
            .map(|c| c.groups.clone())
            .unwrap_or_default();
        // The list fades in once when what it shows changes (filter, sort, grouping, view),
        // not on every search keystroke.
        let fade_key = self.list_motion_key(f);
        let reduce = self.prefs.reduce_motion;
        let fade = move |body: AnyElement| {
            appear(
                gpui::ElementId::NamedInteger("lib-list".into(), fade_key),
                div().flex_1().min_h(px(0.)).flex().flex_col().child(body),
                0.0,
                reduce,
            )
        };
        if !groups.is_empty() {
            let wide = avail >= LIST_WIDE_MIN;
            let body = self.grouped_body(idx, groups, cols, tile_w, wide, t, cx);
            return page(header, fade(body));
        }
        let body = if mode == 1 {
            let n = idx.len();
            // Below this content width the Last played column is dropped so names stay readable.
            let wide = avail >= LIST_WIDE_MIN;
            let list = uniform_list(
                "list",
                n,
                cx.processor(move |this: &mut Self, range: Range<usize>, _window, cx| {
                    range
                        .map(|r| this.list_row(idx[r] as usize, wide, &tcopy, cx))
                        .collect::<Vec<_>>()
                }),
            )
            .track_scroll(self.grid_scroll.clone())
            .flex_1()
            .w_full();
            div()
                .flex_1()
                .min_h(px(0.))
                .flex()
                .flex_col()
                .child(self.list_header(wide, t))
                .child(list)
                .into_any_element()
        } else {
            let compact = mode == 2;
            let rows = idx.len().div_ceil(cols);
            uniform_list(
                "grid",
                rows,
                cx.processor(move |this: &mut Self, range: Range<usize>, _window, cx| {
                    range
                        .map(|r| {
                            let mut row = tile_row();
                            for &i in idx.iter().skip(r * cols).take(cols) {
                                row = row.child(this.tile(i as usize, tile_w, compact, &tcopy, cx));
                            }
                            row
                        })
                        .collect::<Vec<_>>()
                }),
            )
            .track_scroll(self.grid_scroll.clone())
            .flex_1()
            .w_full()
            .into_any_element()
        };
        page(header, fade(body))
    }

    /// Identity of what the library list shows, minus the search text: a new value plays the
    /// list fade (`widgets::appear`).
    fn list_motion_key(&self, f: Filter) -> u64 {
        use std::hash::{Hash, Hasher};
        let mut h = std::collections::hash_map::DefaultHasher::new();
        let filter: (u8, usize) = match f {
            Filter::All => (0, 0),
            Filter::Installed => (1, 0),
            Filter::Recent => (2, 0),
            Filter::Favorites => (3, 0),
            Filter::Family => (4, 0),
            Filter::Hidden => (5, 0),
            Filter::Collection(c) => (6, c),
        };
        filter.hash(&mut h);
        (self.sort as u8, self.group as u8, self.prefs.view_mode).hash(&mut h);
        let n = &self.narrow;
        (n.plat, n.installed, n.unplayed, n.favs, n.deck).hash(&mut h);
        self.genre_sel.hash(&mut h);
        h.finish()
    }

    /// Sections with headers: a variable-height list of header rows and game rows.
    #[allow(clippy::too_many_arguments)]
    fn grouped_body(
        &mut self,
        idx: Arc<Vec<u32>>,
        groups: Arc<Vec<(SharedString, u32, u32)>>,
        cols: usize,
        tile_w: f32,
        wide: bool,
        t: &Theme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let mode = self.prefs.view_mode;
        let list_mode = mode == 1;
        let per = if list_mode { 1 } else { cols as u32 };
        let mut rows = Vec::with_capacity(groups.len() + idx.len() / per as usize + 1);
        for (gi, (label, s, e)) in groups.iter().enumerate() {
            rows.push(GRow::Header(gi));
            if self.collapsed.contains(label) {
                continue;
            }
            let mut a = *s;
            while a < *e {
                let b = (a + per).min(*e);
                rows.push(GRow::Games(a, b));
                a = b;
            }
        }
        if *self.glist_rows != rows {
            // Keep roughly the same place when the layout changes (resize, collapse, filter).
            let top = self.glist.logical_scroll_top();
            self.glist.reset(rows.len());
            if top.item_ix < rows.len() {
                self.glist.scroll_to(top);
            }
            self.glist_rows = Arc::new(rows);
        }
        let rows = self.glist_rows.clone();
        let tcopy = *t;
        let compact = mode == 2;
        let body = list(
            self.glist.clone(),
            cx.processor(
                move |this: &mut Self, ix: usize, _window, cx| match rows.get(ix) {
                    Some(GRow::Header(g)) => match groups.get(*g) {
                        Some((label, s, e)) => this.group_header(
                            *g,
                            label.clone(),
                            (e - s) as usize,
                            list_mode,
                            &tcopy,
                            cx,
                        ),
                        None => div().into_any_element(),
                    },
                    Some(GRow::Games(a, _)) if list_mode => {
                        this.list_row(idx[*a as usize] as usize, wide, &tcopy, cx)
                    }
                    Some(GRow::Games(a, b)) => {
                        let mut row = tile_row();
                        for &i in &idx[*a as usize..*b as usize] {
                            row = row.child(this.tile(i as usize, tile_w, compact, &tcopy, cx));
                        }
                        row.into_any_element()
                    }
                    None => div().into_any_element(),
                },
            ),
        )
        .flex_1()
        .w_full();
        if list_mode {
            div()
                .flex_1()
                .min_h(px(0.))
                .flex()
                .flex_col()
                .child(self.list_header(wide, t))
                .child(body)
                .into_any_element()
        } else {
            body.into_any_element()
        }
    }

    /// A section title in the grouped library; clicking it folds the section.
    fn group_header(
        &self,
        gi: usize,
        label: SharedString,
        count: usize,
        list_mode: bool,
        t: &Theme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let open = !self.collapsed.contains(&label);
        let key = label.clone();
        div()
            .px(px(if list_mode { S3 * 2.0 } else { PAD }))
            .pt(px(if gi == 0 { S1 } else { S3 }))
            .pb(px(S2))
            .child(
                div()
                    .id(("group", gi))
                    .h(px(H_CONTROL))
                    .flex()
                    .items_center()
                    .gap(px(S2))
                    .cursor_pointer()
                    .border_b_1()
                    .border_color(t.line)
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if !this.collapsed.remove(&key) {
                            this.collapsed.insert(key.clone());
                        }
                        cx.notify();
                    }))
                    .child(icon(
                        if open {
                            "chevron-down"
                        } else {
                            "chevron-right"
                        },
                        12.,
                        t.text3,
                    ))
                    .child(
                        div()
                            .text_size(px(T_LEAD))
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(label),
                    )
                    .child(
                        div()
                            .text_size(px(T_SMALL))
                            .text_color(t.text3)
                            .child(count.to_string()),
                    ),
            )
            .into_any_element()
    }

    /// Arrow-key move in the grouped library: (index in the visible list, row in `glist_rows`).
    pub(super) fn grouped_step(&self, cur: Option<usize>, key: &str) -> Option<(usize, usize)> {
        let rows = &self.glist_rows;
        let games: Vec<(usize, usize, usize)> = rows
            .iter()
            .enumerate()
            .filter_map(|(r, g)| match g {
                GRow::Games(a, b) => Some((r, *a as usize, *b as usize)),
                GRow::Header(_) => None,
            })
            .collect();
        let first = games.first().map(|&(r, a, _)| (a, r));
        let Some(cur) = cur else {
            return first;
        };
        let Some(at) = games.iter().position(|&(_, a, b)| a <= cur && cur < b) else {
            return first;
        };
        let (r, a, b) = games[at];
        let col = cur - a;
        let in_row = |k: usize| games.get(k).map(|&(r, a, b)| ((a + col).min(b - 1), r));
        match key {
            "left" if cur > a => Some((cur - 1, r)),
            "left" => at
                .checked_sub(1)
                .and_then(|k| games.get(k))
                .map(|&(r, _, b)| (b - 1, r)),
            "right" if cur + 1 < b => Some((cur + 1, r)),
            "right" => games.get(at + 1).map(|&(r, a, _)| (a, r)),
            "up" => at.checked_sub(1).and_then(in_row),
            "down" => in_row(at + 1),
            _ => None,
        }
    }

    fn list_header(&self, wide: bool, t: &Theme) -> AnyElement {
        let col = |w: f32, s: &'static str| div().w(px(w)).flex_none().child(s);
        div()
            .h(px(H_CONTROL))
            .mx(px(S3))
            .px(px(S3))
            .flex()
            .flex_none()
            .items_center()
            .gap(px(S3))
            .border_b_1()
            .border_color(t.line)
            .text_size(px(T_CAPTION))
            .font_weight(FontWeight::MEDIUM)
            .text_color(t.text3)
            .child(div().w(px(THUMB_W)).flex_none())
            .child(div().flex_1().min_w(px(0.)).child("Name"))
            .child(col(COL_PLAT, "Platforms"))
            .child(col(COL_PLAY, "Play time"))
            .when(wide, |d| d.child(col(COL_LAST, "Last played")))
            .child(col(COL_SIZE, "Size"))
            .child(col(COL_ACT, ""))
            .into_any_element()
    }

    fn list_row(&self, gi: usize, wide: bool, t: &Theme, cx: &mut Context<Self>) -> AnyElement {
        let g = &self.games[gi];
        let id = g.appid;
        let name = SharedString::from(g.name.clone());
        let state = self.state(id);
        let running = matches!(self.runs.get(&id), Some(RunState::Running));
        let selected = self.sel == Some(id);
        let plats = self.plats.get(&id).copied().unwrap_or(0);
        let eng = self.engine.clone();
        let action = match (state, running) {
            (_, true) => None,
            (InstallState::Installed { .. }, _) => Some(("Play", Kind::Primary, Command::Play(id))),
            (InstallState::NotInstalled, _) => {
                Some(("Install", Kind::Secondary, Command::Install(id)))
            }
            _ => None,
        };
        // Second line under the name: live status, else which build is installed.
        let (sub, sub_color): (Option<SharedString>, _) = match status_text(state, running) {
            Some(s) => (Some(s.into()), if running { t.accent } else { t.text3 }),
            None if self.queue_pos(id).is_some() => (
                self.queue_pos(id).map(|p| format!("#{p} in queue").into()),
                t.text3,
            ),
            None if self.updates.contains(&id) => {
                (Some(SharedString::new_static("Update available")), t.warn)
            }
            None if matches!(state, InstallState::Installed { .. }) => (
                Some(SharedString::new_static(
                    match self.installed_build.get(&id).copied() {
                        Some(OS_MAC) => "Installed \u{b7} Mac version",
                        Some(OS_WINDOWS) => "Installed \u{b7} Windows version",
                        _ => "Installed",
                    },
                )),
                t.success,
            ),
            None => (None, t.text3),
        };
        let size = match state {
            InstallState::Installed { size } => SharedString::from(fmt_bytes(*size)),
            _ => SharedString::default(),
        };
        let dim = |w: f32, s: SharedString| {
            div()
                .w(px(w))
                .flex_none()
                .truncate()
                .text_size(px(T_SMALL))
                .text_color(t.text2)
                .child(s)
        };
        let name_col = div()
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
            .children(sub.map(|s| {
                div()
                    .truncate()
                    .text_size(px(T_CAPTION))
                    .text_color(sub_color)
                    .child(s)
            }));
        let ring = t.focus_ring;
        div()
            .px(px(S3))
            .child(
                div()
                    .id(("row", id))
                    .h(px(ROW_H))
                    .px(px(S3))
                    .rounded(px(R_MD))
                    .border_1()
                    .border_color(gpui::transparent_black())
                    .flex()
                    .items_center()
                    .gap(px(S3))
                    .cursor_pointer()
                    .when(selected, |d| d.bg(t.selected))
                    .hover(|s| s.bg(t.fill))
                    .active(|s| s.bg(t.fill_hover))
                    .focusable()
                    .tab_stop(true)
                    .focus(move |s| s.border_color(ring))
                    .on_click(cx.listener(move |this, ev: &ClickEvent, window, cx| {
                        if ev.is_right_click() {
                            return;
                        }
                        window.focus(&this.focus);
                        this.sel = Some(id);
                        this.open(id, cx)
                    }))
                    .on_mouse_down(
                        MouseButton::Right,
                        cx.listener(move |this, ev: &MouseDownEvent, window, cx| {
                            this.sel = Some(id);
                            this.open_menu(MenuKind::Game(id), ev.position, window, cx)
                        }),
                    )
                    .child(
                        div()
                            .w(px(THUMB_W))
                            .h(px(THUMB_H))
                            .flex_none()
                            .rounded(px(R_SM))
                            .bg(t.poster)
                            .overflow_hidden()
                            .child(cover(
                                self.art.get(&id),
                                id,
                                &name,
                                THUMB_W,
                                THUMB_H,
                                false,
                                t,
                            )),
                    )
                    .child(name_col)
                    .child(plat_badges(plats, false, t).w(px(COL_PLAT)).flex_none())
                    .child(dim(COL_PLAY, fmt_playtime_short(g.playtime_min)))
                    .when(wide, |d| {
                        d.child(dim(COL_LAST, fmt_last_played(g.last_played).into()))
                    })
                    .child(dim(COL_SIZE, size))
                    .child(
                        div()
                            .w(px(COL_ACT))
                            .flex_none()
                            .flex()
                            .justify_end()
                            .children(match state {
                                InstallState::Paused { .. } => Some(badge("Paused", Tone::Warn, t)),
                                InstallState::Failed(_) => Some(badge("Failed", Tone::Danger, t)),
                                _ => None,
                            })
                            .children(action.map(|(label, kind, cmd)| {
                                let is_install = matches!(cmd, Command::Install(_));
                                let eng = eng.clone();
                                button(("row-act", id), label, kind, true, t)
                                    .h(px(H_CONTROL - 4.0))
                                    .px(px(S3))
                                    .on_click(cx.listener(move |this, _, window, cx| {
                                        if is_install {
                                            this.start_install(id, window, cx);
                                        } else {
                                            eng.send(cmd.clone());
                                        }
                                        cx.stop_propagation();
                                    }))
                            })),
                    ),
            )
            .into_any_element()
    }

    /// Place in the download queue for games waiting behind the active one (1 = downloading).
    pub(super) fn queue_pos(&self, id: u32) -> Option<usize> {
        self.queue
            .iter()
            .position(|&q| q == id)
            .filter(|&p| p > 0)
            .map(|p| p + 1)
    }

    pub(super) fn tile(
        &self,
        gi: usize,
        w: f32,
        compact: bool,
        t: &Theme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        self.tile_with(gi, w, compact, None, t, cx)
    }

    /// A cover tile; `caption` replaces the line under the name (Home uses it for friends).
    pub(super) fn tile_with(
        &self,
        gi: usize,
        w: f32,
        compact: bool,
        caption: Option<SharedString>,
        t: &Theme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let g = &self.games[gi];
        let id = g.appid;
        // One allocation, shared by the caption and the art fallback.
        let name = SharedString::from(g.name.clone());
        let state = self.state(id);
        let running = matches!(self.runs.get(&id), Some(RunState::Running));
        let installed = matches!(state, InstallState::Installed { .. });
        let custom = caption.is_some();
        let sub: SharedString = match (caption, status_text(state, running)) {
            (Some(c), _) => c,
            (None, Some(s)) => s.into(),
            (None, None) if installed && g.playtime_min == 0 => {
                SharedString::new_static("Installed")
            }
            (None, None) if g.playtime_min > 0 => fmt_playtime(g.playtime_min).into(),
            (None, None) => SharedString::default(),
        };
        let upd = self.updates.contains(&id);
        let qpos = self.queue_pos(id);
        let progress_frac = match state {
            InstallState::Downloading { done, total, .. }
            | InstallState::Paused { done, total }
                if *total > 0 =>
            {
                Some(*done as f32 / *total as f32)
            }
            _ => None,
        };
        let selected = self.sel == Some(id);
        // Group names are resolved on a stack while painting, so one static name serves every
        // tile and needs no per-frame format!.
        let group = SharedString::new_static("tile");
        let pill = match (state, running) {
            (_, true) => None,
            (InstallState::Installed { .. }, _) => Some(("Play", Command::Play(id))),
            (InstallState::NotInstalled, _) => Some(("Install", Command::Install(id))),
            _ => None,
        };
        let eng = self.engine.clone();
        let plats = if compact {
            0
        } else {
            self.plats.get(&id).copied().unwrap_or(0)
        };
        let fav = !compact && self.fav.contains(&id);
        let h = (w * 1.5).floor();
        let accent_line = t.accent.opacity(0.6);
        let poster = div()
            .relative()
            .w(px(w))
            .h(px(h))
            .rounded(px(R_LG))
            .bg(t.poster)
            .border_1()
            .border_color(t.line)
            // No resting shadow: one blurred quad per tile adds up on large libraries.
            .group_hover(group.clone(), move |s| {
                s.shadow_md().border_color(accent_line)
            })
            .overflow_hidden()
            .child(cover(self.art.get(&id), id, &name, w, h, !compact, t))
            .when(
                plats & (OS_MAC | OS_WINDOWS) != 0 || upd || qpos.is_some(),
                |d| {
                    d.child(
                        div()
                            .absolute()
                            .top(px(S2))
                            .left(px(S2))
                            .right(px(S6))
                            .flex()
                            .flex_col()
                            .items_start()
                            .gap(px(S1))
                            .when(plats & (OS_MAC | OS_WINDOWS) != 0, |d| {
                                d.child(plat_badges(plats & (OS_MAC | OS_WINDOWS), true, t))
                            })
                            .when(upd, |d| {
                                d.child(badge("Update", Tone::Overlay, t).bg(t.warn))
                            })
                            .children(
                                qpos.map(|p| badge(&format!("#{p} in queue"), Tone::Overlay, t)),
                            ),
                    )
                },
            )
            .when(!compact && (installed || fav), |d| {
                d.child(
                    div()
                        .absolute()
                        .top(px(S2))
                        .right(px(S2))
                        .flex()
                        .flex_col()
                        .gap(px(S1))
                        .when(installed, |d| {
                            d.child(corner_dot(t.success.opacity(0.92)).child(icon(
                                "check",
                                12.,
                                gpui::white(),
                            )))
                        })
                        .when(fav, |d| {
                            d.child(corner_dot(t.badge_bg).child(icon("star-fill", 12., t.warn)))
                        }),
                )
            })
            .children(progress_frac.filter(|_| !compact).map(|f| {
                div()
                    .absolute()
                    .left(px(S2))
                    .right(px(S2))
                    .bottom(px(S2))
                    .p(px(2.))
                    .rounded(px(R_SM))
                    .bg(t.badge_bg)
                    .child(progress(f, t))
            }))
            .children(pill.filter(|_| !compact).map(|(label, cmd)| {
                div()
                    .id(("tile-act", id))
                    .absolute()
                    .left(px(S2))
                    .right(px(S2))
                    .bottom(px(S2))
                    .h(px(H_CONTROL - 2.0))
                    .rounded(px(R_MD - 2.0))
                    .flex()
                    .items_center()
                    .justify_center()
                    .bg(t.accent)
                    .text_color(t.accent_text)
                    .text_size(px(T_SMALL))
                    .font_weight(FontWeight::MEDIUM)
                    .opacity(0.)
                    .group_hover(group.clone(), |s| s.opacity(1.))
                    .on_click(cx.listener(move |this, _, window, cx| {
                        if matches!(cmd, Command::Install(_)) {
                            this.start_install(id, window, cx);
                        } else {
                            eng.send(cmd.clone());
                        }
                        cx.stop_propagation();
                    }))
                    .child(label)
            }))
            // Selection ring is an overlay, so selecting never moves anything.
            .children(selected.then(|| {
                div()
                    .absolute()
                    .top(px(0.))
                    .left(px(0.))
                    .size_full()
                    .rounded(px(R_LG))
                    .border_2()
                    .border_color(t.accent)
            }));
        let poster = lift(id as u64, poster);
        div()
            .id(("tile", id))
            .group(group)
            .on_hover(cx.listener(move |_, hovered: &bool, _, cx| {
                if hover_track(id as u64, *hovered) {
                    cx.notify();
                }
            }))
            .w(px(w))
            .flex_none()
            .flex()
            .flex_col()
            .gap(px(S1 + 2.0))
            .cursor_pointer()
            .on_click(cx.listener(move |this, ev: &ClickEvent, window, cx| {
                if ev.is_right_click() {
                    return;
                }
                window.focus(&this.focus);
                this.sel = Some(id);
                this.open(id, cx)
            }))
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(move |this, ev: &MouseDownEvent, window, cx| {
                    this.sel = Some(id);
                    this.open_menu(MenuKind::Game(id), ev.position, window, cx)
                }),
            )
            .child(poster)
            .child(
                div()
                    .flex()
                    .flex_col()
                    .child(
                        div()
                            .truncate()
                            .text_size(px(if compact { T_CAPTION } else { T_SMALL }))
                            .font_weight(FontWeight::MEDIUM)
                            .child(name),
                    )
                    .children((!compact).then(|| {
                        div()
                            .truncate()
                            .h(px(T_SMALL + 3.0))
                            .text_size(px(T_CAPTION))
                            .text_color(match (running, custom) {
                                (true, _) => t.accent,
                                (false, true) => t.success,
                                _ => t.text3,
                            })
                            .child(sub)
                    })),
            )
            .into_any_element()
    }
}

/// One row of grid tiles. The top padding is room for the hover lift (`MOTION.lift`), taken
/// from the gap below so rows keep their spacing.
fn tile_row() -> gpui::Div {
    div()
        .flex()
        .gap(px(GAP))
        .px(px(PAD))
        .pt(px(MOTION.lift))
        .pb(px(GAP - MOTION.lift))
}

/// Play time for list columns: short, no "Never played".
fn fmt_playtime_short(min: u32) -> SharedString {
    if min == 0 {
        SharedString::new_static("\u{2014}")
    } else {
        fmt_playtime(min).into()
    }
}

/// Mac / Win / Linux chips. `overlay` styles them for drawing on top of cover art.
fn plat_badges(plats: u8, overlay: bool, t: &Theme) -> gpui::Div {
    let mut row = div().flex().items_center().gap(px(S1));
    for (bit, label) in [(OS_MAC, "Mac"), (OS_WINDOWS, "Win"), (OS_LINUX, "Linux")] {
        if plats & bit == 0 {
            continue;
        }
        let chip = match (overlay, bit == OS_MAC) {
            // Mac-native is the thing worth spotting at a glance.
            (true, true) => badge(label, Tone::Overlay, t).bg(t.accent),
            (true, false) => badge(label, Tone::Overlay, t),
            (false, true) => badge(label, Tone::Accent, t),
            (false, false) => badge(label, Tone::Neutral, t),
        };
        row = row.child(chip);
    }
    row
}

/// Round 20px marker in a tile's top-right corner.
fn corner_dot(bg: Hsla) -> gpui::Div {
    div()
        .size(px(20.))
        .flex_none()
        .rounded_full()
        .bg(bg)
        .flex()
        .items_center()
        .justify_center()
}

/// Cover art sized `w` x `h`. Portrait art fills; wide art sits centred over a dimmed, zoomed
/// copy of itself; no art (or art that fails to decode) gets a coloured placeholder.
fn cover(
    art: Option<&(PathBuf, bool)>,
    id: u32,
    name: &SharedString,
    w: f32,
    h: f32,
    label: bool,
    t: &Theme,
) -> AnyElement {
    let fallback = {
        let (name, t) = (name.clone(), *t);
        move || placeholder(id, &name, w, label, &t).into_any_element()
    };
    match art {
        Some((p, true)) => img(p.clone())
            .size_full()
            .object_fit(ObjectFit::Cover)
            .with_fallback(fallback)
            .into_any_element(),
        Some((p, false)) => {
            // Steam header capsules are 460x215.
            let band = (w * 215.0 / 460.0).min(h).floor();
            div()
                .relative()
                .size_full()
                .overflow_hidden()
                .child(
                    img(p.clone())
                        .absolute()
                        .top(px(0.))
                        .left(px(0.))
                        .size_full()
                        .object_fit(ObjectFit::Cover)
                        .with_fallback(fallback),
                )
                .child(
                    div()
                        .absolute()
                        .top(px(0.))
                        .left(px(0.))
                        .size_full()
                        .bg(linear_gradient(
                            180.,
                            linear_color_stop(gpui::black().opacity(0.55), 0.),
                            linear_color_stop(gpui::black().opacity(0.8), 1.),
                        )),
                )
                .child(
                    div()
                        .absolute()
                        .top(px(0.))
                        .left(px(0.))
                        .size_full()
                        .flex()
                        .items_center()
                        .justify_center()
                        .child(
                            img(p.clone())
                                .w_full()
                                .h(px(band))
                                .object_fit(ObjectFit::Contain),
                        ),
                )
                .into_any_element()
        }
        None => placeholder(id, name, w, label, t).into_any_element(),
    }
}

/// Art stand-in: a gradient in a hue derived from the app id (stable, varied across the
/// grid), the game's initials, and its name when there is room.
fn placeholder(id: u32, name: &SharedString, w: f32, label: bool, t: &Theme) -> gpui::Div {
    let hue = (id.wrapping_mul(2_654_435_761) >> 20) % 360;
    let h1 = hue as f32 / 360.0;
    let h2 = ((hue + 28) % 360) as f32 / 360.0;
    let (top, bottom) = if t.dark {
        (hsla(h1, 0.34, 0.32, 1.0), hsla(h2, 0.40, 0.17, 1.0))
    } else {
        (hsla(h1, 0.45, 0.60, 1.0), hsla(h2, 0.50, 0.42, 1.0))
    };
    let fg = gpui::white();
    div()
        .size_full()
        .flex()
        .flex_col()
        .items_center()
        .justify_center()
        .gap(px(S2))
        .p(px(S2))
        .overflow_hidden()
        .bg(linear_gradient(
            160.,
            linear_color_stop(top, 0.),
            linear_color_stop(bottom, 1.),
        ))
        .child(
            div()
                .text_size(px((w * 0.26).clamp(12.0, 60.0)))
                .font_weight(FontWeight::BOLD)
                .text_color(fg.opacity(0.92))
                .child(initials(name)),
        )
        .when(label, |d| {
            d.child(
                div()
                    .w_full()
                    .text_center()
                    .line_clamp(3)
                    .text_size(px(if w >= 150.0 { T_BODY } else { T_SMALL }))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(fg.opacity(0.85))
                    .child(name.clone()),
            )
        })
}

/// Up to two initials from the first words of a name ("Half-Life 2" -> "HL").
fn initials(name: &str) -> String {
    let s: String = name
        .split(|c: char| !c.is_alphanumeric())
        .filter(|w| !w.is_empty())
        .take(2)
        .filter_map(|w| w.chars().next())
        .flat_map(char::to_uppercase)
        .collect();
    if s.is_empty() {
        "?".into()
    } else {
        s
    }
}

#[cfg(test)]
mod tests {
    use super::initials;

    #[test]
    fn initials_pick_first_two_words() {
        assert_eq!(initials("Half-Life 2"), "HL");
        assert_eq!(initials("portal"), "P");
        assert_eq!(initials("  "), "?");
    }
}
