//! Launch native macOS game builds straight from the install folder (no Wine).
use crate::launch::{inside, log_path, split_args};
use crate::{Error, Game};
use std::collections::BTreeMap;
use std::io::Write;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

#[derive(Debug, Clone, Default)]
pub struct NativeRequest {
    pub appid: u32,
    /// Install folder.
    pub dir: PathBuf,
    /// From the app's `config.launch` entry, relative to `dir`: a binary or a `.app` bundle.
    pub exe: String,
    pub args: String,
    /// Relative to `dir`. Empty = the folder holding `exe`.
    pub workdir: String,
    pub env: BTreeMap<String, String>,
    /// Set to give the game Steamworks (our steamclient.dylib) when it ships libsteam_api.
    pub steam: Option<crate::SteamSession>,
}

/// Start a native macOS game. Output goes to the same per-launch log as Wine games.
pub fn launch(req: &NativeRequest) -> Result<Game, Error> {
    let target = inside(&req.dir, &req.exe)?;
    let bin = resolve(&target)?;
    let cwd = if req.workdir.is_empty() {
        target.parent().unwrap_or(&req.dir).to_path_buf()
    } else {
        inside(&req.dir, &req.workdir)?
    };
    ensure_executable(&bin)?;
    clear_quarantine(bundle_of(&bin).as_deref().unwrap_or(&bin));

    let args = split_args(&req.args);
    let log = log_path(req.appid);
    if let Some(d) = log.parent() {
        std::fs::create_dir_all(d)?;
    }
    let mut out = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&log)?;
    writeln!(
        out,
        "--- launch (native) {} {:?} env keys {:?} ---",
        bin.display(),
        args,
        req.env.keys().collect::<Vec<_>>()
    )?;

    let mut cmd = Command::new(&bin);
    cmd.args(&args)
        .current_dir(&cwd)
        .env("SteamAppId", req.appid.to_string())
        .env("SteamGameId", req.appid.to_string());
    // Steamworks: answer the game's "where is Steam?" with our steamclient.dylib. If that fails,
    // say why in the log and start the game anyway (it may still run, or use Valve's Steam).
    let mut bridge_error = None;
    if let Some(s) = req.steam.as_ref().filter(|_| needs_steam(&req.dir)) {
        if let Err(e) = crate::macsteam::start(&crate::macsteam::bridge_dir()) {
            writeln!(out, "steamac: no Steamworks bridge: {e}")?;
            bridge_error = Some(e.to_string());
        }
        for (k, v) in crate::steamworks::game_env(s) {
            cmd.env(k, v);
        }
    }
    for (k, v) in &req.env {
        cmd.env(k, v);
    }
    // Own process group, so Stop can signal the game and anything it started.
    let spawned = std::os::unix::process::CommandExt::process_group(&mut cmd, 0)
        .stdin(Stdio::null())
        .stdout(Stdio::from(out.try_clone()?))
        .stderr(Stdio::from(out))
        .spawn();
    let child = spawned?;
    Ok(Game {
        child,
        helper: None,
        bridge_error,
        cleaned: false,
        log,
        wine: None,
    })
}

/// True if the game ships `libsteam_api.dylib`, i.e. it probably wants a running Mac Steam client.
pub fn needs_steam(dir: &Path) -> bool {
    let Ok(rd) = std::fs::read_dir(dir) else {
        return false;
    };
    rd.flatten().any(|e| {
        let Ok(ft) = e.file_type() else { return false };
        if ft.is_dir() {
            needs_steam(&e.path())
        } else {
            e.file_name() == "libsteam_api.dylib"
        }
    })
}

/// A `.app` bundle becomes `Contents/MacOS/<CFBundleExecutable>`; anything else must be a file.
fn resolve(target: &Path) -> Result<PathBuf, Error> {
    if target
        .extension()
        .is_some_and(|e| e.eq_ignore_ascii_case("app"))
        && target.is_dir()
    {
        return bundle_executable(target);
    }
    if target.is_file() {
        Ok(target.to_path_buf())
    } else {
        Err(Error::BadPath(format!("not found: {}", target.display())))
    }
}

fn bundle_executable(app: &Path) -> Result<PathBuf, Error> {
    let macos = app.join("Contents/MacOS");
    let named = std::fs::read(app.join("Contents/Info.plist"))
        .ok()
        .and_then(|b| {
            if b.starts_with(b"bplist") {
                plutil_executable(&app.join("Contents/Info.plist"))
            } else {
                plist_string(&String::from_utf8_lossy(&b), "CFBundleExecutable")
            }
        })
        .filter(|n| !n.is_empty() && !n.contains('/'))
        .map(|n| macos.join(n))
        .filter(|p| p.is_file());
    if let Some(p) = named {
        return Ok(p);
    }
    // No usable plist: take the only file in Contents/MacOS.
    let files: Vec<PathBuf> = std::fs::read_dir(&macos)
        .map_err(|_| Error::BadPath(format!("no Contents/MacOS in {}", app.display())))?
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.is_file())
        .collect();
    match <[PathBuf; 1]>::try_from(files) {
        Ok([p]) => Ok(p),
        Err(_) => Err(Error::BadPath(format!(
            "cannot tell which program to run in {}",
            app.display()
        ))),
    }
}

