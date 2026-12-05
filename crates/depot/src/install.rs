//! Install, update, verify, repair and uninstall one depot into a folder.
//!
//! Files are written to `<name>.steamac-part` and renamed when whole. Progress is kept in
//! `<dir>/.steamac/` so a quit or crash resumes where it stopped.
//! shortcut: state is JSON, saved every 256 chunks; use SQLite if installs get huge.
use crate::cdn::ChunkSource;
use crate::crypto::{open_chunk, sha1_matches, DepotKey};
use crate::manifest::{safe_path, Chunk, File, Manifest};
use crate::Error;
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::os::unix::fs::{FileExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering::Relaxed};
use std::sync::{Arc, Mutex, MutexGuard};
use tokio::sync::Semaphore;
use tokio::task::JoinSet;

const META_DIR: &str = ".steamac";
const SAVE_EVERY: usize = 256;

/// Shared with the UI: bytes done, total bytes, and a cancel flag (also used as pause).
#[derive(Default)]
pub struct Progress {
    pub total: AtomicU64,
    pub done: AtomicU64,
    pub cancel: AtomicBool,
}

pub struct Job<S> {
    pub source: Arc<S>,
    pub manifest: Arc<Manifest>,
    /// Manifest now on disk, if updating. Unchanged chunks are copied from it, not downloaded.
    pub old: Option<Arc<Manifest>>,
    pub key: DepotKey,
    pub dir: PathBuf,
    /// Parallel downloads, clamped to 1..=16.
    pub concurrency: usize,
    pub progress: Arc<Progress>,
}

#[derive(Serialize, Deserialize, Default)]
struct State {
    manifest_id: u64,
    done_chunks: HashSet<String>,
    done_files: HashSet<String>,
    /// An update already replaced or deleted a file of the installed version, so that
    /// version can no longer be restored. Kept across a change of target manifest.
    #[serde(default)]
    changed: bool,
}

fn meta(dir: &Path, name: String) -> PathBuf {
    dir.join(META_DIR).join(name)
}
fn part_path(dir: &Path, rel: &str) -> PathBuf {
    dir.join(format!("{rel}.steamac-part"))
}
fn chunk_key(path: &str, offset: u64) -> String {
    format!("{path}@{offset}")
}
fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

fn write_atomic(path: &Path, bytes: &[u8]) -> Result<(), Error> {
    let tmp = path.with_extension("tmp");
    std::fs::write(&tmp, bytes)?;
    std::fs::rename(tmp, path)?;
    Ok(())
}

fn load_state(dir: &Path, depot: u32) -> State {
    std::fs::read(meta(dir, format!("state-{depot}.json")))
        .ok()
        .and_then(|b| serde_json::from_slice(&b).ok())
        .unwrap_or_default()
}

fn save_state(dir: &Path, depot: u32, st: &State) -> Result<(), Error> {
    let b = serde_json::to_vec(st).map_err(|e| Error::Manifest(e.to_string()))?;
    write_atomic(&meta(dir, format!("state-{depot}.json")), &b)
}

/// The manifest of the last finished install of this depot, if any.
pub fn load_installed(dir: &Path, depot: u32) -> Option<Manifest> {
    let b = std::fs::read(meta(dir, format!("installed-{depot}.json"))).ok()?;
    let m: Manifest = serde_json::from_slice(&b).ok()?;
    m.files
        .iter()
        .all(|f| safe_path(&f.path).is_ok())
        .then_some(m)
}

/// Manifests of every depot installed in `dir`.
pub fn installed_depots(dir: &Path) -> Vec<Manifest> {
    let Ok(rd) = std::fs::read_dir(dir.join(META_DIR)) else {
        return Vec::new();
    };
    let mut v: Vec<Manifest> = rd
        .flatten()
        .filter_map(|e| {
            let name = e.file_name().into_string().ok()?;
            let id = name.strip_prefix("installed-")?.strip_suffix(".json")?;
            load_installed(dir, id.parse().ok()?)
        })
        .collect();
    v.sort_by_key(|m| m.depot_id);
    v
}

struct Ctx<S> {
    job: Job<S>,
    old_chunks: HashMap<String, HashMap<Vec<u8>, (u64, u32)>>,
    old_sizes: HashMap<String, u64>,
    state: Mutex<State>,
    remaining: Vec<AtomicUsize>,
    saves: AtomicUsize,
}

impl<S: ChunkSource> Ctx<S> {
    fn depot(&self) -> u32 {
        self.job.manifest.depot_id
    }

