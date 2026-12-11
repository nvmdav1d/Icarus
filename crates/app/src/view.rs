//! The one window: state, engine events, shortcuts, sign-in and sidebar.
//! Pages live in submodules: library (grid/list), detail (game page), settings (+ downloads),
//! menu (context menus and popovers).
mod compat;
mod covers;
mod detail;
mod friends;
mod home;
mod library;
mod menu;
mod palette;
mod profile;
mod settings;
mod setup;
mod theme_editor;

use crate::field::{FieldEvent, TextField};
use crate::theme::*;
use crate::widgets::*;
use engine::{
    AchievementInfo, CloudState, Collection, Command, Engine, Event, Game, GameSettings,
    InstallState, NewsItem, Prefs, RunState, RunnerInfo, Session, Shelves,
};
use gpui::{
    div, img, prelude::*, px, AnyElement, Context, Entity, FocusHandle, FontWeight, KeyDownEvent,
    MouseButton, MouseDownEvent, ObjectFit, Pixels, Point, PromptLevel, ScrollHandle,
    ScrollStrategy, SharedString, StyledImage, UniformListScrollHandle, Window, WindowControlArea,
};
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Instant;

const SIDEBAR_W: f32 = 232.0;
const PAD: f32 = S5;
const GAP: f32 = S4;
const MIN_TILE: f32 = 110.0;
const MAX_TILE: f32 = 260.0;
const COMPACT_TILE: f32 = 96.0;
const ROW_H: f32 = 56.0;

#[derive(Clone, Copy, PartialEq)]
enum Filter {
    All,
    Installed,
    Recent,
    Favorites,
    /// Games shared with you through Steam Family Sharing.
    Family,
    Hidden,
    Collection(usize),
}

/// Extra narrowing chosen in the Filter popover.
#[derive(Clone, Copy, PartialEq, Default)]
struct Narrow {
    /// Only games shipping for this OS bit. None = any.
    plat: Option<u8>,
    installed: bool,
    unplayed: bool,
    favs: bool,
    /// Steam Deck: 0 any, 2 playable or verified, 3 verified only.
    deck: u8,
}

impl Narrow {
    fn count(&self) -> usize {
        usize::from(self.plat.is_some())
            + usize::from(self.installed)
            + usize::from(self.unplayed)
            + usize::from(self.favs)
            + usize::from(self.deck > 0)
    }
}

/// How the library splits into sections.
#[derive(Clone, Copy, PartialEq)]
enum Group {
    None,
    Genre,
    Install,
    Alpha,
    Recent,
}

/// One row of the grouped library: a section header (index into the cache's groups) or a
/// run of games (`start..end` in the visible list).
#[derive(Clone, Copy, PartialEq)]
enum GRow {
    Header(usize),
    Games(u32, u32),
}

/// Shelves of the Home page; each entry is (appid, optional caption override).
struct HomeCache {
    key: (u64, u64, u64, u64, u32),
    shelves: Arc<Vec<HomeShelf>>,
}

struct HomeShelf {
    title: &'static str,
    /// Where "See All" goes, if anywhere.
    more: Option<Route>,
    items: Vec<(u32, Option<SharedString>)>,
}

#[derive(Clone, Copy, PartialEq)]
enum Sort {
    NameAsc,
    NameDesc,
    Recent,
    Playtime,
    Size,
}

#[derive(Clone, Copy, PartialEq)]
enum Route {
    Library(Filter),
    Downloads,
    Bottles,
    Settings,
    Profile,
    Home,
    Friends,
    Detail(u32),
}

#[derive(Clone, Copy, PartialEq)]
enum MenuKind {
    Game(u32),
    Collection(usize),
    Filter,
    Sort,
    Group,
}

#[derive(Clone, Copy, PartialEq)]
enum MenuPage {
    Main,
    Collections,
}

#[derive(Clone, Copy)]
struct MenuState {
    kind: MenuKind,
    page: MenuPage,
    pos: Point<Pixels>,
}

/// Inline name field in the sidebar.
#[derive(Clone, Copy, PartialEq)]
enum CollEdit {
    /// Create a collection; optionally put this game in it.
    New(Option<u32>),
    Rename(usize),
}

#[derive(Clone, PartialEq)]
struct ListKey {
    filter: Filter,
    sort: Sort,
    narrow: Narrow,
    group: Group,
    genres: Vec<String>,
    query: String,
    games: u64,
    installs: u64,
    shelves: u64,
    plats: u64,
    meta: u64,
}

/// The visible games for one `ListKey`, as indices into `AppView::games`.
struct ListCache {
    key: ListKey,
    idx: Arc<Vec<u32>>,
    ids: Arc<HashSet<u32>>,
    /// Sections when grouped: (title, start, end) in `idx`. Empty when not grouped.
    groups: Arc<Vec<(SharedString, u32, u32)>>,
}

/// Debug aid: STEAMAC_PERF=1 logs renders per second and list rebuild time.
struct Perf {
    on: bool,
    renders: u32,
    since: Instant,
    /// Time spent building element trees in the current second, and the slowest one.
    build: std::time::Duration,
    worst: std::time::Duration,
    /// Events that asked for a redraw in the current second, by kind.
    dirty: HashMap<String, u32>,
    /// Render start to end of paint, for the frames of the current second (set from paint).
    frame: std::rc::Rc<std::cell::Cell<(std::time::Duration, std::time::Duration)>>,
    /// STEAMAC_PERF=spin: redraw every frame, to measure the cost of a full frame.
    spin: bool,
}

static NOT_INSTALLED: InstallState = InstallState::NotInstalled;

pub struct AppView {
    /// Avatar URLs already requested from the engine (a failed one is not asked for again).
    avatars_asked: HashSet<String>,
    /// Sidebar: show every collection instead of the first few.
    side_coll_all: bool,
    /// Decoded covers and heroes, bounded (see imgcache).
    images: Entity<crate::imgcache::LruImages>,
    /// Engine event loop; dropped (cancelled) with the view.
    _events: gpui::Task<()>,
    engine: Engine,
    session: Session,
    games: Arc<Vec<Game>>,
    /// Lowercased names, same order as `games`, for search.
    lower: Arc<Vec<String>>,
    by_id: HashMap<u32, usize>,
    lib_loaded: bool,
    installs: HashMap<u32, InstallState>,
    runs: HashMap<u32, RunState>,
    art: HashMap<u32, (PathBuf, bool)>,
    hero: HashMap<u32, PathBuf>,
    settings: HashMap<u32, GameSettings>,
    achs: HashMap<u32, Vec<AchievementInfo>>,
    cloud: HashMap<u32, CloudState>,
    news: HashMap<u32, Vec<NewsItem>>,
    /// OS support per app (`steam::content::OS_*` bits), once Steam has told us.
    plats: HashMap<u32, u8>,
    /// Which build is installed per app (`OS_MAC` or `OS_WINDOWS`).
    pub(crate) installed_build: HashMap<u32, u8>,
    /// Detail pages showing all achievements instead of the first few.
    pub(crate) ach_expanded: HashSet<u32>,
    narrow: Narrow,
    prefs: Prefs,
    shelves: Shelves,
    fav: HashSet<u32>,
    hidden: HashSet<u32>,
    games_rev: u64,
    installs_rev: u64,
    shelves_rev: u64,
    plats_rev: u64,
    list_cache: Option<ListCache>,
    /// (all, installed) counts for the sidebar, valid for `counted`.
    counts: (usize, usize),
    counted: (u64, u64, u64),
    badge: usize,
    perf: Perf,
    sgdb_key_set: bool,
    web_key_set: bool,
    avatar: Option<PathBuf>,
    sgdb_field: Entity<TextField>,
    web_field: Entity<TextField>,
    wine_field: Entity<TextField>,
    runners: Vec<RunnerInfo>,
    route: Route,
    back: Route,
    sort: Sort,
    notice: Option<String>,
    /// The notice is an achievement (gets a star instead of a warning sign).
    notice_ach: bool,
    /// None until loaded; Some(None) when there is no Web API key.
    pub(crate) profile: Option<Option<engine::Profile>>,
    pub(crate) friends: Vec<engine::Friend>,
    /// Remote images fetched by the engine: url -> file. Use `img(path)`, never `img(url)`.
    pub(crate) url_images: HashMap<String, PathBuf>,
    /// SteamGridDB covers per game, once asked for.
    pub(crate) cover_choices: HashMap<u32, Vec<engine::CoverChoice>>,
    /// The game whose cover picker is open.
    pub(crate) cover_picker: Option<u32>,
    /// The picker is showing banners (the wide game-page image) instead of covers.
    pub(crate) cover_banner: bool,
    pub(crate) banner_choices: HashMap<u32, Vec<engine::CoverChoice>>,
    /// False while the Steam connection is down (reconnecting).
    pub(crate) online: bool,
    pub(crate) meta: HashMap<u32, engine::AppMeta>,
    pub(crate) lib_meta: HashMap<u32, engine::LibMeta>,
    pub(crate) updates: HashSet<u32>,
    pub(crate) queue: Vec<u32>,
    /// Last WineAction message per game, and whether it finished.
    pub(crate) wine_msg: HashMap<u32, (String, bool)>,
    pub(crate) bottles: Vec<engine::BottleInfo>,
    pub(crate) bottles_loading: bool,
    pub(crate) bottle_status: Option<String>,
    pub(crate) setup_step: Option<u8>,
    menu: Option<MenuState>,
    coll_edit: Option<CollEdit>,
    coll_field: Entity<TextField>,
    search: Entity<TextField>,
    user: Entity<TextField>,
    pass: Entity<TextField>,
    code: Entity<TextField>,
    args: Entity<TextField>,
    grid_scroll: UniformListScrollHandle,
    page_scroll: ScrollHandle,
    /// Receives shortcuts when no text field has focus.
    focus: FocusHandle,
    /// Keyboard selection in the grid.
    sel: Option<u32>,
    cols: usize,
    /// Library sections (kept in the view; Prefs has no field for it).
    group: Group,
    /// Genre filter (any of these), sorted.
    genre_sel: Vec<String>,
    /// Every genre in `lib_meta`, sorted; rebuilt when it arrives.
    genres_all: Vec<String>,
    lib_meta_rev: u64,
    /// Bumped by events the Home page shows (updates, queue, friends).
    home_rev: u64,
    home_cache: Option<HomeCache>,
    /// Grouped library: a variable-height list (headers + rows), its rows and collapsed titles.
    glist: gpui::ListState,
    glist_rows: Arc<Vec<GRow>>,
    collapsed: HashSet<SharedString>,
    /// Local game being renamed, and its name field.
    renaming: Option<u32>,
    rename_field: Entity<TextField>,
    /// Command palette (Cmd-K): open state and its query field.
    palette: Option<palette::Palette>,
    palette_field: Entity<TextField>,
    /// Custom theme editor, when open.
    theme_editor: Option<theme_editor::ThemeEditor>,
}

