//! Steam Cloud sync for one game. Before the game starts we pull what changed in the cloud; after it
//! exits we push what changed locally. Local files live in the game's Wine prefix: Auto-Cloud files in
//! the Windows folders Steam names (`%WinSavedGames%`, ...), API files in `C:\steamac_cloud\<appid>`.
//!
//! Safety rules: never delete a remote file; delete a local file only when Steam says it is gone AND the
//! local copy is untouched since the last sync; when both sides changed, the newer file wins.
use crate::Error;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::future::Future;
use std::path::{Path, PathBuf};
use steam::cloud::{safe_name, split_root, Changelist};
use steam::content::CloudRule;

pub trait Remote: Send + Sync {
    fn changelist(&self, since: u64) -> impl Future<Output = Result<Changelist, Error>> + Send;
    fn download(&self, name: &str) -> impl Future<Output = Result<Vec<u8>, Error>> + Send;
    /// (cloud name, contents, unix time)
    fn upload(
        &self,
        files: &[(String, Vec<u8>, u64)],
    ) -> impl Future<Output = Result<(), Error>> + Send;
}

/// Where each cloud root lives on this Mac.
pub struct Roots {
    /// `<prefix>/drive_c/users/<name>`
    pub user: PathBuf,
    pub game: PathBuf,
    /// `<prefix>/drive_c/steamac_cloud/<appid>`: files saved through the Steam API.
    pub api: PathBuf,
    pub steamid: u64,
    /// Native Mac game: the user's home folder, for the `Mac*` roots. None for Wine prefixes.
    pub mac_home: Option<PathBuf>,
}

impl Roots {
    pub fn for_prefix(prefix: &Path, appid: u32, game: &Path, steamid: u64) -> Self {
        let users = prefix.join("drive_c/users");
        let name = std::fs::read_dir(&users)
            .ok()
            .and_then(|rd| {
                let mut v: Vec<String> = rd
                    .flatten()
                    .filter_map(|e| e.file_name().into_string().ok())
                    .filter(|n| !n.eq_ignore_ascii_case("public"))
                    .collect();
                v.sort();
                v.into_iter().next()
            })
            .unwrap_or_else(|| "crossover".into());
        Roots {
            user: users.join(name),
            game: game.to_path_buf(),
            api: prefix.join(format!("drive_c/steamac_cloud/{appid}")),
            steamid,
            mac_home: None,
        }
    }

    /// Roots for a native Mac game: its `Mac*` folders are the real ones under `home`; files
    /// saved through the Steam API go to `api`.
    pub fn native_mac(home: &Path, api: PathBuf, game: &Path, steamid: u64) -> Self {
        Roots {
            user: home.to_path_buf(),
            game: game.to_path_buf(),
            api,
            steamid,
            mac_home: Some(home.to_path_buf()),
        }
    }

    /// Folder for a root token, or None for roots we do not map.
    fn dir(&self, root: &str) -> Option<PathBuf> {
        let lower = root.to_ascii_lowercase();
        if let Some(home) = &self.mac_home {
            match lower.as_str() {
                "machome" => return Some(home.clone()),
                "macappsupport" => return Some(home.join("Library/Application Support")),
                "macdocuments" => return Some(home.join("Documents")),
                // The cloud also holds the Windows copy's files: skip them, never write a
                // Windows-style folder tree into the user's home.
                r if r.starts_with("win") => return None,
                _ => {}
            }
        }
        Some(match lower.as_str() {
            "winmydocuments" => self.user.join("Documents"),
            "winsavedgames" => self.user.join("Saved Games"),
            "winappdatalocal" => self.user.join("AppData/Local"),
            "winappdatalocallow" => self.user.join("AppData/LocalLow"),
            "winappdataroaming" => self.user.join("AppData/Roaming"),
            "gameinstall" => self.game.clone(),
            "steamclouddocuments" => self.api.clone(),
            _ => return None,
        })
    }

    /// Cloud name -> local path.
    pub fn local(&self, name: &str) -> Option<PathBuf> {
        if !safe_name(name) {
            return None;
        }
        let (root, rest) = split_root(name);
        let base = match root {
            Some(r) => self.dir(r)?,
            None => self.api.clone(),
        };
        Some(base.join(rest))
    }