    /// Same chunk (by SHA) at the same path in the old install? Read and check it.
    fn read_old(&self, file: &File, chunk: &Chunk) -> Option<Vec<u8>> {
        let (off, len) = *self.old_chunks.get(&file.path)?.get(&chunk.sha)?;
        let f = std::fs::File::open(self.job.dir.join(&file.path)).ok()?;
        let mut buf = vec![0u8; len as usize];
        f.read_exact_at(&mut buf, off).ok()?;
        sha1_matches(&buf, &chunk.sha).ok()?;
        Some(buf)
    }

    async fn plain(self: &Arc<Self>, fi: usize, ci: usize) -> Result<Vec<u8>, Error> {
        let file = &self.job.manifest.files[fi];
        let chunk = &file.chunks[ci];
        if !self.old_chunks.is_empty() {
            let me = self.clone();
            let local = tokio::task::spawn_blocking(move || {
                let f = &me.job.manifest.files[fi];
                me.read_old(f, &f.chunks[ci])
            })
            .await
            .map_err(join_err)?;
            if let Some(p) = local {
                return Ok(p);
            }
        }
        for attempt in 0..3 {
            let raw = self.job.source.chunk(self.depot(), &chunk.sha).await?;
            let (key, sha) = (self.job.key, chunk.sha.clone());
            match tokio::task::spawn_blocking(move || open_chunk(&key, &raw, &sha))
                .await
                .map_err(join_err)?
            {
                Ok(p) => return Ok(p),
                Err(e) if attempt == 2 => return Err(e),
                Err(e) => tracing::warn!(error = %e, "bad chunk, retrying"),
            }
        }
        Err(Error::Format)
    }

    /// Write the chunk, record it, and finish the file when it was the last chunk.
    fn commit(&self, fi: usize, ci: usize, plain: &[u8]) -> Result<(), Error> {
        let (dir, depot) = (&self.job.dir, self.depot());
        let file = &self.job.manifest.files[fi];
        let chunk = &file.chunks[ci];
        std::fs::OpenOptions::new()
            .write(true)
            .open(part_path(dir, &file.path))?
            .write_all_at(plain, chunk.offset)?;
        self.job
            .progress
            .done
            .fetch_add(plain.len() as u64, Relaxed);

        let mut st = lock(&self.state);
        st.done_chunks.insert(chunk_key(&file.path, chunk.offset));
        let finished = self.remaining[fi].fetch_sub(1, Relaxed) == 1;
        if finished {
            finish(&part_path(dir, &file.path), &dir.join(&file.path), file)?;
            for c in &file.chunks {
                st.done_chunks.remove(&chunk_key(&file.path, c.offset));
            }
            st.done_files.insert(file.path.clone());
            if !same_as_old(&self.old_chunks, &self.old_sizes, file) {
                st.changed = true;
            }
        }
        if finished || self.saves.fetch_add(1, Relaxed) % SAVE_EVERY == SAVE_EVERY - 1 {
            save_state(dir, depot, &st)?;
        }
        Ok(())
    }
}

/// True when an update rewrote `file` with the bytes the old version already had (same size,
/// same chunks at the same offsets).
fn same_as_old(
    old_chunks: &HashMap<String, HashMap<Vec<u8>, (u64, u32)>>,
    old_sizes: &HashMap<String, u64>,
    file: &File,
) -> bool {
    let (Some(chunks), Some(&size)) = (old_chunks.get(&file.path), old_sizes.get(&file.path))
    else {
        return false;
    };
    size == file.size
        && chunks.len() == file.chunks.len()
        && file
            .chunks
            .iter()
            .all(|c| chunks.get(&c.sha) == Some(&(c.offset, c.size_plain)))
}

/// Move a finished part file into place, executable when the manifest says so.
fn finish(part: &Path, target: &Path, file: &File) -> Result<(), Error> {
    if file.executable {
        std::fs::set_permissions(part, std::fs::Permissions::from_mode(0o755))?;
    }
    std::fs::rename(part, target)?;
    Ok(())
}

/// Resolve `target` (relative, '/' separators) from `from` without touching the disk.
/// None if it is absolute.
fn lexical_join(from: &Path, target: &str) -> Option<PathBuf> {
    if target.starts_with('/') {
        return None;
    }
    let mut p = from.to_path_buf();
    for c in target.split('/') {
        match c {
            "" | "." => {}
            ".." => {
                p.pop();
            }
            c => p.push(c),
        }
    }
    Some(p)
}

