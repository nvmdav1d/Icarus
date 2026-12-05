//! Home page: Steam-like shelves of covers that scroll sideways (owned by the library-UI agent).
//! The shelves are built once per change of their inputs (see `HomeCache`), not per frame.
use super::*;

/// Cover width on the Home shelves.
const HOME_TILE: f32 = 150.0;
/// Most covers per shelf; the library has the full lists.
const SHELF_MAX: usize = 24;

impl AppView {
    /// The Home shelves, rebuilt only when games, shelves, installs, updates, queue or friends
    /// change (or the day turns, which reshuffles the unplayed pick).
    fn home_shelves(&mut self) -> Arc<Vec<HomeShelf>> {
        let day = (std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0)
            / 86_400) as u32;
        let key = (
            self.games_rev,
            self.shelves_rev,
            self.home_rev,
            self.installs_rev,
            day,
        );
        if let Some(c) = &self.home_cache {
            if c.key == key {
                return c.shelves.clone();
            }
        }
        let owned = |id: &u32| self.by_id.contains_key(id);
        let plain = |ids: Vec<u32>| -> Vec<(u32, Option<SharedString>)> {
            ids.into_iter()
                .take(SHELF_MAX)
                .map(|id| (id, None))
                .collect()
        };
        let mut out = Vec::new();

        // Continue Playing: most recently played first.
        let mut recent: Vec<(u32, u32)> = self
            .games
            .iter()
            .filter(|g| g.last_played > 0 && !self.hidden.contains(&g.appid))
            .map(|g| (g.last_played, g.appid))
            .collect();
        recent.sort_unstable_by(|a, b| b.cmp(a));
        out.push(HomeShelf {
            title: "Continue Playing",
            more: Some(Route::Library(Filter::Recent)),
            items: plain(recent.into_iter().map(|(_, id)| id).collect()),
        });

        // Downloading: queue order, then anything else in flight.
        let mut dl: Vec<u32> = self.queue.iter().copied().filter(owned).collect();
        for id in self.downloads() {
            if !dl.contains(&id) && owned(&id) {
                dl.push(id);
            }
        }
        out.push(HomeShelf {
            title: "Downloading",
            more: Some(Route::Downloads),
            items: plain(dl),
        });

        // Updates Available, by name.
        let mut upd: Vec<u32> = self.updates.iter().copied().filter(owned).collect();
        upd.sort_by_key(|id| self.by_id.get(id).map(|&i| self.lower[i].clone()));
        out.push(HomeShelf {
            title: "Updates Available",
            more: None,
            items: plain(upd),
        });

        // Friends Are Playing: owned games friends are in, most friends first.
        let mut playing: Vec<(u32, Vec<&str>)> = Vec::new();
        for f in &self.friends {
            if f.state == 0 || f.appid == 0 || !owned(&f.appid) {
                continue;
            }
            match playing.iter_mut().find(|(id, _)| *id == f.appid) {
                Some((_, names)) => names.push(f.name.as_str()),
                None => playing.push((f.appid, vec![f.name.as_str()])),
            }
        }
        playing.sort_by(|a, b| b.1.len().cmp(&a.1.len()).then(a.0.cmp(&b.0)));
        out.push(HomeShelf {
            title: "Friends Are Playing",
            more: Some(Route::Friends),
            items: playing
                .into_iter()
                .take(SHELF_MAX)
                .map(|(id, names)| {
                    let who = match names.as_slice() {
                        [one] => (*one).to_string(),
                        [a, b] => format!("{a} and {b}"),
                        [a, rest @ ..] => format!("{a} and {} others", rest.len()),
                        [] => String::new(),
                    };
                    (id, Some(SharedString::from(who)))
                })
                .collect(),
        });

        out.push(HomeShelf {
            title: "Favorites",
            more: Some(Route::Library(Filter::Favorites)),
            items: plain(
                self.shelves
                    .favorites
                    .iter()
                    .copied()
                    .filter(owned)
                    .collect(),
            ),
        });

        // Unplayed: a pick that changes daily but not on every library event.
        let mut unplayed: Vec<(u32, u32)> = self
            .games
            .iter()
            .filter(|g| g.playtime_min == 0 && !self.hidden.contains(&g.appid))
            .map(|g| (mix(g.appid ^ day.wrapping_mul(0x9e37_79b9)), g.appid))
            .collect();
        unplayed.sort_unstable();
        out.push(HomeShelf {
            title: "Unplayed in Your Library",
            more: None,
            items: plain(unplayed.into_iter().map(|(_, id)| id).collect()),
        });