    fn subst(&self, s: &str) -> String {
        s.replace("{64BitSteamID}", &self.steamid.to_string())
            .replace(
                "{Steam3AccountID}",
                &(self.steamid & 0xFFFF_FFFF).to_string(),
            )
    }
}

fn canonical_root(r: &str) -> String {
    for c in [
        "WinMyDocuments",
        "WinSavedGames",
        "WinAppDataLocal",
        "WinAppDataLocalLow",
        "WinAppDataRoaming",
        "GameInstall",
        "SteamCloudDocuments",
        "MacHome",
        "MacAppSupport",
        "MacDocuments",
    ] {
        if c.eq_ignore_ascii_case(r) {
            return c.to_string();
        }
    }
    r.to_string()
}

#[derive(Serialize, Deserialize, Default, Clone)]
struct FileState {
    sha: String,
    time: u64,
}

#[derive(Serialize, Deserialize, Default)]
struct State {
    change: u64,
    files: BTreeMap<String, FileState>,
}

fn state_path(dir: &Path, appid: u32) -> PathBuf {
    dir.join(format!("cloud/{appid}.json"))
}

fn load_state(dir: &Path, appid: u32) -> State {
    std::fs::read(state_path(dir, appid))
        .ok()
        .and_then(|b| serde_json::from_slice(&b).ok())
        .unwrap_or_default()
}

fn save_state(dir: &Path, appid: u32, s: &State) -> Result<(), Error> {
    let p = state_path(dir, appid);
    if let Some(d) = p.parent() {
        std::fs::create_dir_all(d)?;
    }
    let tmp = p.with_extension("tmp");
    std::fs::write(
        &tmp,
        serde_json::to_vec(s).map_err(|e| Error::Other(e.to_string()))?,
    )?;
    std::fs::rename(tmp, p)?;
    Ok(())
}

fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}

fn sha_hex(data: &[u8]) -> String {
    use sha1::{Digest, Sha1};
    hex(&Sha1::digest(data))
}

fn mtime(p: &Path) -> u64 {
    std::fs::metadata(p)
        .and_then(|m| m.modified())
        .ok()
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map_or(0, |d| d.as_secs())
}

#[derive(Debug, Default, PartialEq)]
pub struct Report {
    pub downloaded: usize,
    pub uploaded: usize,
    /// Files where our copy was newer than the cloud's, so we kept ours.
    pub kept_local: usize,
    /// Cloud files that could not be downloaded; the rest of the sync carries on.
    pub failed: usize,
}

/// Pull cloud changes into the prefix. Call before starting the game.
pub async fn sync_down<R: Remote>(
    remote: &R,
    roots: &Roots,
    state_dir: &Path,
    appid: u32,
) -> Result<Report, Error> {
    let mut st = load_state(state_dir, appid);
    let cl = remote.changelist(st.change).await?;
    let mut rep = Report::default();
    for f in &cl.files {
        let Some(path) = roots.local(&f.name) else {
            continue;
        };
        let local = std::fs::read(&path).ok();
        let local_sha = local.as_deref().map(sha_hex);
        let known = st.files.get(&f.name).cloned();
        if f.deleted {
            if let (Some(ls), Some(k)) = (&local_sha, &known) {
                if *ls == k.sha {
                    let _ = std::fs::remove_file(&path);
                }
            }
            st.files.remove(&f.name);
            continue;
        }
        let remote_sha = hex(&f.sha);
        if local_sha.as_deref() == Some(remote_sha.as_str()) {
            st.files.insert(
                f.name.clone(),
                FileState {
                    sha: remote_sha,
                    time: f.time,
                },
            );
            continue;
        }
        let changed_locally =
            local_sha.is_some() && known.as_ref().map(|k| k.sha.as_str()) != local_sha.as_deref();
        if changed_locally && mtime(&path) >= f.time {
            rep.kept_local += 1; // ours is newer: it goes up after the game
            continue;
        }
        let data = match remote.download(&f.name).await {
            Ok(d) => d,
            Err(e) => {
                tracing::warn!(name = %f.name, error = %e, "cloud file could not be downloaded");
                rep.failed += 1;
                continue;
            }
        };
        if let Some(d) = path.parent() {
            std::fs::create_dir_all(d)?;
        }
        let tmp = path.with_extension("steamac-part");
        std::fs::write(&tmp, &data)?;
        if let Ok(h) = std::fs::OpenOptions::new().write(true).open(&tmp) {
            let _ = h.set_modified(std::time::UNIX_EPOCH + std::time::Duration::from_secs(f.time));
        }
        std::fs::rename(&tmp, &path)?;
        st.files.insert(
            f.name.clone(),
            FileState {
                sha: sha_hex(&data),
                time: f.time,
            },
        );
        rep.downloaded += 1;
    }
    st.change = cl.change_number;
    save_state(state_dir, appid, &st)?;
    Ok(rep)
}

