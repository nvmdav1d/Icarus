//! Wine tools for a game's prefix: winetricks runtimes, winecfg, running an extra program,
//! ending every process, moving a prefix to the Trash. Only builds commands and checks input;
//! the caller spawns them (off the UI thread). Nothing here goes through a shell.
use crate::{Error, Graphics, Runner};
use std::ffi::{OsStr, OsString};
use std::path::{Path, PathBuf};
use std::process::Command;

/// winetricks verbs we let users install. Graphics layers (dxvk and friends) are a game setting,
/// not a dependency, so they are not here.
pub const ALLOWED_VERBS: &[&str] = &[
    "vcrun2005",
    "vcrun2008",
    "vcrun2010",
    "vcrun2012",
    "vcrun2013",
    "vcrun2015",
    "vcrun2017",
    "vcrun2019",
    "vcrun2022",
    "d3dx9",
    "d3dcompiler_43",
    "d3dcompiler_47",
    "dotnet40",
    "dotnet45",
    "dotnet48",
    "xna40",
    "physx",
    "xact",
    "corefonts",
];

/// Check every verb against [`ALLOWED_VERBS`]; drops repeats, keeps order.
pub fn validate_verbs(verbs: &[String]) -> Result<Vec<String>, Error> {
    if verbs.is_empty() {
        return Err(Error::Wine("no runtimes selected".into()));
    }
    let mut out: Vec<String> = Vec::new();
    for v in verbs {
        let v = v.trim();
        if !ALLOWED_VERBS.contains(&v) {
            return Err(Error::Wine(format!("'{v}' is not a supported runtime")));
        }
        if !out.iter().any(|o| o == v) {
            out.push(v.to_string());
        }
    }
    Ok(out)
}

/// Where winetricks may live: PATH, Homebrew (Apple Silicon and Intel), and inside CrossOver.
fn winetricks_candidates(path_var: Option<&OsStr>) -> Vec<PathBuf> {
    let mut v: Vec<PathBuf> = path_var
        .map(|p| {
            std::env::split_paths(p)
                .map(|d| d.join("winetricks"))
                .collect()
        })
        .unwrap_or_default();
    v.push("/opt/homebrew/bin/winetricks".into());
    v.push("/usr/local/bin/winetricks".into());
    let cx = Path::new("/Applications/CrossOver.app/Contents/SharedSupport/CrossOver");
    v.push(cx.join("bin/winetricks"));
    v.push(cx.join("lib/winetricks"));
    v
}

/// First winetricks found, from `PATH` (given) and the usual install places.
pub fn find_winetricks_in(path_var: Option<&OsStr>) -> Option<PathBuf> {
    winetricks_candidates(path_var)
        .into_iter()
        .find(|p| p.is_file())
}

/// winetricks on this Mac, if any.
pub fn find_winetricks() -> Option<PathBuf> {
    find_winetricks_in(std::env::var_os("PATH").as_deref())
}

/// Environment a Wine tool (winetricks) needs to work on `prefix` with this runner:
/// the runner's own variables, plus WINEPREFIX, WINE and WINESERVER.
pub fn tool_env(runner: &dyn Runner, prefix: &Path) -> Vec<(OsString, OsString)> {
    let cmd = runner.command(prefix, Graphics::Auto);
    let mut v: Vec<(OsString, OsString)> = cmd
        .get_envs()
        .filter_map(|(k, v)| Some((k.to_os_string(), v?.to_os_string())))
        .collect();
    v.extend(runner.tool_env_extra(prefix));
    v.push(("WINEPREFIX".into(), prefix.into()));
    v.push(("WINE".into(), runner.wine_binary().into()));
    v.push(("WINESERVER".into(), runner.wineserver().into()));
    v
}

/// `winetricks --unattended <verbs>` for `prefix`. Verbs must already be validated.
pub fn winetricks_command(
    runner: &dyn Runner,
    winetricks: &Path,
    prefix: &Path,
    verbs: &[String],
) -> Command {
    let mut c = Command::new(winetricks);
    c.arg("--unattended").args(verbs);
    for (k, v) in tool_env(runner, prefix) {
        c.env(k, v);
    }
    c
}

/// `wine winecfg` in `prefix`.
pub fn winecfg_command(runner: &dyn Runner, prefix: &Path) -> Command {
    let mut c = runner.command(prefix, Graphics::Auto);
    c.arg("winecfg");
    c
}

/// What kind of program the user picked to run in a prefix.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProgramKind {
    Exe,
    Msi,
    Bat,
}