impl AppView {
    pub fn new(
        engine: Engine,
        rx: async_channel::Receiver<Event>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let search = cx.new(|cx| TextField::new(cx, "Search", false).with_icon("search"));
        let user = cx.new(|cx| TextField::new(cx, "Steam account name", false));
        let pass = cx.new(|cx| TextField::new(cx, "Password", true));
        let code = cx.new(|cx| TextField::new(cx, "Code", false));
        let args = cx.new(|cx| TextField::new(cx, "None", false));
        let sgdb_field = cx.new(|cx| TextField::new(cx, "Paste API key", true));
        let web_field = cx.new(|cx| TextField::new(cx, "Paste API key", true));
        let wine_field = cx.new(|cx| TextField::new(cx, "/opt/homebrew/bin/wine", false));
        let coll_field = cx.new(|cx| TextField::new(cx, "Collection name", false));
        let rename_field = cx.new(|cx| TextField::new(cx, "Game name", false));
        let palette_field = Self::new_palette_field(cx);
        Self::subscribe_palette(&palette_field, window, cx);

        cx.subscribe_in(
            &rename_field,
            window,
            |this, _, ev: &FieldEvent, window, cx| match ev {
                FieldEvent::Submit => this.commit_rename(window, cx),
                FieldEvent::Cancel => this.cancel_rename(window, cx),
                _ => {}
            },
        )
        .detach();
        cx.subscribe_in(&search, window, |this, _, ev: &FieldEvent, window, cx| {
            match ev {
                FieldEvent::Changed => {
                    this.sel = None;
                    // Typing a search anywhere shows the results in the library.
                    if !matches!(this.route, Route::Library(_))
                        && !this.search.read(cx).value().is_empty()
                    {
                        this.route = Route::Library(Filter::All);
                        this.back = this.route;
                    }
                }
                FieldEvent::Submit | FieldEvent::Down => {
                    window.focus(&this.focus);
                    this.sel = this
                        .library_list(cx)
                        .first()
                        .map(|&i| this.games[i as usize].appid);
                }
                FieldEvent::Cancel => {
                    if this.search.read(cx).value().is_empty() {
                        window.focus(&this.focus);
                    } else {
                        this.search.update(cx, |f, cx| f.set("", cx));
                        this.sel = None;
                    }
                }
                FieldEvent::Tab => {}
            }
            cx.notify();
        })
        .detach();
        cx.subscribe_in(
            &coll_field,
            window,
            |this, _, ev: &FieldEvent, window, cx| match ev {
                FieldEvent::Submit => this.commit_collection(window, cx),
                FieldEvent::Cancel => this.cancel_collection(window, cx),
                _ => {}
            },
        )
        .detach();
        cx.subscribe_in(&user, window, |this, _, ev: &FieldEvent, window, cx| {
            if matches!(ev, FieldEvent::Tab | FieldEvent::Submit) {
                this.pass.read(cx).focus(window);
            }
        })
        .detach();
        cx.subscribe_in(&pass, window, |this, _, ev: &FieldEvent, _, cx| {
            if matches!(ev, FieldEvent::Submit) {
                this.sign_in(cx);
            }
        })
        .detach();
        cx.subscribe_in(&code, window, |this, _, ev: &FieldEvent, _, cx| {
            if matches!(ev, FieldEvent::Submit) {
                this.send_code(cx);
            }
        })
        .detach();
        cx.subscribe_in(&args, window, |this, _, ev: &FieldEvent, _, cx| {
            if matches!(ev, FieldEvent::Changed) {
                if let Route::Detail(id) = this.route {
                    let mut s = this.settings.get(&id).cloned().unwrap_or_default();
                    s.args = this.args.read(cx).value().to_string();
                    this.save_settings(id, s);
                }
            }
        })
        .detach();

        // Drain everything the engine has queued, apply it, and render once.
        // Owned by the view, so closing the window cancels it before it can take events meant
        // for the next window (the receiver is shared across reopened windows).
        let events = cx.spawn_in(window, async move |this, cx| {
            while let Ok(first) = rx.recv().await {
                let mut batch = vec![first];
                while batch.len() < 512 {
                    match rx.try_recv() {
                        Ok(ev) => batch.push(ev),
                        Err(_) => break,
                    }
                }
                let alive = this.update_in(cx, |this, window, cx| {
                    let mut dirty = false;
                    for ev in batch {
                        let kind = this.perf.on.then(|| event_kind(&ev));
                        let d = this.apply(ev, window, cx);
                        if let (true, Some(k)) = (d, kind) {
                            *this.perf.dirty.entry(k).or_default() += 1;
                        }
                        dirty |= d;
                    }
                    this.update_badge();
                    if dirty {
                        cx.notify();
                    }
                });
                if alive.is_err() {
                    break;
                }
            }
        });

        user.read(cx).focus(window);
        Self {
            _events: events,
            avatars_asked: HashSet::new(),
            side_coll_all: false,
            // ~1 MB per decoded 400px thumbnail (a hero is ~5 MB): 64 covers a screen of tiles plus
            // scrollback without holding hundreds of MB.
            images: crate::imgcache::LruImages::new(64, cx),
            engine,
            session: Session::Connecting,
            games: Arc::new(Vec::new()),
            lower: Arc::new(Vec::new()),
            by_id: HashMap::new(),
            lib_loaded: false,
            installs: HashMap::new(),
            runs: HashMap::new(),
            art: HashMap::new(),
            hero: HashMap::new(),
            settings: HashMap::new(),
            achs: HashMap::new(),
            cloud: HashMap::new(),
            news: HashMap::new(),
            plats: HashMap::new(),
            installed_build: HashMap::new(),
            ach_expanded: HashSet::new(),
            narrow: Narrow::default(),
            prefs: Prefs::default(),
            shelves: Shelves::default(),
            fav: HashSet::new(),
            hidden: HashSet::new(),
            games_rev: 0,
            installs_rev: 0,
            shelves_rev: 0,
            plats_rev: 0,
            list_cache: None,
            counts: (0, 0),
            counted: (u64::MAX, 0, 0),
            badge: 0,
            perf: Perf {
                on: cfg!(debug_assertions)
                    && std::env::var("STEAMAC_PERF").is_ok_and(|v| v == "1" || v == "spin"),
                renders: 0,
                since: Instant::now(),
                build: Default::default(),
                worst: Default::default(),
                dirty: HashMap::new(),
                frame: Default::default(),
                spin: cfg!(debug_assertions)
                    && std::env::var("STEAMAC_PERF").is_ok_and(|v| v == "spin"),
            },
            sgdb_key_set: false,
            web_key_set: false,
            avatar: None,
            sgdb_field,
            web_field,
            wine_field,
            runners: Vec::new(),
            route: Route::Home,
            back: Route::Home,
            sort: Sort::NameAsc,
            notice: None,
            notice_ach: false,
            profile: None,
            friends: Vec::new(),
            url_images: HashMap::new(),
            cover_choices: HashMap::new(),
            cover_banner: false,
            banner_choices: HashMap::new(),
            cover_picker: None,
            online: true,
            meta: HashMap::new(),
            lib_meta: HashMap::new(),
            updates: HashSet::new(),
            queue: Vec::new(),
            wine_msg: HashMap::new(),
            bottles: Vec::new(),
            bottles_loading: false,
            bottle_status: None,
            setup_step: None,
            menu: None,
            coll_edit: None,
            coll_field,
            search,
            user,
            pass,
            code,
            args,
            grid_scroll: UniformListScrollHandle::new(),
            page_scroll: ScrollHandle::new(),
            focus: cx.focus_handle(),
            sel: None,
            cols: 1,
            group: Group::None,
            genre_sel: Vec::new(),
            genres_all: Vec::new(),
            lib_meta_rev: 0,
            home_rev: 0,
            home_cache: None,
            glist: gpui::ListState::new(0, gpui::ListAlignment::Top, px(600.)),
            glist_rows: Arc::new(Vec::new()),
            collapsed: HashSet::new(),
            renaming: None,
            rename_field,
            palette: None,
            theme_editor: None,
            palette_field,
        }
    }

    // ---- events from the engine ----------------------------------------------------------