/// Forget which cloud changes were already seen, so the next sync looks at every cloud file again.
/// Local-vs-cloud rules still apply: the newer copy wins and nothing is deleted.
pub fn forget_changelist(state_dir: &Path, appid: u32) -> Result<(), Error> {
    let mut st = load_state(state_dir, appid);
    st.change = 0;
    save_state(state_dir, appid, &st)
}

/// `*` and `?` wildcards, case-insensitive.
pub fn glob(pat: &str, name: &str) -> bool {
    fn go(p: &[u8], n: &[u8]) -> bool {
        match (p.first(), n.first()) {
            (None, None) => true,
            (Some(b'*'), _) => go(&p[1..], n) || (!n.is_empty() && go(p, &n[1..])),
            (Some(b'?'), Some(_)) => go(&p[1..], &n[1..]),
            (Some(a), Some(b)) if a.eq_ignore_ascii_case(b) => go(&p[1..], &n[1..]),
            _ => false,
        }
    }
    go(pat.as_bytes(), name.as_bytes())
}

fn walk(dir: &Path, rel: &str, recursive: bool, pat: &str, out: &mut Vec<(String, PathBuf)>) {
    let Ok(rd) = std::fs::read_dir(dir) else {
        return;
    };
    for e in rd.flatten() {
        let Ok(name) = e.file_name().into_string() else {
            continue;
        };
        let p = e.path();
        let r = if rel.is_empty() {
            name.clone()
        } else {
            format!("{rel}/{name}")
        };
        if p.is_dir() {
            if recursive {
                walk(&p, &r, recursive, pat, out);
            }
        } else if glob(pat, &name) && !name.ends_with(".steamac-part") {
            out.push((r, p));
        }
    }
}

/// Local files the cloud should hold: (cloud name, path).
pub fn local_files(roots: &Roots, rules: &[CloudRule]) -> Vec<(String, PathBuf)> {
    let mut out = Vec::new();
    for r in rules {
        let Some(base) = roots.dir(&r.root) else {
            continue;
        };
        let sub = roots.subst(&r.path);
        let dir = if sub.is_empty() {
            base
        } else {
            base.join(&sub)
        };
        let mut found = Vec::new();
        walk(&dir, "", r.recursive, &r.pattern, &mut found);
        for (rel, p) in found {
            let prefix = if sub.is_empty() {
                String::new()
            } else {
                format!("{sub}/")
            };
            out.push((format!("%{}%{prefix}{rel}", canonical_root(&r.root)), p));
        }
    }
    // Files saved through the API.
    let mut api = Vec::new();
    walk(&roots.api, "", true, "*", &mut api);
    out.extend(api);
    out.sort();
    out.dedup_by(|a, b| a.0 == b.0);
    out.retain(|(n, _)| safe_name(n));
    out
}