/// Create the manifest's symbolic links. Runs after every file is written, so no download
/// writes through a link. A link that would point outside `dir` is skipped (and removed):
/// later updates create folders through existing links.
fn make_links(dir: &Path, manifest: &Manifest) -> Result<(), Error> {
    let root = std::fs::canonicalize(dir)?;
    for f in &manifest.files {
        let Some(target) = &f.link_target else {
            continue;
        };
        let link = dir.join(&f.path);
        if let Some(p) = link.parent() {
            std::fs::create_dir_all(p)?;
        }
        let inside = |link: &Path| -> bool {
            let Some(parent) = link.parent().and_then(|p| std::fs::canonicalize(p).ok()) else {
                return false;
            };
            let lexical = lexical_join(&parent, target);
            parent.starts_with(&root)
                && lexical.is_some_and(|l| l.starts_with(&root))
                && std::fs::canonicalize(link).map_or(true, |r| r.starts_with(&root))
        };
        if !inside(&link) {
            tracing::warn!(path = %f.path, %target, "symlink leaves the install folder, skipped");
            continue;
        }
        match std::fs::symlink_metadata(&link) {
            Ok(m) if m.is_dir() => {
                tracing::warn!(path = %f.path, "a folder is in the way of a symlink, skipped");
                continue;
            }
            Ok(_) => std::fs::remove_file(&link)?,
            Err(_) => {}
        }
        std::os::unix::fs::symlink(target, &link)?;
        if !inside(&link) {
            let _ = std::fs::remove_file(&link);
            tracing::warn!(path = %f.path, %target, "symlink resolves outside, removed");
        }
    }
    Ok(())
}

fn join_err(e: tokio::task::JoinError) -> Error {
    Error::Io(std::io::Error::other(e))
}

/// Install or update. Returns `Err(Cancelled)` after `progress.cancel` is set; call again to resume.
pub async fn install<S: ChunkSource>(job: Job<S>) -> Result<(), Error> {
    let (dir, depot) = (job.dir.clone(), job.manifest.depot_id);
    let manifest = job.manifest.clone();
    for f in &manifest.files {
        safe_path(&f.path)?;
        let end = f
            .chunks
            .iter()
            .map(|c| c.offset + c.size_plain as u64)
            .max()
            .unwrap_or(0);
        if end > f.size {
            return Err(Error::Manifest(format!("chunk past end of {}", f.path)));
        }
    }
    std::fs::create_dir_all(dir.join(META_DIR))?;

    let mut state = load_state(&dir, depot);
    if state.manifest_id != manifest.manifest_id {
        state = State {
            manifest_id: manifest.manifest_id,
            changed: state.changed,
            ..Default::default()
        };
    }

    // Update: delete files the new version no longer has; index old chunks by SHA.
    let mut old_chunks: HashMap<String, HashMap<Vec<u8>, (u64, u32)>> = HashMap::new();
    let mut old_sizes: HashMap<String, u64> = HashMap::new();
    if let Some(old) = &job.old {
        let keep: HashSet<&str> = manifest.files.iter().map(|f| f.path.as_str()).collect();
        for f in old.files.iter().filter(|f| !keep.contains(f.path.as_str())) {
            if !f.is_dir && std::fs::remove_file(dir.join(&f.path)).is_ok() {
                state.changed = true;
            }
        }
        for f in old.files.iter().filter(|f| !f.is_dir) {
            safe_path(&f.path)?;
            let m = f
                .chunks
                .iter()
                .map(|c| (c.sha.clone(), (c.offset, c.size_plain)));
            old_chunks.insert(f.path.clone(), m.collect());
            old_sizes.insert(f.path.clone(), f.size);
        }
    }

    // Set up folders and part files; work out which chunks are left.
    let mut remaining = Vec::with_capacity(manifest.files.len());
    let mut todo: Vec<(usize, usize)> = Vec::new();
    let progress = job.progress.clone();
    for (fi, f) in manifest.files.iter().enumerate() {
        let target = dir.join(&f.path);
        let mut left = 0;
        if f.is_dir {
            std::fs::create_dir_all(&target)?;
        } else if f.link_target.is_some() {
            // made by make_links once the files are in place
        } else if state.done_files.contains(&f.path) {
            progress.done.fetch_add(f.size, Relaxed);
        } else {
            if let Some(p) = target.parent() {
                std::fs::create_dir_all(p)?;
            }
            let part = part_path(&dir, &f.path);
            let fh = std::fs::OpenOptions::new()
                .create(true)
                .truncate(false)
                .write(true)
                .open(&part)?;
            if fh.metadata()?.len() != f.size {
                fh.set_len(f.size)?;
            }
            for (ci, c) in f.chunks.iter().enumerate() {
                if state.done_chunks.contains(&chunk_key(&f.path, c.offset)) {
                    progress.done.fetch_add(c.size_plain as u64, Relaxed);
                } else {
                    left += 1;
                    todo.push((fi, ci));
                }
            }
            if left == 0 {
                finish(&part, &target, f)?;
                state.done_files.insert(f.path.clone());
                if !same_as_old(&old_chunks, &old_sizes, f) {
                    state.changed = true;
                }
            }
        }
        remaining.push(AtomicUsize::new(left));
    }
    save_state(&dir, depot, &state)?;

    // Each in-flight chunk holds ~2 MB (raw + decoded), so 64 caps this at ~130 MB.
    let sem = Arc::new(Semaphore::new(job.concurrency.clamp(1, 64)));
    let ctx = Arc::new(Ctx {
        job,
        old_chunks,
        old_sizes,
        state: Mutex::new(state),
        remaining,
        saves: AtomicUsize::new(0),
    });

    let mut set: JoinSet<Result<(), Error>> = JoinSet::new();
    let mut failure: Option<Error> = None;
    let reap = |r: Result<Result<(), Error>, tokio::task::JoinError>, f: &mut Option<Error>| {
        if let Err(e) = r.map_err(join_err).and_then(|x| x) {
            progress.cancel.store(true, Relaxed);
            f.get_or_insert(e);
        }
    };
    for (fi, ci) in todo {
        // Permit first: caps both connections and chunks held in memory.
        let permit = sem
            .clone()
            .acquire_owned()
            .await
            .map_err(|e| Error::Io(std::io::Error::other(e)))?;
        while let Some(r) = set.try_join_next() {
            reap(r, &mut failure);
        }
        if progress.cancel.load(Relaxed) {
            break;
        }
        let ctx = ctx.clone();
        set.spawn(async move {
            let _permit = permit;
            let plain = ctx.plain(fi, ci).await?;
            tokio::task::spawn_blocking(move || ctx.commit(fi, ci, &plain))
                .await
                .map_err(join_err)?
        });
    }
    while let Some(r) = set.join_next().await {
        reap(r, &mut failure);
    }

    save_state(&dir, depot, &lock(&ctx.state))?;
    if let Some(e) = failure {
        return Err(e);
    }
    if progress.cancel.load(Relaxed) {
        return Err(Error::Cancelled);
    }
    {
        let (dir, m) = (dir.clone(), manifest.clone());
        tokio::task::spawn_blocking(move || make_links(&dir, &m))
            .await
            .map_err(join_err)??;
    }
    let b = serde_json::to_vec(&*manifest).map_err(|e| Error::Manifest(e.to_string()))?;
    write_atomic(&meta(&dir, format!("installed-{depot}.json")), &b)?;
    let _ = std::fs::remove_file(meta(&dir, format!("state-{depot}.json")));
    Ok(())
}

