//! The engine's single actor: owns the Steam connection and all running work.
use crate::art;
use crate::awake::Awake;
use crate::cloud;
use crate::link;
use crate::playtime;
use crate::store::{self, Config, InstallRec, Installs, LaunchRec};
use crate::web::{self, Sgdb};
use crate::{
    CloudState, Command, Error, Event, Game, InstallState, KeyKind, Prefs, RunState, RunnerInfo,
    Session,
};
use depot::cdn::Cdn;
use depot::install::{self, Job, Progress};
use depot::{crypto, manifest};
use runner::settings::Build;
use runner::Runner;
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::Ordering::Relaxed;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;
use steam::content::{OS_MAC, OS_WINDOWS};
use steam::steam_vent::auth::{
    AuthConfirmationHandler, DeviceConfirmationHandler, FileGuardDataStore,
    UserProvidedAuthConfirmationHandler,
};
use steam::steam_vent::{Connection, ConnectionTrait, ServerList};
use steam_vent_proto::steammessages_player_steamclient::CPlayer_GetOwnedGames_Request;
use tokio::io::{AsyncReadExt, AsyncWriteExt, DuplexStream};
use tokio::sync::mpsc::UnboundedReceiver;

#[derive(Default)]
struct Shared {
    conn: Option<Connection>,
    account: String,
    installs: Installs,
    /// Downloads in flight.
    progress: HashMap<u32, Arc<Progress>>,
    running: HashMap<u32, Arc<Mutex<runner::Game>>>,
    /// Write end of the pipe that feeds Steam Guard codes to the sign-in task.
    guard: Option<DuplexStream>,
    signin: Option<tokio::task::JoinHandle<()>>,
}

struct Core {
    sh: Mutex<Shared>,
    ev: async_channel::Sender<Event>,
    support: PathBuf,
    cfg: Config,
    runners: Mutex<Vec<Arc<dyn Runner>>>,
    http: reqwest::Client,
    /// Keeps the Mac awake while downloads run.
    awake: Arc<Awake>,
    /// Last Install state sent per game, to skip identical repeats.
    last_install: Arc<Mutex<HashMap<u32, InstallState>>>,
    prefs: Mutex<Prefs>,
    /// API keys from Keychain: SteamGridDB, Steam Web API.
    sgdb_key: Mutex<Option<String>>,
    web_key: Mutex<Option<String>>,
    /// Localhost link the Windows-side bridge uses for stats and achievements.
    link_port: u16,
    link_token: u64,
    stats_crc: Mutex<HashMap<u32, u32>>,
    /// Last known stats per game, to tell which achievements a store newly unlocked.
    snaps: Mutex<HashMap<u32, steam::stats::Snapshot>>,
    /// Download order (one runs at a time) and updates in progress; see queue.rs.
    queue: Mutex<crate::queue::Queue>,
    /// Public branch build id per installed Steam game, from the last update check.
    latest: Mutex<HashMap<u32, u64>>,
    /// Online status, friends, now playing, reconnects; see social.rs.
    social: Arc<crate::social::Social>,
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

pub async fn run(mut rx: UnboundedReceiver<Command>, ev: async_channel::Sender<Event>) {
    let support = store::support();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.ok();
    let link_port = listener
        .as_ref()
        .and_then(|l| l.local_addr().ok())
        .map_or(0, |a| a.port());
    let prefs: Prefs = std::fs::read(support.join("prefs.json"))
        .ok()
        .and_then(|b| serde_json::from_slice(&b).ok())
        .unwrap_or_default();
    let custom = (!prefs.custom_wine.trim().is_empty())
        .then(|| std::path::Path::new(prefs.custom_wine.trim()));
    let core = Arc::new(Core {
        social: crate::social::Social::new(ev.clone()),
        link_port,
        link_token: link::random_token(),
        stats_crc: Mutex::new(HashMap::new()),
        snaps: Mutex::new(HashMap::new()),
        queue: Mutex::new(crate::queue::Queue::load(&support)),
        latest: Mutex::new(HashMap::new()),
        cfg: store::load_config(&support),
        runners: Mutex::new(
            runner::detect::detect_with_custom(custom)
                .into_iter()
                .map(Arc::from)
                .collect(),
        ),
        sh: Mutex::new(Shared {
            installs: store::load_installs(&support),
            ..Default::default()
        }),
        support,
        ev,
        http: reqwest::Client::builder()
            .timeout(Duration::from_secs(30))
            .build()
            .unwrap_or_default(),
        awake: Awake::new(),
        last_install: Arc::default(),
        prefs: Mutex::new(prefs),
        sgdb_key: Mutex::new(steam::load_secret(web::SGDB_KEY).ok().flatten()),
        web_key: Mutex::new(steam::load_secret(web::WEB_KEY).ok().flatten()),
    });
    if let Some(l) = listener {
        tokio::spawn(core.clone().serve_link(l));
    }
    // After a dropped connection comes back, everything uses the new one.
    let weak = Arc::downgrade(&core);
    core.social.set_on_reconnect(move |conn| {
        if let Some(c) = weak.upgrade() {
            lock(&c.sh).conn = Some(conn);
        }
    });
    let weak = Arc::downgrade(&core);
    crate::collections::init(core.support.clone(), core.ev.clone(), move || {
        weak.upgrade().and_then(|c| lock(&c.sh).conn.clone())
    });
    core.clone().startup();
    while let Some(cmd) = rx.recv().await {
        core.clone().handle(cmd);
    }
}

impl Core {
    fn emit(&self, e: Event) {
        let _ = self.ev.try_send(e);
    }
    fn notice(&self, e: impl std::fmt::Display) {
        self.emit(Event::Notice(e.to_string()));
    }
    fn conn(&self) -> Result<Connection, Error> {
        lock(&self.sh)
            .conn
            .clone()
            .ok_or_else(|| Error::Other("Sign in first.".into()))
    }
    fn install_state(&self, appid: u32, state: InstallState) {
        emit_install(&self.ev, &self.last_install, appid, state);
    }

    /// Run a fallible task in the background; failures become notices.
    fn spawn<F>(self: &Arc<Self>, f: impl FnOnce(Arc<Self>) -> F)
    where
        F: std::future::Future<Output = Result<(), Error>> + Send + 'static,
    {
        let fut = f(self.clone());
        let me = self.clone();
        tokio::spawn(async move {
            if let Err(e) = fut.await {
                me.notice(e);
            }
        });
    }

    fn emit_runners(&self) {
        let list = lock(&self.runners)
            .iter()
            .map(|r| RunnerInfo {
                id: r.id().into(),
                name: r.name().into(),
            })
            .collect();
        self.emit(Event::Runners(list));
    }

    fn refresh_runners(&self, custom_wine: &str) {
        let custom =
            (!custom_wine.trim().is_empty()).then(|| std::path::Path::new(custom_wine.trim()));
        let new_list: Vec<Arc<dyn Runner>> = runner::detect::detect_with_custom(custom)
            .into_iter()
            .map(Arc::from)
            .collect();
        *lock(&self.runners) = new_list;
        self.emit_runners();
    }

    fn pick_runner(&self, preferred: Option<&str>) -> Option<Arc<dyn Runner>> {
        let runners = lock(&self.runners);
        let fallback = lock(&self.prefs).default_runner.clone();
        preferred
            .and_then(|id| runners.iter().find(|r| r.id() == id))
            .or_else(|| {
                fallback
                    .as_deref()
                    .and_then(|id| runners.iter().find(|r| r.id() == id))
            })
            .or_else(|| runners.first())
            .cloned()
    }

    fn startup(self: Arc<Self>) {
        self.emit_runners();
        for (&appid, rec) in &lock(&self.sh).installs {
            let state = if rec.complete {
                InstallState::Installed { size: rec.size }
            } else {
                InstallState::Paused {
                    done: 0,
                    total: rec.size,
                }
            };
            self.install_state(appid, state);
            self.emit(Event::InstalledBuild { appid, os: rec.os });
        }
        self.emit(Event::Shelves(store::load_shelves(&self.support)));
        let games = store::load_library(&self.support);
        if !games.is_empty()
            || lock(&self.sh)
                .installs
                .keys()
                .any(|&id| crate::is_local(id))
        {
            self.load_art(games.iter().map(|g| g.appid).collect());
            self.load_local_art(None);
            self.emit(Event::Library(self.with_local(games)));
            if let Some(m) = std::fs::read(self.support.join("platforms.json"))
                .ok()
                .and_then(|b| serde_json::from_slice(&b).ok())
            {
                self.emit(Event::Platforms(m));
            }
            if let Some(m) = crate::meta::cached_lib_meta(&self.support) {
                self.emit(Event::LibMeta(m));
            }
        }
        self.emit_queue();
        tokio::spawn(self.clone().update_timer());
        self.spawn(|c| async move { c.auto_login().await });
    }

