//! Wine tools for a game's prefix (`Command::Wine`): runtimes through winetricks, winecfg,
//! running an installer, opening folders, ending processes, resetting the prefix.
//! Progress and the final result go out as `Event::Wine`.
use crate::{BottleInfo, Error, Event, WineAction, OS_MAC};
use runner::tools::{self, Moved};
use runner::Runner;
use std::path::Path;
use std::process::{ExitStatus, Stdio};
use std::sync::Arc;
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncWriteExt, BufReader};

/// What the engine knows about the game when the command arrives.
pub(crate) struct Ctx {
    pub appid: u32,
    /// Installed build (`OS_MAC`/`OS_WINDOWS`), None if not installed.
    pub os: Option<u8>,
    pub running: bool,
    pub runners: Vec<Arc<dyn Runner>>,
    pub ev: async_channel::Sender<Event>,
}

impl Ctx {
    fn send(&self, msg: impl Into<String>, done: bool) {
        let _ = self.ev.try_send(Event::Wine {
            appid: self.appid,
            msg: msg.into(),
            done,
        });
    }
}

pub(crate) fn list_bottles_in(root: &Path) -> Vec<BottleInfo> {
    let Ok(rd) = std::fs::read_dir(root) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for entry in rd.flatten() {
        let Ok(ft) = entry.file_type() else {
            continue;
        };
        if !ft.is_dir() {
            continue;
        }
        let path = entry.path();
        let name = entry.file_name().to_string_lossy().into_owned();
        let appid = name.strip_prefix("app").and_then(|s| s.parse::<u32>().ok());
        let size = dir_size(&path);
        out.push(BottleInfo {
            name,
            appid,
            size,
            path,
        });
    }
    out.sort_by(|a, b| b.size.cmp(&a.size).then_with(|| a.name.cmp(&b.name)));
    out
}

/// Sum file sizes inside `root` without following symlinks (Wine `dosdevices/z:` points to `/`).
fn dir_size(root: &Path) -> u64 {
    let mut total = 0u64;
    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        let Ok(rd) = std::fs::read_dir(&dir) else {
            continue;
        };
        for entry in rd.flatten() {
            let Ok(ft) = entry.file_type() else {
                continue;
            };
            if ft.is_symlink() {
                continue;
            }
            if ft.is_dir() {
                stack.push(entry.path());
            } else if ft.is_file() {
                if let Ok(m) = entry.metadata() {
                    total = total.saturating_add(m.len());
                }
            }
        }
    }
    total
}

pub(crate) async fn open_bottle(name: &str) -> Result<(), Error> {
    if name.is_empty() || name == "." || name == ".." || name.contains('/') || name.contains('\\') {
        return Err(other("Invalid bottle name."));
    }
    let path = runner::prefix_dir(name);
    if !path.is_dir() {
        return Err(other("Bottle folder no longer exists."));
    }
    open(&path).await
}

pub(crate) fn remove_bottle(
    name: &str,
    runners: &[Arc<dyn Runner>],
    running: bool,
) -> Result<String, Error> {
    if name.is_empty() || name == "." || name == ".." || name.contains('/') || name.contains('\\') {
        return Err(other("Invalid bottle name."));
    }
    if running {
        return Err(other("Stop the game before removing its bottle."));
    }
    let path = runner::prefix_dir(name);
    if !path.is_dir() {
        return Ok("Bottle was already removed.".into());
    }
    if let Some(r) = runners.first() {
        tools::kill_all(r.as_ref(), &path);
    }
    match tools::move_to_trash(&path)? {
        Moved::Trash => Ok(format!("Moved {name} to the Trash.")),
        Moved::Renamed(to) => Ok(format!(
            "Finder could not move {name} to the Trash, so it was renamed to {}.",
            to.display()
        )),
    }
}