/// The file must exist and be a .exe, .msi or .bat (any case).
pub fn validate_program(path: &Path) -> Result<ProgramKind, Error> {
    if !path.is_file() {
        return Err(Error::BadPath(format!("{} is not a file", path.display())));
    }
    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .map(str::to_ascii_lowercase);
    match ext.as_deref() {
        Some("exe") => Ok(ProgramKind::Exe),
        Some("msi") => Ok(ProgramKind::Msi),
        Some("bat") => Ok(ProgramKind::Bat),
        _ => Err(Error::BadPath(format!(
            "{} is not a .exe, .msi or .bat file",
            path.display()
        ))),
    }
}

/// Run `path` in `prefix` with its own folder as working directory:
/// `wine <exe>`, `wine msiexec /i <msi>`, `wine cmd /c <bat>`.
pub fn program_command(
    runner: &dyn Runner,
    prefix: &Path,
    path: &Path,
    kind: ProgramKind,
) -> Command {
    let mut c = runner.command(prefix, Graphics::Auto);
    let dir = path.parent().unwrap_or(Path::new("/"));
    // msiexec and cmd get the bare file name, resolved against the working directory.
    let name = path.file_name().unwrap_or(path.as_os_str());
    match kind {
        ProgramKind::Exe => c.arg(path),
        ProgramKind::Msi => c.args([OsStr::new("msiexec"), OsStr::new("/i"), name]),
        ProgramKind::Bat => c.args([OsStr::new("cmd"), OsStr::new("/c"), name]),
    };
    c.current_dir(dir);
    c
}

/// `wineserver -k`: end every Wine process in `prefix`. Blocks until wineserver returns.
pub fn kill_all(runner: &dyn Runner, prefix: &Path) {
    crate::kill_prefix(&runner.wineserver(), prefix);
}

/// Text that is safe inside an AppleScript string literal.
fn applescript_escape(s: &str) -> String {
    s.chars()
        .filter(|c| !c.is_control())
        .collect::<String>()
        .replace('\\', "\\\\")
        .replace('"', "\\\"")
}

/// `osascript` command that asks Finder to move `path` to the Trash (recoverable).
pub fn trash_command(path: &Path) -> Command {
    let script = format!(
        "tell application \"Finder\" to delete POSIX file \"{}\"",
        applescript_escape(&path.to_string_lossy())
    );
    let mut c = Command::new("osascript");
    c.args(["-e", &script]);
    c
}

/// Where a prefix moved to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Moved {
    Trash,
    /// Finder refused (e.g. no Automation permission): renamed next to the original instead.
    Renamed(PathBuf),
}

