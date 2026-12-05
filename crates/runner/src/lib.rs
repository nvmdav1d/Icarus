//! Runners: find Wine builds, make per-game prefixes, launch and stop Windows games.
pub mod detect;
pub mod launch;
pub mod layout;
pub mod macsteam;
pub mod native;
mod runners;
pub mod settings;
pub mod steamworks;
pub mod tools;

pub use runners::{CrossOverLike, PlainWine};
pub use steamworks::SteamSession;

use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus, Stdio};
use std::time::Duration;

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("io: {0}")]
    Io(#[from] std::io::Error),
    #[error("wine: {0}")]
    Wine(String),
    #[error("bad launch path: {0}")]
    BadPath(String),
    #[error("settings: {0}")]
    Settings(String),
    #[error("runner not found: {0}")]
    NoRunner(String),
}

/// Which Direct3D translation to use. `Auto` leaves the runner's own default.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Graphics {
    #[default]
    Auto,
    D3dMetal,
    Dxmt,
    Dxvk,
}

impl Graphics {
    /// Value of CrossOver's CX_GRAPHICS_BACKEND.
    pub fn cx_value(self) -> Option<&'static str> {
        match self {
            Graphics::Auto => None,
            Graphics::D3dMetal => Some("d3dmetal"),
            Graphics::Dxmt => Some("dxmt"),
            Graphics::Dxvk => Some("dxvk"),
        }
    }
}

#[derive(Debug, Clone)]
pub struct LaunchRequest {
    /// Prefix folder, e.g. `.../prefixes/app480`.
    pub prefix: PathBuf,
    pub exe: PathBuf,
    pub args: Vec<String>,
    pub cwd: PathBuf,
    pub env: BTreeMap<String, String>,
    pub graphics: Graphics,
    /// Game and Wine output goes here, appended.
    pub log: PathBuf,
    /// Set to give the game a Steamworks connection (our own bridge, no Windows Steam client).
    pub steam: Option<SteamSession>,
}

pub trait Runner: Send + Sync {
    /// "crossover", "notproton", "gptk", "wine" or "custom".
    fn id(&self) -> &str;
    fn name(&self) -> &str;
    fn wine_binary(&self) -> PathBuf;
    /// The `wineserver` of this build. `wineserver -k` ends every process in a prefix.
    fn wineserver(&self) -> PathBuf;
    /// A command that runs `wine <more args>` inside `prefix`, environment already set.
    fn command(&self, prefix: &Path, graphics: Graphics) -> Command;
    /// Make the prefix if it is not there yet. Slow (up to a minute): run off the UI thread.
    fn create_prefix(&self, prefix: &Path) -> Result<(), Error>;
    /// Hook for settings that must live inside the prefix.
    fn prepare(&self, _prefix: &Path, _graphics: Graphics) -> Result<(), Error> {
        Ok(())
    }
    /// Extra environment that tools calling `wine` themselves (winetricks) need for `prefix`,
    /// beyond what [`Runner::command`] sets.
    fn tool_env_extra(&self, _prefix: &Path) -> Vec<(std::ffi::OsString, std::ffi::OsString)> {
        Vec::new()
    }

    fn run_wine(&self, prefix: &Path, args: &[&str]) -> Result<(), Error> {
        let out = self.command(prefix, Graphics::Auto).args(args).output()?;
        if out.status.success() {
            Ok(())
        } else {
            Err(Error::Wine(
                String::from_utf8_lossy(&out.stderr).trim().to_string(),
            ))
        }
    }

    fn set_retina(&self, prefix: &Path, on: bool) -> Result<(), Error> {
        let v = if on { "y" } else { "n" };
        self.run_wine(
            prefix,
            &[
                "reg",
                "add",
                r"HKCU\Software\Wine\Mac Driver",
                "/v",
                "RetinaMode",
                "/d",
                v,
                "/f",
            ],
        )
    }

