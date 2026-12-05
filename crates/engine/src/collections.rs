//! Keeps favourites, hidden games and collections in step with the user's Steam collections
//! (see `steam::collections`). shelves.json stays the local truth the UI works from; this module
//! merges Steam's copy into it at sign-in and pushes local edits back shortly after each change.
//!
//! The merge is three-way: `collections-sync.json` remembers every Steam collection as it was
//! after the last good sync, so an app removed on one side is removed, an app added on either side
//! is added, and a collection deleted on one side is deleted on the other only if the other side
//! did not change it meanwhile. Without that memory (first sync) membership is the union.
//! Games added from disk (`is_local` ids) never go to Steam; they stay in the local lists only.
//! Dynamic (filter-based) Steam collections and keys we cannot parse are never touched.
use crate::{is_local, Collection, Error, Event, Shelves};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering::SeqCst};
use std::sync::OnceLock;
use std::time::Duration;
use steam::collections::{
    self as sc, Collections, Entry, SteamCollection, FAVORITE_KEY, HIDDEN_KEY,
};
use steam::steam_vent::{Connection, ConnectionTrait};

const STATE_FILE: &str = "collections-sync.json";
/// Consecutive failures before the user hears about it.
const NOTICE_AFTER: u32 = 3;

/// A Steam collection as it was after the last successful sync.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub(crate) struct Base {
    pub name: String,
    pub apps: Vec<u32>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
struct SyncState {
    /// Whose Steam collections `base` describes.
    steamid: u64,
    base: BTreeMap<String, Base>,
}

/// What a sync does: the new local state, the writes for Steam, and the new memory.
#[derive(Debug)]
pub(crate) struct Plan {
    pub shelves: Shelves,
    pub upload: Vec<Entry>,
    pub base: BTreeMap<String, Base>,
}

/// Collection names as `store::clean_shelves` keeps them, so long Steam names still match.
fn norm(name: &str) -> String {
    let n: String = name.trim().chars().take(64).collect();
    n.trim_end().to_string()
}

fn steam_ids(v: &[u32]) -> Vec<u32> {
    v.iter().copied().filter(|&i| !is_local(i)).collect()
}

/// `merged` plus the local-only games of `orig`, which Steam never sees.
fn with_local(mut merged: Vec<u32>, orig: &[u32]) -> Vec<u32> {
    merged.extend(orig.iter().copied().filter(|&i| is_local(i)));
    merged
}

fn same(a: &[u32], b: &[u32]) -> bool {
    a.iter().collect::<HashSet<_>>() == b.iter().collect::<HashSet<_>>()
}

/// Three-way membership merge in local order, then what only Steam has. An app in `base` stays
/// only if both sides still have it; any other app from either side is kept.
fn merge3(local: &[u32], remote: &[u32], base: Option<&[u32]>) -> Vec<u32> {
    let (l, r): (HashSet<u32>, HashSet<u32>) = (
        local.iter().copied().collect(),
        remote.iter().copied().collect(),
    );
    let b: HashSet<u32> = base.unwrap_or_default().iter().copied().collect();
    let mut seen = HashSet::new();
    local
        .iter()
        .chain(remote)
        .copied()
        .filter(|x| !b.contains(x) || (l.contains(x) && r.contains(x)))
        .filter(|x| seen.insert(*x))
        .collect()
}