    fn handle(self: Arc<Self>, cmd: Command) {
        match cmd {
            Command::SignIn { user, password } => {
                let me = self.clone();
                let h = tokio::spawn(async move { me.sign_in(user, password).await });
                lock(&self.sh).signin = Some(h);
            }
            Command::GuardCode(code) => self.spawn(|c| async move {
                let w = lock(&c.sh).guard.take();
                if let Some(mut w) = w {
                    w.write_all(format!("{}\n", code.trim()).as_bytes()).await?;
                    // keep the pipe open until sign-in ends
                    lock(&c.sh).guard = Some(w);
                }
                Ok(())
            }),
            Command::CancelSignIn => {
                let mut sh = lock(&self.sh);
                if let Some(h) = sh.signin.take() {
                    h.abort();
                }
                sh.guard = None;
                drop(sh);
                self.emit(Event::Session(Session::SignedOut));
            }
            Command::SignOut => self.spawn(|c| async move {
                // Sign out even when the Keychain will not let go of the saved login, but say so.
                if let Ok(Err(e)) = tokio::task::spawn_blocking(steam::clear_token).await {
                    c.notice(format!(
                        "Signed out, but the saved sign-in could not be removed from the Keychain ({e})."
                    ));
                }
                c.social.detach();
                lock(&c.sh).conn = None;
                let _ = std::fs::remove_file(c.support.join("library.json"));
                c.emit(Event::Library(Vec::new()));
                c.emit(Event::Session(Session::SignedOut));
                Ok(())
            }),
            Command::Refresh => self.spawn(|c| async move { c.refresh().await }),
            Command::Install(id) if crate::is_local(id) => {}
            Command::Install(id) => self.request_download(id),
            Command::CheckUpdates => self.spawn(|c| async move {
                let conn = c.conn()?;
                c.check_updates(&conn).await;
                Ok(())
            }),
            Command::Cancel(id) if crate::is_local(id) => {}
            Command::Cancel(id) => self.spawn(|c| async move { c.cancel_download(id).await }),
            Command::QueueMove(id, delta) => self.spawn(|c| async move {
                let changed = lock(&c.queue).move_by(id, delta);
                if changed {
                    c.save_queue();
                }
                Ok(())
            }),
            // TODO(agents): each arm below is filled in by its owner.
            Command::GetThemes => self.emit_themes(),
            Command::SaveTheme(t) => self.spawn(|c| async move {
                crate::themes::save(&c.support, t)?;
                c.emit_themes();
                Ok(())
            }),
            Command::DeleteTheme(id) => self.spawn(|c| async move {
                crate::themes::delete(&c.support, &id)?;
                let p = {
                    let mut p = lock(&c.prefs);
                    if p.theme == format!("custom:{id}") {
                        p.theme = "system".into();
                        Some(p.clone())
                    } else {
                        None
                    }
                };
                if let Some(p) = p {
                    let b =
                        serde_json::to_vec_pretty(&p).map_err(|e| Error::Other(e.to_string()))?;
                    store::write_atomic(&c.support.join("prefs.json"), &b)?;
                    c.emit_prefs();
                }
                c.emit_themes();
                Ok(())
            }),
            Command::ImportTheme(path) => self.spawn(|c| async move {
                crate::themes::import(&c.support, &path)?;
                c.emit_themes();
                Ok(())
            }),
            Command::ExportTheme(id, path) => {
                self.spawn(|c| async move { crate::themes::export(&c.support, &id, &path) })
            }
            Command::SyncCloud(id) => self.spawn(|c| async move { c.sync_cloud_now(id).await }),
            Command::RenameLocal(id, name) => self.spawn(|c| async move {
                {
                    let mut sh = lock(&c.sh);
                    store::rename_local(&mut sh.installs, id, &name)?;
                    store::save_installs(&c.support, &sh.installs)?;
                }
                let games = store::load_library(&c.support);
                c.emit(Event::Library(c.with_local(games)));
                // The old name's SteamGridDB pick may be the wrong game: search again.
                if lock(&c.sgdb_key).is_some() {
                    let _ = tokio::task::spawn_blocking(move || art::forget_auto(id)).await;
                    c.load_local_art(Some(id));
                }
                Ok(())
            }),
            Command::SetCover(id, path) => self.spawn(|c| async move {
                let thumb =
                    tokio::task::spawn_blocking(move || art::set_cover(&art::dir(), id, &path))
                        .await
                        .map_err(|e| Error::Other(e.to_string()))??;
                c.emit(Event::Art {
                    appid: id,
                    path: thumb,
                    portrait: true,
                });
                Ok(())
            }),
            Command::Friends => self.social.refresh(),
            Command::SetPersonaState(s) => {
                self.social.set_persona(s);
                let mut p = lock(&self.prefs).clone();
                p.persona_state = s;
                self.clone().handle(Command::SetPrefs(p));
            }
            Command::Wine(appid, action) => {
                let ctx = {
                    let sh = lock(&self.sh);
                    crate::wine::Ctx {
                        appid,
                        os: sh.installs.get(&appid).map(|r| r.os),
                        running: sh.running.contains_key(&appid),
                        runners: lock(&self.runners).clone(),
                        ev: self.ev.clone(),
                    }
                };
                tokio::spawn(crate::wine::run(ctx, action));
            }
            Command::ListBottles => self.spawn(|c| async move {
                let root = runner::prefix_dir("");
                let list =
                    tokio::task::spawn_blocking(move || crate::wine::list_bottles_in(&root))
                        .await
                        .unwrap_or_default();
                c.emit(Event::Bottles(list));
                Ok(())
            }),
            Command::OpenBottle(name) => self.spawn(|c| async move {
                if let Err(e) = crate::wine::open_bottle(&name).await {
                    c.notice(e.to_string());
                }
                Ok(())
            }),
            Command::RemoveBottle(name) => self.spawn(|c| async move {
                let appid = name.strip_prefix("app").and_then(|s| s.parse::<u32>().ok());
                let running = appid.is_some_and(|id| lock(&c.sh).running.contains_key(&id));
                let runners = lock(&c.runners).clone();
                let n = name.clone();
                let res = tokio::task::spawn_blocking(move || {
                    crate::wine::remove_bottle(&n, &runners, running)
                })
                .await
                .map_err(|e| crate::Error::Other(e.to_string()))?;
                let message = match res {
                    Ok(m) => m,
                    Err(e) => e.to_string(),
                };
                c.emit(Event::BottleRemoved { name, message });
                let root = runner::prefix_dir("");
                let list =
                    tokio::task::spawn_blocking(move || crate::wine::list_bottles_in(&root))
                        .await
                        .unwrap_or_default();
                c.emit(Event::Bottles(list));
                Ok(())
            }),
            Command::AddLocalGame(path) => self.spawn(|c| async move { c.add_local(path).await }),
            // Steam-only lookups mean nothing for a game added from disk.
            Command::Hero(id) | Command::Achievements(id) | Command::News(id)
                if crate::is_local(id) => {}
            // Running: stop it (its task then starts the next). Waiting: leave the queue.
            Command::Pause(id) => {
                if let Some(p) = lock(&self.sh).progress.get(&id) {
                    p.cancel.store(true, Relaxed);
                }
                let left = lock(&self.queue).remove_waiting(id);
                if left {
                    self.save_queue();
                }
            }
            Command::Uninstall(id) => self.spawn(|c| async move { c.uninstall(id).await }),
            Command::Play(id) => self.spawn(|c| async move { c.play(id).await }),
            Command::Stop(id) => self.spawn(|c| async move {
                let game = lock(&c.sh).running.get(&id).cloned();
                if let Some(g) = game {
                    tokio::task::spawn_blocking(move || lock(&g).stop())
                        .await
                        .map_err(|e| Error::Other(e.to_string()))??;
                }
                Ok(())
            }),
            Command::Hero(id) => self.spawn(|c| async move { c.hero(id).await }),
            Command::FetchImages(urls) => {
                crate::images::fetch(self.http.clone(), self.ev.clone(), urls)
            }
            Command::CoverChoices(id) => self.spawn(|c| async move { c.cover_choices(id).await }),
            Command::UseCover(id, url) => self.spawn(|c| async move {
                let src = crate::images::download(&c.http, &url).await?;
                let thumb =
                    tokio::task::spawn_blocking(move || art::set_cover(&art::dir(), id, &src))
                        .await
                        .map_err(|e| Error::Other(e.to_string()))??;
                c.emit(Event::Art {
                    appid: id,
                    path: thumb,
                    portrait: true,
                });
                Ok(())
            }),
            Command::ResetCover(id) => self.spawn(|c| async move {
                let _ =
                    tokio::task::spawn_blocking(move || art::reset_cover(&art::dir(), id)).await;
                if crate::is_local(id) {
                    c.load_local_art(Some(id));
                } else {
                    c.load_art(vec![id]);
                }
                Ok(())
            }),
            Command::BannerChoices(id) => self.spawn(|c| async move { c.banner_choices(id).await }),
            Command::UseBanner(id, url) => self.spawn(|c| async move {
                let src =
                    crate::images::download_to(&c.http, &url, crate::images::BANNER_WIDTH).await?;
                let ext = src.extension().and_then(|e| e.to_str()).unwrap_or("jpg");
                let dest = art::dir().join(format!("{id}.custom-hero.{ext}"));
                // Only one custom banner at a time, whatever type the last one was.
                for old in ["jpg", "png"] {
                    let _ =
                        tokio::fs::remove_file(art::dir().join(format!("{id}.custom-hero.{old}")))
                            .await;
                }
                let to = dest.clone();
                tokio::task::spawn_blocking(move || -> Result<(), Error> {
                    if let Some(d) = to.parent() {
                        std::fs::create_dir_all(d)?;
                    }
                    // The download may be a PNG: keep it as a file the UI can load either way.
                    std::fs::copy(&src, &to)?;
                    Ok(())
                })
                .await
                .map_err(|e| Error::Other(e.to_string()))??;
                c.emit(Event::Hero {
                    appid: id,
                    path: dest,
                });
                Ok(())
            }),
            Command::ResetBanner(id) => self.spawn(|c| async move {
                for ext in ["jpg", "png"] {
                    let _ =
                        tokio::fs::remove_file(art::dir().join(format!("{id}.custom-hero.{ext}")))
                            .await;
                }
                c.hero(id).await
            }),
            Command::Meta(id) if crate::is_local(id) => {}
            Command::Meta(id) => self.spawn(|c| async move {
                let conn = c.conn().ok();
                let mut meta = crate::meta::app_meta(&c.http, conn.as_ref(), id).await;
                let dir = lock(&c.sh)
                    .installs
                    .get(&id)
                    .filter(|r| r.complete)
                    .map(|r| r.dir.clone());
                if let Some(dir) = dir {
                    let local = tokio::task::spawn_blocking(move || crate::meta::detect_local_drm(&dir))
                        .await
                        .unwrap_or_default();
                    crate::meta::merge_drm(&mut meta.drm, local);
                }
                c.emit(Event::Meta { appid: id, meta });
                Ok(())
            }),
            Command::Achievements(id) => self.spawn(|c| async move {
                // The page can open from the cached library before sign-in finishes; the UI asks again.
                let Ok(conn) = c.conn() else { return Ok(()) };
                let (snap, global) = tokio::join!(
                    steam::stats::get(&conn, id),
                    web::global_percents(&c.http, id)
                );
                let items = snap?
                    .achievements
                    .into_iter()
                    .map(|a| crate::AchievementInfo {
                        rarity: global.get(&a.name).copied(),
                        name: a.name,
                        display: a.display,
                        desc: a.desc,
                        hidden: a.hidden,
                        unlocked_at: a.unlock_time,
                    })
                    .collect();
                c.emit(Event::Achievements { appid: id, items });
                Ok(())
            }),
            Command::GetPrefs => {
                self.emit_prefs();
                self.emit_themes();
            }
            Command::GetShelves => {
                let sh = store::load_shelves(&self.support);
                self.emit(Event::Shelves(sh));
            }
            Command::SetShelves(sh) => self.spawn(|c| async move {
                let sh = store::clean_shelves(sh);
                let (dir, saved) = (c.support.clone(), sh.clone());
                tokio::task::spawn_blocking(move || store::save_shelves(&dir, &saved))
                    .await
                    .map_err(|e| Error::Other(e.to_string()))??;
                c.emit(Event::Shelves(sh));
                crate::collections::sync_soon(Duration::from_secs(2));
                Ok(())
            }),
            Command::Reveal(id) => self.spawn(|c| async move {
                let dir = lock(&c.sh)
                    .installs
                    .get(&id)
                    .filter(|r| r.complete || r.dir.exists())
                    .map(|r| r.dir.clone());
                let Some(dir) = dir else {
                    c.notice("This game is not installed.");
                    return Ok(());
                };
                let ok = tokio::task::spawn_blocking(move || {
                    std::process::Command::new("open")
                        .arg(dir)
                        .status()
                        .is_ok_and(|s| s.success())
                })
                .await
                .unwrap_or(false);
                if !ok {
                    c.notice("Could not open the install folder.");
                }
                Ok(())
            }),
            Command::SetPrefs(p) => self.spawn(|c| async move {
                let b = serde_json::to_vec_pretty(&p).map_err(|e| Error::Other(e.to_string()))?;
                store::write_atomic(&c.support.join("prefs.json"), &b)?;
                let (art_changed, wine_changed) = {
                    let prev = lock(&c.prefs);
                    (
                        prev.prefer_steamgriddb != p.prefer_steamgriddb,
                        prev.custom_wine != p.custom_wine,
                    )
                };
                let custom = p.custom_wine.clone();
                *lock(&c.prefs) = p;
                c.emit_prefs();
                if wine_changed {
                    c.refresh_runners(&custom);
                }
                if art_changed {
                    c.refetch_all_art();
                }
                Ok(())
            }),
            Command::SetKey(kind, value) => self.spawn(|c| async move {
                let value = value.trim().to_string();
                let (name, slot) = match kind {
                    KeyKind::SteamGridDb => (web::SGDB_KEY, &c.sgdb_key),
                    KeyKind::WebApi => (web::WEB_KEY, &c.web_key),
                };
                steam::save_secret(name, &value)?;
                *lock(slot) = (!value.is_empty()).then_some(value);
                c.emit_prefs();
                match kind {
                    KeyKind::SteamGridDb => {
                        if !lock(&c.sgdb_key).is_none() {
                            // A new key deserves a fresh try for games it failed on before.
                            let _ = tokio::task::spawn_blocking(art::clear_none_markers).await;
                        }
                        c.refetch_all_art();
                    }
                    KeyKind::WebApi => c.fetch_profile().await,
                }
                Ok(())
            }),
            Command::Profile => self.spawn(|c| async move {
                c.fetch_profile().await;
                Ok(())
            }),
            Command::News(id) => self.spawn(|c| async move {
                if !lock(&c.prefs).show_news {
                    return Ok(());
                }
                let key = lock(&c.web_key).clone();
                let items = web::news(&c.http, key.as_deref(), id).await;
                c.emit(Event::News { appid: id, items });
                Ok(())
            }),
            Command::GetSettings(id) => self.spawn(|c| async move {
                let settings = runner::settings::load(&runner::settings::settings_path(id))?;
                c.emit(Event::Settings {
                    appid: id,
                    settings,
                });
                Ok(())
            }),
            Command::SaveSettings(id, s) => self.spawn(|c| async move {
                runner::settings::save(&runner::settings::settings_path(id), &s)?;
                c.emit(Event::Settings {
                    appid: id,
                    settings: s,
                });
                Ok(())
            }),
        }
    }