/// Binary plists: ask macOS's `plutil`.
fn plutil_executable(plist: &Path) -> Option<String> {
    let out = Command::new("/usr/bin/plutil")
        .args(["-extract", "CFBundleExecutable", "raw", "-o", "-"])
        .arg(plist)
        .stderr(Stdio::null())
        .output()
        .ok()?;
    out.status
        .success()
        .then(|| String::from_utf8_lossy(&out.stdout).trim().to_string())
}

/// Minimal XML plist lookup: the `<string>` right after `<key>name</key>`.
fn plist_string(xml: &str, name: &str) -> Option<String> {
    let mut rest = xml;
    loop {
        let k = rest.find("<key>")? + "<key>".len();
        rest = &rest[k..];
        let end = rest.find("</key>")?;
        let key = rest[..end].trim();
        rest = &rest[end + "</key>".len()..];
        if key == name {
            let v = rest.trim_start();
            let v = v.strip_prefix("<string>")?;
            let end = v.find("</string>")?;
            return Some(unescape(v[..end].trim()));
        }
    }
}

fn unescape(s: &str) -> String {
    s.replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&apos;", "'")
        .replace("&amp;", "&")
}

/// Depots do not always keep the exec bit; add it if no one can execute the file.
fn ensure_executable(bin: &Path) -> Result<(), Error> {
    let mode = std::fs::metadata(bin)?.permissions().mode();
    if mode & 0o111 == 0 {
        std::fs::set_permissions(bin, std::fs::Permissions::from_mode(0o755))?;
    }
    Ok(())
}

/// The nearest enclosing `.app` folder, if any.
fn bundle_of(bin: &Path) -> Option<PathBuf> {
    bin.ancestors()
        .find(|a| a.extension().is_some_and(|e| e.eq_ignore_ascii_case("app")))
        .map(Path::to_path_buf)
}

/// Best effort: Gatekeeper refuses quarantined downloads.
fn clear_quarantine(path: &Path) {
    let _ = Command::new("/usr/bin/xattr")
        .args(["-dr", "com.apple.quarantine"])
        .arg(path)
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status();
}

#[cfg(test)]
mod tests {
    use super::*;

    const PLIST: &str = r#"<?xml version="1.0" encoding="UTF-8"?>
<plist version="1.0">
<dict>
	<key>CFBundleName</key>
	<string>Space War</string>
	<key>CFBundleExecutable</key>
	<string>Space &amp; War</string>
</dict>
</plist>"#;

    fn make_app(root: &Path, plist: Option<&str>, bins: &[&str]) -> PathBuf {
        let app = root.join("Game.app");
        std::fs::create_dir_all(app.join("Contents/MacOS")).unwrap();
        if let Some(p) = plist {
            std::fs::write(app.join("Contents/Info.plist"), p).unwrap();
        }
        for b in bins {
            std::fs::write(app.join("Contents/MacOS").join(b), "#!/bin/sh\n").unwrap();
        }
        app
    }

    #[test]
    fn parses_xml_plist() {
        assert_eq!(
            plist_string(PLIST, "CFBundleExecutable").as_deref(),
            Some("Space & War")
        );
        assert_eq!(
            plist_string(PLIST, "CFBundleName").as_deref(),
            Some("Space War")
        );
        assert_eq!(plist_string(PLIST, "Missing"), None);
    }

    #[test]
    fn resolves_bundle_via_plist() {
        let t = tempfile::tempdir().unwrap();
        let app = make_app(t.path(), Some(PLIST), &["Space & War", "helper"]);
        assert_eq!(
            resolve(&app).unwrap(),
            app.join("Contents/MacOS/Space & War")
        );
    }

    #[test]
    fn falls_back_to_single_binary() {
        let t = tempfile::tempdir().unwrap();
        let app = make_app(t.path(), Some("bplist00garbage"), &["Game"]);
        assert_eq!(resolve(&app).unwrap(), app.join("Contents/MacOS/Game"));
        let t2 = tempfile::tempdir().unwrap();
        let app2 = make_app(t2.path(), None, &["a", "b"]);
        assert!(resolve(&app2).is_err());
    }

    #[test]
    fn resolves_plain_file_and_rejects_missing() {
        let t = tempfile::tempdir().unwrap();
        let f = t.path().join("run.sh");
        std::fs::write(&f, "").unwrap();
        assert_eq!(resolve(&f).unwrap(), f);
        assert!(resolve(&t.path().join("nope")).is_err());
        assert_eq!(
            bundle_of(Path::new("/g/X.app/Contents/MacOS/X")).as_deref(),
            Some(Path::new("/g/X.app"))
        );
    }

    #[test]
    fn detects_steam_api() {
        let t = tempfile::tempdir().unwrap();
        let app = make_app(t.path(), Some(PLIST), &["Space & War"]);
        assert!(!needs_steam(t.path()));
        let plugins = app.join("Contents/Plugins");
        std::fs::create_dir_all(&plugins).unwrap();
        std::fs::write(plugins.join("libsteam_api.dylib"), "").unwrap();
        assert!(needs_steam(t.path()));
    }

    #[test]
    fn sets_exec_bit() {
        let t = tempfile::tempdir().unwrap();
        let script = t.path().join("game.sh");
        std::fs::write(&script, "#!/bin/sh\n").unwrap();
        std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o644)).unwrap();
        ensure_executable(&script).unwrap();
        let mode = std::fs::metadata(&script).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o755);
    }
}