/// Push local changes to the cloud. Call after the game exits.
pub async fn sync_up<R: Remote>(
    remote: &R,
    roots: &Roots,
    rules: &[CloudRule],
    state_dir: &Path,
    appid: u32,
) -> Result<Report, Error> {
    let mut st = load_state(state_dir, appid);
    let mut to_send = Vec::new();
    for (name, path) in local_files(roots, rules) {
        let Ok(data) = std::fs::read(&path) else {
            continue;
        };
        let sha = sha_hex(&data);
        if st.files.get(&name).map(|k| k.sha.as_str()) != Some(sha.as_str()) {
            let t = mtime(&path);
            to_send.push((name, data, t, sha));
        }
    }
    let mut rep = Report::default();
    if !to_send.is_empty() {
        let files: Vec<(String, Vec<u8>, u64)> = to_send
            .iter()
            .map(|(n, d, t, _)| (n.clone(), d.clone(), *t))
            .collect();
        remote.upload(&files).await?;
        for (n, _, t, sha) in &to_send {
            st.files.insert(
                n.clone(),
                FileState {
                    sha: sha.clone(),
                    time: *t,
                },
            );
        }
        rep.uploaded = to_send.len();
        // Learn the new change number so our own upload does not come back as a download next time.
        if let Ok(cl) = remote.changelist(st.change).await {
            st.change = cl.change_number;
        }
    }
    save_state(state_dir, appid, &st)?;
    Ok(rep)
}

/// The real thing: a signed-in Steam connection.
pub struct SteamRemote {
    pub conn: steam::steam_vent::Connection,
    pub http: reqwest::Client,
    pub appid: u32,
}