    // ---- sign in -------------------------------------------------------------------------

    async fn auto_login(&self) -> Result<(), Error> {
        // The Keychain can pop up an access prompt that blocks until answered: keep it off the
        // async threads. If it refuses (declined prompt), show the sign-in screen: staying on
        // "Connecting" would leave the user with no way in.
        let mut load = tokio::task::spawn_blocking(steam::load_token);
        let saved = tokio::select! {
            done = &mut load => done,
            // A macOS access prompt can hide behind other windows: tell the user it exists.
            () = tokio::time::sleep(Duration::from_secs(3)) => {
                self.notice(
                    "macOS may be asking for permission to use the Keychain. Look for its dialog and choose \"Always Allow\".",
                );
                load.await
            }
        }
        .map_err(|e| Error::Other(e.to_string()))?;
        let (account, token) = match saved {
            Ok(Some(login)) => login,
            Ok(None) => {
                self.emit(Event::Session(Session::SignedOut));
                return Ok(());
            }
            Err(e) => {
                tracing::warn!(error = %e, "saved sign-in unreadable");
                self.notice(
                    "macOS did not let Icarus read your saved sign-in from the Keychain. Sign in again, and choose \"Always Allow\" if macOS asks.",
                );
                self.emit(Event::Session(Session::SignedOut));
                return Ok(());
            }
        };
        self.emit(Event::Session(Session::Connecting));
        let servers = ServerList::discover().await;
        let conn = match servers {
            Ok(s) => Connection::access(&s, &account, &token).await,
            Err(e) => {
                self.emit(Event::Session(Session::Failed(e.to_string())));
                return Ok(());
            }
        };
        match conn {
            Ok(c) => self.signed_in(c, account).await,
            Err(e) => {
                tracing::warn!(error = %e, "saved token rejected");
                self.emit(Event::Session(Session::SignedOut));
                Ok(())
            }
        }
    }

    async fn sign_in(self: Arc<Self>, user: String, password: String) {
        self.emit(Event::Session(Session::Connecting));
        match self.sign_in_inner(&user, &password).await {
            Ok(()) => {}
            Err(e) => {
                tracing::warn!(error = %e, "sign-in failed");
                self.emit(Event::Session(Session::Failed(friendly_login_error(&e))))
            }
        }
    }

    async fn sign_in_inner(&self, user: &str, password: &str) -> Result<(), Error> {
        // Steam's console handler reads a line and writes its prompt: give it pipes we control.
        let (code_in, handler_in) = tokio::io::duplex(256);
        let (handler_out, mut prompt_out) = tokio::io::duplex(1024);
        lock(&self.sh).guard = Some(code_in);
        let ev = self.ev.clone();
        tokio::spawn(async move {
            let mut buf = [0u8; 512];
            if let Ok(n) = prompt_out.read(&mut buf).await {
                if n > 0 {
                    let text = String::from_utf8_lossy(&buf[..n]).to_string();
                    let hint = text
                        .split_once(": ")
                        .map(|x| x.1.trim().to_string())
                        .unwrap_or_default();
                    let _ = ev.try_send(Event::Session(Session::NeedGuard { hint }));
                }
            }
        });
        let handler = UserProvidedAuthConfirmationHandler::new(handler_in, handler_out)
            .or(DeviceConfirmationHandler);
        let servers = ServerList::discover()
            .await
            .map_err(|e| Error::Other(e.to_string()))?;
        let conn = Connection::login(
            &servers,
            user,
            password,
            FileGuardDataStore::user_cache(),
            handler,
        )
        .await?;
        lock(&self.sh).guard = None;
        // After a password login this is the long-lived refresh token.
        if let Some(t) = conn.access_token() {
            let (account, token) = (user.to_string(), t.to_string());
            let saved = tokio::task::spawn_blocking(move || steam::save_token(&account, &token))
                .await
                .map_err(|e| Error::Other(e.to_string()))?;
            if let Err(e) = saved {
                self.notice(format!(
                    "Could not save your sign-in ({e}). You will sign in again next time."
                ));
            }
        }
        self.signed_in(conn, user.to_string()).await
    }

    async fn signed_in(&self, conn: Connection, account: String) -> Result<(), Error> {
        // First, so the friends list Steam sends right after logon is caught.
        let persona = lock(&self.prefs).persona_state;
        self.social.attach(conn.clone(), persona);
        {
            let mut sh = lock(&self.sh);
            sh.conn = Some(conn);
            sh.account = account.clone();
        }
        self.emit(Event::Session(Session::SignedIn { account }));
        crate::collections::sync_soon(Duration::ZERO);
        self.emit_prefs();
        self.fetch_profile().await;
        self.refresh().await
    }

    fn emit_themes(&self) {
        self.emit(Event::Themes(crate::themes::load_all(&self.support)));
    }

    fn emit_prefs(&self) {
        self.emit(Event::Prefs {
            prefs: lock(&self.prefs).clone(),
            sgdb_key: lock(&self.sgdb_key).is_some(),
            web_key: lock(&self.web_key).is_some(),
        });
    }

    /// Profile and avatar from the Web API. Without a key the UI gets Profile(None).
    async fn fetch_profile(&self) {
        let Some(key) = lock(&self.web_key).clone() else {
            return self.emit(Event::Profile(None));
        };
        let Ok(conn) = self.conn() else { return };
        let Some((profile, avatar)) =
            web::profile(&self.http, &key, conn.steam_id().steam64()).await
        else {
            return self
                .notice("Steam Web API: could not load your profile. Check the key in Settings.");
        };
        self.emit(Event::Profile(Some(profile)));
        let Some(url) = avatar else { return };
        let path = store::cache().join("avatar.jpg");
        if let Some(b) = art::get_image(&self.http, &url).await {
            if tokio::fs::create_dir_all(store::cache()).await.is_ok()
                && tokio::fs::write(&path, b).await.is_ok()
            {
                self.emit(Event::Avatar(path));
            }
        }
    }

    // ---- library and art -----------------------------------------------------------------

    async fn refresh(&self) -> Result<(), Error> {
        let conn = self.conn()?;
        let req = CPlayer_GetOwnedGames_Request {
            steamid: Some(conn.steam_id().into()),
            include_appinfo: Some(true),
            include_played_free_games: Some(true),
            ..Default::default()
        };
        let r = conn.service_method(req).await?;
        let mut games: Vec<Game> = r
            .games
            .iter()
            .map(|g| Game {
                appid: g.appid() as u32,
                name: g.name().to_string(),
                playtime_min: g.playtime_forever() as u32,
                last_played: g.rtime_last_played(),
                family: false,
            })
            .collect();
        // Family Sharing is optional: a failure here must not hide the games you own.
        match steam::family::shared_apps(&conn).await {
            Ok(shared) => {
                let own: std::collections::HashSet<u32> = games.iter().map(|g| g.appid).collect();
                games.extend(
                    shared
                        .into_iter()
                        .filter(|s| !own.contains(&s.appid))
                        .map(|s| Game {
                            appid: s.appid,
                            name: s.name,
                            playtime_min: s.playtime_min,
                            last_played: s.last_played,
                            family: true,
                        }),
                );
            }
            Err(e) => tracing::warn!(error = %e, "family library unavailable"),
        }
        games.sort_by_key(|g| g.name.to_lowercase());
        store::save_library(&self.support, &games)?;
        let ids: Vec<u32> = games.iter().map(|g| g.appid).collect();
        self.emit(Event::Library(self.with_local(games)));
        self.load_art(ids.clone());
        self.load_platforms(&conn, &ids).await;
        self.check_updates(&conn).await;
        let libmeta = crate::meta::lib_meta(&conn, &self.support, &ids).await;
        self.emit(Event::LibMeta(libmeta));
        Ok(())
    }