/// Merge Steam's collections with the local shelves. Pure; `ts` is the write timestamp.
pub(crate) fn plan(
    local: &Shelves,
    remote: &Collections,
    base: &BTreeMap<String, Base>,
    ts: u32,
    new_id: &mut dyn FnMut() -> String,
) -> Plan {
    // Empty local shelves next to a non-empty memory most likely means shelves.json was lost:
    // take Steam's state as is rather than read it as "the user deleted everything".
    let fresh =
        local.favorites.is_empty() && local.hidden.is_empty() && local.collections.is_empty();
    let none = BTreeMap::new();
    let base = if fresh { &none } else { base };
    let mut upload = Vec::new();
    let mut new_base = BTreeMap::new();

    let mut system = |key: &str, id: &str, default_name: &str, list: &[u32]| -> Vec<u32> {
        let l = steam_ids(list);
        let rc = remote.collections.get(key);
        let merged = match rc {
            Some(rc) => merge3(&l, &rc.apps, base.get(key).map(|b| b.apps.as_slice())),
            None => l,
        };
        let changed = match rc {
            Some(rc) => !same(&rc.apps, &merged),
            None => !merged.is_empty(),
        };
        if changed {
            let name = rc.map_or(default_name, |r| r.name.as_str());
            let value = sc::collection_value(rc.map(|r| &r.raw), id, name, &merged);
            upload.push(sc::put(key, value, ts));
        }
        new_base.insert(
            key.to_string(),
            Base {
                name: String::new(),
                apps: merged.clone(),
            },
        );
        with_local(merged, list)
    };
    let favorites = system(FAVORITE_KEY, "favorite", "Favorites", &local.favorites);
    let hidden = system(HIDDEN_KEY, "hidden", "Hidden", &local.hidden);

    let n = local.collections.len();
    let mut used = vec![false; n];
    let mut assigned: Vec<Option<Collection>> = vec![None; n];
    let mut from_steam = Vec::new();
    let mut to_delete: Vec<&SteamCollection> = Vec::new();
    let find = |used: &[bool], name: &str| {
        local
            .collections
            .iter()
            .enumerate()
            .position(|(i, c)| !used[i] && c.name == name)
    };

    for (key, rc) in &remote.collections {
        if key == FAVORITE_KEY || key == HIDDEN_KEY || rc.dynamic {
            continue;
        }
        let rname = norm(&rc.name);
        let b = base.get(key);
        let li = b
            .and_then(|b| find(&used, &b.name))
            .or_else(|| find(&used, &rname));
        match (li, b) {
            (Some(i), b) => {
                used[i] = true;
                let lc = &local.collections[i];
                let name = match b {
                    Some(b) if b.name != rname => rname.clone(), // renamed on Steam
                    _ => lc.name.clone(),
                };
                let apps = merge3(
                    &steam_ids(&lc.appids),
                    &rc.apps,
                    b.map(|b| b.apps.as_slice()),
                );
                if name != rname || !same(&apps, &rc.apps) {
                    // Keep Steam's exact name unless it really changed.
                    let up_name = if name == rname { &rc.name } else { &name };
                    let value = sc::collection_value(Some(&rc.raw), &rc.id, up_name, &apps);
                    upload.push(sc::put(key, value, ts));
                }
                new_base.insert(
                    key.clone(),
                    Base {
                        name: name.clone(),
                        apps: apps.clone(),
                    },
                );
                assigned[i] = Some(Collection {
                    name,
                    appids: with_local(apps, &lc.appids),
                });
            }
            (None, Some(b)) if b.name == rname && same(&b.apps, &rc.apps) => {
                // Removed here, untouched on Steam since the last sync.
                to_delete.push(rc);
            }
            _ => {
                // New on Steam, or changed there after it was removed here: Steam's copy wins.
                new_base.insert(
                    key.clone(),
                    Base {
                        name: rname.clone(),
                        apps: rc.apps.clone(),
                    },
                );
                from_steam.push(Collection {
                    name: rname,
                    appids: rc.apps.clone(),
                });
            }
        }
    }

    let mut collections = Vec::new();
    for (i, lc) in local.collections.iter().enumerate() {
        if let Some(c) = assigned[i].take() {
            collections.push(c);
            continue;
        }
        let l = steam_ids(&lc.appids);
        let deleted_on_steam = base
            .iter()
            .any(|(k, b)| b.name == lc.name && remote.deleted.contains(k) && same(&b.apps, &l));
        if deleted_on_steam {
            continue;
        }
        if let Some(p) = to_delete.iter().position(|rc| same(&rc.apps, &l)) {
            // Same apps as one removed here: a rename.
            let rc = to_delete.remove(p);
            let value = sc::collection_value(Some(&rc.raw), &rc.id, &lc.name, &l);
            upload.push(sc::put(&rc.key, value, ts));
            new_base.insert(
                rc.key.clone(),
                Base {
                    name: lc.name.clone(),
                    apps: l,
                },
            );
            collections.push(lc.clone());
            continue;
        }
        let clashes_dynamic = remote
            .collections
            .values()
            .any(|rc| rc.dynamic && norm(&rc.name) == lc.name);
        let only_local_games = l.is_empty() && !lc.appids.is_empty();
        if !clashes_dynamic && !only_local_games {
            let id = new_id();
            let key = sc::key_for_id(&id);
            upload.push(sc::put(
                &key,
                sc::collection_value(None, &id, &lc.name, &l),
                ts,
            ));
            new_base.insert(
                key,
                Base {
                    name: lc.name.clone(),
                    apps: l,
                },
            );
        }
        collections.push(lc.clone());
    }
    for rc in to_delete {
        upload.push(sc::delete(&rc.key, ts));
    }
    collections.extend(from_steam);

    Plan {
        shelves: Shelves {
            favorites,
            hidden,
            collections,
        },
        upload,
        base: new_base,
    }
}

