//! Steamworks without the Windows Steam client. Games look for Steam in the registry and load
//! `steamclient.dll` from there. We put our own (written in Rust, in crates/bridge) in the prefix,
//! start a small helper (crates/helper) that publishes the registry keys and stays alive, and pass
//! the signed-in user to the bridge through environment variables.
use crate::{app_support, Error, Graphics, Runner};
use std::path::{Path, PathBuf};
use std::process::{Child, Stdio};
use std::time::{Duration, Instant};

/// Who is playing. The bridge answers the game's questions about the user from this.
#[derive(Debug, Clone)]
pub struct SteamSession {
    pub steamid: u64,
    pub persona: String,
    pub appid: u32,
    pub language: String,
    /// The engine's localhost link for stats and achievements: port and shared secret. 0 = none.
    pub link_port: u16,
    pub link_token: u64,
}

/// Where the Windows-side files are. In order: `STEAMAC_BRIDGE_DIR`, the app bundle's
/// `Contents/Resources/bridge` next to the running binary, then where tools/build-bridge.sh puts them.
pub fn bridge_dir() -> PathBuf {
    if let Some(d) = std::env::var_os("STEAMAC_BRIDGE_DIR") {
        return PathBuf::from(d);
    }
    let bundled = std::env::current_exe()
        .ok()
        .and_then(|e| e.parent().map(|p| p.join("../Resources/bridge")))
        .filter(|p| p.join("steamclient.dll").exists());
    bundled.unwrap_or_else(|| app_support().join("bridge"))
}

const FILES: [&str; 3] = ["steamclient.dll", "steamclient64.dll", "steam.exe"];
const WIN_DIR: &str = "drive_c/Program Files (x86)/Steam";
const WIN_HELPER: &str = r"C:\Program Files (x86)\Steam\steam.exe";

/// Copy the bridge files into the prefix (only when they changed).
pub fn install(prefix: &Path, bridge: &Path) -> Result<(), Error> {
    let dest = prefix.join(WIN_DIR);
    std::fs::create_dir_all(&dest)?;
    for f in FILES {
        let src = bridge.join(f);
        let bytes = std::fs::read(&src).map_err(|_| {
            Error::Wine(format!(
                "Steamworks bridge missing ({}). Run tools/build-bridge.sh",
                src.display()
            ))
        })?;
        let to = dest.join(f);
        if std::fs::read(&to).ok().as_deref() != Some(&bytes) {
            std::fs::write(&to, &bytes)?;
        }
    }
    Ok(())
}

/// Is this executable 64-bit? Reads just the PE header.
pub fn pe_is_64(exe: &Path) -> Option<bool> {
    use std::io::Read;
    let mut b = [0u8; 1024];
    let n = std::fs::File::open(exe).ok()?.read(&mut b).ok()?;
    let b = &b[..n];
    let pe = u32::from_le_bytes(b.get(0x3c..0x40)?.try_into().ok()?) as usize;
    if b.get(pe..pe + 4)? != b"PE\0\0" {
        return None;
    }
    match u16::from_le_bytes(b.get(pe + 4..pe + 6)?.try_into().ok()?) {
        0x8664 => Some(true),
        0x014c => Some(false),
        _ => None,
    }
}

/// Find the game's steam_api DLL (`steam_api64.dll` or `steam_api.dll`) under `root`, a few folders deep.
pub fn find_steam_api(root: &Path, is64: bool) -> Option<PathBuf> {
    let want = if is64 {
        "steam_api64.dll"
    } else {
        "steam_api.dll"
    };
    let mut stack = vec![(root.to_path_buf(), 0)];
    let mut seen = 0;
    while let Some((dir, depth)) = stack.pop() {
        for e in std::fs::read_dir(&dir).ok()?.flatten() {
            seen += 1;
            if seen > 20_000 {
                return None;
            }
            let p = e.path();
            if p.is_dir() && depth < 4 {
                stack.push((p, depth + 1));
            } else if p
                .file_name()
                .is_some_and(|n| n.to_string_lossy().eq_ignore_ascii_case(want))
            {
                return Some(p);
            }
        }
    }
    None
}