    /// OS support per game: cached in platforms.json, only unknown apps are asked of Steam.
    async fn load_platforms(&self, conn: &Connection, ids: &[u32]) {
        let file = self.support.join("platforms.json");
        let mut map: HashMap<u32, u8> = std::fs::read(&file)
            .ok()
            .and_then(|b| serde_json::from_slice(&b).ok())
            .unwrap_or_default();
        let missing: Vec<u32> = ids
            .iter()
            .copied()
            .filter(|i| !map.contains_key(i))
            .collect();
        if !missing.is_empty() {
            map.extend(steam::content::platforms(conn, &missing).await);
            if let Ok(b) = serde_json::to_vec(&map) {
                let _ = store::write_atomic(&file, &b);
            }
        }
        self.emit(Event::Platforms(map));
    }

    fn load_art(&self, ids: Vec<u32>) {
        let key = lock(&self.sgdb_key).clone();
        let prefer = lock(&self.prefs).prefer_steamgriddb;
        let conn = self.conn().ok();
        art::load_with(
            self.http.clone(),
            self.ev.clone(),
            ids,
            key,
            prefer,
            6,
            conn,
        );
    }

    async fn cover_choices(&self, appid: u32) -> Result<(), Error> {
        let Some(key) = lock(&self.sgdb_key).clone() else {
            self.emit(Event::CoverChoices {
                appid,
                items: Vec::new(),
            });
            self.notice("Add your SteamGridDB key in Settings to pick covers");
            return Ok(());
        };
        let name = crate::is_local(appid)
            .then(|| lock(&self.sh).installs.get(&appid).map(|r| r.name.clone()))
            .flatten();
        // A game added from disk is looked up by name; with no record there is nothing to ask.
        if crate::is_local(appid) && name.is_none() {
            self.emit(Event::CoverChoices {
                appid,
                items: Vec::new(),
            });
            return Ok(());
        }
        let Some(items) = web::sgdb_choices(&self.http, &key, appid, name.as_deref()).await else {
            // Offline, a revoked key or SteamGridDB down: say so instead of "no covers".
            self.emit(Event::CoverChoices {
                appid,
                items: Vec::new(),
            });
            self.notice(
                "Could not reach SteamGridDB. Check your connection and your key in Settings.",
            );
            return Ok(());
        };
        crate::images::fetch(
            self.http.clone(),
            self.ev.clone(),
            items.iter().map(|c| c.thumb.clone()).collect(),
        );
        self.emit(Event::CoverChoices { appid, items });
        Ok(())
    }

    async fn banner_choices(&self, appid: u32) -> Result<(), Error> {
        let Some(key) = lock(&self.sgdb_key).clone() else {
            self.emit(Event::BannerChoices {
                appid,
                items: Vec::new(),
            });
            self.notice("Add your SteamGridDB key in Settings to pick banners");
            return Ok(());
        };
        let name = crate::is_local(appid)
            .then(|| lock(&self.sh).installs.get(&appid).map(|r| r.name.clone()))
            .flatten();
        // A game added from disk is looked up by name; with no record there is nothing to ask.
        if crate::is_local(appid) && name.is_none() {
            self.emit(Event::BannerChoices {
                appid,
                items: Vec::new(),
            });
            return Ok(());
        }
        let Some(items) = web::sgdb_banner_choices(&self.http, &key, appid, name.as_deref()).await
        else {
            // Offline, a revoked key or SteamGridDB down: say so instead of "no covers".
            self.emit(Event::BannerChoices {
                appid,
                items: Vec::new(),
            });
            self.notice(
                "Could not reach SteamGridDB. Check your connection and your key in Settings.",
            );
            return Ok(());
        };
        crate::images::fetch(
            self.http.clone(),
            self.ev.clone(),
            items.iter().map(|c| c.thumb.clone()).collect(),
        );
        self.emit(Event::BannerChoices { appid, items });
        Ok(())
    }

    /// Keys or the art preference changed: look at every cover again (cached files are reused).
    fn refetch_all_art(&self) {
        let ids = store::load_library(&self.support)
            .iter()
            .map(|g| g.appid)
            .collect();
        self.load_art(ids);
        self.load_local_art(None);
    }

    async fn hero(&self, appid: u32) -> Result<(), Error> {
        let dir = store::cache().join("art");
        tokio::fs::create_dir_all(&dir).await?;
        // A banner the user picked beats everything else.
        for ext in ["jpg", "png"] {
            let custom = dir.join(format!("{appid}.custom-hero.{ext}"));
            if custom.exists() {
                self.emit(Event::Hero {
                    appid,
                    path: custom,
                });
                return Ok(());
            }
        }
        let (key, prefer) = (
            lock(&self.sgdb_key).clone(),
            lock(&self.prefs).prefer_steamgriddb,
        );
        let sgdb = dir.join(format!("{appid}.sgdb-hero.jpg"));
        let steam_path = dir.join(format!("{appid}.hero.jpg"));
        if let Some(k) = key.as_deref() {
            // Preferred: SteamGridDB first. Otherwise only when Steam has no hero.
            if !sgdb.exists() && (prefer || !steam_path.exists()) {
                if let Some(b) = web::sgdb_image(&self.http, k, appid, Sgdb::Hero).await {
                    tokio::fs::write(&sgdb, b).await?;
                }
            }
        }
        let path = if sgdb.exists() && (prefer || !steam_path.exists()) {
            sgdb
        } else {
            if !steam_path.exists() {
                let Some(b) = art::steam_hero(&self.http, appid).await else {
                    return Ok(());
                };
                tokio::fs::write(&steam_path, b).await?;
            }
            steam_path
        };
        self.emit(Event::Hero { appid, path });
        Ok(())
    }

    // ---- download queue and updates (see queue.rs) ----------------------------------------

    /// Install or update: queue it, and start it if nothing else is downloading.
    fn request_download(self: &Arc<Self>, appid: u32) {
        if lock(&self.sh).progress.contains_key(&appid) {
            return; // already running
        }
        let start = lock(&self.queue).request(appid);
        self.save_queue();
        match start {
            Some(id) => self.start_queue(id),
            None => self.show_waiting(appid),
        }
    }

    /// Run `appid`, then the rest of the queue in order, one at a time.
    fn start_queue(self: &Arc<Self>, appid: u32) {
        let me = self.clone();
        tokio::spawn(async move {
            let mut next = Some(appid);
            while let Some(id) = next {
                if me.conn().is_err() {
                    lock(&me.queue).halt();
                    me.notice("Sign in to download.");
                    break;
                }
                if let Err(e) = me.install_flow(id).await {
                    me.notice(e);
                }
                next = lock(&me.queue).finished(id);
                me.save_queue();
            }
        });
    }

    /// Persist the queue and tell the UI.
    fn save_queue(&self) {
        let res = lock(&self.queue).save(&self.support);
        if let Err(e) = res {
            tracing::warn!(error = %e, "could not save queue.json");
        }
        self.emit_queue();
    }

    fn emit_queue(&self) {
        let order = lock(&self.queue).order.clone();
        self.emit(Event::Queue(order));
    }

    /// A download that waits its turn. An installed game waiting for its update stays
    /// Installed (and playable); anything else shows Paused at its last known progress.
    fn show_waiting(&self, appid: u32) {
        let rec = lock(&self.sh).installs.get(&appid).cloned();
        if !rec.as_ref().is_some_and(|r| r.complete) {
            let state = self.paused_state(appid, rec.map_or(0, |r| r.size));
            self.install_state(appid, state);
        }
    }

    fn paused_state(&self, appid: u32, total: u64) -> InstallState {
        let (done, total) = match lock(&self.last_install).get(&appid) {
            Some(
                InstallState::Paused { done, total }
                | InstallState::Downloading { done, total, .. },
            ) => (*done, *total),
            _ => (0, total),
        };
        InstallState::Paused { done, total }
    }

    /// Uninstalled: nothing of it is queued or being updated any more.
    fn forget_download(&self, appid: u32) {
        {
            let mut q = lock(&self.queue);
            q.remove_waiting(appid);
            q.prior.remove(&appid);
        }
        self.save_queue();
    }

    /// Before an update of a finished install: keep its record and depot manifests.
    async fn remember_prior(&self, appid: u32, rec: InstallRec) -> Result<(), Error> {
        let dir = rec.dir.clone();
        let depots = tokio::task::spawn_blocking(move || {
            install::installed_depots(&dir)
                .iter()
                .map(|m| (m.depot_id, m.manifest_id))
                .collect()
        })
        .await
        .map_err(|e| Error::Other(e.to_string()))?;
        lock(&self.queue)
            .prior
            .insert(appid, crate::queue::Prior { rec, depots });
        self.save_queue();
        Ok(())
    }