    fn launch(&self, req: &LaunchRequest) -> Result<Game, Error> {
        self.prepare(&req.prefix, req.graphics)?;
        let helper = match &req.steam {
            Some(_) => {
                steamworks::install(&req.prefix, &steamworks::bridge_dir())?;
                steamworks::write_layout(&req.prefix, &req.exe, &req.cwd);
                Some(steamworks::start_helper(self, &req.prefix)?)
            }
            None => None,
        };
        let mut cmd = self.command(&req.prefix, req.graphics);
        cmd.arg(&req.exe).args(&req.args).current_dir(&req.cwd);
        if let Some(s) = &req.steam {
            for (k, v) in steamworks::game_env(s) {
                cmd.env(k, v);
            }
        }
        for (k, v) in &req.env {
            cmd.env(k, v);
        }
        let mut spawn = || -> Result<Child, Error> {
            if let Some(dir) = req.log.parent() {
                std::fs::create_dir_all(dir)?;
            }
            let mut log = std::fs::OpenOptions::new()
                .create(true)
                .append(true)
                .open(&req.log)?;
            writeln!(
                log,
                "--- launch {} {:?} env keys {:?} ---",
                req.exe.display(),
                req.args,
                req.env.keys().collect::<Vec<_>>()
            )?;
            // Own process group, so Stop can end Wine and every child it started.
            Ok(
                std::os::unix::process::CommandExt::process_group(&mut cmd, 0)
                    .stdin(Stdio::null())
                    .stdout(Stdio::from(log.try_clone()?))
                    .stderr(Stdio::from(log))
                    .spawn()?,
            )
        };
        let child = match spawn() {
            Ok(c) => c,
            Err(e) => {
                if helper.is_some() {
                    kill_prefix(&self.wineserver(), &req.prefix);
                }
                return Err(e);
            }
        };
        Ok(Game {
            child,
            helper,
            bridge_error: None,
            cleaned: false,
            log: req.log.clone(),
            wine: Some((self.wineserver(), req.prefix.clone())),
        })
    }
}

/// `wineserver -k`: end every Wine process in a prefix.
pub(crate) fn kill_prefix(wineserver: &Path, prefix: &Path) {
    let _ = Command::new(wineserver)
        .arg("-k")
        .env("WINEPREFIX", prefix)
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status();
}

/// A running game.
pub struct Game {
    child: Child,
    /// The Steam helper, if this game has Steamworks. It outlives the game, so we end it.
    helper: Option<Child>,
    /// Native Mac games: why the Steamworks bridge could not start, if it could not.
    bridge_error: Option<String>,
    cleaned: bool,
    pub log: PathBuf,
    /// `wineserver` and prefix for Wine games; None for native macOS games.
    wine: Option<(PathBuf, PathBuf)>,
}

impl Game {
    pub fn pid(&self) -> u32 {
        self.child.id()
    }

    /// Native Mac games: why Steamworks is not available to this game, if that is so.
    pub fn bridge_error(&self) -> Option<&str> {
        self.bridge_error.as_deref()
    }

    pub fn is_running(&mut self) -> bool {
        let child_running = matches!(self.child.try_wait(), Ok(None));
        // A launcher may start the real game and exit. The Steam helper keeps running until every
        // program in the prefix is gone, so the game counts as running while the helper is.
        // (Native games: the helper is steamac-ipcd, which lives as long as we do; it does not count.)
        let helper_running = self.wine.is_some()
            && self
                .helper
                .as_mut()
                .is_some_and(|h| matches!(h.try_wait(), Ok(None)));
        let running = child_running || helper_running;
        if !running {
            self.cleanup();
        }
        running
    }

    /// Once the game has ended: end the Steam helper and anything else left in the prefix.
    fn cleanup(&mut self) {
        if self.cleaned {
            return;
        }
        self.cleaned = true;
        if let Some(mut h) = self.helper.take() {
            match &self.wine {
                Some((ws, prefix)) => kill_prefix(ws, prefix),
                None => {
                    let _ = h.kill();
                }
            }
            let _ = h.wait();
        }
    }

    pub fn wait(&mut self) -> Result<ExitStatus, Error> {
        Ok(self.child.wait()?)
    }

    /// Ask nicely (SIGTERM), then end every Wine process in the prefix with `wineserver -k`
    /// (Wine games only), then SIGKILL the process group.
    /// Wine puts its processes in their own groups, so signalling our group alone is not enough.
    pub fn stop(&mut self) -> Result<(), Error> {
        let pgid = self.child.id() as i32;
        // SAFETY: killpg only sends a signal; pgid is our own child's group.
        unsafe { libc::killpg(pgid, libc::SIGTERM) };
        for _ in 0..20 {
            if !self.is_running() {
                break;
            }
            std::thread::sleep(Duration::from_millis(100));
        }
        if let Some((ws, prefix)) = &self.wine {
            kill_prefix(ws, prefix);
        }
        for _ in 0..30 {
            if !self.is_running() {
                return Ok(());
            }
            std::thread::sleep(Duration::from_millis(100));
        }
        // SAFETY: same as above.
        unsafe { libc::killpg(pgid, libc::SIGKILL) };
        self.child.wait()?;
        Ok(())
    }
}

/// `~/Library/Application Support/steamac`
pub fn app_support() -> PathBuf {
    let home = std::env::var_os("HOME")
        .map(PathBuf::from)
        .unwrap_or_default();
    home.join("Library/Application Support/steamac")
}
pub fn prefix_dir(name: &str) -> PathBuf {
    app_support().join("prefixes").join(name)
}