/// Move `path` out of the way without deleting anything: to the Trash through Finder, or, if
/// that fails, rename it to `<name>.old-<unix secs>` in the same folder. Blocks.
pub fn move_to_trash(path: &Path) -> Result<Moved, Error> {
    if !path.exists() {
        return Err(Error::BadPath(format!("{} does not exist", path.display())));
    }
    let out = trash_command(path).output()?;
    if out.status.success() && !path.exists() {
        return Ok(Moved::Trash);
    }
    tracing::warn!(
        "Finder could not trash {}: {}",
        path.display(),
        String::from_utf8_lossy(&out.stderr).trim()
    );
    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let mut name = path.file_name().unwrap_or_default().to_os_string();
    name.push(format!(".old-{stamp}"));
    let to = path.with_file_name(name);
    std::fs::rename(path, &to)?;
    Ok(Moved::Renamed(to))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{CrossOverLike, PlainWine};

    fn args(c: &Command) -> Vec<String> {
        c.get_args()
            .map(|a| a.to_string_lossy().into_owned())
            .collect()
    }

    fn env(c: &Command, k: &str) -> Option<String> {
        c.get_envs()
            .filter(|(n, _)| *n == k)
            .filter_map(|(_, v)| Some(v?.to_string_lossy().into_owned()))
            .last()
    }

    #[test]
    fn verbs_allowlist() {
        let s = |v: &[&str]| v.iter().map(|x| x.to_string()).collect::<Vec<_>>();
        assert_eq!(
            validate_verbs(&s(&["vcrun2022", "d3dx9", "vcrun2022"])).unwrap(),
            ["vcrun2022", "d3dx9"]
        );
        assert!(validate_verbs(&[]).is_err());
        for bad in [
            "dxvk",
            "vcrun2022; rm -rf ~",
            "--force",
            "",
            "../x",
            "VCRUN2022",
        ] {
            assert!(validate_verbs(&s(&["corefonts", bad])).is_err(), "{bad}");
        }
        assert!(!ALLOWED_VERBS.iter().any(|v| v.starts_with("dxvk")));
    }

    #[test]
    fn program_validation() {
        let t = tempfile::tempdir().unwrap();
        for (name, kind) in [
            ("Setup.EXE", ProgramKind::Exe),
            ("a.msi", ProgramKind::Msi),
            ("run.bat", ProgramKind::Bat),
        ] {
            let p = t.path().join(name);
            std::fs::write(&p, "").unwrap();
            assert_eq!(validate_program(&p).unwrap(), kind);
        }
        let sh = t.path().join("x.sh");
        std::fs::write(&sh, "").unwrap();
        assert!(validate_program(&sh).is_err());
        assert!(validate_program(&t.path().join("missing.exe")).is_err());
        std::fs::create_dir(t.path().join("dir.exe")).unwrap();
        assert!(validate_program(&t.path().join("dir.exe")).is_err());
    }

    #[test]
    fn program_commands_have_no_shell() {
        let r = PlainWine::new("wine", "Wine", "/w/wine64".into(), None);
        let prefix = Path::new("/p/app1");
        let exe = Path::new("/g/My Game/setup; rm.exe");
        let c = program_command(&r, prefix, exe, ProgramKind::Exe);
        assert_eq!(c.get_program(), "/w/wine64");
        assert_eq!(args(&c), ["/g/My Game/setup; rm.exe"]);
        assert_eq!(c.get_current_dir(), Some(Path::new("/g/My Game")));

        let c = program_command(&r, prefix, Path::new("/g/x/a b.msi"), ProgramKind::Msi);
        assert_eq!(args(&c), ["msiexec", "/i", "a b.msi"]);
        assert_eq!(c.get_current_dir(), Some(Path::new("/g/x")));
        let c = program_command(&r, prefix, Path::new("/g/x/run.bat"), ProgramKind::Bat);
        assert_eq!(args(&c), ["cmd", "/c", "run.bat"]);

        let c = winecfg_command(&r, prefix);
        assert_eq!(args(&c), ["winecfg"]);
        assert_eq!(env(&c, "WINEPREFIX").as_deref(), Some("/p/app1"));
    }

    #[test]
    fn winetricks_command_env_and_args() {
        let verbs = vec!["vcrun2022".to_string(), "d3dx9".to_string()];
        let r = PlainWine::new("wine", "Wine", "/w/wine64".into(), None);
        let c = winetricks_command(&r, Path::new("/wt"), Path::new("/p/app1"), &verbs);
        assert_eq!(c.get_program(), "/wt");
        assert_eq!(args(&c), ["--unattended", "vcrun2022", "d3dx9"]);
        assert_eq!(env(&c, "WINE").as_deref(), Some("/w/wine64"));
        assert_eq!(env(&c, "WINESERVER").as_deref(), Some("/w/wineserver"));
        assert_eq!(env(&c, "WINEPREFIX").as_deref(), Some("/p/app1"));

        let cx = CrossOverLike::new("crossover", "CrossOver", "/cx".into());
        let c = winetricks_command(&cx, Path::new("/wt"), Path::new("/d/prefixes/app9"), &verbs);
        assert_eq!(env(&c, "WINE").as_deref(), Some("/cx/bin/wine"));
        assert_eq!(env(&c, "CX_BOTTLE").as_deref(), Some("app9"));
        assert_eq!(env(&c, "CX_BOTTLE_PATH").as_deref(), Some("/d/prefixes"));
        assert_eq!(env(&c, "WINEPREFIX").as_deref(), Some("/d/prefixes/app9"));
        // CrossOver's own args (--bottle) stay out: winetricks gets the bottle through env.
        assert_eq!(args(&c), ["--unattended", "vcrun2022", "d3dx9"]);
    }

    #[test]
    fn finds_winetricks_on_path() {
        let t = tempfile::tempdir().unwrap();
        let wt = t.path().join("winetricks");
        std::fs::write(&wt, "").unwrap();
        let path = std::env::join_paths([Path::new("/nope"), t.path()]).unwrap();
        assert_eq!(find_winetricks_in(Some(&path)), Some(wt));
    }

    #[test]
    fn trash_script_is_escaped() {
        let c = trash_command(Path::new("/a/\"b\"\\c\n"));
        assert_eq!(c.get_program(), "osascript");
        assert_eq!(
            args(&c),
            [
                "-e",
                "tell application \"Finder\" to delete POSIX file \"/a/\\\"b\\\"\\\\c\""
            ]
        );
    }

    #[test]
    fn move_to_trash_needs_existing_path() {
        assert!(move_to_trash(Path::new("/nope/never/here")).is_err());
    }
}