/// Depot ids with unfinished work (resume state) in `dir`.
fn pending_depots(dir: &Path) -> Vec<u32> {
    let Ok(rd) = std::fs::read_dir(dir.join(META_DIR)) else {
        return Vec::new();
    };
    let mut v: Vec<u32> = rd
        .flatten()
        .filter_map(|e| {
            let name = e.file_name().into_string().ok()?;
            name.strip_prefix("state-")?
                .strip_suffix(".json")?
                .parse()
                .ok()
        })
        .collect();
    v.sort_unstable();
    v
}

/// True when an unfinished update in `dir` already replaced or deleted files of the installed
/// version, so stopping it cannot bring that version back.
pub fn update_changed(dir: &Path) -> bool {
    pending_depots(dir)
        .into_iter()
        .any(|d| load_state(dir, d).changed && load_installed(dir, d).is_some())
}

/// Throw away unfinished work in `dir`: every part file, the files an unfinished install
/// finished that the installed version (if any) does not have, and the resume state.
/// Installed depots are left alone; remove them with [`uninstall`]. Blocking.
pub fn discard_partial(dir: &Path) -> Result<(), Error> {
    for d in pending_depots(dir) {
        let st = load_state(dir, d);
        let installed: HashSet<String> = load_installed(dir, d)
            .map(|m| m.files.into_iter().map(|f| f.path).collect())
            .unwrap_or_default();
        for f in st.done_files.iter().filter(|f| !installed.contains(*f)) {
            let Ok(rel) = safe_path(f) else { continue };
            let p = dir.join(&rel);
            // Only plain files: a link or folder there is not ours to remove.
            if std::fs::symlink_metadata(&p).is_ok_and(|m| m.is_file()) {
                std::fs::remove_file(&p)?;
                for a in p.ancestors().skip(1).take_while(|a| *a != dir) {
                    if std::fs::remove_dir(a).is_err() {
                        break; // not empty
                    }
                }
            }
        }
        match std::fs::remove_file(meta(dir, format!("state-{d}.json"))) {
            Ok(()) => {}
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(e.into()),
        }
    }
    remove_parts(dir)?;
    let _ = std::fs::remove_dir(dir.join(META_DIR));
    let _ = std::fs::remove_dir(dir);
    Ok(())
}