    /// Applies one event; returns whether the window needs to redraw.
    fn apply(&mut self, ev: Event, window: &mut Window, cx: &mut Context<Self>) -> bool {
        match ev {
            Event::Session(s) => {
                if matches!(s, Session::NeedGuard { .. }) {
                    self.code.read(cx).focus(window);
                }
                if matches!(s, Session::SignedOut) {
                    self.user.read(cx).focus(window);
                }
                if let (Session::SignedIn { .. }, Route::Detail(id)) = (&s, self.route) {
                    // The page may have opened from the cached library before sign-in finished.
                    self.engine.send(Command::Achievements(id));
                    self.engine.send(Command::Hero(id));
                }
                if matches!(s, Session::SignedIn { .. })
                    && !matches!(self.session, Session::SignedIn { .. })
                {
                    window.focus(&self.focus);
                }
                self.session = s;
                true
            }
            Event::Library(g) => {
                self.lower = Arc::new(g.iter().map(|x| x.name.to_lowercase()).collect());
                self.by_id = g.iter().enumerate().map(|(i, x)| (x.appid, i)).collect();
                self.games = Arc::new(g);
                self.games_rev += 1;
                self.lib_loaded = true;
                // Dev aid: STEAMAC_OPEN=<appid> opens that game page at start.
                if cfg!(debug_assertions) && self.route == Route::Home {
                    if let Some(id) = std::env::var("STEAMAC_OPEN")
                        .ok()
                        .and_then(|v| v.parse().ok())
                    {
                        self.open(id, cx);
                    }
                }
                true
            }
            Event::Runners(r) => {
                self.runners = r;
                matches!(self.route, Route::Detail(_))
            }
            Event::Install { appid, state } => {
                if self.installs.get(&appid).unwrap_or(&NOT_INSTALLED) == &state {
                    return false;
                }
                // Only a change of installed size can alter list membership or order.
                if installed_size(self.installs.get(&appid)) != installed_size(Some(&state)) {
                    self.installs_rev += 1;
                }
                self.installs.insert(appid, state);
                true
            }
            Event::Run { appid, state } => {
                if self.runs.get(&appid) == Some(&state) {
                    return false;
                }
                self.runs.insert(appid, state);
                true
            }
            Event::Art {
                appid,
                path,
                portrait,
            } => {
                self.art.insert(appid, (path, portrait));
                match self.route {
                    Route::Library(_) => self
                        .list_cache
                        .as_ref()
                        .is_some_and(|c| c.ids.contains(&appid)),
                    Route::Detail(id) => id == appid,
                    Route::Downloads => true,
                    Route::Bottles | Route::Settings | Route::Profile | Route::Friends => false,
                    Route::Home => true,
                }
            }
            Event::Hero { appid, path } => {
                self.hero.insert(appid, path);
                self.route == Route::Detail(appid)
            }
            Event::Settings { appid, settings } => {
                if self.route == Route::Detail(appid)
                    && !self.args.read(cx).value().eq(&settings.args)
                {
                    let a = settings.args.clone();
                    self.args.update(cx, |f, cx| f.set(&a, cx));
                }
                self.settings.insert(appid, settings);
                self.route == Route::Detail(appid)
            }
            Event::Achievements { appid, items } => {
                self.achs.insert(appid, items);
                self.route == Route::Detail(appid)
            }
            Event::AchievementUnlocked { appid, item } => {
                self.show_notice(item.display, true, cx);
                self.engine.send(Command::Achievements(appid));
                true
            }
            Event::Cloud { appid, state } => {
                // Saves may have changed achievements too: refresh them when a session ends.
                if matches!(state, CloudState::Done { uploaded, .. } if uploaded > 0) {
                    self.engine.send(Command::Achievements(appid));
                }
                self.cloud.insert(appid, state);
                self.route == Route::Detail(appid)
            }
            Event::Prefs {
                prefs,
                sgdb_key,
                web_key,
            } => {
                cx.set_global(crate::theme::ThemeChoice(prefs.theme.clone()));
                if !prefs.setup_done && self.setup_step.is_none() {
                    self.setup_step = Some(0);
                }
                if self.wine_field.read(cx).value().is_empty() && !prefs.custom_wine.is_empty() {
                    let path = prefs.custom_wine.clone();
                    self.wine_field.update(cx, |f, cx| f.set(&path, cx));
                }
                self.prefs = prefs;
                self.sgdb_key_set = sgdb_key;
                self.web_key_set = web_key;
                true
            }
            Event::News { appid, items } => {
                self.news.insert(appid, items);
                self.route == Route::Detail(appid)
            }
            Event::Images(list) => {
                self.url_images.extend(list);
                true
            }
            Event::Themes(list) => {
                theme_editor::set_saved_themes(list, cx);
                true
            }
            Event::BannerChoices { appid, items } => {
                self.banner_choices.insert(appid, items);
                true
            }
            Event::CoverChoices { appid, items } => {
                self.cover_choices.insert(appid, items);
                true
            }
            Event::Friends(f) => {
                let want: Vec<String> = f
                    .iter()
                    .map(|x| x.avatar.clone())
                    .filter(|u| u.starts_with("https://") && !self.url_images.contains_key(u))
                    .filter(|u| self.avatars_asked.insert(u.clone()))
                    .collect();
                if !want.is_empty() {
                    self.engine.send(Command::FetchImages(want));
                }
                self.friends = f;
                self.home_rev += 1;
                matches!(self.route, Route::Friends | Route::Home | Route::Profile)
            }
            Event::Online(on) => {
                self.online = on;
                true
            }
            Event::Meta { appid, meta } => {
                self.meta.insert(appid, meta);
                self.route == Route::Detail(appid)
            }
            Event::LibMeta(m) => {
                let mut all: Vec<String> = m
                    .values()
                    .flat_map(|x| x.genres.iter().cloned())
                    .collect::<HashSet<_>>()
                    .into_iter()
                    .collect();
                all.sort_by_key(|g| g.to_lowercase());
                self.genres_all = all;
                self.lib_meta = m;
                self.lib_meta_rev += 1;
                true
            }
            Event::Updates(u) => {
                self.updates = u.into_iter().collect();
                self.home_rev += 1;
                true
            }
            Event::Queue(q) => {
                self.queue = q;
                self.home_rev += 1;
                true
            }
            Event::Wine { appid, msg, done } => {
                self.wine_msg.insert(appid, (msg, done));
                self.route == Route::Detail(appid)
            }
            Event::Profile(p) => {
                self.profile = Some(p);
                self.route == Route::Profile
            }
            Event::Bottles(list) => {
                self.bottles = list;
                self.bottles_loading = false;
                self.route == Route::Bottles
            }
            Event::BottleRemoved { message, .. } => {
                self.bottle_status = Some(message);
                self.route == Route::Bottles
            }
            Event::Avatar(p) => {
                self.avatar = Some(p);
                true
            }
            Event::InstalledBuild { appid, os } => {
                self.installed_build.insert(appid, os) != Some(os)
            }
            Event::Platforms(m) => {
                self.plats = m;
                self.plats_rev += 1;
                true
            }
            Event::Shelves(s) => {
                if s == self.shelves {
                    return false;
                }
                self.shelves = s;
                self.shelves_changed();
                true
            }
            Event::Notice(n) => {
                self.show_notice(n, false, cx);
                true
            }
        }
    }

