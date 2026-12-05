//! Steamworks for native Mac games, without Valve's Steam for Mac. A game's libsteam_api looks up
//! the Mach service `com.valvesoftware.steam.ipctool`, asks it for Steam's pid and path, and loads
//! `steamclient.dylib` from that folder. While such a game runs we start steamac-ipcd
//! (crates/ipcd), which answers with our pid and our own steamclient.dylib (crates/bridge-mac).
//! A plain child process may claim the name (no launchd job needed, verified on macOS 27); the
//! name goes away when ipcd exits. See docs/MAC-STEAMWORKS.md.
use crate::{app_support, Error};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::Mutex;
use std::time::{Duration, Instant};

const DYLIB: &str = "steamclient.dylib";
const IPCD: &str = "steamac-ipcd";

/// Where the Mac bridge files are: `STEAMAC_BRIDGE_MAC_DIR`, the app bundle's
/// `Contents/Resources/bridge/mac`, then where tools/build-bridge-mac.sh puts them.
pub fn bridge_dir() -> PathBuf {
    if let Some(d) = std::env::var_os("STEAMAC_BRIDGE_MAC_DIR") {
        return PathBuf::from(d);
    }
    let bundled = std::env::current_exe()
        .ok()
        .and_then(|e| e.parent().map(|p| p.join("../Resources/bridge/mac")))
        .filter(|p| p.join(DYLIB).exists());
    bundled.unwrap_or_else(|| app_support().join("bridge/mac"))
}

/// Who answers the service now: None = nobody, Some(path) = that Steam's client path.
pub fn current_answer() -> Option<String> {
    ipcd::query().ok().map(|(_, _, path)| path)
}

/// Our ipcd. One process serves every game and lives as long as Icarus does (it watches our pid
/// and exits with us), so a game that ends never takes the service away from one still running.
static OURS: Mutex<Option<Child>> = Mutex::new(None);

/// Make the game find our steamclient.dylib: start our ipcd unless something already answers
/// (Valve's Steam for Mac, which then serves the game with its own session, or our own ipcd).
pub fn start(bridge: &Path) -> Result<(), Error> {
    let (dylib, ipcd) = (bridge.join(DYLIB), bridge.join(IPCD));
    if !dylib.exists() || !ipcd.exists() {
        return Err(Error::Wine(format!(
            "Mac Steamworks bridge missing ({}). Run tools/build-bridge-mac.sh",
            bridge.display()
        )));
    }
    if let Some(path) = current_answer() {
        tracing::info!("Steam service already answered ({path}); not starting ours");
        return Ok(());
    }
    let mut ours = OURS.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(mut dead) = ours.take() {
        // The previous ipcd stopped answering (crashed or killed): reap it before starting anew.
        let _ = dead.kill();
        let _ = dead.wait();
    }
    let mut child = Command::new(&ipcd)
        .arg(std::process::id().to_string())
        .arg(&dylib)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()?;
    let start = Instant::now();
    while start.elapsed() < Duration::from_secs(3) {
        if current_answer().is_some() {
            *ours = Some(child);
            return Ok(());
        }
        if child.try_wait()?.is_some() {
            return Err(Error::Wine(
                "steamac-ipcd exited before it was ready".into(),
            ));
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    let _ = child.kill();
    let _ = child.wait();
    Err(Error::Wine(
        "steamac-ipcd did not answer in 3 seconds".into(),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn missing_bridge_says_how_to_build_it() {
        let t = tempfile::tempdir().unwrap();
        let err = start(t.path()).unwrap_err().to_string();
        assert!(err.contains("build-bridge-mac.sh"), "{err}");
    }
}