/// Carry out one action; always ends with a `done` event.
pub(crate) async fn run(ctx: Ctx, action: WineAction) {
    let msg = match act(&ctx, action).await {
        Ok(m) => m,
        Err(e) => e.to_string(),
    };
    ctx.send(msg, true);
}

fn other(s: impl Into<String>) -> Error {
    Error::Other(s.into())
}

async fn blocking<T: Send + 'static>(
    f: impl FnOnce() -> Result<T, runner::Error> + Send + 'static,
) -> Result<T, Error> {
    tokio::task::spawn_blocking(f)
        .await
        .map_err(|e| other(e.to_string()))?
        .map_err(Error::from)
}

async fn act(ctx: &Ctx, action: WineAction) -> Result<String, Error> {
    let appid = ctx.appid;
    if ctx.os == Some(OS_MAC) && action != WineAction::OpenLogs {
        return Err(other(
            "This is the native Mac build; Wine tools do not apply to it.",
        ));
    }
    let prefix = runner::prefix_dir(&format!("app{appid}"));
    match action {
        WineAction::OpenLogs => {
            let dir = runner::launch::log_dir(appid);
            tokio::fs::create_dir_all(&dir).await?;
            open(&dir).await?;
            Ok("Opened the log folder.".into())
        }
        WineAction::OpenPrefix => {
            let c = prefix.join("drive_c");
            if !c.is_dir() {
                return Err(other(
                    "No Wine prefix yet. It is made the first time the game starts.",
                ));
            }
            open(&c).await?;
            Ok("Opened the prefix's C: drive.".into())
        }
        WineAction::KillAll => {
            let r = pick_runner(ctx)?;
            let p = prefix.clone();
            blocking(move || {
                tools::kill_all(r.as_ref(), &p);
                Ok(())
            })
            .await?;
            Ok("Ended every Wine program in the prefix.".into())
        }
        WineAction::ResetPrefix => {
            if ctx.running {
                return Err(other("Stop the game before resetting its prefix."));
            }
            if !prefix.exists() {
                return Ok("There is no prefix to reset; it is made on the next launch.".into());
            }
            ctx.send("Ending Wine programs in the prefix...", false);
            let r = pick_runner(ctx).ok();
            let p = prefix.clone();
            let moved = blocking(move || {
                if let Some(r) = r {
                    tools::kill_all(r.as_ref(), &p);
                }
                tools::move_to_trash(&p)
            })
            .await?;
            Ok(match moved {
                Moved::Trash => "Moved the prefix to the Trash. A fresh one is made on the next \
                                 launch."
                    .into(),
                Moved::Renamed(to) => format!(
                    "Finder could not move the prefix to the Trash, so it was renamed to {}. A \
                     fresh one is made on the next launch.",
                    to.display()
                ),
            })
        }
        WineAction::InstallDeps(verbs) => {
            let verbs = tools::validate_verbs(&verbs)?;
            let Some(wt) = tools::find_winetricks() else {
                return Err(other(
                    "winetricks is not installed. Install winetricks with Homebrew: brew install \
                     winetricks",
                ));
            };
            let r = pick_runner(ctx)?;
            ensure_prefix(ctx, &r, &prefix).await?;
            let list = verbs.join(", ");
            ctx.send(
                format!("Installing {list} with winetricks (this can take a while)..."),
                false,
            );
            let cmd = tools::winetricks_command(r.as_ref(), &wt, &prefix, &verbs);
            let log = runner::launch::log_path(appid);
            let st = stream(ctx, cmd, &log, &format!("winetricks {list}")).await?;
            finish(st, format!("Installed {list}."), "winetricks", &log)
        }
        WineAction::Winecfg => {
            let r = pick_runner(ctx)?;
            ensure_prefix(ctx, &r, &prefix).await?;
            ctx.send("winecfg is open.", false);
            let cmd = tools::winecfg_command(r.as_ref(), &prefix);
            let log = runner::launch::log_path(appid);
            let st = stream(ctx, cmd, &log, "winecfg").await?;
            finish(st, "winecfg closed.".into(), "winecfg", &log)
        }
        WineAction::RunExe(path) => {
            let kind = tools::validate_program(&path)?;
            let r = pick_runner(ctx)?;
            ensure_prefix(ctx, &r, &prefix).await?;
            let name = path
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_default();
            ctx.send(format!("Running {name}..."), false);
            let cmd = tools::program_command(r.as_ref(), &prefix, &path, kind);
            let log = runner::launch::log_path(appid);
            let st = stream(ctx, cmd, &log, &path.display().to_string()).await?;
            finish(st, format!("{name} finished."), &name, &log)
        }
    }
}