    /// Shows a toast over the content; it goes away after a while or when clicked.
    fn show_notice(&mut self, text: String, ach: bool, cx: &mut Context<Self>) {
        self.notice = Some(text);
        self.notice_ach = ach;
        let id = self.notice.clone();
        cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(std::time::Duration::from_secs(9))
                .await;
            let _ = this.update(cx, |this, cx| {
                if this.notice == id {
                    this.notice = None;
                    cx.notify();
                }
            });
        })
        .detach();
    }

    /// Dock badge: number of active downloads, only touched when it changes.
    fn update_badge(&mut self) {
        let n = self
            .installs
            .values()
            .filter(|s| {
                matches!(
                    s,
                    InstallState::Preparing | InstallState::Downloading { .. }
                )
            })
            .count();
        if n != self.badge {
            self.badge = n;
            let label = n.to_string();
            crate::macos::set_badge((n > 0).then_some(label.as_str()));
        }
    }

    // ---- shelves (favourites, hidden, collections) ----------------------------------------

    fn shelves_changed(&mut self) {
        self.fav = self.shelves.favorites.iter().copied().collect();
        self.hidden = self.shelves.hidden.iter().copied().collect();
        self.shelves_rev += 1;
        // A collection may have vanished under the current route.
        let n = self.shelves.collections.len();
        for r in [&mut self.route, &mut self.back] {
            if matches!(r, Route::Library(Filter::Collection(i)) if *i >= n) {
                *r = Route::Library(Filter::All);
            }
        }
    }

    /// Change the shelves locally right away, then tell the engine to save them.
    fn mutate_shelves(&mut self, f: impl FnOnce(&mut Shelves)) {
        f(&mut self.shelves);
        self.shelves_changed();
        self.engine.send(Command::SetShelves(self.shelves.clone()));
    }

    fn toggle_favorite(&mut self, id: u32) {
        self.mutate_shelves(|s| toggle_id(&mut s.favorites, id));
    }

    fn toggle_hidden(&mut self, id: u32) {
        self.mutate_shelves(|s| toggle_id(&mut s.hidden, id));
    }

    fn toggle_in_collection(&mut self, idx: usize, id: u32) {
        self.mutate_shelves(|s| {
            if let Some(c) = s.collections.get_mut(idx) {
                toggle_id(&mut c.appids, id);
            }
        });
    }

    fn start_collection(&mut self, edit: CollEdit, window: &mut Window, cx: &mut Context<Self>) {
        let init = match edit {
            CollEdit::Rename(i) => self
                .shelves
                .collections
                .get(i)
                .map(|c| c.name.clone())
                .unwrap_or_default(),
            CollEdit::New(_) => String::new(),
        };
        self.menu = None;
        self.coll_edit = Some(edit);
        self.coll_field.update(cx, |f, cx| f.set(&init, cx));
        self.coll_field.read(cx).focus(window);
        cx.notify();
    }

    fn commit_collection(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let name = self.coll_field.read(cx).value().trim().to_string();
        match self.coll_edit.take() {
            Some(CollEdit::New(add)) if !name.is_empty() => {
                self.mutate_shelves(|s| {
                    s.collections.push(Collection {
                        name,
                        appids: add.into_iter().collect(),
                    })
                });
            }
            Some(CollEdit::Rename(i)) if !name.is_empty() => {
                self.mutate_shelves(|s| {
                    if let Some(c) = s.collections.get_mut(i) {
                        c.name = name;
                    }
                });
            }
            _ => {}
        }
        self.cancel_collection(window, cx);
    }

    fn cancel_collection(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.coll_edit = None;
        self.coll_field.update(cx, |f, cx| f.set("", cx));
        window.focus(&self.focus);
        cx.notify();
    }

    fn delete_collection(&mut self, idx: usize) {
        self.mutate_shelves(|s| {
            if idx < s.collections.len() {
                s.collections.remove(idx);
            }
        });
        // `shelves_changed` fixes routes that now point past the end; shift those after idx.
        for r in [&mut self.route, &mut self.back] {
            match r {
                Route::Library(Filter::Collection(i)) if *i == idx => {
                    *r = Route::Library(Filter::All)
                }
                Route::Library(Filter::Collection(i)) if *i > idx => *i -= 1,
                _ => {}
            }
        }
    }

    // ---- actions -------------------------------------------------------------------------

    fn sign_in(&mut self, cx: &mut Context<Self>) {
        let (user, password) = (
            self.user.read(cx).value().trim().to_string(),
            self.pass.read(cx).value().to_string(),
        );
        if user.is_empty() || password.is_empty() {
            return;
        }
        self.engine.send(Command::SignIn { user, password });
        self.pass.update(cx, |f, cx| f.set("", cx));
    }

    fn send_code(&mut self, cx: &mut Context<Self>) {
        let c = self.code.read(cx).value().trim().to_string();
        if !c.is_empty() {
            self.engine.send(Command::GuardCode(c));
            self.code.update(cx, |f, cx| f.set("", cx));
        }
    }

    fn open(&mut self, appid: u32, cx: &mut Context<Self>) {
        if !matches!(self.route, Route::Detail(_)) {
            self.back = self.route;
        }
        self.route = Route::Detail(appid);
        self.engine.send(Command::Hero(appid));
        self.engine.send(Command::GetSettings(appid));
        self.engine.send(Command::Achievements(appid));
        self.engine.send(Command::News(appid));
        let a = self
            .settings
            .get(&appid)
            .map(|s| s.args.clone())
            .unwrap_or_default();
        self.args.update(cx, |f, cx| f.set(&a, cx));
        // Dev aid: STEAMAC_SCROLL=<px> starts the game page scrolled down.
        let dy = if cfg!(debug_assertions) {
            std::env::var("STEAMAC_SCROLL")
                .ok()
                .and_then(|v| v.parse::<f32>().ok())
                .unwrap_or(0.0)
        } else {
            0.0
        };
        self.page_scroll.set_offset(gpui::point(px(0.), px(-dy)));
        cx.notify();
    }

    fn goto(&mut self, route: Route, window: &mut Window, cx: &mut Context<Self>) {
        window.focus(&self.focus);
        self.menu = None;
        self.route = route;
        self.back = route;
        if route == Route::Bottles {
            self.bottles_loading = true;
            self.bottle_status = None;
            self.engine.send(Command::ListBottles);
        }
        cx.notify();
    }

    fn save_settings(&mut self, appid: u32, s: GameSettings) {
        self.settings.insert(appid, s.clone());
        self.engine.send(Command::SaveSettings(appid, s));
    }

    fn set_prefs(&mut self, f: impl FnOnce(&mut Prefs)) {
        f(&mut self.prefs);
        self.engine.send(Command::SetPrefs(self.prefs.clone()));
    }

    fn state(&self, id: u32) -> &InstallState {
        self.installs.get(&id).unwrap_or(&NOT_INSTALLED)
    }

    fn is_installed(&self, id: u32) -> bool {
        matches!(self.installs.get(&id), Some(InstallState::Installed { .. }))
    }

    fn game(&self, id: u32) -> Option<&Game> {
        self.by_id.get(&id).and_then(|&i| self.games.get(i))
    }

    pub(crate) fn start_install(&mut self, id: u32, window: &mut Window, cx: &mut Context<Self>) {
        let plats = self.plats.get(&id).copied().unwrap_or(0);
        let both =
            !engine::is_local(id) && plats & engine::OS_MAC != 0 && plats & engine::OS_WINDOWS != 0;
        if matches!(self.state(id), InstallState::NotInstalled)
            && self.queue_pos(id).is_none()
            && both
        {
            let name = self.name_of(id);
            let answer = window.prompt(
                PromptLevel::Info,
                &format!("Choose a build for {name}"),
                Some("This game has both Mac and Windows versions. Which one do you want to download?"),
                &["Mac", "Windows", "Cancel"],
                cx,
            );
            cx.spawn(async move |this, cx| {
                let Ok(choice) = answer.await else { return };
                if choice > 1 {
                    return;
                }
                let _ = this.update(cx, |this, cx| {
                    let mut s = this.settings.get(&id).cloned().unwrap_or_default();
                    s.build = if choice == 0 {
                        engine::Build::Mac
                    } else {
                        engine::Build::Windows
                    };
                    this.save_settings(id, s);
                    this.engine.send(Command::Install(id));
                    cx.notify();
                });
            })
            .detach();
        } else {
            self.engine.send(Command::Install(id));
        }
    }

    /// Primary verb for a game right now: play, install/resume, or nothing.
    fn play_or_install(&mut self, id: u32, window: &mut Window, cx: &mut Context<Self>) {
        if self.runs.contains_key(&id) && !matches!(self.runs.get(&id), Some(RunState::Stopped)) {
            return;
        }
        match self.state(id) {
            InstallState::Installed { .. } => self.engine.send(Command::Play(id)),
            InstallState::NotInstalled | InstallState::Paused { .. } | InstallState::Failed(_) => {
                self.start_install(id, window, cx)
            }
            _ => {}
        }
    }

    fn confirm_uninstall(&mut self, id: u32, window: &mut Window, cx: &mut Context<Self>) {
        let name = self.name_of(id);
        self.menu = None;
        let (title, detail) = if engine::is_local(id) {
            (
                format!("Remove {name} from your library?"),
                "Only the library entry goes. The program and its files stay where they are.",
            )
        } else {
            (
                format!("Remove {name} from this Mac?"),
                "The game files are deleted. Saves in Steam Cloud and your library are not affected.",
            )
        };
        let answer = window.prompt(
            PromptLevel::Warning,
            &title,
            Some(detail),
            &["Remove", "Cancel"],
            cx,
        );
        cx.spawn(async move |this, cx| {
            if answer.await == Ok(0) {
                let _ = this.update(cx, |this, _| this.engine.send(Command::Uninstall(id)));
            }
        })
        .detach();
    }

    /// Pick one or more .exe / .app files and add them to the library.
    pub(crate) fn add_games(&mut self, cx: &mut Context<Self>) {
        let picked = cx.prompt_for_paths(gpui::PathPromptOptions {
            files: true,
            directories: false,
            multiple: true,
            prompt: Some("Add to Library".into()),
        });
        cx.spawn(async move |this, cx| {
            if let Ok(Ok(Some(paths))) = picked.await {
                let _ = this.update(cx, |this, _| {
                    for p in paths {
                        this.engine.send(Command::AddLocalGame(p));
                    }
                });
            }
        })
        .detach();
    }

    fn confirm_delete_collection(
        &mut self,
        idx: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(c) = self.shelves.collections.get(idx) else {
            return;
        };
        self.menu = None;
        let answer = window.prompt(
            PromptLevel::Warning,
            &format!("Delete the collection \u{201c}{}\u{201d}?", c.name),
            Some("The games stay in your library."),
            &["Delete", "Cancel"],
            cx,
        );
        cx.spawn(async move |this, cx| {
            if answer.await == Ok(0) {
                let _ = this.update(cx, |this, cx| {
                    this.delete_collection(idx);
                    cx.notify();
                });
            }
        })
        .detach();
        cx.notify();
    }

    fn open_menu(
        &mut self,
        kind: MenuKind,
        pos: Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // Keys (Esc) must reach the root, not a text field.
        window.focus(&self.focus);
        self.menu = Some(MenuState {
            kind,
            page: MenuPage::Main,
            pos,
        });
        cx.notify();
    }

    fn go_back(&mut self) {
        if matches!(self.route, Route::Detail(_)) {
            self.route = self.back;
        }
    }

    fn back_label(&self) -> String {
        match self.back {
            Route::Library(f) => self.filter_title(f),
            Route::Downloads => "Downloads".into(),
            Route::Bottles => "Bottles".into(),
            Route::Settings => "Settings".into(),
            Route::Profile => "Profile".into(),
            Route::Home => "Home".into(),
            Route::Friends => "Friends".into(),
            Route::Detail(_) => "Library".into(),
        }
    }

    fn filter_title(&self, f: Filter) -> String {
        match f {
            Filter::All => "All Games".into(),
            Filter::Installed => "Installed".into(),
            Filter::Recent => "Recently Played".into(),
            Filter::Favorites => "Favorites".into(),
            Filter::Family => "Family Shared".into(),
            Filter::Hidden => "Hidden".into(),
            Filter::Collection(i) => self
                .shelves
                .collections
                .get(i)
                .map(|c| c.name.clone())
                .unwrap_or_else(|| "Collection".into()),
        }
    }

    fn set_view_mode(&mut self, mode: u8) {
        if self.prefs.view_mode != mode {
            self.set_prefs(|p| p.view_mode = mode);
        }
    }

    fn focus_search(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !matches!(self.route, Route::Library(_)) {
            self.route = Route::Library(Filter::All);
            self.back = self.route;
        }
        self.menu = None;
        self.search.read(cx).focus(window);
        cx.notify();
    }

    /// Shortcuts: esc back, arrows move in the grid, return opens, space plays, letters switch view.
    fn on_key(&mut self, ev: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        if !matches!(self.session, Session::SignedIn { .. }) {
            return;
        }
        let k = ev.keystroke.key.as_str();
        let m = &ev.keystroke.modifiers;
        if m.platform {
            if k == "[" || k == "left" {
                self.go_back();
            } else {
                return;
            }
            cx.stop_propagation();
            cx.notify();
            return;
        }
        if m.control || m.alt {
            return;
        }
        if self.theme_editor.is_some() {
            if k == "escape" {
                self.cancel_theme_editor(cx);
                cx.stop_propagation();
            }
            return;
        }
        if self.renaming.is_some() || self.palette.is_some() {
            return;
        }
        if self.cover_picker.is_some() {
            if k == "escape" {
                self.cover_picker = None;
                cx.stop_propagation();
                cx.notify();
            }
            return;
        }
        if self.menu.is_some() {
            if k == "escape" {
                self.menu = None;
                cx.stop_propagation();
                cx.notify();
            }
            return;
        }
        match self.route {
            Route::Detail(id) => match k {
                "escape" => self.go_back(),
                "enter" | "space" => self.play_or_install(id, window, cx),
                _ => return,
            },
            Route::Library(_) => {
                let list = self.library_list(cx);
                let appid_at = |this: &Self, i: usize| this.games[list[i] as usize].appid;
                let cur = self
                    .sel
                    .and_then(|s| list.iter().position(|&i| self.games[i as usize].appid == s));
                let cols = if self.prefs.view_mode == 1 {
                    1
                } else {
                    self.cols.max(1)
                };
                let last = list.len().saturating_sub(1);
                // Grouped: arrows walk the section rows, skipping headers and collapsed ones.
                if self.group != Group::None && matches!(k, "left" | "right" | "up" | "down") {
                    if let Some((next, row)) = self.grouped_step(cur, k) {
                        if list.get(next).is_some() {
                            self.sel = Some(appid_at(self, next));
                            if row > 0
                                && matches!(self.glist_rows.get(row - 1), Some(GRow::Header(_)))
                            {
                                self.glist.scroll_to_reveal_item(row - 1);
                            }
                            self.glist.scroll_to_reveal_item(row);
                        }
                    }
                    cx.stop_propagation();
                    cx.notify();
                    return;
                }
                let next = match (k, cur) {
                    ("escape", _) => {
                        self.sel = None;
                        cx.notify();
                        return;
                    }
                    ("/", _) => {
                        self.search.read(cx).focus(window);
                        cx.stop_propagation();
                        return;
                    }
                    ("g", _) => {
                        self.set_view_mode(0);
                        cx.stop_propagation();
                        cx.notify();
                        return;
                    }
                    ("l", _) => {
                        self.set_view_mode(1);
                        cx.stop_propagation();
                        cx.notify();
                        return;
                    }
                    ("c", _) => {
                        self.set_view_mode(2);
                        cx.stop_propagation();
                        cx.notify();
                        return;
                    }
                    ("enter", Some(i)) => {
                        let id = appid_at(self, i);
                        self.open(id, cx);
                        cx.stop_propagation();
                        return;
                    }
                    ("space", Some(i)) => {
                        let id = appid_at(self, i);
                        self.play_or_install(id, window, cx);
                        cx.stop_propagation();
                        return;
                    }
                    ("backspace" | "delete", Some(i)) => {
                        let id = appid_at(self, i);
                        if self.is_installed(id) {
                            self.confirm_uninstall(id, window, cx);
                        }
                        cx.stop_propagation();
                        return;
                    }
                    ("left" | "right" | "up" | "down", None) if !list.is_empty() => 0,
                    ("left", Some(i)) => i.saturating_sub(1),
                    ("right", Some(i)) => (i + 1).min(last),
                    ("up", Some(i)) => i.saturating_sub(cols),
                    ("down", Some(i)) if i + cols <= last => i + cols,
                    ("down", Some(i)) if i / cols < last / cols => last,
                    ("down", Some(i)) => i,
                    _ => return,
                };
                if list.is_empty() {
                    return;
                }
                self.sel = Some(appid_at(self, next));
                self.grid_scroll
                    .scroll_to_item(next / cols, ScrollStrategy::Top);
            }
            Route::Downloads
            | Route::Bottles
            | Route::Settings
            | Route::Profile
            | Route::Home
            | Route::Friends => return,
        }
        cx.stop_propagation();
        cx.notify();
    }

    fn downloads(&self) -> Vec<u32> {
        let mut v: Vec<u32> = self
            .installs
            .iter()
            .filter(|(_, s)| {
                !matches!(
                    s,
                    InstallState::NotInstalled | InstallState::Installed { .. }
                )
            })
            .map(|(&id, _)| id)
            .collect();
        v.sort();
        v
    }

    /// Overall progress of active downloads, if any have a known size.
    fn download_fraction(&self) -> Option<f32> {
        let (mut done, mut total) = (0u64, 0u64);
        for s in self.installs.values() {
            if let InstallState::Downloading {
                done: d, total: t, ..
            } = s
            {
                done += d;
                total += t;
            }
        }
        (total > 0).then(|| done as f32 / total as f32)
    }

    fn name_of(&self, id: u32) -> String {
        self.game(id)
            .map(|g| g.name.clone())
            .unwrap_or_else(|| format!("App {id}"))
    }

    /// Sidebar counts, recomputed only when games, installs or shelves changed.
    fn recount(&mut self) {
        let key = (self.games_rev, self.installs_rev, self.shelves_rev);
        if self.counted == key {
            return;
        }
        self.counted = key;
        let installed = self
            .games
            .iter()
            .filter(|g| self.is_installed(g.appid))
            .count();
        let hidden = self
            .games
            .iter()
            .filter(|g| self.hidden.contains(&g.appid))
            .count();
        self.counts = (self.games.len() - hidden, installed);
    }

    /// Games the current filter, search, narrowing and sort show, as indices into `games`.
    /// Cached until any input changes. Hidden games only appear in Hidden or while searching.
    fn visible(&mut self, filter: Filter, cx: &gpui::App) -> Arc<Vec<u32>> {
        let query = self.search.read(cx).value().to_lowercase();
        let key = ListKey {
            filter,
            sort: self.sort,
            narrow: self.narrow,
            group: self.group,
            genres: self.genre_sel.clone(),
            query,
            games: self.games_rev,
            installs: self.installs_rev,
            shelves: self.shelves_rev,
            plats: self.plats_rev,
            meta: self.lib_meta_rev,
        };
        if let Some(c) = &self.list_cache {
            if c.key == key {
                return c.idx.clone();
            }
        }
        let started = Instant::now();
        let q = key.query.as_str();
        let coll: Option<HashSet<u32>> = match filter {
            Filter::Collection(i) => self
                .shelves
                .collections
                .get(i)
                .map(|c| c.appids.iter().copied().collect()),
            _ => None,
        };
        let mut v: Vec<u32> = (0..self.games.len() as u32)
            .filter(|&i| {
                let g = &self.games[i as usize];
                let id = g.appid;
                let hidden = self.hidden.contains(&id);
                if filter == Filter::Hidden {
                    if !hidden {
                        return false;
                    }
                } else if hidden && q.is_empty() {
                    return false;
                }
                let in_filter = match filter {
                    Filter::All | Filter::Hidden => true,
                    Filter::Installed => self.is_installed(id),
                    Filter::Recent => g.last_played > 0,
                    Filter::Favorites => self.fav.contains(&id),
                    Filter::Family => g.family,
                    Filter::Collection(_) => coll.as_ref().is_some_and(|c| c.contains(&id)),
                };
                if !in_filter {
                    return false;
                }
                let n = &self.narrow;
                if (n.installed && !self.is_installed(id))
                    || (n.unplayed && g.playtime_min > 0)
                    || (n.favs && !self.fav.contains(&id))
                {
                    return false;
                }
                if !q.is_empty() && !self.lower[i as usize].contains(q) {
                    return false;
                }
                if n.deck > 0 || !key.genres.is_empty() {
                    let Some(m) = self.lib_meta.get(&id) else {
                        return false;
                    };
                    if (n.deck == 3 && m.deck != 3) || (n.deck == 2 && m.deck < 2) {
                        return false;
                    }
                    if !key.genres.is_empty() && !m.genres.iter().any(|g| key.genres.contains(g)) {
                        return false;
                    }
                }
                // Games Steam has not described yet stay visible rather than vanish.
                match (n.plat, self.plats.get(&id)) {
                    (Some(bit), Some(have)) => have & bit != 0,
                    _ => true,
                }
            })
            .collect();
        let games = &self.games;
        let lower = &self.lower;
        let sort = if filter == Filter::Recent && self.sort == Sort::NameAsc {
            Sort::Recent
        } else {
            self.sort
        };
        match sort {
            Sort::NameAsc => v.sort_by(|&a, &b| lower[a as usize].cmp(&lower[b as usize])),
            Sort::NameDesc => v.sort_by(|&a, &b| lower[b as usize].cmp(&lower[a as usize])),
            Sort::Recent => v.sort_by_key(|&i| std::cmp::Reverse(games[i as usize].last_played)),
            Sort::Playtime => v.sort_by_key(|&i| std::cmp::Reverse(games[i as usize].playtime_min)),
            Sort::Size => v.sort_by_key(|&i| {
                std::cmp::Reverse(
                    installed_size(self.installs.get(&games[i as usize].appid)).unwrap_or(0),
                )
            }),
        }
        let groups = if self.group == Group::None {
            Vec::new()
        } else {
            self.group_sections(&mut v)
        };
        let games = &self.games;
        let ids = Arc::new(v.iter().map(|&i| games[i as usize].appid).collect());
        let idx = Arc::new(v);
        if self.perf.on {
            tracing::info!(
                "visible(): {} of {} games in {:?}",
                idx.len(),
                games.len(),
                started.elapsed()
            );
        }
        self.list_cache = Some(ListCache {
            key,
            idx: idx.clone(),
            ids,
            groups: Arc::new(groups),
        });
        idx
    }

    /// Reorders `v` (already sorted) into sections, keeping the sort inside each, and returns
    /// the sections as (title, start, end).
    fn group_sections(&self, v: &mut [u32]) -> Vec<(SharedString, u32, u32)> {
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0);
        const DAY: u64 = 86_400;
        let mut keyed: Vec<((u8, String), u32)> = v
            .iter()
            .map(|&i| {
                let g = &self.games[i as usize];
                let key = match self.group {
                    Group::None => (0, String::new()),
                    Group::Genre => {
                        match self.lib_meta.get(&g.appid).and_then(|m| m.genres.first()) {
                            Some(name) => (0, name.clone()),
                            None => (1, "Other".into()),
                        }
                    }
                    Group::Install => {
                        if self.is_installed(g.appid) {
                            (0, "Installed".into())
                        } else {
                            (1, "Not Installed".into())
                        }
                    }
                    Group::Alpha => {
                        match self.lower[i as usize].chars().find(|c| c.is_alphanumeric()) {
                            Some(c) if c.is_alphabetic() => (1, c.to_uppercase().collect()),
                            _ => (0, "#".into()),
                        }
                    }
                    Group::Recent => {
                        let ago = now.saturating_sub(u64::from(g.last_played));
                        match g.last_played {
                            0 => (5, "Never Played".into()),
                            _ if ago < 7 * DAY => (0, "This Week".into()),
                            _ if ago < 31 * DAY => (1, "This Month".into()),
                            _ if ago < 183 * DAY => (2, "Last Six Months".into()),
                            _ if ago < 366 * DAY => (3, "This Year".into()),
                            _ => (4, "Earlier".into()),
                        }
                    }
                };
                (key, i)
            })
            .collect();
        let rev = self.group == Group::Alpha && self.sort == Sort::NameDesc;
        // Stable: the chosen sort survives inside each section.
        keyed.sort_by(|a, b| if rev { b.0.cmp(&a.0) } else { a.0.cmp(&b.0) });
        let mut out: Vec<(SharedString, u32, u32)> = Vec::new();
        for (n, ((_, label), i)) in keyed.iter().enumerate() {
            v[n] = *i;
            match out.last_mut() {
                Some(last) if last.0.as_ref() == label.as_str() => last.2 = n as u32 + 1,
                _ => out.push((label.clone().into(), n as u32, n as u32 + 1)),
            }
        }
        out
    }

    /// The games the library page currently shows, or nothing when another page is open.
    fn library_list(&mut self, cx: &gpui::App) -> Arc<Vec<u32>> {
        match self.route {
            Route::Library(f) => self.visible(f, cx),
            _ => Arc::new(Vec::new()),
        }
    }
}