// ---- background sync -----------------------------------------------------------------------

type ConnFn = Box<dyn Fn() -> Option<Connection> + Send + Sync>;

struct Syncer {
    support: PathBuf,
    ev: async_channel::Sender<Event>,
    conn: ConnFn,
    /// Bumped by every request; a delayed run that is no longer the latest gives way.
    generation: AtomicU64,
    running: tokio::sync::Mutex<()>,
    failures: AtomicU32,
    noticed: AtomicBool,
}

static SYNC: OnceLock<Syncer> = OnceLock::new();

/// Set up once at engine start. `conn` returns the current connection, if signed in.
pub(crate) fn init(
    support: PathBuf,
    ev: async_channel::Sender<Event>,
    conn: impl Fn() -> Option<Connection> + Send + Sync + 'static,
) {
    let _ = SYNC.set(Syncer {
        support,
        ev,
        conn: Box::new(conn),
        generation: AtomicU64::new(0),
        running: tokio::sync::Mutex::const_new(()),
        failures: AtomicU32::new(0),
        noticed: AtomicBool::new(false),
    });
}

/// Sync after `delay`; another request within the delay replaces this one (debounce).
pub(crate) fn sync_soon(delay: Duration) {
    let Some(s) = SYNC.get() else { return };
    let mine = s.generation.fetch_add(1, SeqCst) + 1;
    tokio::spawn(async move {
        tokio::time::sleep(delay).await;
        if s.generation.load(SeqCst) == mine {
            s.run().await;
        }
    });
}

fn now() -> u32 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| u32::try_from(d.as_secs()).unwrap_or(u32::MAX))
}

fn load_state(dir: &Path) -> SyncState {
    std::fs::read(dir.join(STATE_FILE))
        .ok()
        .and_then(|b| serde_json::from_slice(&b).ok())
        .unwrap_or_default()
}

fn save_state(dir: &Path, s: &SyncState) -> Result<(), Error> {
    let b = serde_json::to_vec_pretty(s).map_err(|e| Error::Other(e.to_string()))?;
    crate::store::write_atomic(&dir.join(STATE_FILE), &b)
}

async fn blocking<T: Send + 'static>(f: impl FnOnce() -> T + Send + 'static) -> Result<T, Error> {
    tokio::task::spawn_blocking(f)
        .await
        .map_err(|e| Error::Other(e.to_string()))
}