/// Delete every `*.steamac-part` file under `dir`, then folders this emptied (folders that
/// were empty before stay). Never follows links. True if anything was removed.
fn remove_parts(dir: &Path) -> Result<bool, Error> {
    let Ok(rd) = std::fs::read_dir(dir) else {
        return Ok(false);
    };
    let mut any = false;
    for e in rd.flatten() {
        let Ok(t) = e.file_type() else { continue };
        let p = e.path();
        if t.is_dir() {
            if remove_parts(&p)? {
                any = true;
                let _ = std::fs::remove_dir(&p); // fails unless empty
            }
        } else if t.is_file() && e.file_name().to_string_lossy().ends_with(".steamac-part") {
            std::fs::remove_file(&p)?;
            any = true;
        }
    }
    Ok(any)
}

/// Check every file against the manifest. Returns paths that are missing or wrong.
/// Blocking: call it from `spawn_blocking`.
pub fn verify(dir: &Path, manifest: &Manifest, progress: &Progress) -> Result<Vec<String>, Error> {
    let mut bad = Vec::new();
    for f in manifest
        .files
        .iter()
        .filter(|f| !f.is_dir && f.link_target.is_none())
    {
        safe_path(&f.path)?;
        let ok = (|| -> std::io::Result<bool> {
            let fh = match std::fs::File::open(dir.join(&f.path)) {
                Ok(h) => h,
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(false),
                Err(e) => return Err(e),
            };
            if fh.metadata()?.len() != f.size {
                return Ok(false);
            }
            for c in &f.chunks {
                if progress.cancel.load(Relaxed) {
                    return Ok(true);
                }
                let mut buf = vec![0u8; c.size_plain as usize];
                fh.read_exact_at(&mut buf, c.offset)?;
                if sha1_matches(&buf, &c.sha).is_err() {
                    return Ok(false);
                }
                progress.done.fetch_add(buf.len() as u64, Relaxed);
            }
            Ok(true)
        })()?;
        if !ok {
            bad.push(f.path.clone());
        }
    }
    if progress.cancel.load(Relaxed) {
        return Err(Error::Cancelled);
    }
    Ok(bad)
}

/// Verify, delete bad files, download them again. Returns what was bad.
pub async fn repair<S: ChunkSource>(job: Job<S>) -> Result<Vec<String>, Error> {
    let (dir, m, progress) = (job.dir.clone(), job.manifest.clone(), job.progress.clone());
    let bad = {
        let (dir, m, p) = (dir.clone(), m.clone(), progress.clone());
        tokio::task::spawn_blocking(move || verify(&dir, &m, &p))
            .await
            .map_err(join_err)??
    };
    progress.done.store(0, Relaxed);
    if bad.is_empty() {
        return Ok(bad);
    }
    let badset: HashSet<&String> = bad.iter().collect();
    let mut st = State {
        manifest_id: m.manifest_id,
        ..Default::default()
    };
    for f in m
        .files
        .iter()
        .filter(|f| !f.is_dir && f.link_target.is_none())
    {
        if badset.contains(&f.path) {
            let _ = std::fs::remove_file(dir.join(&f.path));
            let _ = std::fs::remove_file(part_path(&dir, &f.path));
        } else {
            st.done_files.insert(f.path.clone());
        }
    }
    std::fs::create_dir_all(dir.join(META_DIR))?;
    save_state(&dir, m.depot_id, &st)?;
    install(job).await?;
    Ok(bad)
}