    /// Stop a download (running or waiting) and remove what it wrote. A cancelled update goes
    /// back to the installed version when the update has not replaced any of its files yet.
    async fn cancel_download(self: &Arc<Self>, appid: u32) -> Result<(), Error> {
        lock(&self.queue).cancelling.insert(appid);
        if let Some(p) = lock(&self.sh).progress.get(&appid) {
            p.cancel.store(true, Relaxed);
        }
        // install_flow sees `cancelling` even if it had not started yet; wait for it to end.
        while lock(&self.queue).active == Some(appid)
            || lock(&self.sh).progress.contains_key(&appid)
        {
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        lock(&self.queue).remove_waiting(appid);
        let res = self.discard(appid).await;
        lock(&self.queue).cancelling.remove(&appid);
        self.save_queue();
        if res.is_err() {
            let total = lock(&self.sh).installs.get(&appid).map_or(0, |r| r.size);
            self.install_state(appid, self.paused_state(appid, total));
        }
        res
    }

    async fn discard(&self, appid: u32) -> Result<(), Error> {
        let rec = lock(&self.sh).installs.get(&appid).cloned();
        let prior = lock(&self.queue).prior.get(&appid).cloned();
        let Some(rec) = rec else {
            lock(&self.queue).prior.remove(&appid);
            self.install_state(appid, InstallState::NotInstalled);
            return Ok(());
        };
        if let Some(p) = prior {
            let (dir, want) = (rec.dir.clone(), p.depots.clone());
            let restored = tokio::task::spawn_blocking(move || -> Result<bool, Error> {
                let now: Vec<(u32, u64)> = install::installed_depots(&dir)
                    .iter()
                    .map(|m| (m.depot_id, m.manifest_id))
                    .collect();
                if now != want || install::update_changed(&dir) {
                    return Ok(false);
                }
                install::discard_partial(&dir)?;
                Ok(true)
            })
            .await
            .map_err(|e| Error::Other(e.to_string()))??;
            if !restored {
                self.install_state(appid, self.paused_state(appid, rec.size));
                return Err(Error::Other(
                    "Update stopped, but it had already replaced some of the game's files, so \
                     the previous version cannot be restored. Install to finish the update, or \
                     Uninstall."
                        .into(),
                ));
            }
            lock(&self.queue).prior.remove(&appid);
            self.save_record(appid, &p.rec)?;
            self.install_state(appid, InstallState::Installed { size: p.rec.size });
            self.emit(Event::InstalledBuild {
                appid,
                os: p.rec.os,
            });
            self.emit_updates();
            return Ok(());
        }
        if rec.complete {
            // Only queued, nothing downloaded: still the installed game.
            self.install_state(appid, InstallState::Installed { size: rec.size });
            return Ok(());
        }
        // A new install: remove everything it wrote (unknown files stay).
        remove_depots(rec.dir.clone()).await?;
        {
            let mut sh = lock(&self.sh);
            sh.installs.remove(&appid);
            store::save_installs(&self.support, &sh.installs)?;
        }
        self.install_state(appid, InstallState::NotInstalled);
        Ok(())
    }

    /// Ask Steam for the public build of every installed Steam game; emit `Event::Updates`.
    async fn check_updates(&self, conn: &Connection) {
        let ids: Vec<u32> = lock(&self.sh)
            .installs
            .iter()
            .filter(|(&id, r)| r.complete && !crate::is_local(id))
            .map(|(&id, _)| id)
            .collect();
        if !ids.is_empty() {
            let got = crate::queue::build_ids(conn, &ids).await;
            lock(&self.latest).extend(got);
        }
        self.emit_updates();
    }

    /// `Event::Updates` from the installs and the last check (no network).
    fn emit_updates(&self) {
        let installed: Vec<(u32, u64)> = lock(&self.sh)
            .installs
            .iter()
            .filter(|(&id, r)| r.complete && !crate::is_local(id))
            .map(|(&id, r)| (id, r.build_id))
            .collect();
        let list = crate::queue::outdated(&installed, &lock(&self.latest));
        self.emit(Event::Updates(list));
    }

    /// Check for updates every 30 minutes while signed in (sign-in and Refresh check too).
    async fn update_timer(self: Arc<Self>) {
        let mut t = tokio::time::interval(Duration::from_secs(30 * 60));
        t.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        t.tick().await; // the first tick is immediate
        loop {
            t.tick().await;
            if let Ok(conn) = self.conn() {
                self.check_updates(&conn).await;
            }
        }
    }

    // ---- install -------------------------------------------------------------------------

    /// One download, start to end. Run it through the queue (`request_download`).
    async fn install_flow(&self, appid: u32) -> Result<(), Error> {
        let conn = self.conn()?;
        let progress = Arc::new(Progress::default());
        {
            let mut sh = lock(&self.sh);
            if sh.progress.contains_key(&appid) {
                return Ok(()); // already running
            }
            sh.progress.insert(appid, progress.clone());
        }
        if lock(&self.queue).cancelling.contains(&appid) {
            progress.cancel.store(true, Relaxed);
        }
        let _awake = self.awake.hold();
        self.install_state(appid, InstallState::Preparing);
        let res = self.install_inner(&conn, appid, &progress).await;
        lock(&self.sh).progress.remove(&appid);
        if lock(&self.queue).cancelling.contains(&appid) {
            return Ok(()); // cancel_download reports the outcome
        }
        // Stopped before an update touched the record: still the installed version.
        let installed = lock(&self.sh)
            .installs
            .get(&appid)
            .filter(|r| r.complete)
            .map(|r| r.size);
        let state = match (res, installed) {
            (Ok(size), _) => {
                lock(&self.queue).prior.remove(&appid);
                self.save_queue();
                self.emit_updates();
                InstallState::Installed { size }
            }
            (Err(Error::Depot(depot::Error::Cancelled)), Some(size)) => {
                InstallState::Installed { size }
            }
            (Err(e), Some(size)) => {
                self.notice(format!("Update failed: {e}"));
                InstallState::Installed { size }
            }
            (Err(Error::Depot(depot::Error::Cancelled)), None) => InstallState::Paused {
                done: progress.done.load(Relaxed),
                total: progress.total.load(Relaxed),
            },
            (Err(e), None) => InstallState::Failed(e.to_string()),
        };
        self.install_state(appid, state);
        Ok(())
    }

    async fn install_inner(
        &self,
        conn: &Connection,
        appid: u32,
        progress: &Arc<Progress>,
    ) -> Result<u64, Error> {
        let info = self.pick_build(conn, appid).await?;
        let os = info.os;
        let mut known = lock(&self.sh).installs.get(&appid).cloned();
        let name = if info.name.is_empty() {
            known.as_ref().map(|k| k.name.clone()).unwrap_or_default()
        } else {
            info.name.clone()
        };
        // Switching builds: remove the other build completely before downloading this one.
        if let Some(old) = known.take_if(|k| k.os != os) {
            self.switch_away(appid, &old).await?;
        }
        // The Mac build gets its own folder ("<name> (Mac)"), so the two builds never share
        // files even if a cleanup leaves something behind.
        let dir = known.as_ref().map(|k| k.dir.clone()).unwrap_or_else(|| {
            let folder = store::folder_name(&name, appid);
            let folder = if os == OS_MAC {
                format!("{folder} (Mac)")
            } else {
                folder
            };
            self.cfg.library_dir.join(folder)
        });
        // Updating a finished install: remember it so a Cancel can go back to it.
        if let Some(k) = known.filter(|k| k.complete) {
            self.remember_prior(appid, k).await?;
        }

        let cdn = Arc::new(Cdn::new(steam::content::cdn_servers(conn).await?)?);
        struct Part {
            m: Arc<manifest::Manifest>,
            key: crypto::DepotKey,
            old: Option<Arc<manifest::Manifest>>,
        }
        let mut parts = Vec::new();
        for d in &info.depots {
            let key = crypto::depot_key(&steam::content::depot_key(conn, appid, d.id).await?)?;
            let code =
                steam::content::manifest_request_code(conn, appid, d.id, d.manifest_id).await?;
            let raw = cdn.manifest(d.id, d.manifest_id, code).await?;
            let m = Arc::new(manifest::parse(&raw, Some(&key))?);
            let old = install::load_installed(&dir, d.id).map(Arc::new);
            parts.push(Part { m, key, old });
        }
        let total: u64 = parts
            .iter()
            .flat_map(|p| p.m.files.iter())
            .map(|f| f.size)
            .sum();
        progress.total.store(total, Relaxed);
        // Paused or cancelled while preparing: stop before the record or any file changes.
        if progress.cancel.load(Relaxed) {
            return Err(depot::Error::Cancelled.into());
        }

        let mut rec = InstallRec {
            dir: dir.clone(),
            name,
            launch: info
                .launch
                .iter()
                .map(|l| LaunchRec {
                    exe: l.executable.clone(),
                    args: l.arguments.clone(),
                    workingdir: l.workingdir.clone(),
                })
                .collect(),
            build_id: info.build_id,
            size: total,
            complete: false,
            os,
        };
        self.save_record(appid, &rec)?;

        let ticker = {
            let (p, ev, last_sent) = (progress.clone(), self.ev.clone(), self.last_install.clone());
            tokio::spawn(async move {
                let (mut last, mut avg) = (p.done.load(Relaxed), 0.0f64);
                loop {
                    tokio::time::sleep(Duration::from_millis(500)).await;
                    let now = p.done.load(Relaxed);
                    let inst = now.saturating_sub(last) as f64 * 2.0;
                    avg = if avg == 0.0 {
                        inst
                    } else {
                        avg * 0.7 + inst * 0.3
                    };
                    last = now;
                    let state = InstallState::Downloading {
                        done: now,
                        total: p.total.load(Relaxed),
                        bytes_per_sec: avg as u64,
                    };
                    emit_install(&ev, &last_sent, appid, state);
                }
            })
        };

        let mut result = Ok(());
        for p in parts {
            let size: u64 = p.m.files.iter().map(|f| f.size).sum();
            let same = p
                .old
                .as_ref()
                .is_some_and(|o| o.manifest_id == p.m.manifest_id);
            if same {
                progress.done.fetch_add(size, Relaxed);
                continue;
            }
            let job = Job {
                source: cdn.clone(),
                manifest: p.m,
                old: p.old,
                key: p.key,
                dir: dir.clone(),
                // Enough chunks in flight to keep a fast link busy despite per-request latency.
                concurrency: 24,
                progress: progress.clone(),
            };
            // Transient network trouble: install resumes from its saved state, so just try again.
            let (mut tries, base) = (0, progress.done.load(Relaxed));
            let outcome = loop {
                // install() re-counts bytes it finds already on disk, so start each attempt from the same base.
                progress.done.store(base, Relaxed);
                let j = Job {
                    source: job.source.clone(),
                    manifest: job.manifest.clone(),
                    old: job.old.clone(),
                    key: job.key,
                    dir: job.dir.clone(),
                    concurrency: job.concurrency,
                    progress: job.progress.clone(),
                };
                match install::install(j).await {
                    Err(depot::Error::Http(m)) if tries < 4 && !progress.cancel.load(Relaxed) => {
                        tries += 1;
                        tracing::warn!(error = %m, tries, "download hiccup, retrying");
                        tokio::time::sleep(Duration::from_secs(5 * tries)).await;
                    }
                    other => break other,
                }
            };
            if let Err(e) = outcome {
                result = Err(e);
                break;
            }
        }
        ticker.abort();
        result?;
        rec.complete = true;
        self.save_record(appid, &rec)?;
        self.emit(Event::InstalledBuild { appid, os });
        Ok(total)
    }

    /// App info for the build to install: the game's `build` setting, falling back to the
    /// build the app actually has (with a notice).
    async fn pick_build(
        &self,
        conn: &Connection,
        appid: u32,
    ) -> Result<steam::content::AppInfo, Error> {
        use steam::content::parse_app_info_for;
        let vdf = steam::content::app_info_text(conn, appid).await?;
        // A broken settings file must not block installing: use the defaults.
        let build = runner::settings::load(&runner::settings::settings_path(appid))
            .map(|s| s.build)
            .unwrap_or_default();
        let win = parse_app_info_for(&vdf, OS_WINDOWS)?;
        let mac = parse_app_info_for(&vdf, OS_MAC)?;
        let (win_ok, mac_ok) = (!win.depots.is_empty(), !mac.depots.is_empty());
        Ok(match build {
            Build::Mac if mac_ok => mac,
            Build::Mac if win_ok => {
                self.notice("This game has no Mac version; installing the Windows version.");
                win
            }
            Build::Auto if !win_ok && mac_ok => {
                self.notice("This game has no Windows version; installing the Mac version.");
                mac
            }
            _ if win_ok => win,
            Build::Mac => {
                return Err(Error::Other(
                    "This game has no Mac or Windows version to download.".into(),
                ))
            }
            _ => {
                return Err(Error::Other(
                    "This game has no Windows version to download.".into(),
                ))
            }
        })
    }

    /// Remove an install of the other build before a switch. Files the depots did not install
    /// (saves, logs) stay; if any remain the user is told where.
    async fn switch_away(&self, appid: u32, old: &InstallRec) -> Result<(), Error> {
        if lock(&self.sh).running.contains_key(&appid) {
            return Err(Error::Other(
                "Quit the game before switching builds.".into(),
            ));
        }
        let what = if old.os == OS_MAC { "Mac" } else { "Windows" };
        tracing::info!(appid, dir = %old.dir.display(), "removing the {what} build to switch builds");
        remove_depots(old.dir.clone()).await?;
        {
            let mut sh = lock(&self.sh);
            sh.installs.remove(&appid);
            store::save_installs(&self.support, &sh.installs)?;
        }
        if old.dir.exists() {
            self.notice(format!(
                "Removed the {what} version. Files it did not install were left in {}.",
                old.dir.display()
            ));
        }
        Ok(())
    }

    fn save_record(&self, appid: u32, rec: &InstallRec) -> Result<(), Error> {
        let mut sh = lock(&self.sh);
        sh.installs.insert(appid, rec.clone());
        store::save_installs(&self.support, &sh.installs)
    }

    async fn uninstall(&self, appid: u32) -> Result<(), Error> {
        let rec = {
            let sh = lock(&self.sh);
            if sh.running.contains_key(&appid) || sh.progress.contains_key(&appid) {
                return Err(Error::Other("Stop the game or the download first.".into()));
            }
            sh.installs.get(&appid).cloned()
        };
        let Some(rec) = rec else { return Ok(()) };
        // A game added from disk is the user's own folder: forget it, never delete files.
        if !crate::is_local(appid) {
            remove_depots(rec.dir.clone()).await?;
        }
        let mut sh = lock(&self.sh);
        sh.installs.remove(&appid);
        store::save_installs(&self.support, &sh.installs)?;
        drop(sh);
        self.forget_download(appid);
        self.install_state(appid, InstallState::NotInstalled);
        if crate::is_local(appid) {
            let games = store::load_library(&self.support);
            self.emit(Event::Library(self.with_local(games)));
        }
        Ok(())
    }

    /// The Steam library plus games added from disk, sorted by name.
    fn with_local(&self, mut games: Vec<Game>) -> Vec<Game> {
        let played = playtime::load(&self.support);
        let sh = lock(&self.sh);
        games.extend(
            sh.installs
                .iter()
                .filter(|(&id, _)| crate::is_local(id))
                .map(|(&appid, r)| {
                    let p = played.get(&appid).copied().unwrap_or_default();
                    Game {
                        appid,
                        name: r.name.clone(),
                        playtime_min: p.minutes,
                        last_played: p.last_played,
                        family: false,
                    }
                }),
        );
        games.sort_by_key(|g| g.name.to_lowercase());
        games
    }

    /// Covers for games added from disk (all, or just `only`): custom, else SteamGridDB by name.
    fn load_local_art(&self, only: Option<u32>) {
        let items = lock(&self.sh)
            .installs
            .iter()
            .filter(|(&id, _)| crate::is_local(id) && only.is_none_or(|o| o == id))
            .map(|(&id, r)| (id, r.name.clone()))
            .collect();
        let key = lock(&self.sgdb_key).clone();
        art::load_local(self.http.clone(), self.ev.clone(), items, key);
    }

    /// Add a program from disk as a ready-to-play library entry.
    async fn add_local(&self, path: PathBuf) -> Result<(), Error> {
        let (dir, exe, os, name) = local_entry(&path)?;
        let appid = local_id(&path);
        let rec = InstallRec {
            dir,
            name: name.clone(),
            launch: vec![LaunchRec {
                exe,
                args: String::new(),
                workingdir: String::new(),
            }],
            build_id: 0,
            size: 0,
            complete: true,
            os,
        };
        {
            let mut sh = lock(&self.sh);
            if sh.installs.contains_key(&appid) {
                return Err(Error::Other(format!("{name} is already in your library.")));
            }
            sh.installs.insert(appid, rec);
            store::save_installs(&self.support, &sh.installs)?;
        }
        self.install_state(appid, InstallState::Installed { size: 0 });
        self.emit(Event::InstalledBuild { appid, os });
        let games = store::load_library(&self.support);
        self.emit(Event::Library(self.with_local(games)));
        self.load_local_art(Some(appid));
        Ok(())
    }

    // ---- link to the bridge: stats and achievements --------------------------------------

    async fn serve_link(self: Arc<Self>, listener: tokio::net::TcpListener) {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        loop {
            let Ok((mut sock, _)) = listener.accept().await else {
                continue;
            };
            let me = self.clone();
            tokio::spawn(async move {
                let mut len = [0u8; 4];
                if sock.read_exact(&mut len).await.is_err() {
                    return;
                }
                let n = u32::from_le_bytes(len) as usize;
                if !(13..=1_000_000).contains(&n) {
                    return;
                }
                let mut body = vec![0u8; n];
                if sock.read_exact(&mut body).await.is_err() {
                    return;
                }
                let reply = match link::parse_request(&body) {
                    Some(r) if r.token == me.link_token => {
                        me.link_request(r.op, r.appid, r.payload).await
                    }
                    _ => vec![0],
                };
                let _ = sock.write_all(&(reply.len() as u32).to_le_bytes()).await;
                let _ = sock.write_all(&reply).await;
            });
        }
    }

    async fn link_request(&self, op: u8, appid: u32, payload: &[u8]) -> Vec<u8> {
        let Ok(conn) = self.conn() else {
            return vec![0];
        };
        match op {
            link::OP_GET => match steam::stats::get(&conn, appid).await {
                Ok(snap) => {
                    lock(&self.stats_crc).insert(appid, snap.crc);
                    let bytes = link::encode_snapshot(&snap);
                    lock(&self.snaps).insert(appid, snap);
                    bytes
                }
                Err(e) => {
                    tracing::warn!(error = %e, appid, "stats get failed");
                    vec![0]
                }
            },
            link::OP_STORE => {
                let Some((crc, changes)) = link::parse_store(payload) else {
                    return vec![0];
                };
                match steam::stats::store(&conn, appid, crc, &changes).await {
                    Ok(new_crc) => {
                        lock(&self.stats_crc).insert(appid, new_crc);
                        self.announce_unlocks(appid, &changes);
                        link::encode_store_ok(new_crc)
                    }
                    Err(e) => {
                        tracing::warn!(error = %e, appid, "stats store failed");
                        vec![0]
                    }
                }
            }
            link::OP_TICKET => {
                let target = payload
                    .get(0..4)
                    .and_then(|b| b.try_into().ok())
                    .map(u32::from_le_bytes)
                    .filter(|&id| id != 0)
                    .unwrap_or(appid);
                match steam::ticket::get(&conn, target).await {
                    Ok(t) => link::encode_ticket(&t),
                    Err(e) => {
                        tracing::warn!(error = %e, appid = target, "app ticket get failed");
                        vec![0]
                    }
                }
            }
            link::OP_ENCRYPTED_TICKET => {
                match steam::ticket::request_encrypted(&conn, appid, payload).await {
                    Ok(bytes) => link::encode_encrypted_ticket(&bytes),
                    Err(e) => {
                        tracing::warn!(error = %e, appid, "encrypted app ticket request failed");
                        let er = match e {
                            steam::content::Error::Eresult(r) => r,
                            _ => 2, // k_EResultFail
                        };
                        let mut o = vec![0u8];
                        o.extend(er.to_le_bytes());
                        o
                    }
                }
            }
            _ => vec![0],
        }
    }

    /// Tell the user about achievements a store just unlocked, and keep the cached stats current.
    fn announce_unlocks(&self, appid: u32, changes: &[(u32, u32)]) {
        let mut found = Vec::new();
        {
            let mut snaps = lock(&self.snaps);
            let Some(snap) = snaps.get_mut(&appid) else {
                return;
            };
            for i in link::newly_unlocked(snap, changes) {
                let a = &mut snap.achievements[i];
                a.unlock_time = std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .map_or(1, |d| d.as_secs() as u32);
                found.push(crate::AchievementInfo {
                    name: a.name.clone(),
                    display: a.display.clone(),
                    desc: a.desc.clone(),
                    hidden: a.hidden,
                    unlocked_at: a.unlock_time,
                    rarity: None,
                });
            }
            for &(id, v) in changes {
                if let Some(st) = snap.stats.iter_mut().find(|t| t.id == id) {
                    st.value = v;
                }
            }
        }
        let game = lock(&self.sh)
            .installs
            .get(&appid)
            .map(|r| r.name.clone())
            .unwrap_or_default();
        let notify = lock(&self.prefs).notifications;
        for item in found {
            if notify {
                notify_mac(
                    "Achievement unlocked",
                    &game,
                    &format!("{} — {}", item.display, item.desc),
                );
            }
            self.emit(Event::AchievementUnlocked { appid, item });
        }
    }

    // ---- cloud sync around a play session --------------------------------------------------

    fn cloud_roots(
        &self,
        appid: u32,
        prefix: &std::path::Path,
        game_dir: &std::path::Path,
        conn: &Connection,
    ) -> cloud::Roots {
        let steamid = conn.steam_id().steam64();
        if lock(&self.sh)
            .installs
            .get(&appid)
            .is_some_and(|r| r.os == OS_MAC)
        {
            // A native Mac game keeps its saves in the real Library folders, not a Wine prefix.
            let api = self.support.join(format!("cloud-files/{appid}"));
            // Never a relative home: an unset HOME must not put saves in the working directory.
            let home = std::env::var_os("HOME")
                .map(PathBuf::from)
                .filter(|h| h.is_absolute())
                .unwrap_or_else(|| self.support.join("no-home"));
            return cloud::Roots::native_mac(&home, api, game_dir, steamid);
        }
        cloud::Roots::for_prefix(prefix, appid, game_dir, steamid)
    }

    /// Pull cloud saves before the game starts. Failures are reported but never block playing.
    async fn cloud_down(&self, appid: u32, prefix: &std::path::Path, game_dir: &std::path::Path) {
        let Ok(conn) = self.conn() else { return };
        self.emit(Event::Cloud {
            appid,
            state: CloudState::Syncing,
        });
        let roots = self.cloud_roots(appid, prefix, game_dir, &conn);
        let remote = cloud::SteamRemote {
            conn,
            http: self.http.clone(),
            appid,
        };
        let res = tokio::time::timeout(
            Duration::from_secs(90),
            cloud::sync_down(&remote, &roots, &self.support, appid),
        )
        .await;
        match res {
            Ok(Ok(r)) => self.emit(Event::Cloud {
                appid,
                state: CloudState::Done {
                    downloaded: r.downloaded,
                    uploaded: 0,
                },
            }),
            Ok(Err(e)) => self.emit(Event::Cloud {
                appid,
                state: CloudState::Failed(format!(
                    "Cloud sync failed, playing with local saves: {e}"
                )),
            }),
            Err(_) => self.emit(Event::Cloud {
                appid,
                state: CloudState::Failed("Cloud sync timed out, playing with local saves.".into()),
            }),
        }
    }

    /// Auto-Cloud rules for the build that is installed (Windows and Mac name different folders).
    async fn cloud_rules(&self, conn: &Connection, appid: u32) -> Vec<steam::content::CloudRule> {
        let os = lock(&self.sh)
            .installs
            .get(&appid)
            .map_or(OS_WINDOWS, |r| r.os);
        steam::content::app_info_text(conn, appid)
            .await
            .and_then(|vdf| steam::content::parse_app_info_for(&vdf, os))
            .map(|i| i.cloud)
            .unwrap_or_default()
    }

    /// The "Sync now" button: pull, then push, ignoring what earlier syncs have already seen.
    async fn sync_cloud_now(&self, appid: u32) -> Result<(), Error> {
        if crate::is_local(appid) {
            return Err(Error::Other(
                "Games added from disk have no Steam Cloud saves.".into(),
            ));
        }
        let (rec, running) = {
            let sh = lock(&self.sh);
            (
                sh.installs.get(&appid).filter(|r| r.complete).cloned(),
                sh.running.contains_key(&appid),
            )
        };
        let rec = rec.ok_or_else(|| {
            Error::Other("Install the game first, so the saves have somewhere to go.".into())
        })?;
        if running {
            return Err(Error::Other(
                "Close the game first: syncing while it runs could overwrite its saves.".into(),
            ));
        }
        let conn = self.conn()?;
        let prefix = runner::prefix_dir(&format!("app{appid}"));
        if rec.os != OS_MAC {
            // Windows saves live in the game's Wine prefix, which must exist before files go in.
            let settings = runner::settings::load(&runner::settings::settings_path(appid))?;
            let runner = self
                .pick_runner(settings.runner.as_deref())
                .ok_or_else(|| {
                    Error::Other(
                        "No Wine runner found: the Windows saves live in a Wine prefix.".into(),
                    )
                })?;
            let p = prefix.clone();
            tokio::task::spawn_blocking(move || runner.create_prefix(&p))
                .await
                .map_err(|e| Error::Other(e.to_string()))??;
        }
        cloud::forget_changelist(&self.support, appid)?;
        self.emit(Event::Cloud {
            appid,
            state: CloudState::Syncing,
        });
        let rules = self.cloud_rules(&conn, appid).await;
        let roots = self.cloud_roots(appid, &prefix, &rec.dir, &conn);
        let remote = cloud::SteamRemote {
            conn,
            http: self.http.clone(),
            appid,
        };
        let result = async {
            let down = cloud::sync_down(&remote, &roots, &self.support, appid).await?;
            let up = cloud::sync_up(&remote, &roots, &rules, &self.support, appid).await?;
            Ok::<_, Error>((down, up))
        };
        let (down, up) = match tokio::time::timeout(Duration::from_secs(120), result).await {
            Ok(Ok(r)) => r,
            Ok(Err(e)) => {
                let msg = format!("Cloud sync failed: {e}");
                self.emit(Event::Cloud {
                    appid,
                    state: CloudState::Failed(msg.clone()),
                });
                return Err(Error::Other(msg));
            }
            Err(_) => {
                let msg = "Cloud sync timed out.".to_string();
                self.emit(Event::Cloud {
                    appid,
                    state: CloudState::Failed(msg.clone()),
                });
                return Err(Error::Other(msg));
            }
        };
        self.emit(Event::Cloud {
            appid,
            state: CloudState::Done {
                downloaded: down.downloaded,
                uploaded: up.uploaded,
            },
        });
        let name = rec.name;
        self.notice(if down.downloaded + up.uploaded > 0 {
            format!(
                "{name}: Steam Cloud synced ({} downloaded, {} uploaded).",
                down.downloaded, up.uploaded
            )
        } else if down.failed > 0 {
            format!(
                "{name}: {} cloud file(s) could not be downloaded.",
                down.failed
            )
        } else if rules.is_empty() {
            format!("{name}: Steam Cloud has no saves to sync for this build.")
        } else {
            format!("{name}: saves are already in sync with Steam Cloud.")
        });
        Ok(())
    }

    /// Push changed saves after the game exits.
    async fn cloud_up(&self, appid: u32, prefix: &std::path::Path, game_dir: &std::path::Path) {
        let Ok(conn) = self.conn() else { return };
        self.emit(Event::Cloud {
            appid,
            state: CloudState::Syncing,
        });
        let rules = self.cloud_rules(&conn, appid).await;
        let roots = self.cloud_roots(appid, prefix, game_dir, &conn);
        let remote = cloud::SteamRemote {
            conn,
            http: self.http.clone(),
            appid,
        };
        match cloud::sync_up(&remote, &roots, &rules, &self.support, appid).await {
            Ok(r) => self.emit(Event::Cloud {
                appid,
                state: CloudState::Done {
                    downloaded: 0,
                    uploaded: r.uploaded,
                },
            }),
            Err(e) => self.emit(Event::Cloud {
                appid,
                state: CloudState::Failed(format!("Could not upload your saves: {e}")),
            }),
        }
    }

    // ---- play ----------------------------------------------------------------------------

    async fn play(self: &Arc<Self>, appid: u32) -> Result<(), Error> {
        let rec = lock(&self.sh)
            .installs
            .get(&appid)
            .filter(|r| r.complete)
            .cloned()
            .ok_or_else(|| Error::Other("Install the game first.".into()))?;
        if lock(&self.sh).running.contains_key(&appid) {
            return Ok(());
        }
        let entry = rec.launch.first().ok_or_else(|| {
            let os = if rec.os == OS_MAC { "Mac" } else { "Windows" };
            Error::Other(format!("Steam lists no {os} launch option for this game."))
        })?;
        let mut settings = runner::settings::load(&runner::settings::settings_path(appid))?;
        let hud_global = lock(&self.prefs).metal_hud;
        runner::settings::apply_hud(&mut settings.env, settings.hud, hud_global);
        if rec.os == OS_MAC {
            return self.play_native(appid, &rec, entry, settings).await;
        }
        let runner = self
            .pick_runner(settings.runner.as_deref())
            .ok_or_else(|| {
                Error::Other(
                    "No Wine runner found. Install CrossOver, Game Porting Toolkit, Wine, or set a custom Wine path in Settings.".into(),
                )
            })?;

        self.emit(Event::Run {
            appid,
            state: RunState::Starting,
        });
        let mut req = runner::launch::request_for(
            appid,
            &rec.dir,
            &entry.exe,
            &entry.args,
            &entry.workingdir,
            &settings,
        )?;
        // Dev aid (debug builds): STEAMAC_DEV_EXE launches that program instead of the game, e.g. crates/probe.
        if cfg!(debug_assertions) {
            if let Some(p) = std::env::var_os("STEAMAC_DEV_EXE") {
                req.exe = p.into();
            }
        }
        // Steamworks for the game: our own bridge answers as the signed-in user.
        let (conn, account) = {
            let sh = lock(&self.sh);
            (sh.conn.clone(), sh.account.clone())
        };
        if let Some(conn) = conn.filter(|_| !crate::is_local(appid)) {
            req.steam = Some(runner::SteamSession {
                steamid: conn.steam_id().steam64(),
                persona: account,
                appid,
                language: "english".into(),
                link_port: self.link_port,
                link_token: self.link_token,
            });
        }
        // The prefix must exist before cloud files are written into it.
        let (r2, prefix, retina) = (runner.clone(), req.prefix.clone(), settings.retina);
        let prepared = tokio::task::spawn_blocking(move || -> Result<(), Error> {
            r2.create_prefix(&prefix)?;
            r2.set_retina(&prefix, retina)?;
            Ok(())
        })
        .await
        .map_err(|e| Error::Other(e.to_string()))
        .and_then(|r| r);
        if let Err(e) = prepared {
            self.emit(Event::Run {
                appid,
                state: RunState::Stopped,
            });
            return Err(e);
        }
        let cloud_on = lock(&self.prefs).cloud_sync && !crate::is_local(appid);
        if cloud_on {
            self.cloud_down(appid, &req.prefix, &rec.dir).await;
        }
        let r2 = runner.clone();
        let started = tokio::task::spawn_blocking(move || -> Result<runner::Game, Error> {
            Ok(r2.launch(&req)?)
        })
        .await
        .map_err(|e| Error::Other(e.to_string()))
        .and_then(|r| r);
        let game = match started {
            Ok(g) => Arc::new(Mutex::new(g)),
            Err(e) => {
                self.emit(Event::Run {
                    appid,
                    state: RunState::Stopped,
                });
                return Err(e);
            }
        };
        let cloud = (runner::prefix_dir(&format!("app{appid}")), rec.dir.clone());
        self.watch(appid, game, cloud_on.then_some(cloud));
        Ok(())
    }

    /// A native macOS build: no Wine prefix; Steamworks through crates/bridge-mac.
    /// TODO: Steam Cloud for native games (Mac roots such as MacAppSupport); skipped for now.
    async fn play_native(
        self: &Arc<Self>,
        appid: u32,
        rec: &InstallRec,
        entry: &LaunchRec,
        settings: runner::settings::GameSettings,
    ) -> Result<(), Error> {
        self.emit(Event::Run {
            appid,
            state: RunState::Starting,
        });
        let cloud_on = lock(&self.prefs).cloud_sync && !crate::is_local(appid);
        if cloud_on {
            self.cloud_down(appid, std::path::Path::new(""), &rec.dir)
                .await;
        }
        let args = [entry.args.trim(), settings.args.trim()]
            .into_iter()
            .filter(|a| !a.is_empty())
            .collect::<Vec<_>>()
            .join(" ");
        // Steamworks: our steamclient.dylib answers as the signed-in user (runner::macsteam).
        let (conn, account) = {
            let sh = lock(&self.sh);
            (sh.conn.clone(), sh.account.clone())
        };
        let steam = conn
            .filter(|_| !crate::is_local(appid))
            .map(|conn| runner::SteamSession {
                steamid: conn.steam_id().steam64(),
                persona: account,
                appid,
                language: "english".into(),
                link_port: self.link_port,
                link_token: self.link_token,
            });
        let signed_in = steam.is_some();
        let req = runner::native::NativeRequest {
            appid,
            dir: rec.dir.clone(),
            exe: entry.exe.clone(),
            args,
            workdir: entry.workingdir.clone(),
            env: settings.env,
            steam,
        };
        let started =
            tokio::task::spawn_blocking(move || -> Result<(runner::Game, bool), Error> {
                let game = runner::native::launch(&req)?;
                Ok((game, runner::native::needs_steam(&req.dir)))
            })
            .await
            .map_err(|e| Error::Other(e.to_string()))
            .and_then(|r| r);
        let (game, needs_steam) = match started {
            Ok(g) => g,
            Err(e) => {
                self.emit(Event::Run {
                    appid,
                    state: RunState::Stopped,
                });
                return Err(e);
            }
        };
        // Why Steamworks is unavailable, if it is: not signed in, or the bridge did not start.
        if needs_steam {
            let why = if !signed_in {
                Some("you are not signed in".to_string())
            } else {
                game.bridge_error().map(str::to_string)
            };
            if let Some(why) = why {
                self.notice(format!(
                    "This Mac build uses Steamworks, which is unavailable ({why}). If it quits right \
                     away, install the Windows build instead (game settings)."
                ));
            }
        }
        let cloud = (PathBuf::new(), rec.dir.clone());
        self.watch(appid, Arc::new(Mutex::new(game)), cloud_on.then_some(cloud));
        Ok(())
    }

    /// Mark the game running and wait for it to exit in the background; then push cloud saves
    /// when `cloud` (prefix, game folder) is given.
    fn watch(
        self: &Arc<Self>,
        appid: u32,
        game: Arc<Mutex<runner::Game>>,
        cloud: Option<(PathBuf, PathBuf)>,
    ) {
        lock(&self.sh).running.insert(appid, game.clone());
        self.emit(Event::Run {
            appid,
            state: RunState::Running,
        });
        // "In-game" on the Steam profile, and Steam counts the play time.
        if !crate::is_local(appid) {
            let pid = lock(&game).pid();
            self.social.playing(appid, Some(pid));
        }
        let me = self.clone();
        let started = playtime::now();
        tokio::spawn(async move {
            while lock(&game).is_running() {
                tokio::time::sleep(Duration::from_secs(1)).await;
            }
            // Steam counts play time for its own games; we count it for games from disk.
            if crate::is_local(appid) {
                let dir = me.support.clone();
                let saved = tokio::task::spawn_blocking(move || {
                    playtime::record(&dir, appid, started, playtime::now())
                })
                .await;
                if matches!(saved, Ok(Ok(_))) {
                    let games = store::load_library(&me.support);
                    me.emit(Event::Library(me.with_local(games)));
                }
            }
            lock(&me.sh).running.remove(&appid);
            if !crate::is_local(appid) {
                me.social.playing(appid, None);
            }
            me.emit(Event::Run {
                appid,
                state: RunState::Stopped,
            });
            if let Some((prefix, dir)) = cloud {
                if lock(&me.prefs).cloud_sync {
                    me.cloud_up(appid, &prefix, &dir).await;
                }
            }
        });
    }
}

/// Steam's login errors, in words that say what to check. The library folds several different
/// failures (wrong password, wrong account name, locked or deleted account) into one
/// "invalid credentials", so that message has to cover all of them.
fn friendly_login_error(e: &Error) -> String {
    use steam::steam_vent::{ConnectionError, LoginError};
    match e {
        Error::Connection(ConnectionError::LoginError(l)) => match l {
            LoginError::InvalidCredentials => "Steam did not accept that sign-in. Check the account \
                name (the one you sign in with, not your email or display name) and the password. \
                If both are right, the account may be locked: try signing in at store.steampowered.com."
                .into(),
            LoginError::RateLimited => {
                "Steam says there were too many sign-in attempts. Wait about half an hour and try again."
                    .into()
            }
            LoginError::SteamGuardRequired => {
                "Steam Guard approval is needed. Approve the sign-in in the Steam mobile app, or enter your code."
                    .into()
            }
            LoginError::UnavailableAccount => "That account is not available right now.".into(),
            _ => e.to_string(),
        },
        Error::Connection(ConnectionError::Aborted) => "Sign-in was cancelled.".into(),
        _ => e.to_string(),
    }
}

/// Delete every installed depot's files in `dir`, and whatever an unfinished download left
/// (unknown files stay).
async fn remove_depots(dir: PathBuf) -> Result<(), Error> {
    tokio::task::spawn_blocking(move || -> Result<(), Error> {
        install::discard_partial(&dir)?;
        for m in install::installed_depots(&dir) {
            install::uninstall(&dir, &m)?;
        }
        Ok(())
    })
    .await
    .map_err(|e| Error::Other(e.to_string()))?
}

/// A macOS notification (shows even while a game is full screen). Best effort.
fn notify_mac(title: &str, subtitle: &str, body: &str) {
    let esc = link::applescript_escape;
    let script = format!(
        "display notification \"{}\" with title \"{}\" subtitle \"{}\"",
        esc(body),
        esc(title),
        esc(subtitle)
    );
    let _ = std::process::Command::new("osascript")
        .args(["-e", &script])
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn();
}

/// Send an Install event unless it repeats the last one sent for that game.
fn emit_install(
    ev: &async_channel::Sender<Event>,
    last: &Mutex<HashMap<u32, InstallState>>,
    appid: u32,
    state: InstallState,
) {
    {
        let mut l = lock(last);
        if l.get(&appid) == Some(&state) {
            return;
        }
        l.insert(appid, state.clone());
    }
    let _ = ev.try_send(Event::Install { appid, state });
}

/// Split a picked path into (folder, launch entry, OS, display name). Accepts a Windows
/// .exe/.bat/.cmd or a macOS .app bundle.
fn local_entry(path: &std::path::Path) -> Result<(PathBuf, String, u8, String), Error> {
    let bad = || {
        Error::Other(format!(
            "Choose a Windows .exe or a Mac .app (got {}).",
            path.display()
        ))
    };
    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .map(str::to_ascii_lowercase)
        .ok_or_else(bad)?;
    let os = match ext.as_str() {
        "exe" | "bat" | "cmd" if path.is_file() => OS_WINDOWS,
        "app" if path.is_dir() => OS_MAC,
        _ => return Err(bad()),
    };
    let dir = path.parent().ok_or_else(bad)?.to_path_buf();
    let file = path
        .file_name()
        .and_then(|f| f.to_str())
        .ok_or_else(bad)?
        .to_string();
    let name = path
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or(&file)
        .replace(['_', '-'], " ");
    Ok((dir, file, os, name))
}

/// A stable id for a path (FNV-1a), with the local bit set.
fn local_id(path: &std::path::Path) -> u32 {
    let mut h: u32 = 0x811c_9dc5;
    for b in path.to_string_lossy().bytes() {
        h = (h ^ b as u32).wrapping_mul(0x0100_0193);
    }
    h | crate::LOCAL_BIT
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn local_games_are_checked_and_get_local_ids() {
        let t = tempfile::tempdir().unwrap();
        let exe = t.path().join("My_Game.exe");
        std::fs::write(&exe, b"MZ").unwrap();
        let (dir, file, os, name) = local_entry(&exe).unwrap();
        assert_eq!(dir.as_path(), t.path());
        assert_eq!(
            (file.as_str(), os, name.as_str()),
            ("My_Game.exe", OS_WINDOWS, "My Game")
        );
        let app = t.path().join("Thing.app");
        std::fs::create_dir(&app).unwrap();
        assert_eq!(local_entry(&app).unwrap().2, OS_MAC);
        assert!(local_entry(&t.path().join("notes.txt")).is_err());
        assert!(local_entry(&t.path().join("missing.exe")).is_err());
        let id = local_id(&exe);
        assert!(crate::is_local(id));
        assert_eq!(id, local_id(&exe));
        assert_ne!(id, local_id(&app));
    }

    #[test]
    fn login_errors_say_what_to_check() {
        use steam::steam_vent::{ConnectionError, LoginError};
        let wrap = |l| Error::Connection(ConnectionError::LoginError(l));
        assert!(
            friendly_login_error(&wrap(LoginError::InvalidCredentials)).contains("account name")
        );
        assert!(friendly_login_error(&wrap(LoginError::RateLimited)).contains("too many"));
        assert!(friendly_login_error(&wrap(LoginError::SteamGuardRequired)).contains("Steam Guard"));
        assert!(friendly_login_error(&Error::Other("boom".into())).contains("boom"));
    }
}
