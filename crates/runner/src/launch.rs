//! Turn a Steam launch entry plus game settings into a LaunchRequest.
use crate::settings::GameSettings;
use crate::{app_support, prefix_dir, Error, LaunchRequest};
use std::path::{Path, PathBuf};

/// Windows paths from Steam: `\` to `/`, must stay inside the game folder.
pub(crate) fn inside(dir: &Path, rel: &str) -> Result<PathBuf, Error> {
    let p = rel.replace('\\', "/");
    let bad = p.starts_with('/') || p.split('/').any(|c| c == ".." || c.contains(':'));
    if bad {
        return Err(Error::BadPath(rel.to_string()));
    }
    Ok(dir.join(p))
}

/// Split a command line like a shell would, honouring double and single quotes.
pub fn split_args(s: &str) -> Vec<String> {
    let (mut out, mut cur, mut quote, mut has) = (Vec::new(), String::new(), None, false);
    for c in s.chars() {
        match (c, quote) {
            ('"' | '\'', None) => (quote, has) = (Some(c), true),
            (q, Some(open)) if q == open => quote = None,
            (c, None) if c.is_whitespace() => {
                if has {
                    out.push(std::mem::take(&mut cur));
                    has = false;
                }
            }
            (c, _) => (cur.push(c), has = true).1,
        }
    }
    if has {
        out.push(cur);
    }
    out
}

/// A game's log folder: `<app support>/logs/<appid>`.
pub fn log_dir(appid: u32) -> PathBuf {
    app_support().join(format!("logs/{appid}"))
}

/// Per-launch log file: `<app support>/logs/<appid>/<unix secs>.log`.
pub fn log_path(appid: u32) -> PathBuf {
    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    log_dir(appid).join(format!("{stamp}.log"))
}

/// `exe`, `arguments`, `workingdir` come from the app's `config.launch` entry.
pub fn request_for(
    appid: u32,
    install_dir: &Path,
    exe: &str,
    arguments: &str,
    workingdir: &str,
    settings: &GameSettings,
) -> Result<LaunchRequest, Error> {
    let exe_path = inside(install_dir, exe)?;
    let cwd = if workingdir.is_empty() {
        install_dir.to_path_buf()
    } else {
        inside(install_dir, workingdir)?
    };
    let mut args = split_args(arguments);
    args.extend(split_args(&settings.args));
    Ok(LaunchRequest {
        prefix: prefix_dir(&format!("app{appid}")),
        exe: exe_path,
        args,
        cwd,
        env: settings.env.clone(),
        graphics: settings.graphics,
        log: log_path(appid),
        steam: None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn splits_like_a_shell() {
        assert_eq!(split_args("-a  -b"), ["-a", "-b"]);
        assert_eq!(
            split_args(r#"-name "Big Man" 'x y' z"#),
            ["-name", "Big Man", "x y", "z"]
        );
        assert_eq!(split_args(r#""" a"#), ["", "a"]);
        assert!(split_args("   ").is_empty());
    }

    #[test]
    fn builds_request_and_blocks_escape() {
        let d = Path::new("/games/spacewar");
        let s = GameSettings {
            args: "-windowed".into(),
            ..Default::default()
        };
        let r = request_for(480, d, r"bin\game.exe", "-x", "", &s).unwrap();
        assert_eq!(r.exe, Path::new("/games/spacewar/bin/game.exe"));
        assert_eq!(r.cwd, d);
        assert_eq!(r.args, ["-x", "-windowed"]);
        assert!(r.prefix.ends_with("prefixes/app480"));
        for bad in [r"..\evil.exe", "/bin/sh", r"C:\x.exe"] {
            assert!(request_for(1, d, bad, "", "", &s).is_err(), "{bad}");
        }
        assert!(request_for(1, d, "a.exe", "", "../up", &s).is_err());
    }
}