impl AppView {
    /// STEAMAC_PERF: once a second, log renders, element-tree build time and what caused them.
    fn perf_tick(&mut self, took: std::time::Duration) {
        let p = &mut self.perf;
        p.renders += 1;
        p.build += took;
        p.worst = p.worst.max(took);
        if p.since.elapsed().as_secs() >= 1 {
            let route = match self.route {
                Route::Library(_) => "library",
                Route::Downloads => "downloads",
                Route::Bottles => "bottles",
                Route::Settings => "settings",
                Route::Profile => "profile",
                Route::Home => "home",
                Route::Friends => "friends",
                Route::Detail(_) => "detail",
            };
            let (frames, worst_frame) = p.frame.take();
            tracing::info!(
                "renders/sec: {} ({route}); build {:?} (worst {:?}); frame {:?} (worst {:?}); dirty events {:?}",
                p.renders,
                p.build,
                p.worst,
                frames,
                worst_frame,
                p.dirty
            );
            p.renders = 0;
            p.build = Default::default();
            p.worst = Default::default();
            p.dirty.clear();
            p.since = Instant::now();
        }
    }
}

/// Debug name of an event's variant, for STEAMAC_PERF.
fn event_kind(ev: &Event) -> String {
    let s = match ev {
        Event::Library(_) => return "Library".into(),
        Event::Platforms(_) => return "Platforms".into(),
        _ => format!("{ev:?}"),
    };
    s.split(|c: char| !c.is_alphanumeric())
        .next()
        .unwrap_or_default()
        .to_string()
}