        out.retain(|s| !s.items.is_empty());
        let shelves = Arc::new(out);
        self.home_cache = Some(HomeCache {
            key,
            shelves: shelves.clone(),
        });
        shelves
    }

    pub(super) fn home_view(&mut self, t: &Theme, cx: &mut Context<Self>) -> AnyElement {
        let header = page_header("Home", 0, None, None, t);
        let page = |body: AnyElement| {
            div()
                .size_full()
                .flex()
                .flex_col()
                .child(header)
                .child(body)
                .into_any_element()
        };
        if !self.lib_loaded {
            let mut row = div().px(px(PAD)).flex().gap(px(GAP)).overflow_hidden();
            for i in 0..8usize {
                row = row.child(
                    div()
                        .w(px(HOME_TILE))
                        .h(px(HOME_TILE * 1.5))
                        .flex_none()
                        .child(skeleton(("home-sk", i), t)),
                );
            }
            return page(row.into_any_element());
        }
        let shelves = self.home_shelves();
        if shelves.is_empty() {
            return page(empty_state(
                "library",
                "Nothing here yet",
                "Games you own on Steam appear in your library.",
                t,
            ));
        }
        let mut col = div()
            .id("home-scroll")
            .flex_1()
            .min_h(px(0.))
            .overflow_y_scroll()
            .pb(px(S6))
            .flex()
            .flex_col()
            .gap(px(S5));
        for (si, shelf) in shelves.iter().enumerate() {
            col = col.child(self.home_shelf(si, shelf, t, cx));
        }
        page(col.into_any_element())
    }

    fn home_shelf(
        &self,
        si: usize,
        shelf: &HomeShelf,
        t: &Theme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let title = div()
            .px(px(PAD))
            .flex()
            .items_baseline()
            .justify_between()
            .child(
                div()
                    .flex()
                    .items_baseline()
                    .gap(px(S2))
                    .child(
                        div()
                            .text_size(px(T_LEAD))
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(shelf.title),
                    )
                    .child(
                        div()
                            .text_size(px(T_SMALL))
                            .text_color(t.text3)
                            .child(shelf.items.len().to_string()),
                    ),
            )
            .children(shelf.more.map(|route| {
                div()
                    .id(("home-more", si))
                    .text_size(px(T_SMALL))
                    .text_color(t.accent)
                    .cursor_pointer()
                    .hover(|s| s.underline())
                    .on_click(cx.listener(move |this, _, window, cx| {
                        if route == Route::Friends {
                            this.engine.send(Command::Friends);
                        }
                        this.goto(route, window, cx);
                    }))
                    .child("See All")
            }));
        let mut row = div()
            .id(("home-shelf", si))
            .w_full()
            .overflow_x_scroll()
            .flex()
            .gap(px(GAP))
            .px(px(PAD))
            .pb(px(S1));
        // Vertical wheel over a shelf scrolls the page, not the shelf.
        row.style().restrict_scroll_to_axis = Some(true);
        // A sideways swipe always carries a little vertical motion; once the shelf has used the
        // sideways part, keep the page from taking the rest (handlers run newest-first).
        let mut row = row.on_scroll_wheel(|ev, window, cx| {
            let d = ev.delta.pixel_delta(window.line_height());
            if d.x.abs() > d.y.abs() {
                cx.stop_propagation();
            }
        });
        for (id, caption) in &shelf.items {
            if let Some(&gi) = self.by_id.get(id) {
                row = row.child(self.tile_with(gi, HOME_TILE, false, caption.clone(), t, cx));
            }
        }
        div()
            .flex()
            .flex_col()
            .gap(px(S2))
            .child(title)
            .child(row)
            .into_any_element()
    }
}

/// Cheap integer hash (splitmix-style) for a stable shuffle.
fn mix(x: u32) -> u32 {
    let mut z = x.wrapping_add(0x9e37_79b9);
    z = (z ^ (z >> 16)).wrapping_mul(0x85eb_ca6b);
    z = (z ^ (z >> 13)).wrapping_mul(0xc2b2_ae35);
    z ^ (z >> 16)
}