impl Syncer {
    async fn run(&'static self) {
        let _one_at_a_time = self.running.lock().await;
        // Offline or signed out: the next sign-in syncs.
        let Some(conn) = (self.conn)() else { return };
        match self.sync(&conn).await {
            Ok(()) => {
                self.failures.store(0, SeqCst);
                self.noticed.store(false, SeqCst);
            }
            Err(e) => {
                let n = self.failures.fetch_add(1, SeqCst) + 1;
                tracing::warn!(error = %e, failures = n, "collections sync failed");
                if n >= NOTICE_AFTER && !self.noticed.swap(true, SeqCst) {
                    let _ = self.ev.try_send(Event::Notice(format!(
                        "Could not sync collections with Steam ({e}). They are kept on this Mac \
                         and will sync when Steam is reachable."
                    )));
                }
                // 30 s, 1 min, 2 min, ... up to 10 min.
                let secs = 30u64.saturating_mul(1 << (n - 1).min(5)).min(600);
                sync_soon(Duration::from_secs(secs));
            }
        }
    }

    async fn sync(&self, conn: &Connection) -> Result<(), Error> {
        let steamid = conn.steam_id().steam64();
        let dir = self.support.clone();
        let (mut local, mut state) =
            blocking(move || (crate::store::load_shelves(&dir), load_state(&dir))).await?;
        if state.steamid != steamid {
            state = SyncState {
                steamid,
                base: BTreeMap::new(),
            };
        }
        for attempt in 0..2 {
            let remote = sc::fetch(conn).await?;
            let ts = sc::write_timestamp(remote.latest_timestamp, now());
            let p = plan(&local, &remote, &state.base, ts, &mut sc::new_id);
            let shelves = crate::store::clean_shelves(p.shelves);
            tracing::info!(
                steam = remote.collections.len(),
                local = shelves.collections.len(),
                writes = p.upload.len(),
                "collections sync"
            );
            if shelves != local {
                let dir = self.support.clone();
                let (before, saved) = (local.clone(), shelves.clone());
                let wrote = blocking(move || {
                    // The UI changed the shelves meanwhile: leave them; its own sync follows.
                    if crate::store::load_shelves(&dir) != before {
                        return Ok(false);
                    }
                    crate::store::save_shelves(&dir, &saved).map(|()| true)
                })
                .await??;
                if !wrote {
                    return Ok(());
                }
                let _ = self.ev.try_send(Event::Shelves(shelves.clone()));
                local = shelves;
            }
            if !p.upload.is_empty() {
                match sc::upload(conn, sc::NS_USER_COLLECTIONS, remote.version, &p.upload).await {
                    Ok(_) => {}
                    // Someone else wrote first: merge again on top of their change.
                    Err(e) if attempt == 0 && sc::is_conflict(&e) => continue,
                    Err(e) => return Err(e.into()),
                }
            }
            state.base = p.base;
            let (dir, st) = (self.support.clone(), state);
            return blocking(move || save_state(&dir, &st)).await?;
        }
        Err(Error::Other(
            "Steam kept reporting conflicting changes.".into(),
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::LOCAL_BIT;

    fn col(key: &str, name: &str, apps: &[u32]) -> SteamCollection {
        let id = key.trim_start_matches(sc::KEY_PREFIX);
        SteamCollection {
            key: key.into(),
            id: id.into(),
            name: name.into(),
            apps: apps.to_vec(),
            dynamic: false,
            timestamp: 100,
            raw: serde_json::json!({"id": id, "name": name, "added": apps, "removed": []}),
        }
    }

    fn remote(cols: Vec<SteamCollection>) -> Collections {
        Collections {
            version: 10,
            collections: cols.into_iter().map(|c| (c.key.clone(), c)).collect(),
            deleted: Default::default(),
            latest_timestamp: 100,
        }
    }

    fn base(items: &[(&str, &str, &[u32])]) -> BTreeMap<String, Base> {
        items
            .iter()
            .map(|(k, n, a)| {
                (
                    k.to_string(),
                    Base {
                        name: n.to_string(),
                        apps: a.to_vec(),
                    },
                )
            })
            .collect()
    }

    fn c(name: &str, apps: &[u32]) -> Collection {
        Collection {
            name: name.into(),
            appids: apps.to_vec(),
        }
    }

    fn ids() -> impl FnMut() -> String {
        let mut n = 0;
        move || {
            n += 1;
            format!("uc-new{n}")
        }
    }

    fn value(e: &Entry) -> serde_json::Value {
        serde_json::from_str(e.value.as_deref().unwrap()).unwrap()
    }

    const K1: &str = "user-collections.uc-AAAAAAAAAAAA";

    #[test]
    fn merge3_cases() {
        assert_eq!(merge3(&[1, 2], &[2, 3], None), vec![1, 2, 3]);
        // 1 removed locally, 4 removed on Steam, 5 added on Steam, 6 added locally.
        assert_eq!(
            merge3(&[2, 3, 6, 4], &[1, 2, 3, 5], Some(&[1, 2, 3, 4])),
            vec![2, 3, 6, 5]
        );
    }

    #[test]
    fn first_sync_unions_and_uploads_local_only() {
        let local = Shelves {
            favorites: vec![10, LOCAL_BIT | 1],
            hidden: vec![],
            collections: vec![c("RPG", &[20, 21]), c("Mine", &[LOCAL_BIT | 2])],
        };
        let r = remote(vec![
            col(FAVORITE_KEY, "Favorites", &[11]),
            col(K1, "RPG", &[21, 22]),
            col("user-collections.uc-BBBBBBBBBBBB", "Co-op", &[30]),
        ]);
        let p = plan(&local, &r, &BTreeMap::new(), 101, &mut ids());
        assert_eq!(p.shelves.favorites, vec![10, 11, LOCAL_BIT | 1]);
        assert_eq!(
            p.shelves.collections,
            vec![
                c("RPG", &[20, 21, 22]),
                c("Mine", &[LOCAL_BIT | 2]),
                c("Co-op", &[30])
            ]
        );
        let keys: Vec<&str> = p.upload.iter().map(|e| e.key.as_str()).collect();
        // Favourites and RPG gained apps; "Mine" holds only local games so stays local;
        // hidden is empty on both sides.
        assert_eq!(keys, vec![FAVORITE_KEY, K1]);
        assert_eq!(value(&p.upload[0])["added"], serde_json::json!([10, 11]));
        assert_eq!(
            value(&p.upload[1])["added"],
            serde_json::json!([20, 21, 22])
        );
        assert!(p.upload.iter().all(|e| e.timestamp == 101));
        assert!(!p
            .upload
            .iter()
            .any(|e| value(e)["added"]
                .as_array()
                .unwrap()
                .iter()
                .any(|x| x.as_u64().unwrap() as u32 & LOCAL_BIT != 0)));
    }

    #[test]
    fn new_local_collection_is_created() {
        let local = Shelves {
            collections: vec![c("Indie", &[5, LOCAL_BIT | 3])],
            ..Default::default()
        };
        let p = plan(&local, &remote(vec![]), &BTreeMap::new(), 101, &mut ids());
        assert_eq!(p.upload.len(), 1);
        assert_eq!(p.upload[0].key, "user-collections.uc-new1");
        assert_eq!(
            value(&p.upload[0]),
            serde_json::json!({"id":"uc-new1","name":"Indie","added":[5],"removed":[]})
        );
        assert_eq!(p.shelves.collections, local.collections);
        assert_eq!(p.base["user-collections.uc-new1"].apps, vec![5]);
    }

    #[test]
    fn nothing_changed_uploads_nothing() {
        let local = Shelves {
            favorites: vec![1],
            hidden: vec![2],
            collections: vec![c("A", &[3, 4])],
        };
        let r = remote(vec![
            col(FAVORITE_KEY, "Favorites", &[1]),
            col(HIDDEN_KEY, "Hidden", &[2]),
            col(K1, "A", &[4, 3]),
        ]);
        let b = base(&[
            (FAVORITE_KEY, "", &[1]),
            (HIDDEN_KEY, "", &[2]),
            (K1, "A", &[3, 4]),
        ]);
        let p = plan(&local, &r, &b, 101, &mut ids());
        assert!(p.upload.is_empty(), "{:?}", p.upload);
        assert_eq!(p.shelves, local);
        assert_eq!(p.base, b);
    }

    #[test]
    fn removals_on_either_side_stick() {
        let local = Shelves {
            hidden: vec![1, 2],
            collections: vec![c("A", &[3])],
            ..Default::default()
        };
        let r = remote(vec![
            col(HIDDEN_KEY, "Hidden", &[2, 3]),
            col(K1, "A", &[3, 4]),
        ]);
        let b = base(&[(HIDDEN_KEY, "", &[1, 2, 3]), (K1, "A", &[3, 4])]);
        let p = plan(&local, &r, &b, 101, &mut ids());
        assert_eq!(p.shelves.hidden, vec![2]);
        assert_eq!(p.shelves.collections, vec![c("A", &[3])]);
        assert_eq!(p.upload.len(), 2);
        assert_eq!(value(&p.upload[0])["added"], serde_json::json!([2]));
        assert_eq!(value(&p.upload[1])["added"], serde_json::json!([3]));
    }

    #[test]
    fn local_delete_deletes_on_steam_only_if_untouched() {
        let local = Shelves {
            favorites: vec![9],
            ..Default::default()
        };
        let k2 = "user-collections.uc-CCCCCCCCCCCC";
        let r = remote(vec![
            col(FAVORITE_KEY, "Favorites", &[9]),
            col(K1, "A", &[1]),
            col(k2, "B", &[2, 3]),
        ]);
        let b = base(&[(FAVORITE_KEY, "", &[9]), (K1, "A", &[1]), (k2, "B", &[2])]);
        let p = plan(&local, &r, &b, 101, &mut ids());
        // A untouched on Steam: delete it there. B gained an app on Steam: keep it.
        assert_eq!(p.upload.len(), 1);
        assert_eq!(p.upload[0].key, K1);
        assert!(p.upload[0].deleted);
        assert_eq!(p.shelves.collections, vec![c("B", &[2, 3])]);
        assert!(!p.base.contains_key(K1));
    }

    #[test]
    fn lost_local_file_never_deletes() {
        let r = remote(vec![
            col(FAVORITE_KEY, "Favorites", &[9]),
            col(K1, "A", &[1]),
        ]);
        let b = base(&[(FAVORITE_KEY, "", &[9]), (K1, "A", &[1])]);
        let p = plan(&Shelves::default(), &r, &b, 101, &mut ids());
        assert!(p.upload.is_empty());
        assert_eq!(p.shelves.favorites, vec![9]);
        assert_eq!(p.shelves.collections, vec![c("A", &[1])]);
    }

    #[test]
    fn rename_either_side() {
        // Renamed here: same apps, new name -> rewrite the same key.
        let local = Shelves {
            collections: vec![c("New name", &[1, 2])],
            ..Default::default()
        };
        let r = remote(vec![col(K1, "Old", &[1, 2])]);
        let b = base(&[(K1, "Old", &[1, 2])]);
        let p = plan(&local, &r, &b, 101, &mut ids());
        assert_eq!(p.upload.len(), 1);
        assert_eq!(p.upload[0].key, K1);
        assert_eq!(value(&p.upload[0])["name"], "New name");
        assert_eq!(value(&p.upload[0])["id"], "uc-AAAAAAAAAAAA");
        assert_eq!(p.shelves.collections, vec![c("New name", &[1, 2])]);

        // Renamed on Steam: local follows, nothing to upload.
        let local = Shelves {
            collections: vec![c("Old", &[1, 2])],
            ..Default::default()
        };
        let r = remote(vec![col(K1, "Steam name", &[1, 2])]);
        let p = plan(&local, &r, &b, 101, &mut ids());
        assert!(p.upload.is_empty());
        assert_eq!(p.shelves.collections, vec![c("Steam name", &[1, 2])]);
    }

    #[test]
    fn deleted_on_steam_goes_locally_unless_changed_here() {
        let local = Shelves {
            collections: vec![c("A", &[1]), c("B", &[2, 3])],
            ..Default::default()
        };
        let k2 = "user-collections.uc-CCCCCCCCCCCC";
        let mut r = remote(vec![]);
        r.deleted.insert(K1.into());
        r.deleted.insert(k2.into());
        let b = base(&[(K1, "A", &[1]), (k2, "B", &[2])]);
        let p = plan(&local, &r, &b, 101, &mut ids());
        assert_eq!(p.shelves.collections, vec![c("B", &[2, 3])]);
        assert_eq!(p.upload.len(), 1);
        assert_eq!(p.upload[0].key, "user-collections.uc-new1");
    }

    #[test]
    fn dynamic_collections_are_left_alone() {
        let mut d = col(K1, "Shooters", &[1]);
        d.dynamic = true;
        let local = Shelves {
            collections: vec![c("Shooters", &[7])],
            ..Default::default()
        };
        let p = plan(&local, &remote(vec![d]), &BTreeMap::new(), 101, &mut ids());
        assert!(p.upload.is_empty());
        assert_eq!(p.shelves.collections, vec![c("Shooters", &[7])]);
    }

    #[test]
    fn long_steam_names_match_and_are_not_truncated_on_steam() {
        let long = "x".repeat(80);
        let short = norm(&long);
        let local = Shelves {
            collections: vec![c(&short, &[1, 2])],
            ..Default::default()
        };
        let r = remote(vec![col(K1, &long, &[1])]);
        let b = base(&[(K1, &short, &[1])]);
        let p = plan(&local, &r, &b, 101, &mut ids());
        assert_eq!(p.upload.len(), 1);
        assert_eq!(value(&p.upload[0])["name"], long.as_str());
        assert_eq!(p.shelves.collections, vec![c(&short, &[1, 2])]);
    }

    #[test]
    fn unknown_fields_survive() {
        let mut rc = col(K1, "A", &[1]);
        rc.raw["sortOrder"] = serde_json::json!(3);
        let local = Shelves {
            collections: vec![c("A", &[1, 2])],
            ..Default::default()
        };
        let p = plan(&local, &remote(vec![rc]), &BTreeMap::new(), 101, &mut ids());
        assert_eq!(value(&p.upload[0])["sortOrder"], 3);
    }

    /// Reads (never writes) the signed-in account's collections. Needs a saved dev login:
    /// `STEAMAC_NO_KEYCHAIN=1 cargo test -p engine collections::tests::live_read -- --ignored --nocapture`
    #[tokio::test]
    #[ignore]
    async fn live_read() -> anyhow::Result<()> {
        let Some((account, token)) = steam::load_token()? else {
            anyhow::bail!("no saved login");
        };
        let servers = steam::steam_vent::ServerList::discover().await?;
        let conn = Connection::access(&servers, &account, &token).await?;
        let ns = sc::download(&conn, sc::NS_USER_COLLECTIONS).await?;
        let c = sc::parse(&ns);
        println!(
            "namespace version {}, {} keys, {} collections ({} dynamic), {} deleted, favourites {}, hidden {}",
            ns.version,
            ns.entries.len(),
            c.collections.len(),
            c.collections.values().filter(|x| x.dynamic).count(),
            c.deleted.len(),
            c.collections.get(FAVORITE_KEY).map_or(0, |x| x.apps.len()),
            c.collections.get(HIDDEN_KEY).map_or(0, |x| x.apps.len()),
        );
        // Dry run against an empty local state: what a first sync would upload (nothing).
        let p = plan(
            &Shelves::default(),
            &c,
            &BTreeMap::new(),
            0,
            &mut sc::new_id,
        );
        println!(
            "dry-run merge: {} local collections, {} writes",
            p.shelves.collections.len(),
            p.upload.len()
        );
        Ok(())
    }
}