fn installed_size(s: Option<&InstallState>) -> Option<u64> {
    match s {
        Some(InstallState::Installed { size }) => Some(*size),
        _ => None,
    }
}

fn toggle_id(v: &mut Vec<u32>, id: u32) {
    if let Some(p) = v.iter().position(|&x| x == id) {
        v.remove(p);
    } else {
        v.push(id);
    }
}

// ---- rendering ---------------------------------------------------------------------------

impl gpui::Render for AppView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let started = Instant::now();
        let t = Theme::of(window, cx);
        let signed_in = matches!(self.session, Session::SignedIn { .. });
        // A focused element that disappeared would swallow shortcuts; take focus back.
        if signed_in && window.focused(cx).is_none() {
            window.focus(&self.focus);
        }
        self.recount();
        let body = if self.setup_step.is_some() {
            self.setup_view(&t, cx)
        } else if !signed_in && !matches!(self.session, Session::Connecting) {
            self.login_view(&t, cx)
        } else {
            self.shell(&t, window, cx)
        };
        let overlay = if signed_in && self.setup_step.is_none() {
            self.menu_overlay(&t, cx)
        } else {
            None
        };
        let covers = if signed_in && self.setup_step.is_none() {
            self.cover_overlay(&t, cx)
        } else {
            None
        };
        let rename = if signed_in {
            self.rename_overlay(&t, cx)
        } else {
            None
        };
        let palette = if signed_in {
            self.palette_overlay(&t, cx)
        } else {
            None
        };
        let probe = self.perf.on.then(|| {
            self.perf_tick(started.elapsed());
            if self.perf.spin {
                window.request_animation_frame();
            }
            // Painted last: measures build + layout + prepaint + paint of this frame.
            let frame = self.perf.frame.clone();
            gpui::canvas(
                |_, _, _| {},
                move |_, _, _, _| {
                    let (sum, worst) = frame.get();
                    let took = started.elapsed();
                    frame.set((sum + took, worst.max(took)));
                },
            )
            .absolute()
            .size_0()
        });
        div()
            .image_cache(self.images.clone())
            .id("root")
            .track_focus(&self.focus)
            .on_key_down(cx.listener(Self::on_key))
            .on_action(
                cx.listener(|this, _: &crate::macos::ShowLibrary, window, cx| {
                    this.goto(Route::Library(Filter::All), window, cx)
                }),
            )
            .on_action(cx.listener(|this, _: &crate::macos::AddGame, _, cx| this.add_games(cx)))
            .on_action(
                cx.listener(|this, _: &crate::macos::OpenPalette, window, cx| {
                    this.open_palette(window, cx)
                }),
            )
            .on_action(
                cx.listener(|this, _: &crate::macos::ShowDownloads, window, cx| {
                    this.goto(Route::Downloads, window, cx)
                }),
            )
            .on_action(
                cx.listener(|this, _: &crate::macos::ShowSettings, window, cx| {
                    this.goto(Route::Settings, window, cx)
                }),
            )
            .on_action(
                cx.listener(|this, _: &crate::macos::FocusSearch, window, cx| {
                    this.focus_search(window, cx)
                }),
            )
            .on_action(cx.listener(|this, _: &crate::macos::RefreshLibrary, _, _| {
                this.engine.send(Command::Refresh)
            }))
            .size_full()
            .relative()
            .flex()
            .text_color(t.text)
            .text_size(px(T_BODY))
            .child(body)
            .children(overlay)
            .children(covers)
            .children(rename)
            .children(palette)
            .children(self.theme_editor_overlay(&t, cx))
            .children(probe)
    }
}

impl AppView {
    fn drag_strip(&self) -> gpui::Div {
        div()
            .h(px(H_TOOLBAR))
            .w_full()
            .flex_none()
            .window_control_area(WindowControlArea::Drag)
    }

    // -- sign in --

