//! Everything between the UI and the outside world: Steam, downloads, Wine, files.
//!
//! The UI sends [`Command`]s and receives [`Event`]s over channels. It never blocks, never
//! touches the network or disk.
mod art;
mod awake;
pub mod cloud;
mod collections;
mod core;
mod images;
mod link;
mod meta;
mod playtime;
mod queue;
mod social;
pub mod store;
mod themes;
pub mod web;
mod wine;

pub use runner::settings::{Build, GameSettings, Hud};
pub use runner::Graphics;
pub use steam::content::{OS_LINUX, OS_MAC, OS_WINDOWS};
pub use web::NewsItem;

use serde::{Deserialize, Serialize};
use std::path::PathBuf;

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("{0}")]
    Steam(#[from] steam::content::Error),
    #[error("sign-in: {0}")]
    Connection(#[from] steam::steam_vent::ConnectionError),
    #[error("network: {0}")]
    Net(#[from] steam::steam_vent::NetworkError),
    #[error("{0}")]
    Depot(#[from] depot::Error),
    #[error("{0}")]
    Runner(#[from] runner::Error),
    #[error("keychain: {0}")]
    Token(#[from] steam::TokenError),
    #[error("{0}")]
    Io(#[from] std::io::Error),
    #[error("{0}")]
    Other(String),
}

/// App-wide switches, kept in prefs.json.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Prefs {
    /// Use SteamGridDB art even when Steam has its own.
    pub prefer_steamgriddb: bool,
    pub show_news: bool,
    /// macOS notification when a game unlocks an achievement.
    pub notifications: bool,
    pub cloud_sync: bool,
    /// Smallest grid tile width in px (the grid fits as many columns as it can).
    pub tile_size: u32,
    /// 0 grid, 1 list, 2 compact.
    pub view_mode: u8,
    /// Colour theme id (see the app's theme list); "system" follows macOS.
    pub theme: String,
    /// Skip transitions (also honoured when macOS Reduce Motion is on).
    pub reduce_motion: bool,
    /// Show Apple's Metal HUD over games unless a game says otherwise.
    pub metal_hud: bool,
    /// Last window frame (x, y, w, h) to restore.
    pub window: Option<[f32; 4]>,
    /// Shown to friends: 1 online, 3 away, 0 invisible.
    pub persona_state: u8,
    /// Whether the first-run setup wizard has been completed.
    pub setup_done: bool,
    /// Preferred global Wine runner id ("crossover", "gptk", "wine", "custom").
    pub default_runner: Option<String>,
    /// Optional path to a custom `wine` / `wine64` binary.
    pub custom_wine: String,
}

/// The user's own organisation of the library, kept locally in shelves.json.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Shelves {
    pub favorites: Vec<u32>,
    pub hidden: Vec<u32>,
    pub collections: Vec<Collection>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Collection {
    pub name: String,
    pub appids: Vec<u32>,
}

impl Default for Prefs {
    fn default() -> Self {
        Self {
            prefer_steamgriddb: false,
            show_news: true,
            notifications: true,
            cloud_sync: true,
            tile_size: 150,
            view_mode: 0,
            theme: "system".into(),
            reduce_motion: false,
            metal_hud: false,
            window: None,
            persona_state: 1,
            setup_done: false,
            default_runner: None,
            custom_wine: String::new(),
        }
    }
}

/// The signed-in user's Steam profile from the Web API. Fields the profile hides stay empty.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Profile {
    pub persona: String,
    pub real_name: String,
    pub country: String,
    pub url: String,
    /// Unix seconds, 0 = unknown (private profile).
    pub created: u32,
    /// 0 offline, 1 online, 2 busy, 3 away, 4 snooze, 5 looking to trade, 6 looking to play.
    pub state: u8,
    pub level: Option<u32>,
    pub xp: Option<u32>,
    pub xp_to_next: Option<u32>,
    pub badges: Option<u32>,
    pub friends: Option<u32>,
    pub recent: Vec<RecentGame>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct RecentGame {
    pub appid: u32,
    pub name: String,
    pub minutes_2weeks: u32,
    pub minutes_total: u32,
}

/// Games the user added from disk get ids with the top bit set; Steam app ids never use it.
pub const LOCAL_BIT: u32 = 0x8000_0000;

/// True for a game added from disk (an .exe or .app), not one from Steam.
pub fn is_local(appid: u32) -> bool {
    appid & LOCAL_BIT != 0
}

/// A Steam friend as the CM reports them.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Friend {
    pub steamid: u64,
    pub name: String,
    /// Same numbers as Profile::state: 0 offline, 1 online, 2 busy, 3 away, 4 snooze, ...
    pub state: u8,
    /// Game they are in (name as Steam reports it), empty if none.
    pub game: String,
    pub appid: u32,
    /// Full-size avatar URL (https), empty if unknown.
    pub avatar: String,
    /// Unix seconds of last logoff, 0 = unknown.
    pub last_online: u32,
}

/// Store and PICS details for the game page.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct AppMeta {
    pub description: String,
    pub developer: String,
    pub publisher: String,
    /// As Steam writes it, e.g. "12 Nov, 2019".
    pub release: String,
    pub genres: Vec<String>,
    pub tags: Vec<String>,
    /// 0 unknown, 1 unsupported, 2 playable, 3 verified (Steam Deck).
    pub deck: u8,
    /// https URLs, full size.
    pub screenshots: Vec<String>,
    pub dlc: Vec<u32>,
    pub metacritic: u32,
    /// Plain text (HTML stripped) minimum Windows requirements.
    pub requirements: String,
    /// Detected DRM / anti-cheat / 3rd-party account notices (Store API + local files).
    pub drm: Vec<String>,
}

/// What the library grid can filter and group on, for every owned app.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct LibMeta {
    pub genres: Vec<String>,
    pub deck: u8,
    /// Unix seconds, 0 = unknown.
    pub released: u32,
}

/// Tools for a game's Wine prefix.
#[derive(Debug, Clone, PartialEq)]
pub enum WineAction {
    /// winetricks-style verbs, e.g. "vcrun2022", "d3dcompiler_47", "dotnet48".
    InstallDeps(Vec<String>),
    Winecfg,
    /// Run another program inside the game's prefix (an installer, a mod tool).
    RunExe(PathBuf),
    OpenLogs,
    OpenPrefix,
    /// Delete and recreate the prefix (saves inside it are lost; the UI confirms first).
    ResetPrefix,
    /// End every process in the prefix (wineserver -k).
    KillAll,
}

/// One SteamGridDB cover offered for a game.
#[derive(Debug, Clone, PartialEq)]
pub struct CoverChoice {
    /// Full-size image URL (https).
    pub url: String,
    /// Small preview URL (https); fetch it with Command::FetchImages.
    pub thumb: String,
    /// Style/author label, e.g. "alternate by Nacho", may be empty.
    pub label: String,
}

/// A theme the user made or imported. Colours are 0xRRGGBB. The theme's id for `Prefs::theme`
/// is `custom:<id>`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CustomTheme {
    /// Letters, digits and dashes only; also the file name (`<support>/themes/<id>.json`).
    pub id: String,
    pub name: String,
    /// Dark base palette (system dark colours) or light.
    pub dark: bool,
    pub bg: u32,
    pub sidebar: u32,
    pub card: u32,
    pub poster: u32,
    pub accent: u32,
    pub text: u32,
}

/// Which API key a command sets.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum KeyKind {
    SteamGridDb,
    WebApi,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Game {
    pub appid: u32,
    pub name: String,
    /// Minutes, as Steam reports.
    pub playtime_min: u32,
    /// Unix seconds, 0 = never.
    pub last_played: u32,
    /// Shared with you through Steam Family Sharing; you do not own it.
    #[serde(default)]
    pub family: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub struct AchievementInfo {
    pub name: String,
    pub display: String,
    pub desc: String,
    pub hidden: bool,
    /// Unix seconds, 0 = locked.
    pub unlocked_at: u32,
    /// Share of all players who have it (0-100), when Steam's global stats are known.
    pub rarity: Option<f32>,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Session {
    SignedOut,
    Connecting,
    /// Steam wants a code. `hint` says where it was sent.
    NeedGuard {
        hint: String,
    },
    SignedIn {
        account: String,
    },
    Failed(String),
}

#[derive(Debug, Clone, PartialEq)]
pub enum InstallState {
    NotInstalled,
    /// Fetching manifests, before bytes flow.
    Preparing,
    Downloading {
        done: u64,
        total: u64,
        bytes_per_sec: u64,
    },
    /// Stopped part way; Install resumes.
    Paused {
        done: u64,
        total: u64,
    },
    Installed {
        size: u64,
    },
    Failed(String),
}

#[derive(Debug, Clone, PartialEq)]
pub enum CloudState {
    Syncing,
    Done { downloaded: usize, uploaded: usize },
    Failed(String),
}

#[derive(Debug, Clone, PartialEq)]
pub enum RunState {
    Starting,
    Running,
    Stopped,
}

#[derive(Debug, Clone, PartialEq)]
pub struct RunnerInfo {
    pub id: String,
    pub name: String,
}

#[derive(Debug, Clone)]
pub enum Event {
    Session(Session),
    Library(Vec<Game>),
    Runners(Vec<RunnerInfo>),
    Install {
        appid: u32,
        state: InstallState,
    },
    Run {
        appid: u32,
        state: RunState,
    },
    /// Cover art is on disk. `portrait` false means the wide fallback image.
    Art {
        appid: u32,
        path: PathBuf,
        portrait: bool,
    },
    Hero {
        appid: u32,
        path: PathBuf,
    },
    Settings {
        appid: u32,
        settings: GameSettings,
    },
    Achievements {
        appid: u32,
        items: Vec<AchievementInfo>,
    },
    Cloud {
        appid: u32,
        state: CloudState,
    },
    /// A game unlocked an achievement just now.
    AchievementUnlocked {
        appid: u32,
        item: AchievementInfo,
    },
    Prefs {
        prefs: Prefs,
        /// Whether each key is stored (the keys themselves never reach the UI).
        sgdb_key: bool,
        web_key: bool,
    },
    News {
        appid: u32,
        items: Vec<NewsItem>,
    },
    /// The whole favourites/hidden/collections state (sent at start and after every change).
    Shelves(Shelves),
    /// OS support per app (bits `steam::content::OS_*`), for platform filters.
    Platforms(std::collections::HashMap<u32, u8>),
    /// Which build is installed for a game (`OS_MAC` or `OS_WINDOWS`). Sent with Installed.
    InstalledBuild {
        appid: u32,
        os: u8,
    },
    /// Friends with their current state; sent in full whenever anything changes.
    Friends(Vec<Friend>),
    /// The Steam connection dropped (false) or is back (true). The session stays signed in.
    Online(bool),
    Meta {
        appid: u32,
        meta: AppMeta,
    },
    LibMeta(std::collections::HashMap<u32, LibMeta>),
    /// Installed games whose build is older than Steam's.
    Updates(Vec<u32>),
    /// Download order: first entry is downloading, the rest wait.
    Queue(Vec<u32>),
    /// Progress or result of a WineAction. `done` true ends it.
    Wine {
        appid: u32,
        msg: String,
        done: bool,
    },
    /// Remote images the engine fetched to disk: (url, local path). The UI never loads URLs itself.
    Images(Vec<(String, PathBuf)>),
    /// SteamGridDB banners for a game (empty list = none found or no key).
    BannerChoices {
        appid: u32,
        items: Vec<CoverChoice>,
    },
    /// SteamGridDB covers for a game (empty list = none found or no key).
    CoverChoices {
        appid: u32,
        items: Vec<CoverChoice>,
    },
    /// Every custom theme on disk (sent at start and after any change).
    Themes(Vec<CustomTheme>),
    /// The signed-in account's profile picture is on disk.
    Avatar(PathBuf),
    /// Profile from the Steam Web API (needs the Web API key). None = no key.
    Profile(Option<Profile>),
    /// All Wine bottles (prefixes) on disk and their sizes.
    Bottles(Vec<BottleInfo>),
    /// Result of removing a Wine bottle.
    BottleRemoved {
        name: String,
        message: String,
    },
    /// Something went wrong that the user should see.
    Notice(String),
}

#[derive(Debug, Clone, PartialEq)]
pub struct BottleInfo {
    /// Folder name under `prefixes/`, e.g. `app204450`.
    pub name: String,
    /// Parsed AppID when `name` is `app<id>`.
    pub appid: Option<u32>,
    /// Disk usage in bytes.
    pub size: u64,
    pub path: PathBuf,
}

#[derive(Debug, Clone)]
pub enum Command {
    SignIn {
        user: String,
        password: String,
    },
    GuardCode(String),
    CancelSignIn,
    SignOut,
    Refresh,
    Install(u32),
    Pause(u32),
    Uninstall(u32),
    Play(u32),
    Stop(u32),
    Hero(u32),
    /// Load a game's achievements from Steam.
    Achievements(u32),
    GetPrefs,
    /// Replace favourites/hidden/collections; the engine saves them and echoes `Event::Shelves`.
    SetShelves(Shelves),
    GetShelves,
    /// Show the install folder in Finder.
    Reveal(u32),
    SetPrefs(Prefs),
    /// Store (or, if empty, remove) an API key. Re-fetches art and avatar.
    SetKey(KeyKind, String),
    News(u32),
    /// Add a program from disk to the library: a Windows .exe/.bat (runs through Wine) or a
    /// macOS .app. Removing it later (Uninstall) never deletes its files.
    AddLocalGame(PathBuf),
    RenameLocal(u32, String),
    GetThemes,
    /// Create or replace a custom theme (validated and saved by the engine).
    SaveTheme(CustomTheme),
    DeleteTheme(String),
    /// Read a theme file chosen by the user and add it.
    ImportTheme(PathBuf),
    /// Write theme `id` to this path as JSON.
    ExportTheme(String, PathBuf),
    /// Sync this game's saves with Steam Cloud right now, both ways. The newer copy of a file
    /// wins; nothing is deleted. Answers with Event::Cloud and a notice.
    SyncCloud(u32),
    /// Download these https image URLs to the cache; answered with Event::Images.
    FetchImages(Vec<String>),
    /// List SteamGridDB covers for a game (needs the SteamGridDB key); answers CoverChoices.
    CoverChoices(u32),
    /// Use this SteamGridDB full-size URL as the game's cover.
    UseCover(u32, String),
    /// Go back to the normal cover.
    ResetCover(u32),
    /// List SteamGridDB wide banners (the image across the top of the game page).
    BannerChoices(u32),
    /// Use this SteamGridDB full-size URL as the game page banner.
    UseBanner(u32, String),
    /// Go back to the normal banner.
    ResetBanner(u32),
    /// Use this image file as the game's cover.
    SetCover(u32, PathBuf),
    Friends,
    /// 0 offline (invisible), 1 online, 3 away, ...
    SetPersonaState(u8),
    Meta(u32),
    CheckUpdates,
    /// Stop and delete a download (paused or running).
    Cancel(u32),
    /// Move a queued download up (negative) or down.
    QueueMove(u32, i32),
    Wine(u32, WineAction),
    /// Load the signed-in user's profile (answers with Event::Profile).
    Profile,
    GetSettings(u32),
    SaveSettings(u32, GameSettings),
    /// Scan Wine bottles under `prefixes/` and report sizes (`Event::Bottles`).
    ListBottles,
    /// Open a Wine bottle folder in Finder.
    OpenBottle(String),
    /// Move a Wine bottle under `prefixes/<name>` to the Trash (`Event::BottleRemoved`).
    RemoveBottle(String),
}

/// Handle for the UI. Cheap to clone.
#[derive(Clone)]
pub struct Engine {
    tx: tokio::sync::mpsc::UnboundedSender<Command>,
}

impl Engine {
    pub fn send(&self, c: Command) {
        let _ = self.tx.send(c);
    }
}

/// Start the engine on its own thread with its own tokio runtime.
pub fn start() -> (Engine, async_channel::Receiver<Event>) {
    let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
    let (ev_tx, ev_rx) = async_channel::unbounded();
    std::thread::Builder::new()
        .name("engine".into())
        .spawn(move || {
            // Downloads are I/O bound; two workers keep up without a thread per core.
            let rt = tokio::runtime::Builder::new_multi_thread()
                .worker_threads(2)
                // Chunks are decrypted and unpacked here (slow LZMA ones are CPU-bound): one thread per
                // core, and a few more for the disk writes that wait on I/O.
                .max_blocking_threads(
                    std::thread::available_parallelism().map_or(8, |n| n.get() + 4),
                )
                .thread_name("engine-io")
                .enable_all()
                .build()
                .expect("tokio runtime");
            rt.block_on(core::run(rx, ev_tx));
        })
        .expect("engine thread");
    (Engine { tx }, ev_rx)
}