fn finish(st: ExitStatus, ok: String, what: &str, log: &Path) -> Result<String, Error> {
    if st.success() {
        return Ok(ok);
    }
    let code = st
        .code()
        .map_or_else(|| "a signal".to_string(), |c| format!("code {c}"));
    Err(other(format!(
        "{what} failed (exit {code}). Details in {}",
        log.display()
    )))
}

/// The game's runner from its settings, else the first one found (same rule as Play).
fn pick_runner(ctx: &Ctx) -> Result<Arc<dyn Runner>, Error> {
    let settings = runner::settings::load(&runner::settings::settings_path(ctx.appid))?;
    match &settings.runner {
        Some(id) => ctx.runners.iter().find(|r| r.id() == id),
        None => ctx.runners.first(),
    }
    .cloned()
    .ok_or_else(|| other("No Wine runner found. Install CrossOver, Game Porting Toolkit or Wine."))
}

async fn ensure_prefix(ctx: &Ctx, r: &Arc<dyn Runner>, prefix: &Path) -> Result<(), Error> {
    if !prefix.join("drive_c").is_dir() {
        ctx.send(
            "Creating the Wine prefix (this can take a minute)...",
            false,
        );
    }
    let (r, p) = (r.clone(), prefix.to_path_buf());
    blocking(move || r.create_prefix(&p)).await
}

/// `open <dir>` in Finder.
async fn open(dir: &Path) -> Result<(), Error> {
    let st = tokio::process::Command::new("open")
        .arg(dir)
        .stdin(Stdio::null())
        .status()
        .await?;
    if st.success() {
        Ok(())
    } else {
        Err(other(format!("Could not open {}", dir.display())))
    }
}

/// Longest progress line sent to the UI (the log keeps the whole line).
const MAX_LINE: usize = 300;

fn clip(s: &str) -> String {
    match s.char_indices().nth(MAX_LINE) {
        Some((i, _)) => format!("{}...", &s[..i]),
        None => s.to_string(),
    }
}

/// Run `cmd`, append its output to `log`, send each non-empty line as progress; wait for it.
async fn stream(
    ctx: &Ctx,
    cmd: std::process::Command,
    log: &Path,
    title: &str,
) -> Result<ExitStatus, Error> {
    if let Some(dir) = log.parent() {
        tokio::fs::create_dir_all(dir).await?;
    }
    let mut file = tokio::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(log)
        .await?;
    file.write_all(format!("--- {title} ---\n").as_bytes())
        .await?;
    let mut cmd = tokio::process::Command::from(cmd);
    cmd.stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let mut child = cmd.spawn()?;
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel::<String>();
    if let Some(o) = child.stdout.take() {
        tokio::spawn(pump(o, tx.clone()));
    }
    if let Some(e) = child.stderr.take() {
        tokio::spawn(pump(e, tx.clone()));
    }
    drop(tx);
    while let Some(line) = rx.recv().await {
        let _ = file.write_all(line.as_bytes()).await;
        let _ = file.write_all(b"\n").await;
        let t = line.trim();
        if !t.is_empty() {
            ctx.send(clip(t), false);
        }
    }
    let st = child.wait().await?;
    let _ = file.flush().await;
    Ok(st)
}