    fn login_view(&mut self, t: &Theme, cx: &mut Context<Self>) -> AnyElement {
        let guard = matches!(self.session, Session::NeedGuard { .. });
        let busy = matches!(self.session, Session::Connecting);
        let failed = if let Session::Failed(e) = &self.session {
            Some(e.clone())
        } else {
            None
        };
        let hint = if let Session::NeedGuard { hint } = &self.session {
            hint.clone()
        } else {
            String::new()
        };

        let header = |glyph: &str, title: &str, sub: String| {
            div()
                .flex()
                .flex_col()
                .items_center()
                .gap(px(S2))
                .pb(px(S3))
                .child(
                    div()
                        .size(px(56.))
                        .rounded(px(R_LG + 2.0))
                        .bg(t.accent)
                        .flex()
                        .items_center()
                        .justify_center()
                        .shadow_md()
                        .child(icon(glyph, 28., t.accent_text)),
                )
                .child(
                    div()
                        .pt(px(S2))
                        .text_size(px(T_TITLE))
                        .font_weight(FontWeight::SEMIBOLD)
                        .child(title.to_string()),
                )
                .child(
                    div()
                        .text_color(t.text2)
                        .text_center()
                        .line_height(gpui::relative(1.4))
                        .child(sub),
                )
        };
        let error = |e: String| {
            div()
                .px(px(S3))
                .py(px(S2))
                .rounded(px(R_MD))
                .bg(t.danger.opacity(0.1))
                .flex()
                .items_start()
                .gap(px(S2))
                .text_size(px(T_SMALL))
                .text_color(t.danger)
                .child(div().pt(px(1.)).child(icon("alert", 13., t.danger)))
                .child(div().flex_1().child(e))
        };
        let mut form = div().w(px(320.)).flex().flex_col().gap(px(S3));
        if guard {
            let sub = if hint.is_empty() {
                "Enter the code Steam sent you, or approve this sign-in in the Steam mobile app."
                    .to_string()
            } else {
                format!("Enter the code Steam sent to {hint}, or approve this sign-in in the Steam mobile app.")
            };
            form = form
                .child(header("controller", "Steam Guard", sub))
                .child(self.code.clone())
                .child(
                    button("guard-go", "Continue", Kind::Primary, true, t)
                        .h(px(S6))
                        .on_click(cx.listener(|this, _, _, cx| this.send_code(cx))),
                )
                .child(
                    button(
                        "guard-cancel",
                        "Use a different account",
                        Kind::Secondary,
                        true,
                        t,
                    )
                    .h(px(S6))
                    .on_click(cx.listener(|this, _, _, _| this.engine.send(Command::CancelSignIn))),
                );
        } else {
            form = form
                .child(header(
                    "controller",
                    "Sign in to Steam",
                    "Your password goes straight to Steam and is never stored.".to_string(),
                ))
                .child(self.user.clone())
                .child(self.pass.clone());
            if let Some(e) = failed {
                form = form.child(error(e));
            }
            let b = button(
                "signin",
                if busy {
                    "Signing in\u{2026}"
                } else {
                    "Sign in"
                },
                Kind::Primary,
                !busy,
                t,
            )
            .h(px(S6))
            .mt(px(S1));
            form = form.child(if busy {
                b
            } else {
                b.on_click(cx.listener(|this, _, _, cx| this.sign_in(cx)))
            });
        }
        let form = div()
            .w(px(368.))
            .bg(t.card)
            .border_1()
            .border_color(t.line)
            .rounded(px(R_LG + 4.0))
            .shadow_lg()
            .p(px(S6))
            .child(form);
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
                    .child(form),
            )
            .into_any_element()
    }

    // -- shell --

    fn shell(&mut self, t: &Theme, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        set_reduce_motion(self.prefs.reduce_motion);
        let main = match self.route {
            Route::Library(f) => self.library_view(f, t, window, cx),
            Route::Downloads => self.downloads_view(t, cx),
            Route::Bottles => self.bottles_view(t, cx),
            Route::Settings => self.settings_view(t, cx),
            Route::Profile => self.profile_view(t, cx),
            Route::Home => self.home_view(t, cx),
            Route::Friends => self.friends_view(t, cx),
            Route::Detail(id) => self.detail_view(id, t, cx),
        };
        // New page, new key: the page fades up once. Library filters count as one page.
        let key: u64 = match self.route {
            Route::Library(_) => 1,
            Route::Downloads => 2,
            Route::Bottles => 7,
            Route::Settings => 3,
            Route::Profile => 4,
            Route::Home => 5,
            Route::Friends => 6,
            Route::Detail(id) => 16 + id as u64,
        };
        let page = div().size_full().flex().flex_col().child(main);
        // Into a game page slides forward, out of one slides back (widgets::page_in).
        let detail = matches!(self.route, Route::Detail(_));
        let main = page_in(key, detail, page, self.prefs.reduce_motion);
        let mut main_box = div()
            .flex_1()
            .h_full()
            .bg(t.content)
            .relative()
            // Clips the page slide so it never paints over the sidebar.
            .overflow_hidden()
            .flex()
            .flex_col()
            .min_w(px(0.))
            .child(main);
        if let Some(n) = self.notice.clone() {
            let toast = div()
                .absolute()
                .top_0()
                .right_0()
                .child(self.toast(n, t, cx));
            main_box = main_box.child(appear("toast", toast, -10.0, self.prefs.reduce_motion));
        }
        div()
            .size_full()
            .flex()
            .child(self.sidebar(t, cx))
            .child(main_box)
            .into_any_element()
    }

    /// The notice toast, top right over the content.
    fn toast(&self, text: String, t: &Theme, cx: &mut Context<Self>) -> AnyElement {
        let (glyph, tint, title) = if self.notice_ach {
            ("star-fill", t.accent, Some("Achievement unlocked"))
        } else {
            ("alert", t.warn, None)
        };
        let dismiss = cx.listener(|this, _, _, cx| {
            this.notice = None;
            cx.notify();
        });
        div()
            .id("notice")
            .absolute()
            .top(px(S3))
            .right(px(S4))
            .w(px(340.))
            .p(px(S3))
            .rounded(px(R_LG))
            .bg(t.card)
            .border_1()
            .border_color(t.line)
            .shadow_lg()
            .occlude()
            .flex()
            .items_start()
            .gap(px(S3))
            .child(
                div()
                    .size(px(S6))
                    .flex_none()
                    .rounded_full()
                    .bg(tint.opacity(0.15))
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(icon(glyph, 16., tint)),
            )
            .child(
                div()
                    .flex_1()
                    .min_w(px(0.))
                    .min_h(px(S6))
                    .flex()
                    .flex_col()
                    .justify_center()
                    .gap(px(2.))
                    .children(title.map(|s| {
                        div()
                            .text_size(px(T_SMALL))
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(s)
                    }))
                    .child(
                        div()
                            .text_size(px(T_SMALL))
                            .text_color(if title.is_some() { t.text2 } else { t.text })
                            .child(text),
                    ),
            )
            .child(
                icon_button("notice-close", "x", false, true, t)
                    .size(px(H_CONTROL_SM))
                    .on_click(dismiss),
            )
            .into_any_element()
    }

    #[allow(clippy::too_many_arguments)]
    fn nav_item(
        &self,
        id: impl Into<gpui::ElementId>,
        icon_name: &str,
        label: &str,
        count: Option<usize>,
        route: Route,
        menu: Option<MenuKind>,
        t: &Theme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let sel =
            self.route == route || (matches!(self.route, Route::Detail(_)) && self.back == route);
        let ring = t.focus_ring;
        let mut row = div()
            .id(id)
            .h(px(H_CONTROL))
            .px(px(S2 + 2.0))
            .rounded(px(R_SM + 2.0))
            .border_1()
            .border_color(gpui::transparent_black())
            .flex()
            .items_center()
            .gap(px(S2))
            .cursor_pointer()
            .focusable()
            .tab_stop(true)
            .when(sel, |d| d.bg(t.fill_hover))
            .when(!sel, |d| d.hover(|s| s.bg(t.fill)))
            .focus(move |s| s.border_color(ring))
            .on_click(cx.listener(move |this, ev: &gpui::ClickEvent, window, cx| {
                if !ev.is_right_click() {
                    if route == Route::Friends && this.route != Route::Friends {
                        this.engine.send(Command::Friends);
                    }
                    this.goto(route, window, cx);
                }
            }))
            .child(icon(icon_name, 15., if sel { t.accent } else { t.text2 }))
            .child(
                div()
                    .flex_1()
                    .truncate()
                    .font_weight(if sel {
                        FontWeight::MEDIUM
                    } else {
                        FontWeight::NORMAL
                    })
                    .child(label.to_string()),
            );
        if let Some(kind) = menu {
            row = row.on_mouse_down(
                MouseButton::Right,
                cx.listener(move |this, ev: &MouseDownEvent, window, cx| {
                    this.open_menu(kind, ev.position, window, cx)
                }),
            );
        }
        if let Some(c) = count.filter(|c| *c > 0) {
            row = row.child(
                div()
                    .text_size(px(T_SMALL))
                    .text_color(t.text3)
                    .child(c.to_string()),
            );
        }
        row.into_any_element()
    }

    fn sidebar(&mut self, t: &Theme, cx: &mut Context<Self>) -> AnyElement {
        let (all, installed) = self.counts;
        let dl = self.downloads().len();
        let friends_online = self.friends.iter().filter(|f| f.state != 0).count();
        let account = if let Session::SignedIn { account } = &self.session {
            account.clone()
        } else {
            String::new()
        };
        let (status, dot) = match &self.session {
            Session::SignedIn { .. } if !self.online => ("Reconnecting\u{2026}", t.warn),
            Session::SignedIn { .. } => ("Online", t.success),
            Session::Connecting => ("Connecting\u{2026}", t.warn),
            _ => ("Offline", t.text3),
        };
        let initial = account
            .chars()
            .next()
            .map(|c| c.to_uppercase().to_string())
            .unwrap_or_default();

        let section = |label: &str| {
            div()
                .px(px(S2 + 2.0))
                .pt(px(S3 + 2.0))
                .pb(px(S1))
                .text_size(px(T_CAPTION))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(t.text3)
                .child(label.to_string())
        };

        let mut bottom = div()
            .px(px(S2))
            .pb(px(S2 + 2.0))
            .flex()
            .flex_col()
            .gap(px(S1));
        if let Some(f) = self.download_fraction() {
            bottom = bottom.child(
                div()
                    .id("side-dl")
                    .mx(px(S1))
                    .mb(px(S1))
                    .p(px(S2 + 2.0))
                    .rounded(px(R_MD))
                    .bg(t.fill)
                    .flex()
                    .flex_col()
                    .gap(px(S1 + 2.0))
                    .cursor_pointer()
                    .hover(|s| s.bg(t.fill_hover))
                    .on_click(
                        cx.listener(|this, _, window, cx| this.goto(Route::Downloads, window, cx)),
                    )
                    .child(
                        div()
                            .flex()
                            .justify_between()
                            .text_size(px(T_SMALL))
                            .child(div().font_weight(FontWeight::MEDIUM).child(if dl > 1 {
                                format!("Downloading {dl} games")
                            } else {
                                "Downloading".to_string()
                            }))
                            .child(
                                div()
                                    .text_color(t.text3)
                                    .child(format!("{}%", (f * 100.0) as u32)),
                            ),
                    )
                    .child(progress(f, t)),
            );
        }
        bottom = bottom
            .child(div().h(px(1.)).mx(px(S2)).my(px(S1)).bg(t.line))
            .child(self.nav_item(
                "nav-settings",
                "gear",
                "Settings",
                None,
                Route::Settings,
                None,
                t,
                cx,
            ));
        bottom = bottom.child(
            div()
                .id("account")
                .h(px(H_ROW))
                .px(px(S2))
                .rounded(px(R_SM + 2.0))
                .flex()
                .items_center()
                .gap(px(S2 + 1.0))
                .cursor_pointer()
                .when(self.route == Route::Profile, |d| d.bg(t.fill_hover))
                .hover(|s| s.bg(t.fill))
                .on_click(cx.listener(|this, _, window, cx| {
                    this.engine.send(Command::Profile);
                    this.goto(Route::Profile, window, cx);
                }))
                .child(
                    div()
                        .relative()
                        .flex_none()
                        .size(px(26.))
                        .child(
                            div()
                                .size_full()
                                .rounded_full()
                                .overflow_hidden()
                                .bg(t.fill_hover)
                                .flex()
                                .items_center()
                                .justify_center()
                                .text_size(px(T_SMALL))
                                .font_weight(FontWeight::MEDIUM)
                                .child(match &self.avatar {
                                    Some(p) => img(p.clone())
                                        .size_full()
                                        .object_fit(ObjectFit::Cover)
                                        .into_any_element(),
                                    None => div().child(initial).into_any_element(),
                                }),
                        )
                        .child(
                            div()
                                .absolute()
                                .right(px(-1.))
                                .bottom(px(-1.))
                                .size(px(9.))
                                .rounded_full()
                                .bg(dot)
                                .border_2()
                                .border_color(t.content),
                        ),
                )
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
                                .child(account),
                        )
                        .child(
                            div()
                                .text_size(px(T_CAPTION))
                                .text_color(t.text3)
                                .child(status),
                        ),
                )
                .child(icon("chevron-right", 12., t.text3)),
        );

        // Collections header with a "+" button.
        let coll_header = div()
            .pr(px(S1))
            .flex()
            .items_center()
            .justify_between()
            .child(section("Collections"))
            .child(
                div()
                    .id("coll-add")
                    .mt(px(S3))
                    .size(px(20.))
                    .rounded(px(R_SM))
                    .flex()
                    .items_center()
                    .justify_center()
                    .cursor_pointer()
                    .hover(|s| s.bg(t.fill_hover))
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.start_collection(CollEdit::New(None), window, cx)
                    }))
                    .child(icon("plus", 13., t.text2)),
            );

        let mut colls = div().flex().flex_col().gap(px(1.));
        const SHOWN: usize = 5;
        let total_colls = self.shelves.collections.len();
        let pinned = |i: usize| {
            matches!(self.route, Route::Library(Filter::Collection(c)) if c == i)
                || self.coll_edit == Some(CollEdit::Rename(i))
        };
        // Expand on its own when the open or renamed collection would otherwise be folded away.
        let expand = self.side_coll_all || (SHOWN..total_colls).any(pinned);
        let shown = if expand {
            total_colls
        } else {
            SHOWN.min(total_colls)
        };
        for (i, c) in self.shelves.collections.iter().enumerate().take(shown) {
            if self.coll_edit == Some(CollEdit::Rename(i)) {
                colls = colls.child(div().px(px(S1)).child(self.coll_field.clone()));
                continue;
            }
            colls = colls.child(self.nav_item(
                ("nav-coll", i),
                "folder",
                &c.name,
                Some(c.appids.len()),
                Route::Library(Filter::Collection(i)),
                Some(MenuKind::Collection(i)),
                t,
                cx,
            ));
        }
        if total_colls > SHOWN {
            let all = expand;
            colls = colls.child(
                div()
                    .id("coll-more")
                    .h(px(24.))
                    .px(px(S2 + 2.0))
                    .rounded(px(R_SM + 2.0))
                    .flex()
                    .items_center()
                    .gap(px(S1))
                    .text_size(px(T_SMALL))
                    .text_color(t.text3)
                    .cursor_pointer()
                    .hover(|s| s.bg(t.fill).text_color(t.text2))
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.side_coll_all = !this.side_coll_all;
                        cx.notify();
                    }))
                    .child(icon(
                        if all { "chevron-down" } else { "chevron-right" },
                        11.,
                        t.text3,
                    ))
                    .child(if all {
                        "Show fewer".to_string()
                    } else {
                        format!("Show all {total_colls}")
                    }),
            );
        }
        if matches!(self.coll_edit, Some(CollEdit::New(_))) {
            colls = colls.child(div().px(px(S1)).child(self.coll_field.clone()));
        } else if self.shelves.collections.is_empty() {
            colls = colls.child(
                div()
                    .px(px(S2 + 2.0))
                    .py(px(S1))
                    .text_size(px(T_SMALL))
                    .text_color(t.text3)
                    .child("Right-click a game to add it to a collection."),
            );
        }

        div()
            .w(px(SIDEBAR_W))
            .h_full()
            .flex_none()
            .bg(t.sidebar)
            .border_r_1()
            .border_color(t.line)
            .flex()
            .flex_col()
            .child(self.drag_strip())
            .child(div().px(px(S3)).pb(px(S2 - 2.0)).child(self.search.clone()))
            .child(
                div()
                    .id("side-scroll")
                    .px(px(S2))
                    .flex_1()
                    .min_h(px(0.))
                    .overflow_y_scroll()
                    .flex()
                    .flex_col()
                    .gap(px(1.))
                    .child(div().h(px(S1)))
                    .child(self.nav_item(
                        "nav-home",
                        "grid",
                        "Home",
                        None,
                        Route::Home,
                        None,
                        t,
                        cx,
                    ))
                    .child(self.nav_item(
                        "nav-friends",
                        "controller",
                        "Friends",
                        Some(friends_online),
                        Route::Friends,
                        None,
                        t,
                        cx,
                    ))
                    .child(self.nav_item(
                        "nav-dl",
                        "download",
                        "Downloads",
                        Some(dl),
                        Route::Downloads,
                        None,
                        t,
                        cx,
                    ))
                    .child(self.nav_item(
                        "nav-bottles",
                        "wine",
                        "Bottles",
                        None,
                        Route::Bottles,
                        None,
                        t,
                        cx,
                    ))
                    .child(section("Library"))
                    .child(self.nav_item(
                        "nav-all",
                        "library",
                        "All Games",
                        Some(all),
                        Route::Library(Filter::All),
                        None,
                        t,
                        cx,
                    ))
                    .child(self.nav_item(
                        "nav-installed",
                        "installed",
                        "Installed",
                        Some(installed),
                        Route::Library(Filter::Installed),
                        None,
                        t,
                        cx,
                    ))
                    .child(self.nav_item(
                        "nav-recent",
                        "recent",
                        "Recently Played",
                        None,
                        Route::Library(Filter::Recent),
                        None,
                        t,
                        cx,
                    ))
                    .children(self.games.iter().any(|g| g.family).then(|| {
                        self.nav_item(
                            "nav-family",
                            "friends",
                            "Family Shared",
                            Some(self.games.iter().filter(|g| g.family).count()),
                            Route::Library(Filter::Family),
                            None,
                            t,
                            cx,
                        )
                    }))
                    .child(self.nav_item(
                        "nav-fav",
                        "star",
                        "Favorites",
                        Some(self.fav.len()),
                        Route::Library(Filter::Favorites),
                        None,
                        t,
                        cx,
                    ))
                    .child(self.nav_item(
                        "nav-hidden",
                        "hidden",
                        "Hidden",
                        Some(self.hidden.len()),
                        Route::Library(Filter::Hidden),
                        None,
                        t,
                        cx,
                    ))
                    .child(coll_header)
                    .child(colls)
                    .child(div().h(px(S3))),
            )
            .child(bottom)
            .into_any_element()
    }
}

/// Shared by the grid tile, list row and game page: what the game is doing, in words.
fn status_text(state: &InstallState, running: bool) -> Option<String> {
    if running {
        return Some("Running".into());
    }
    match state {
        InstallState::Downloading { done, total, .. } if *total > 0 => {
            Some(format!("Downloading {}%", done * 100 / total))
        }
        InstallState::Downloading { .. } => Some("Downloading…".into()),
        InstallState::Preparing => Some("Preparing…".into()),
        InstallState::Paused { .. } => Some("Paused".into()),
        InstallState::Failed(_) => Some("Download failed".into()),
        _ => None,
    }
}

fn fmt_eta(secs: u64) -> String {
    match secs {
        0..=59 => format!("{secs} s"),
        60..=3599 => format!("{} min", secs / 60),
        _ => format!("{} h {} min", secs / 3600, secs % 3600 / 60),
    }
}