/// Delete the files this depot installed, then empty folders. Never removes unknown files.
pub fn uninstall(dir: &Path, manifest: &Manifest) -> Result<(), Error> {
    let mut dirs = Vec::new();
    for f in &manifest.files {
        let rel = safe_path(&f.path)?;
        let p = dir.join(&rel);
        if f.is_dir {
            dirs.push(p);
            continue;
        }
        for target in [p.clone(), part_path(dir, &rel)] {
            match std::fs::remove_file(target) {
                Ok(()) => {}
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                Err(e) => return Err(e.into()),
            }
        }
        // Every folder up to the install root: manifests do not always list them.
        dirs.extend(
            p.ancestors()
                .skip(1)
                .take_while(|a| a.starts_with(dir) && *a != dir)
                .map(Path::to_path_buf),
        );
    }
    dirs.sort();
    dirs.dedup();
    let id = manifest.depot_id;
    for n in [format!("state-{id}.json"), format!("installed-{id}.json")] {
        let _ = std::fs::remove_file(meta(dir, n));
    }
    dirs.sort_by_key(|d| std::cmp::Reverse(d.components().count()));
    for d in dirs.iter().chain([&dir.join(META_DIR), &dir.to_path_buf()]) {
        let _ = std::fs::remove_dir(d); // fails if not empty: that is the point
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::crypto::test_pack::pack;
    use sha1::{Digest, Sha1};

    const KEY: DepotKey = [5u8; 32];
    const CHUNK: usize = 1000;

    /// Serves packed chunks from memory; can trip `cancel` after N requests.
    struct Fake {
        chunks: HashMap<Vec<u8>, Vec<u8>>,
        calls: AtomicUsize,
        stop_after: usize,
        progress: Arc<Progress>,
    }
    impl ChunkSource for Fake {
        async fn chunk(&self, _: u32, sha: &[u8]) -> Result<Vec<u8>, Error> {
            if self.calls.fetch_add(1, Relaxed) + 1 >= self.stop_after {
                self.progress.cancel.store(true, Relaxed);
            }
            self.chunks
                .get(sha)
                .cloned()
                .ok_or_else(|| Error::Http("missing chunk".into()))
        }
    }

    fn depot(id: u64, files: &[(&str, Vec<u8>)]) -> (Manifest, HashMap<Vec<u8>, Vec<u8>>) {
        let mut served = HashMap::new();
        let files = files
            .iter()
            .map(|(path, data)| {
                let chunks = data
                    .chunks(CHUNK)
                    .enumerate()
                    .map(|(i, p)| {
                        let sha = Sha1::digest(p).to_vec();
                        let raw = pack(&KEY, p);
                        let c = Chunk {
                            sha: sha.clone(),
                            offset: (i * CHUNK) as u64,
                            size_plain: p.len() as u32,
                            size_stored: raw.len() as u32,
                        };
                        served.insert(sha, raw);
                        c
                    })
                    .collect();
                File {
                    path: path.to_string(),
                    size: data.len() as u64,
                    is_dir: false,
                    chunks,
                    executable: path.ends_with(".exe"),
                    link_target: None,
                }
            })
            .collect();
        (
            Manifest {
                depot_id: 1,
                manifest_id: id,
                files,
            },
            served,
        )
    }

    fn data(seed: u8, len: usize) -> Vec<u8> {
        (0..len)
            .map(|i| (i as u8).wrapping_mul(seed).wrapping_add(i as u8 >> 3))
            .collect()
    }

    fn job(
        m: &Manifest,
        old: Option<&Manifest>,
        served: HashMap<Vec<u8>, Vec<u8>>,
        dir: &Path,
        stop_after: usize,
    ) -> (Job<Fake>, Arc<Fake>) {
        let progress = Arc::new(Progress::default());
        let fake = Arc::new(Fake {
            chunks: served,
            calls: 0.into(),
            stop_after,
            progress: progress.clone(),
        });
        let j = Job {
            source: fake.clone(),
            manifest: Arc::new(m.clone()),
            old: old.map(|o| Arc::new(o.clone())),
            key: KEY,
            dir: dir.to_path_buf(),
            concurrency: 4,
            progress,
        };
        (j, fake)
    }

    fn files_v1() -> Vec<(&'static str, Vec<u8>)> {
        vec![
            ("game.exe", data(3, 5500)),
            ("data/level1.pak", data(7, 12_345)),
            ("data/deep/x.bin", data(11, 900)),
            ("empty.txt", vec![]),
        ]
    }

    fn assert_matches(dir: &Path, files: &[(&str, Vec<u8>)]) {
        for (p, d) in files {
            assert_eq!(&std::fs::read(dir.join(p)).unwrap(), d, "{p}");
        }
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn fresh_install() {
        let t = tempfile::tempdir().unwrap();
        let files = files_v1();
        let (m, served) = depot(1, &files);
        let (j, _) = job(&m, None, served, t.path(), usize::MAX);
        let p = j.progress.clone();
        install(j).await.unwrap();
        assert_matches(t.path(), &files);
        assert_eq!(
            p.done.load(Relaxed),
            files.iter().map(|f| f.1.len() as u64).sum::<u64>()
        );
        assert!(!t.path().join("game.exe.steamac-part").exists());
        assert_eq!(load_installed(t.path(), 1), Some(m));
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn resume_after_cancel() {
        let t = tempfile::tempdir().unwrap();
        let files = files_v1();
        let (m, served) = depot(1, &files);
        let total_chunks: usize = m.files.iter().map(|f| f.chunks.len()).sum();
        let (j, _) = job(&m, None, served.clone(), t.path(), 5);
        assert!(matches!(install(j).await, Err(Error::Cancelled)));
        assert!(load_installed(t.path(), 1).is_none());

        let (j, fake) = job(&m, None, served, t.path(), usize::MAX);
        install(j).await.unwrap();
        assert!(
            fake.calls.load(Relaxed) < total_chunks,
            "resume must skip finished chunks"
        );
        assert_matches(t.path(), &files);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn verify_and_repair() {
        let t = tempfile::tempdir().unwrap();
        let files = files_v1();
        let (m, served) = depot(1, &files);
        let (j, _) = job(&m, None, served.clone(), t.path(), usize::MAX);
        install(j).await.unwrap();
        assert!(verify(t.path(), &m, &Progress::default())
            .unwrap()
            .is_empty());

        let mut bytes = std::fs::read(t.path().join("data/level1.pak")).unwrap();
        bytes[4321] ^= 0xFF;
        std::fs::write(t.path().join("data/level1.pak"), bytes).unwrap();
        std::fs::remove_file(t.path().join("game.exe")).unwrap();
        let bad = verify(t.path(), &m, &Progress::default()).unwrap();
        assert_eq!(bad, vec!["game.exe", "data/level1.pak"]);

        let (j, _) = job(&m, None, served, t.path(), usize::MAX);
        assert_eq!(repair(j).await.unwrap(), bad);
        assert_matches(t.path(), &files);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn update_downloads_only_changes() {
        let t = tempfile::tempdir().unwrap();
        let v1 = files_v1();
        let (m1, served1) = depot(1, &v1);
        let (j, _) = job(&m1, None, served1, t.path(), usize::MAX);
        install(j).await.unwrap();

        // v2: one chunk of level1 changed, x.bin removed, new file added.
        let mut lvl = v1[1].1.clone();
        lvl[2500] ^= 0x55;
        let v2 = vec![
            v1[0].clone(),
            ("data/level1.pak", lvl),
            ("new.txt", data(2, 1500)),
            v1[3].clone(),
        ];
        let (m2, served2) = depot(2, &v2);
        // Only chunks absent from v1 may be requested.
        let old_shas: HashSet<_> = m1
            .files
            .iter()
            .flat_map(|f| f.chunks.iter().map(|c| c.sha.clone()))
            .collect();
        let only_new: HashMap<_, _> = served2
            .into_iter()
            .filter(|(k, _)| !old_shas.contains(k))
            .collect();
        let want = only_new.len();
        let (j, fake) = job(&m2, Some(&m1), only_new, t.path(), usize::MAX);
        install(j).await.unwrap();
        assert_eq!(fake.calls.load(Relaxed), want);
        assert_matches(t.path(), &v2);
        assert!(!t.path().join("data/deep/x.bin").exists());
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn discard_fresh_install_leaves_only_user_files() {
        let t = tempfile::tempdir().unwrap();
        let files = files_v1();
        let (m, served) = depot(1, &files);
        let (j, _) = job(&m, None, served, t.path(), 6);
        assert!(matches!(install(j).await, Err(Error::Cancelled)));
        std::fs::write(t.path().join("data/user.cfg"), b"mine").unwrap();
        assert!(!update_changed(t.path()));
        discard_partial(t.path()).unwrap();
        assert!(t.path().join("data/user.cfg").exists());
        let mut left: Vec<_> = walk(t.path());
        left.sort();
        assert_eq!(left, vec!["data/user.cfg".to_string()]);
    }

    fn walk(dir: &Path) -> Vec<String> {
        let mut out = Vec::new();
        let mut stack = vec![dir.to_path_buf()];
        while let Some(d) = stack.pop() {
            for e in std::fs::read_dir(&d).unwrap().flatten() {
                if e.file_type().unwrap().is_dir() {
                    stack.push(e.path());
                } else {
                    let rel = e.path().strip_prefix(dir).unwrap().to_owned();
                    out.push(rel.to_string_lossy().into_owned());
                }
            }
        }
        out
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn cancelled_update_rolls_back_only_while_untouched() {
        let t = tempfile::tempdir().unwrap();
        let v1 = files_v1();
        let (m1, served1) = depot(1, &v1);
        let (j, _) = job(&m1, None, served1, t.path(), usize::MAX);
        install(j).await.unwrap();

        // v2 changes only level1.pak; everything else is the same.
        let mut lvl = v1[1].1.clone();
        lvl[100] ^= 0x55;
        let v2 = vec![v1[0].clone(), ("data/level1.pak", lvl), v1[2].clone()];
        let (m2, served2) = depot(2, &v2);

        // Stopped before anything was fetched: unchanged files may be rewritten, but the old
        // version is intact.
        let (j, _) = job(&m2, Some(&m1), served2.clone(), t.path(), 1);
        j.progress.cancel.store(true, Relaxed);
        assert!(matches!(install(j).await, Err(Error::Cancelled)));
        // empty.txt is gone from v2, so the update deleted it: no way back.
        assert!(update_changed(t.path()));

        // Same, but v2 keeps every file and only changes one: nothing changed yet.
        let t2 = tempfile::tempdir().unwrap();
        let (j, _) = job(&m1, None, depot(1, &v1).1, t2.path(), usize::MAX);
        install(j).await.unwrap();
        let mut lvl = v1[1].1.clone();
        lvl[100] ^= 0x55;
        let v3 = vec![
            v1[0].clone(),
            ("data/level1.pak", lvl),
            v1[2].clone(),
            v1[3].clone(),
        ];
        let (m3, served3) = depot(3, &v3);
        let (j, _) = job(&m3, Some(&m1), served3.clone(), t2.path(), 1);
        j.progress.cancel.store(true, Relaxed);
        assert!(matches!(install(j).await, Err(Error::Cancelled)));
        assert!(!update_changed(t2.path()));
        discard_partial(t2.path()).unwrap();
        assert_matches(t2.path(), &v1);
        assert_eq!(load_installed(t2.path(), 1), Some(m1.clone()));
        assert!(!t2.path().join("data/level1.pak.steamac-part").exists());

        // Let it finish the changed file: now the old version is gone.
        let (j, _) = job(&m3, Some(&m1), served3, t2.path(), usize::MAX);
        install(j).await.unwrap();
        assert_matches(t2.path(), &v3);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn bad_chunk_data_fails() {
        let t = tempfile::tempdir().unwrap();
        let files = files_v1();
        let (m, mut served) = depot(1, &files);
        for v in served.values_mut() {
            *v = pack(&KEY, b"wrong data"); // valid crypto, wrong SHA
        }
        let (j, _) = job(&m, None, served, t.path(), usize::MAX);
        assert!(matches!(install(j).await, Err(Error::Sha1)));
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn uninstall_removes_only_ours() {
        let t = tempfile::tempdir().unwrap();
        let files = files_v1();
        let (m, served) = depot(1, &files);
        let (j, _) = job(&m, None, served, t.path(), usize::MAX);
        install(j).await.unwrap();
        std::fs::write(t.path().join("data/user-save.dat"), b"keep me").unwrap();
        uninstall(t.path(), &m).unwrap();
        assert!(!t.path().join("game.exe").exists());
        assert!(t.path().join("data/user-save.dat").exists());
        assert!(!t.path().join(".steamac").exists());
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn sets_exec_bit_and_makes_safe_links() {
        let t = tempfile::tempdir().unwrap();
        let files = files_v1();
        let (mut m, served) = depot(1, &files);
        let link = |path: &str, target: &str| File {
            path: path.into(),
            size: 0,
            is_dir: false,
            chunks: vec![],
            executable: false,
            link_target: Some(target.into()),
        };
        m.files.push(link("data/current", "deep/x.bin"));
        m.files
            .push(link("Game.app/Contents/MacOS/up", "../../../game.exe"));
        m.files.push(link("escape", "../outside"));
        m.files.push(link("abs", "/etc/hosts"));
        let (j, _) = job(&m, None, served, t.path(), usize::MAX);
        install(j).await.unwrap();
        let mode = |p: &str| {
            std::fs::metadata(t.path().join(p))
                .unwrap()
                .permissions()
                .mode()
                & 0o777
        };
        assert_eq!(mode("game.exe"), 0o755);
        assert_ne!(mode("data/level1.pak") & 0o111, 0o111);
        assert_eq!(
            std::fs::read(t.path().join("data/current")).unwrap(),
            files[2].1
        );
        assert_eq!(
            std::fs::read(t.path().join("Game.app/Contents/MacOS/up")).unwrap(),
            files[0].1
        );
        assert!(std::fs::symlink_metadata(t.path().join("escape")).is_err());
        assert!(std::fs::symlink_metadata(t.path().join("abs")).is_err());
        // verify ignores links; uninstall removes them.
        assert!(verify(t.path(), &m, &Progress::default())
            .unwrap()
            .is_empty());
        uninstall(t.path(), &m).unwrap();
        assert!(!t.path().exists());
    }

    #[test]
    fn rejects_unsafe_manifest() {
        let t = tempfile::tempdir().unwrap();
        let m = Manifest {
            depot_id: 1,
            manifest_id: 1,
            files: vec![File {
                path: "../evil".into(),
                size: 0,
                is_dir: false,
                chunks: vec![],
                executable: false,
                link_target: None,
            }],
        };
        assert!(uninstall(t.path(), &m).is_err());
    }
}