/// Forward lines (split on `\n` or `\r`, lossy UTF-8) until the pipe closes.
async fn pump<R: AsyncRead + Unpin>(r: R, tx: tokio::sync::mpsc::UnboundedSender<String>) {
    let mut r = BufReader::new(r);
    let mut buf = Vec::new();
    loop {
        buf.clear();
        match r.read_until(b'\n', &mut buf).await {
            Ok(0) | Err(_) => break,
            Ok(_) => {
                for part in buf.split(|&b| b == b'\n' || b == b'\r') {
                    if !part.is_empty() && tx.send(String::from_utf8_lossy(part).into()).is_err() {
                        return;
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ctx(os: Option<u8>, running: bool) -> (Ctx, async_channel::Receiver<Event>) {
        let (tx, rx) = async_channel::unbounded();
        (
            Ctx {
                appid: 4_000_000_001,
                os,
                running,
                runners: Vec::new(),
                ev: tx,
            },
            rx,
        )
    }

    #[test]
    fn clips_long_lines() {
        assert_eq!(clip("abc"), "abc");
        let long = "é".repeat(MAX_LINE + 5);
        assert_eq!(clip(&long).chars().count(), MAX_LINE + 3);
    }

    #[tokio::test]
    async fn mac_build_and_bad_input_are_refused() {
        let (c, rx) = ctx(Some(OS_MAC), false);
        run(c, WineAction::Winecfg).await;
        let Ok(Event::Wine { msg, done, .. }) = rx.recv().await else {
            panic!("no event")
        };
        assert!(done && msg.contains("native Mac"), "{msg}");

        let (c, rx) = ctx(None, false);
        run(c, WineAction::InstallDeps(vec!["dxvk".into()])).await;
        let Ok(Event::Wine { msg, done, .. }) = rx.recv().await else {
            panic!("no event")
        };
        assert!(done && msg.contains("not a supported"), "{msg}");

        let (c, rx) = ctx(None, false);
        run(c, WineAction::RunExe("/nope/x.exe".into())).await;
        let Ok(Event::Wine { done, .. }) = rx.recv().await else {
            panic!("no event")
        };
        assert!(done);
    }

    #[tokio::test]
    async fn streams_output_lines() {
        let (c, rx) = ctx(None, false);
        let t = tempfile::tempdir().unwrap();
        let log = t.path().join("l/x.log");
        let mut cmd = std::process::Command::new("printf");
        cmd.arg("one\\ntwo\\r\\nthree");
        let st = stream(&c, cmd, &log, "t").await.unwrap();
        assert!(st.success());
        let mut got = Vec::new();
        while let Ok(Event::Wine { msg, .. }) = rx.try_recv() {
            got.push(msg);
        }
        assert_eq!(got, ["one", "two", "three"]);
        let text = std::fs::read_to_string(&log).unwrap();
        assert!(text.starts_with("--- t ---\n") && text.contains("three"));
    }

    #[test]
    fn list_bottles_skips_symlinks_and_sorts_by_size() {
        let t = tempfile::tempdir().unwrap();
        let small = t.path().join("app10");
        let big = t.path().join("app20");
        std::fs::create_dir_all(small.join("dosdevices")).unwrap();
        std::fs::create_dir_all(&big).unwrap();
        std::fs::write(small.join("a.bin"), vec![0u8; 10]).unwrap();
        std::fs::write(big.join("b.bin"), vec![0u8; 100]).unwrap();
        #[cfg(unix)]
        std::os::unix::fs::symlink("/usr", small.join("dosdevices/z:")).unwrap();

        let bottles = list_bottles_in(t.path());
        assert_eq!(bottles.len(), 2);
        assert_eq!(bottles[0].name, "app20");
        assert_eq!(bottles[0].appid, Some(20));
        assert_eq!(bottles[0].size, 100);
        assert_eq!(bottles[1].name, "app10");
        assert_eq!(bottles[1].appid, Some(10));
        assert_eq!(bottles[1].size, 10);
    }
}