/// Tell the bridge which SDK layout the game uses. Without a readable steam_api DLL the file is
/// removed and the bridge uses its built-in layout.
pub fn write_layout(prefix: &Path, exe: &Path, game_dir: &Path) {
    let file = prefix.join("drive_c/steamac_layout.bin");
    let layout = pe_is_64(exe)
        .and_then(|is64| find_steam_api(game_dir, is64))
        .and_then(|dll| crate::layout::extract(&dll).ok())
        .filter(|l| !l.ifaces.is_empty());
    match layout {
        Some(l) => {
            let _ = std::fs::write(&file, crate::layout::encode(&l));
        }
        None => {
            let _ = std::fs::remove_file(&file);
        }
    }
}

/// Start the helper and wait until it says the registry keys are in place.
pub fn start_helper<R: Runner + ?Sized>(runner: &R, prefix: &Path) -> Result<Child, Error> {
    let ready = prefix.join("drive_c/steamac_ready");
    let _ = std::fs::remove_file(&ready);
    let mut cmd = runner.command(prefix, Graphics::Auto);
    cmd.arg(WIN_HELPER)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    let mut child = std::os::unix::process::CommandExt::process_group(&mut cmd, 0).spawn()?;
    let start = Instant::now();
    while start.elapsed() < Duration::from_secs(40) {
        if ready.exists() {
            return Ok(child);
        }
        if child.try_wait()?.is_some() {
            return Err(Error::Wine(
                "Steam helper exited before it was ready".into(),
            ));
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    let _ = child.kill();
    Err(Error::Wine(
        "Steam helper did not become ready in 40 seconds".into(),
    ))
}

/// Environment for the game process.
pub fn game_env(s: &SteamSession) -> Vec<(&'static str, String)> {
    vec![
        ("STEAMAC_STEAMID", s.steamid.to_string()),
        ("STEAMAC_PERSONA", s.persona.clone()),
        ("STEAMAC_APPID", s.appid.to_string()),
        ("STEAMAC_LANG", s.language.clone()),
        ("SteamAppId", s.appid.to_string()),
        ("SteamGameId", s.appid.to_string()),
        ("STEAMAC_PORT", s.link_port.to_string()),
        ("STEAMAC_TOKEN", s.link_token.to_string()),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fake_bridge(dir: &Path, tag: &[u8]) {
        for f in FILES {
            std::fs::write(dir.join(f), [tag, f.as_bytes()].concat()).unwrap();
        }
    }

    #[test]
    fn install_copies_and_updates_files() {
        let t = tempfile::tempdir().unwrap();
        let (bridge, prefix) = (t.path().join("bridge"), t.path().join("prefix"));
        std::fs::create_dir_all(&bridge).unwrap();
        fake_bridge(&bridge, b"v1");
        install(&prefix, &bridge).unwrap();
        let dest = prefix.join(WIN_DIR);
        assert_eq!(
            std::fs::read(dest.join("steam.exe")).unwrap(),
            b"v1steam.exe"
        );
        fake_bridge(&bridge, b"v2");
        install(&prefix, &bridge).unwrap();
        assert_eq!(
            std::fs::read(dest.join("steamclient64.dll")).unwrap(),
            b"v2steamclient64.dll"
        );
    }

    #[test]
    fn missing_bridge_says_how_to_build_it() {
        let t = tempfile::tempdir().unwrap();
        let err = install(&t.path().join("p"), &t.path().join("none"))
            .unwrap_err()
            .to_string();
        assert!(err.contains("build-bridge.sh"), "{err}");
    }

    #[test]
    fn game_env_carries_the_session() {
        let s = SteamSession {
            steamid: 76561198000000001,
            persona: "Ann".into(),
            appid: 480,
            language: "english".into(),
            link_port: 4242,
            link_token: 7,
        };
        let env: std::collections::HashMap<_, _> = game_env(&s).into_iter().collect();
        assert_eq!(env["STEAMAC_STEAMID"], "76561198000000001");
        assert_eq!(env["SteamAppId"], "480");
        assert_eq!(
            (env["STEAMAC_PORT"].as_str(), env["STEAMAC_TOKEN"].as_str()),
            ("4242", "7")
        );
    }
}