impl Remote for SteamRemote {
    async fn changelist(&self, since: u64) -> Result<Changelist, Error> {
        Ok(steam::cloud::changelist(&self.conn, self.appid, since).await?)
    }
    async fn download(&self, name: &str) -> Result<Vec<u8>, Error> {
        Ok(steam::cloud::download(&self.conn, &self.http, self.appid, name).await?)
    }
    async fn upload(&self, files: &[(String, Vec<u8>, u64)]) -> Result<(), Error> {
        Ok(steam::cloud::upload(&self.conn, &self.http, self.appid, files, &[]).await?)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;
    use steam::cloud::RemoteFile;

    /// data, time, deleted
    type Stored = (Vec<u8>, u64, bool);

    /// An in-memory cloud.
    #[derive(Default)]
    struct Fake {
        files: Mutex<BTreeMap<String, Stored>>,
        change: Mutex<u64>,
        downloads: Mutex<Vec<String>>,
    }

    impl Fake {
        fn put(&self, name: &str, data: &[u8], time: u64) {
            self.files
                .lock()
                .unwrap()
                .insert(name.into(), (data.to_vec(), time, false));
            *self.change.lock().unwrap() += 1;
        }
    }

    impl Remote for Fake {
        async fn changelist(&self, _since: u64) -> Result<Changelist, Error> {
            use sha1::{Digest, Sha1};
            let files = self
                .files
                .lock()
                .unwrap()
                .iter()
                .map(|(n, (d, t, del))| RemoteFile {
                    name: n.clone(),
                    sha: Sha1::digest(d).to_vec(),
                    time: *t,
                    size: d.len() as u32,
                    deleted: *del,
                })
                .collect();
            Ok(Changelist {
                change_number: *self.change.lock().unwrap(),
                files,
            })
        }
        async fn download(&self, name: &str) -> Result<Vec<u8>, Error> {
            self.downloads.lock().unwrap().push(name.into());
            Ok(self
                .files
                .lock()
                .unwrap()
                .get(name)
                .map(|f| f.0.clone())
                .unwrap_or_default())
        }
        async fn upload(&self, files: &[(String, Vec<u8>, u64)]) -> Result<(), Error> {
            for (n, d, t) in files {
                self.put(n, d, *t);
            }
            Ok(())
        }
    }

    fn setup() -> (tempfile::TempDir, Roots, PathBuf) {
        let t = tempfile::tempdir().unwrap();
        let prefix = t.path().join("prefix");
        std::fs::create_dir_all(prefix.join("drive_c/users/crossover/Saved Games")).unwrap();
        let game = t.path().join("game");
        std::fs::create_dir_all(&game).unwrap();
        let roots = Roots::for_prefix(&prefix, 7, &game, 76561198000000001);
        let state = t.path().join("state");
        (t, roots, state)
    }

    fn rule(root: &str, path: &str, pat: &str, rec: bool) -> CloudRule {
        CloudRule {
            root: root.into(),
            path: path.into(),
            pattern: pat.into(),
            recursive: rec,
        }
    }

    #[test]
    fn maps_names_and_blocks_escapes() {
        let (_t, r, _) = setup();
        assert!(r
            .local("%WinSavedGames%Game/a.sav")
            .unwrap()
            .ends_with("users/crossover/Saved Games/Game/a.sav"));
        assert!(r
            .local("cfg/x.cfg")
            .unwrap()
            .ends_with("steamac_cloud/7/cfg/x.cfg"));
        assert!(r
            .local("%GameInstall%save/a.sav")
            .unwrap()
            .ends_with("game/save/a.sav"));
        assert!(r.local("%MacHome%x").is_none());
        assert!(r.local("%WinSavedGames%../evil").is_none());
    }

    #[tokio::test]
    async fn downloads_new_files_and_is_quiet_the_second_time() {
        let (_t, roots, state) = setup();
        let cloud = Fake::default();
        cloud.put("%WinSavedGames%G/a.sav", b"one", 1000);
        let rep = sync_down(&cloud, &roots, &state, 7).await.unwrap();
        assert_eq!(rep.downloaded, 1);
        let p = roots.local("%WinSavedGames%G/a.sav").unwrap();
        assert_eq!(std::fs::read(&p).unwrap(), b"one");
        assert_eq!(mtime(&p), 1000);
        let rep = sync_down(&cloud, &roots, &state, 7).await.unwrap();
        assert_eq!(rep, Report::default());
        assert_eq!(cloud.downloads.lock().unwrap().len(), 1);
    }

    #[tokio::test]
    async fn newer_local_file_is_kept_and_then_uploaded() {
        let (_t, roots, state) = setup();
        let cloud = Fake::default();
        cloud.put("%WinSavedGames%G/a.sav", b"old", 1000);
        sync_down(&cloud, &roots, &state, 7).await.unwrap();
        // the game plays and writes a newer save; meanwhile the cloud also changes (older timestamp)
        let p = roots.local("%WinSavedGames%G/a.sav").unwrap();
        std::fs::write(&p, b"mine").unwrap();
        cloud.put("%WinSavedGames%G/a.sav", b"theirs", 500);
        let rep = sync_down(&cloud, &roots, &state, 7).await.unwrap();
        assert_eq!(rep.kept_local, 1);
        assert_eq!(std::fs::read(&p).unwrap(), b"mine");
        let rules = [rule("WinSavedGames", "G", "*.sav", false)];
        let rep = sync_up(&cloud, &roots, &rules, &state, 7).await.unwrap();
        assert_eq!(rep.uploaded, 1);
        assert_eq!(
            cloud.files.lock().unwrap()["%WinSavedGames%G/a.sav"].0,
            b"mine"
        );
    }

    #[tokio::test]
    async fn one_failing_download_does_not_stop_the_rest() {
        struct Flaky(Fake);
        impl Remote for Flaky {
            async fn changelist(&self, since: u64) -> Result<Changelist, Error> {
                self.0.changelist(since).await
            }
            async fn download(&self, name: &str) -> Result<Vec<u8>, Error> {
                if name == "bad.dat" {
                    return Err(Error::Other("FileNotFound".into()));
                }
                self.0.download(name).await
            }
            async fn upload(&self, f: &[(String, Vec<u8>, u64)]) -> Result<(), Error> {
                self.0.upload(f).await
            }
        }
        let (_t, roots, state) = setup();
        let cloud = Flaky(Fake::default());
        cloud.0.put("bad.dat", b"x", 1);
        cloud.0.put("good.dat", b"y", 1);
        let rep = sync_down(&cloud, &roots, &state, 7).await.unwrap();
        assert_eq!((rep.downloaded, rep.failed), (1, 1));
        assert_eq!(
            std::fs::read(roots.local("good.dat").unwrap()).unwrap(),
            b"y"
        );
    }

    #[tokio::test]
    async fn newer_cloud_file_replaces_an_older_local_one() {
        let (_t, roots, state) = setup();
        let cloud = Fake::default();
        let p = roots.local("%WinSavedGames%G/a.sav").unwrap();
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(&p, b"stale").unwrap();
        cloud.put("%WinSavedGames%G/a.sav", b"fresh", u64::MAX / 4);
        let rep = sync_down(&cloud, &roots, &state, 7).await.unwrap();
        assert_eq!(rep.downloaded, 1);
        assert_eq!(std::fs::read(&p).unwrap(), b"fresh");
    }

    #[tokio::test]
    async fn uploads_new_local_files_by_rule_and_api_dir_only_once() {
        let (_t, roots, state) = setup();
        let cloud = Fake::default();
        let saves = roots.local("%WinSavedGames%G/slot1/a.sav").unwrap();
        std::fs::create_dir_all(saves.parent().unwrap()).unwrap();
        std::fs::write(&saves, b"A").unwrap();
        std::fs::write(saves.parent().unwrap().join("skip.tmp"), b"x").unwrap();
        let api = roots.local("slot.dat").unwrap();
        std::fs::create_dir_all(api.parent().unwrap()).unwrap();
        std::fs::write(&api, b"B").unwrap();
        let rules = [rule("WinSavedGames", "G", "*.sav", true)];
        let rep = sync_up(&cloud, &roots, &rules, &state, 7).await.unwrap();
        assert_eq!(rep.uploaded, 2);
        let names: Vec<_> = cloud.files.lock().unwrap().keys().cloned().collect();
        assert_eq!(
            names,
            vec![
                "%WinSavedGames%G/slot1/a.sav".to_string(),
                "slot.dat".to_string()
            ]
        );
        assert_eq!(
            sync_up(&cloud, &roots, &rules, &state, 7).await.unwrap(),
            Report::default()
        );
    }

    #[tokio::test]
    async fn remote_delete_removes_only_untouched_local_copies() {
        let (_t, roots, state) = setup();
        let cloud = Fake::default();
        cloud.put("a.dat", b"1", 10);
        cloud.put("b.dat", b"2", 10);
        sync_down(&cloud, &roots, &state, 7).await.unwrap();
        std::fs::write(roots.local("b.dat").unwrap(), b"edited").unwrap();
        for n in ["a.dat", "b.dat"] {
            cloud.files.lock().unwrap().get_mut(n).unwrap().2 = true;
        }
        sync_down(&cloud, &roots, &state, 7).await.unwrap();
        assert!(!roots.local("a.dat").unwrap().exists());
        assert!(
            roots.local("b.dat").unwrap().exists(),
            "edited file must survive a remote delete"
        );
    }

    #[test]
    fn glob_matches() {
        assert!(
            glob("*", "x.sav") && glob("*.sav", "A.SAV") && glob("user.settings", "user.settings")
        );
        assert!(
            !glob("*.sav", "x.png")
                && glob("sav?.dat", "sav1.dat")
                && !glob("sav?.dat", "sav12.dat")
        );
    }

    #[test]
    fn native_mac_roots_map_to_real_folders() {
        let home = Path::new("/Users/me");
        let r = Roots::native_mac(home, "/s/cloud/9".into(), Path::new("/g/Game"), 7);
        assert_eq!(
            r.local("%MacAppSupport%GeometryDash/CCGameManager.dat")
                .unwrap(),
            Path::new("/Users/me/Library/Application Support/GeometryDash/CCGameManager.dat")
        );
        assert_eq!(
            r.local("%MacHome%x.sav").unwrap(),
            Path::new("/Users/me/x.sav")
        );
        assert_eq!(
            r.local("%MacDocuments%a/b").unwrap(),
            Path::new("/Users/me/Documents/a/b")
        );
        // Windows roots do not exist on a native Mac game, and traversal stays rejected.
        assert!(r.local("%WinAppDataLocal%x").is_none());
        assert!(r.local("%MacHome%../x").is_none());
    }

    #[test]
    fn forgetting_the_changelist_resets_only_the_change_number() {
        let t = tempfile::tempdir().unwrap();
        let mut st = State {
            change: 99,
            ..State::default()
        };
        st.files.insert(
            "a".into(),
            FileState {
                sha: "1".into(),
                time: 2,
            },
        );
        save_state(t.path(), 5, &st).unwrap();
        forget_changelist(t.path(), 5).unwrap();
        let back = load_state(t.path(), 5);
        assert_eq!(back.change, 0);
        assert_eq!(back.files.len(), 1);
    }
}
