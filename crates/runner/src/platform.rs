//! Everything that differs between macOS and Windows (and a Linux fallback so the workspace
//! still builds there): where files live, desktop notifications, random tokens.
use std::path::PathBuf;

/// The user's home folder. Empty if the platform does not say.
pub fn home_dir() -> PathBuf {
    let var = if cfg!(windows) { "USERPROFILE" } else { "HOME" };
    std::env::var_os(var).map(PathBuf::from).unwrap_or_default()
}

/// Pick the base folder for app data, given the environment (split out so it can be tested).
fn data_base(os: &str, home: PathBuf, env: impl Fn(&str) -> Option<PathBuf>) -> PathBuf {
    match os {
        "macos" => home.join("Library/Application Support"),
        "windows" => env("LOCALAPPDATA").unwrap_or_else(|| home.join("AppData/Local")),
        _ => env("XDG_DATA_HOME").unwrap_or_else(|| home.join(".local/share")),
    }
}

fn cache_base(os: &str, home: PathBuf, env: impl Fn(&str) -> Option<PathBuf>) -> PathBuf {
    match os {
        "macos" => home.join("Library/Caches"),
        "windows" => env("LOCALAPPDATA").unwrap_or_else(|| home.join("AppData/Local")),
        _ => env("XDG_CACHE_HOME").unwrap_or_else(|| home.join(".cache")),
    }
}

fn env_path(k: &str) -> Option<PathBuf> {
    std::env::var_os(k).map(PathBuf::from)
}

/// macOS `~/Library/Application Support/steamac`, Windows `%LOCALAPPDATA%\steamac`.
pub fn app_data_dir() -> PathBuf {
    data_base(std::env::consts::OS, home_dir(), env_path).join("steamac")
}

/// macOS `~/Library/Caches/steamac`, Windows `%LOCALAPPDATA%\steamac\cache`.
pub fn cache_dir() -> PathBuf {
    let base = cache_base(std::env::consts::OS, home_dir(), env_path);
    if cfg!(windows) {
        base.join("steamac").join("cache")
    } else {
        base.join("steamac")
    }
}

/// Game logs: `<app data>/logs`.
pub fn log_dir() -> PathBuf {
    app_data_dir().join("logs")
}

/// Where the games go unless the user picks another folder: `~/Games` (`%USERPROFILE%\Games`).
pub fn default_library_dir() -> PathBuf {
    home_dir().join("Games")
}

/// Text that is safe inside a single-quoted PowerShell string.
pub fn powershell_escape(s: &str) -> String {
    s.chars()
        .filter(|c| !c.is_control())
        .collect::<String>()
        .replace('\'', "''")
}

/// Text that is safe inside an AppleScript string literal.
pub fn applescript_escape(s: &str) -> String {
    s.chars()
        .filter(|c| !c.is_control())
        .collect::<String>()
        .replace('\\', "\\\\")
        .replace('"', "\\\"")
}

/// A desktop notification. Best effort, never blocks, never fails.
pub fn notify(title: &str, body: &str) {
    use std::process::{Command, Stdio};
    #[cfg(target_os = "macos")]
    {
        let script = format!(
            "display notification \"{}\" with title \"{}\"",
            applescript_escape(body),
            applescript_escape(title)
        );
        let _ = Command::new("osascript")
            .args(["-e", &script])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn();
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        // A balloon tip through the tray API: works on every Windows 10/11 without extra modules.
        let script = format!(
            "Add-Type -AssemblyName System.Windows.Forms,System.Drawing;\
             $n=New-Object System.Windows.Forms.NotifyIcon;\
             $n.Icon=[System.Drawing.SystemIcons]::Information;$n.Visible=$true;\
             $n.ShowBalloonTip(5000,'{}','{}',[System.Windows.Forms.ToolTipIcon]::Info);\
             Start-Sleep -Seconds 6;$n.Dispose()",
            powershell_escape(title),
            powershell_escape(body)
        );
        let _ = Command::new("powershell")
            .args(["-NoProfile", "-WindowStyle", "Hidden", "-Command", &script])
            .creation_flags(0x0800_0000) // CREATE_NO_WINDOW
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn();
    }
    #[cfg(not(any(target_os = "macos", windows)))]
    {
        let _ = Command::new("notify-send")
            .args([title, body])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn();
    }
}

/// 64 random bits (never 0) from the operating system.
pub fn random_u64() -> u64 {
    let mut b = [0u8; 8];
    if getrandom::fill(&mut b).is_err() {
        // Fall back to the clock; the link only listens on localhost.
        let t = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(1, |d| d.as_nanos() as u64);
        return t | 1;
    }
    u64::from_le_bytes(b) | 1
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;

    #[test]
    fn data_paths_per_os() {
        let home = PathBuf::from("/h");
        let none = |_: &str| None;
        assert_eq!(
            data_base("macos", home.clone(), none),
            Path::new("/h/Library/Application Support")
        );
        assert_eq!(
            data_base("windows", home.clone(), |k| (k == "LOCALAPPDATA")
                .then(|| PathBuf::from("/L"))),
            Path::new("/L")
        );
        assert_eq!(
            data_base("windows", home.clone(), none),
            Path::new("/h/AppData/Local")
        );
        assert_eq!(
            data_base("linux", home.clone(), none),
            Path::new("/h/.local/share")
        );
        assert_eq!(cache_base("macos", home, none), Path::new("/h/Library/Caches"));
    }

    #[test]
    fn escapes() {
        assert_eq!(powershell_escape("it's\n"), "it''s");
        assert_eq!(applescript_escape("a\"b\\"), "a\\\"b\\\\");
    }

    #[test]
    fn random_is_odd_and_varies() {
        let (a, b) = (random_u64(), random_u64());
        assert!(a & 1 == 1 && b & 1 == 1);
        assert_ne!(a, b);
    }
}
