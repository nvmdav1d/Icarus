//! Cover art cache: files on disk, thumbnails for the grid, SteamGridDB markers.
use crate::store;
use crate::web::{self, Sgdb};
use crate::{Error, Event};
use serde::Deserialize;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, SystemTime};
use steam::assets::{self as sa, LibraryAssets};
use steam::steam_vent::Connection;

/// Old, unhashed art paths. Newer apps 404 here: their art is under hashed paths that only
/// PICS app info or the store knows (see `steam::assets`).
const ART_BASE: &str = "https://cdn.cloudflare.steamstatic.com/steam/apps";
const STORE_ITEMS: &str = "https://api.steampowered.com/IStoreBrowseService/GetItems/v1/";
const THUMB_W: u32 = 400;
/// A "SteamGridDB has nothing" marker is trusted for this long.
const NONE_TTL: Duration = Duration::from_secs(30 * 24 * 3600);
/// A "Steam has no portrait, only a header" marker is trusted for this long.
const STEAM_NONE_TTL: Duration = Duration::from_secs(6 * 3600);

pub fn dir() -> PathBuf {
    store::cache().join("art")
}

/// `480.jpg` -> `480.thumb.jpg`, `480.sgdb.jpg` -> `480.sgdb.thumb.jpg`.
fn thumb_of(full: &Path) -> PathBuf {
    let stem = full.file_stem().and_then(|s| s.to_str()).unwrap_or("art");
    full.with_file_name(format!("{stem}.thumb.jpg"))
}

/// Make (once) a ~400px wide thumbnail of `full`. Blocking. Falls back to `full` itself
/// when the image cannot be decoded. The format is sniffed: `.jpg` files may hold PNG
/// (SteamGridDB, some Steam portraits).
fn ensure_thumb(full: &Path) -> PathBuf {
    let thumb = thumb_of(full);
    if thumb.exists() {
        return thumb;
    }
    let make = || -> Option<()> {
        let img = image::ImageReader::open(full)
            .ok()?
            .with_guessed_format()
            .ok()?
            .decode()
            .ok()?;
        let small = if img.width() > THUMB_W {
            img.thumbnail(THUMB_W, u32::MAX)
        } else {
            img
        };
        let rgb = small.to_rgb8();
        let mut out = Vec::new();
        image::codecs::jpeg::JpegEncoder::new_with_quality(&mut out, 85)
            .encode(
                rgb.as_raw(),
                rgb.width(),
                rgb.height(),
                image::ExtendedColorType::Rgb8,
            )
            .ok()?;
        store::write_atomic(&thumb, &out).ok()
    };
    if make().is_some() {
        thumb
    } else {
        full.to_path_buf()
    }
}

/// One read of the cache directory: the file names in it. Also deletes expired markers.
fn scan(dir: &Path) -> HashSet<String> {
    let mut names = HashSet::new();
    let Ok(rd) = std::fs::read_dir(dir) else {
        return names;
    };
    for e in rd.flatten() {
        let name = e.file_name().to_string_lossy().into_owned();
        let ttl = if name.ends_with(".sgdb.none") {
            Some(NONE_TTL)
        } else if name.ends_with(".steam.none") {
            Some(STEAM_NONE_TTL)
        } else {
            None
        };
        if let Some(ttl) = ttl {
            let old = e
                .metadata()
                .and_then(|m| m.modified())
                .ok()
                .and_then(|t| SystemTime::now().duration_since(t).ok())
                .is_some_and(|age| age > ttl);
            if old {
                let _ = std::fs::remove_file(e.path());
                continue;
            }
        }
        names.insert(name);
    }
    names
}

/// Delete every "SteamGridDB has nothing" marker (a new key deserves a fresh try). Blocking.
pub fn clear_none_markers() {
    let Ok(rd) = std::fs::read_dir(dir()) else {
        return;
    };
    for e in rd.flatten() {
        if e.file_name().to_string_lossy().ends_with(".sgdb.none") {
            let _ = std::fs::remove_file(e.path());
        }
    }
}

/// What the cache alone can answer for one game: `Some((file name, portrait))`, or `None` when
/// the network has to be asked.
fn cached(
    files: &HashSet<String>,
    appid: u32,
    prefer_sgdb: bool,
    has_key: bool,
) -> Option<(String, bool)> {
    // The user's own pick beats everything.
    let custom = custom_name(appid);
    if files.contains(&custom) {
        return Some((custom, true));
    }
    let sgdb = format!("{appid}.sgdb.jpg");
    let have_sgdb = files.contains(&sgdb);
    // SteamGridDB could still deliver something new.
    let sgdb_open = has_key && !have_sgdb && !files.contains(&format!("{appid}.sgdb.none"));
    if prefer_sgdb {
        if have_sgdb {
            return Some((sgdb, true));
        }
        if sgdb_open {
            return None;
        }
    }
    let portrait = format!("{appid}.jpg");
    if files.contains(&portrait) {
        return Some((portrait, true));
    }
    if sgdb_open {
        return None;
    }
    if have_sgdb {
        return Some((sgdb, true));
    }
    let wide = format!("{appid}.header.jpg");
    files.contains(&wide).then_some((wide, false))
}

/// Emit art for every cache hit (making missing thumbnails) and return the games that need
/// the network. Blocking.
fn serve_cached(
    dir: &Path,
    ids: &[u32],
    prefer_sgdb: bool,
    has_key: bool,
    ev: &async_channel::Sender<Event>,
) -> Vec<u32> {
    let files = scan(dir);
    let (mut misses, mut pending) = (Vec::new(), Vec::new());
    let send = |appid: u32, path: PathBuf, portrait: bool| {
        let _ = ev.try_send(Event::Art {
            appid,
            path,
            portrait,
        });
    };
    for &id in ids {
        match cached(&files, id, prefer_sgdb, has_key) {
            None => misses.push(id),
            Some((name, portrait)) => {
                // Only a wide header: look for a portrait again unless that failed lately.
                if !portrait && !files.contains(&format!("{id}.steam.none")) {
                    misses.push(id);
                }
                let full = dir.join(&name);
                let thumb = thumb_of(&full);
                let thumb_name = thumb.file_name().and_then(|n| n.to_str()).unwrap_or("");
                if files.contains(thumb_name) {
                    send(id, thumb, portrait);
                } else {
                    pending.push((id, full, portrait));
                }
            }
        }
    }
    for (id, full, portrait) in pending {
        send(id, ensure_thumb(&full), portrait);
    }
    misses
}

/// Show art for `ids`: cache hits at once, the rest fetched with at most `limit` in flight.
/// With `conn`, PICS gives the hashed art paths of the misses.
/// Without it the store API stands in, which knows nothing of unlisted apps (betas).
pub fn load_with(
    http: reqwest::Client,
    ev: async_channel::Sender<Event>,
    ids: Vec<u32>,
    sgdb_key: Option<String>,
    prefer_sgdb: bool,
    limit: usize,
    conn: Option<Connection>,
) {
    tokio::spawn(async move {
        let has_key = sgdb_key.is_some();
        let ev2 = ev.clone();
        let misses = tokio::task::spawn_blocking(move || {
            serve_cached(&dir(), &ids, prefer_sgdb, has_key, &ev2)
        })
        .await
        .unwrap_or_default();
        let pics = match (&conn, misses.is_empty()) {
            (Some(c), false) => sa::fetch(c, &misses).await,
            _ => HashMap::new(),
        };
        let pics = Arc::new(pics);
        let slots = Arc::new(tokio::sync::Semaphore::new(limit.max(1)));
        for id in misses {
            let Ok(permit) = slots.clone().acquire_owned().await else {
                return;
            };
            let (http, ev, key) = (http.clone(), ev.clone(), sgdb_key.clone());
            let known = pics.get(&id).cloned();
            tokio::spawn(async move {
                fetch(http, ev, id, key, prefer_sgdb, known).await;
                drop(permit);
            });
        }
    });
}

/// Hashed art paths the store knows for `appid` (none for unlisted apps).
pub async fn store_assets(http: &reqwest::Client, appid: u32) -> Option<LibraryAssets> {
    let input = serde_json::json!({
        "ids": [{ "appid": appid }],
        "context": { "language": "english", "country_code": "US" },
        "data_request": { "include_assets": true },
    })
    .to_string();
    let r = http
        .get(STORE_ITEMS)
        .query(&[("input_json", input)])
        .send()
        .await
        .ok()?
        .error_for_status()
        .ok()?;
    let v: serde_json::Value = serde_json::from_slice(&r.bytes().await.ok()?).ok()?;
    parse_store_items(&v, appid)
}

/// The `assets` of `appid` in an `IStoreBrowseService/GetItems` reply.
fn parse_store_items(v: &serde_json::Value, appid: u32) -> Option<LibraryAssets> {
    let item = v["response"]["store_items"]
        .as_array()?
        .iter()
        .find(|i| i["appid"].as_u64() == Some(appid.into()))?;
    let a = &item["assets"];
    let pick = |keys: &[&str]| -> Vec<String> {
        keys.iter()
            .filter_map(|k| a[*k].as_str())
            .filter(|s| !s.is_empty())
            .map(str::to_string)
            .collect()
    };
    let got = LibraryAssets {
        portrait: pick(&["library_capsule_2x", "library_capsule"]),
        hero: pick(&["library_hero", "library_hero_2x"]),
        header: pick(&["header", "header_2x"]),
    };
    (!got.is_empty()).then_some(got)
}

/// Steam's hero banner for `appid`: the old path, else the store's hashed one.
/// For `Core::hero`, which still asks only the old path.
pub async fn steam_hero(http: &reqwest::Client, appid: u32) -> Option<Vec<u8>> {
    if let Some(b) = get_image(http, &format!("{ART_BASE}/{appid}/library_hero.jpg")).await {
        return Some(b);
    }
    let a = store_assets(http, appid).await?;
    first_image(http, appid, &a.hero).await
}

/// The first of `paths` (under `steam::assets::ASSET_BASE`) that downloads.
async fn first_image(http: &reqwest::Client, appid: u32, paths: &[String]) -> Option<Vec<u8>> {
    for p in paths {
        if let Some(b) = get_image(http, &sa::url(appid, p)).await {
            return Some(b);
        }
    }
    None
}

/// The art bytes Steam has for one game, looked up the cheap way first.
struct SteamArt<'a> {
    http: &'a reqwest::Client,
    appid: u32,
    pics: Option<LibraryAssets>,
    /// The store's answer, asked at most once.
    store: Option<Option<LibraryAssets>>,
}

impl SteamArt<'_> {
    async fn store(&mut self) -> Option<&LibraryAssets> {
        if self.store.is_none() {
            self.store = Some(store_assets(self.http, self.appid).await);
        }
        self.store.as_ref().and_then(|s| s.as_ref())
    }

    /// PICS hashed path, old path, store hashed path.
    async fn get(
        &mut self,
        legacy: &str,
        pick: fn(&LibraryAssets) -> &[String],
    ) -> Option<Vec<u8>> {
        let (http, appid) = (self.http, self.appid);
        if let Some(p) = &self.pics {
            if let Some(b) = first_image(http, appid, pick(p)).await {
                return Some(b);
            }
        }
        if let Some(b) = get_image(http, &format!("{ART_BASE}/{appid}/{legacy}")).await {
            return Some(b);
        }
        let paths = pick(self.store().await?).to_vec();
        first_image(http, appid, &paths).await
    }
}

/// Download `bytes` if the response is a real image.
pub async fn get_image(http: &reqwest::Client, url: &str) -> Option<Vec<u8>> {
    let r = http.get(url).send().await.ok()?.error_for_status().ok()?;
    let b = r.bytes().await.ok()?;
    (b.len() > 1024).then(|| b.to_vec())
}

async fn exists(p: &Path) -> bool {
    tokio::fs::try_exists(p).await.unwrap_or(false)
}

/// Network path for one game whose art is not (fully) cached.
async fn fetch(
    http: reqwest::Client,
    ev: async_channel::Sender<Event>,
    appid: u32,
    sgdb_key: Option<String>,
    prefer_sgdb: bool,
    pics: Option<LibraryAssets>,
) {
    let dir = dir();
    if tokio::fs::create_dir_all(&dir).await.is_err() {
        return;
    }
    let send = |path: PathBuf, portrait: bool| {
        let ev = ev.clone();
        async move {
            let thumb = tokio::task::spawn_blocking(move || ensure_thumb(&path))
                .await
                .unwrap_or_default();
            let _ = ev.try_send(Event::Art {
                appid,
                path: thumb,
                portrait,
            });
        }
    };
    let custom = dir.join(custom_name(appid));
    if exists(&custom).await {
        return send(custom, true).await;
    }
    let sgdb = dir.join(format!("{appid}.sgdb.jpg"));
    // A marker so a game SteamGridDB lacks is not asked about on every start.
    let none = dir.join(format!("{appid}.sgdb.none"));
    let try_sgdb = || async {
        if exists(&sgdb).await {
            return true;
        }
        let Some(k) = sgdb_key.as_deref() else {
            return false;
        };
        if exists(&none).await {
            return false;
        }
        let got = web::sgdb_image(&http, k, appid, Sgdb::Grid).await;
        if let Some(b) = got {
            if tokio::fs::write(&sgdb, b).await.is_ok() {
                return true;
            }
        }
        let _ = tokio::fs::write(&none, b"").await;
        false
    };
    if prefer_sgdb && try_sgdb().await {
        return send(sgdb, true).await;
    }
    let (portrait, wide) = (
        dir.join(format!("{appid}.jpg")),
        dir.join(format!("{appid}.header.jpg")),
    );
    if exists(&portrait).await {
        return send(portrait, true).await;
    }
    let mut steam = SteamArt {
        http: &http,
        appid,
        pics,
        store: None,
    };
    if let Some(b) = steam.get("library_600x900.jpg", |a| &a.portrait).await {
        if tokio::fs::write(&portrait, b).await.is_ok() {
            let _ = tokio::fs::remove_file(dir.join(format!("{appid}.steam.none"))).await;
            return send(portrait, true).await;
        }
    }
    // Steam has no portrait: SteamGridDB beats the wide header.
    if try_sgdb().await {
        return send(sgdb, true).await;
    }
    // Not asked again for a while (scan() drops the marker after STEAM_NONE_TTL).
    let _ = tokio::fs::write(dir.join(format!("{appid}.steam.none")), b"").await;
    if exists(&wide).await {
        return send(wide, false).await;
    }
    if let Some(b) = steam.get("header.jpg", |a| &a.header).await {
        if tokio::fs::write(&wide, b).await.is_ok() {
            send(wide, false).await;
        }
    }
}

// ---- custom covers ---------------------------------------------------------------------------

/// Largest image file accepted as a cover.
const COVER_MAX_BYTES: u64 = 30 * 1024 * 1024;
/// Covers are stored as 2:3 portraits of this size.
const COVER_W: u32 = 600;
const COVER_H: u32 = 900;

/// `<appid>.custom.jpg`: a cover the user picked. Preferred over every other source.
fn custom_name(appid: u32) -> String {
    format!("{appid}.custom.jpg")
}

/// Use the image at `src` (PNG or JPEG, at most 30 MB) as the cover of `appid`: stored in `dir`
/// as a 600x900 JPEG (centre-cropped to 2:3) plus its thumbnail. Returns the thumbnail. Blocking.
pub fn set_cover(dir: &Path, appid: u32, src: &Path) -> Result<PathBuf, Error> {
    let bad = |why: &str| Error::Other(format!("{why} ({})", src.display()));
    let meta = std::fs::metadata(src).map_err(|_| bad("Cannot read that file"))?;
    if !meta.is_file() {
        return Err(bad("Choose an image file"));
    }
    if meta.len() > COVER_MAX_BYTES {
        return Err(bad("That image is larger than 30 MB"));
    }
    let reader = image::ImageReader::open(src)
        .and_then(|r| r.with_guessed_format())
        .map_err(|_| bad("Cannot read that file"))?;
    if !matches!(
        reader.format(),
        Some(image::ImageFormat::Png | image::ImageFormat::Jpeg)
    ) {
        return Err(bad("Choose a PNG or JPEG image"));
    }
    let img = reader
        .decode()
        .map_err(|_| bad("That image is damaged or not supported"))?;
    let rgb = img
        .resize_to_fill(COVER_W, COVER_H, image::imageops::FilterType::CatmullRom)
        .to_rgb8();
    let mut out = Vec::new();
    image::codecs::jpeg::JpegEncoder::new_with_quality(&mut out, 90)
        .encode(
            rgb.as_raw(),
            rgb.width(),
            rgb.height(),
            image::ExtendedColorType::Rgb8,
        )
        .map_err(|e| Error::Other(e.to_string()))?;
    let full = dir.join(custom_name(appid));
    store::write_atomic(&full, &out)?;
    // The old thumbnail shows the previous cover.
    let thumb = thumb_of(&full);
    let _ = std::fs::remove_file(&thumb);
    let made = ensure_thumb(&full);
    Ok(made)
}

/// Forget the user's picked cover (full image and thumbnail). Blocking.
pub fn reset_cover(dir: &Path, appid: u32) {
    let full = dir.join(custom_name(appid));
    let _ = std::fs::remove_file(thumb_of(&full));
    let _ = std::fs::remove_file(full);
}

// ---- games added from disk -------------------------------------------------------------------

const SGDB_API: &str = "https://www.steamgriddb.com/api/v2";

#[derive(Deserialize)]
struct SgdbData<T> {
    #[serde(default = "Vec::new")]
    data: Vec<T>,
}
#[derive(Deserialize)]
struct SgdbGame {
    id: u64,
}
#[derive(Deserialize)]
struct SgdbGrid {
    url: String,
}

/// What the cache has for a game added from disk: its custom cover, else a SteamGridDB grid.
fn cached_local(files: &HashSet<String>, appid: u32) -> Option<String> {
    [custom_name(appid), format!("{appid}.sgdb.jpg")]
        .into_iter()
        .find(|n| files.contains(n))
}

/// Emit cached covers of local games; return those SteamGridDB should be asked about. Blocking.
fn serve_local(
    dir: &Path,
    items: Vec<(u32, String)>,
    has_key: bool,
    ev: &async_channel::Sender<Event>,
) -> Vec<(u32, String)> {
    let files = scan(dir);
    let mut misses = Vec::new();
    for (appid, name) in items {
        match cached_local(&files, appid) {
            Some(n) => {
                let _ = ev.try_send(Event::Art {
                    appid,
                    path: ensure_thumb(&dir.join(n)),
                    portrait: true,
                });
            }
            None if has_key && !files.contains(&format!("{appid}.sgdb.none")) => {
                misses.push((appid, name));
            }
            None => {}
        }
    }
    misses
}

/// Covers for games added from disk (`(id, name)`): the cache first, then SteamGridDB searched
/// by name when there is a key. Steam's own art is never asked for these.
pub fn load_local(
    http: reqwest::Client,
    ev: async_channel::Sender<Event>,
    items: Vec<(u32, String)>,
    sgdb_key: Option<String>,
) {
    if items.is_empty() {
        return;
    }
    tokio::spawn(async move {
        let ev2 = ev.clone();
        let has_key = sgdb_key.is_some();
        let misses = tokio::task::spawn_blocking(move || serve_local(&dir(), items, has_key, &ev2))
            .await
            .unwrap_or_default();
        let Some(key) = sgdb_key else { return };
        // Few games and a rate-limited API: one at a time.
        for (appid, name) in misses {
            fetch_local(&http, &ev, &key, appid, &name).await;
        }
    });
}

async fn fetch_local(
    http: &reqwest::Client,
    ev: &async_channel::Sender<Event>,
    key: &str,
    appid: u32,
    name: &str,
) {
    let dir = dir();
    if tokio::fs::create_dir_all(&dir).await.is_err() {
        return;
    }
    let sgdb = dir.join(format!("{appid}.sgdb.jpg"));
    match sgdb_grid_by_name(http, key, name).await {
        Ok(Some(b)) => {
            if tokio::fs::write(&sgdb, b).await.is_err() {
                return;
            }
            // The user picked a cover meanwhile: that one stays.
            if exists(&dir.join(custom_name(appid))).await {
                return;
            }
            let thumb = tokio::task::spawn_blocking(move || ensure_thumb(&sgdb))
                .await
                .unwrap_or_default();
            let _ = ev.try_send(Event::Art {
                appid,
                path: thumb,
                portrait: true,
            });
        }
        // SteamGridDB knows nothing: not asked again for a while.
        Ok(None) => {
            let _ = tokio::fs::write(dir.join(format!("{appid}.sgdb.none")), b"").await;
        }
        // Offline or a bad key: try again next time.
        Err(()) => {}
    }
}

async fn sgdb_json<T: serde::de::DeserializeOwned>(
    http: &reqwest::Client,
    key: &str,
    url: reqwest::Url,
) -> Result<Option<Vec<T>>, ()> {
    let r = http
        .get(url)
        .bearer_auth(key)
        .send()
        .await
        .map_err(|_| ())?;
    if r.status() == reqwest::StatusCode::NOT_FOUND {
        return Ok(None);
    }
    let r = r.error_for_status().map_err(|_| ())?;
    let list: SgdbData<T> = r.json().await.map_err(|_| ())?;
    Ok(Some(list.data))
}

/// SteamGridDB name search; the name is one percent-encoded path segment.
fn sgdb_search_url(name: &str) -> Option<reqwest::Url> {
    let mut u = reqwest::Url::parse(&format!("{SGDB_API}/search/autocomplete")).ok()?;
    u.path_segments_mut().ok()?.push(name);
    Some(u)
}

/// Static, safe-for-work 600x900 grids of a SteamGridDB game, in formats we can decode.
fn sgdb_grids_url(game: u64) -> Option<reqwest::Url> {
    reqwest::Url::parse(&format!(
        "{SGDB_API}/grids/game/{game}?dimensions=600x900&types=static&nsfw=false&humor=false&mimes=image/png,image/jpeg"
    ))
    .ok()
}

/// Best SteamGridDB portrait grid for a game name. `Ok(None)`: nothing found. `Err`: ask later.
async fn sgdb_grid_by_name(
    http: &reqwest::Client,
    key: &str,
    name: &str,
) -> Result<Option<Vec<u8>>, ()> {
    let name = name.trim();
    if name.is_empty() {
        return Ok(None);
    }
    let search = sgdb_search_url(name).ok_or(())?;
    let Some(found) = sgdb_json::<SgdbGame>(http, key, search).await? else {
        return Ok(None);
    };
    let Some(game) = found.first() else {
        return Ok(None);
    };
    let grids = sgdb_grids_url(game.id).ok_or(())?;
    let Some(grids) = sgdb_json::<SgdbGrid>(http, key, grids).await? else {
        return Ok(None);
    };
    // Only fetch from the CDN SteamGridDB itself names, over https.
    let Some(img) = grids.iter().find(|g| g.url.starts_with("https://")) else {
        return Ok(None);
    };
    Ok(Some(get_image(http, &img.url).await.ok_or(())?))
}

/// Drop what SteamGridDB found for a game by its old name (it was renamed). Blocking.
pub fn forget_auto(appid: u32) {
    let d = dir();
    for n in ["sgdb.jpg", "sgdb.thumb.jpg", "sgdb.none"] {
        let _ = std::fs::remove_file(d.join(format!("{appid}.{n}")));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn set(names: &[&str]) -> HashSet<String> {
        names.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn cache_decisions() {
        let f = set(&["1.jpg"]);
        assert_eq!(cached(&f, 1, false, false), Some(("1.jpg".into(), true)));
        // key set, SteamGridDB not tried yet, preferred: ask the network
        assert_eq!(cached(&f, 1, true, true), None);
        // ...unless it is known to have nothing
        let f = set(&["1.jpg", "1.sgdb.none"]);
        assert_eq!(cached(&f, 1, true, true), Some(("1.jpg".into(), true)));
        let f = set(&["2.header.jpg"]);
        assert_eq!(
            cached(&f, 2, false, false),
            Some(("2.header.jpg".into(), false))
        );
        assert_eq!(cached(&f, 2, false, true), None);
        assert_eq!(cached(&f, 3, false, false), None);
    }

    #[test]
    fn store_items_reply() {
        let v: serde_json::Value = serde_json::from_str(
            r#"{"response":{"store_items":[
              {"id":4783780,"success":15,"appid":0},
              {"appid":561770,"assets":{"header":"header.jpg","library_capsule":"portrait.png"}},
              {"appid":3357650,"assets":{
                "header":"e32e/header.jpg",
                "library_capsule":"2c65/library_capsule.jpg",
                "library_capsule_2x":"2c65/library_capsule_2x.jpg",
                "library_hero":"91c6/library_hero.jpg"}}]}}"#,
        )
        .unwrap();
        let a = parse_store_items(&v, 3357650).unwrap();
        assert_eq!(
            a.portrait,
            ["2c65/library_capsule_2x.jpg", "2c65/library_capsule.jpg"]
        );
        assert_eq!(a.hero, ["91c6/library_hero.jpg"]);
        assert_eq!(a.header, ["e32e/header.jpg"]);
        assert_eq!(
            parse_store_items(&v, 561770).unwrap().portrait,
            ["portrait.png"]
        );
        assert!(parse_store_items(&v, 4783780).is_none());
    }

    #[test]
    fn header_only_games_ask_again_later() {
        let (tx, rx) = async_channel::unbounded();
        let t = tempfile::tempdir().unwrap();
        let img = image::RgbImage::from_pixel(460, 215, image::Rgb([9, 9, 9]));
        img.save(t.path().join("9.header.jpg")).unwrap();
        // shown at once, and Steam is asked for a portrait again
        assert_eq!(serve_cached(t.path(), &[9], false, false, &tx), [9]);
        assert!(matches!(
            rx.try_recv(),
            Ok(Event::Art {
                appid: 9,
                portrait: false,
                ..
            })
        ));
        // a recent miss: the header is enough for now
        std::fs::write(t.path().join("9.steam.none"), b"").unwrap();
        assert!(serve_cached(t.path(), &[9], false, false, &tx).is_empty());
        assert!(rx.try_recv().is_ok());
    }

    #[test]
    fn png_behind_a_jpg_name_gets_a_thumbnail() {
        let t = tempfile::tempdir().unwrap();
        let full = t.path().join("5.sgdb.jpg");
        let img = image::RgbImage::from_pixel(600, 900, image::Rgb([1, 2, 3]));
        img.save_with_format(&full, image::ImageFormat::Png)
            .unwrap();
        let th = ensure_thumb(&full);
        assert_eq!(th, t.path().join("5.sgdb.thumb.jpg"));
        assert_eq!(image::image_dimensions(&th).unwrap(), (400, 600));
    }

    /// The apps whose covers did not load: the old URL 404s, the fallbacks find them.
    /// `cargo test -p engine art::tests::live -- --ignored --nocapture`
    /// (STEAMAC_NO_KEYCHAIN=1 with a saved login adds PICS, needed for unlisted apps;
    /// ART_NO_PICS=1 tries the store fallback alone.)
    #[tokio::test]
    #[ignore]
    async fn live_covers_for_new_apps() {
        let http = reqwest::Client::new();
        let ids = [
            4783780, 2186990, 3478870, 561770, 3357650, 4368350, 3354750, 460960, 3717330,
        ];
        let no_pics = std::env::var_os("ART_NO_PICS").is_some();
        let conn = match steam::load_token().ok().flatten().filter(|_| !no_pics) {
            Some((account, token)) => {
                let servers = steam::steam_vent::ServerList::discover().await.unwrap();
                Connection::access(&servers, &account, &token).await.ok()
            }
            _ => None,
        };
        let pics = match &conn {
            Some(c) => sa::fetch(c, &ids).await,
            None => HashMap::new(),
        };
        println!("PICS: {}", if conn.is_some() { "yes" } else { "no" });
        let mut missing = Vec::new();
        for id in ids {
            let legacy = get_image(&http, &format!("{ART_BASE}/{id}/library_600x900.jpg"))
                .await
                .is_some();
            let mut s = SteamArt {
                http: &http,
                appid: id,
                pics: pics.get(&id).cloned(),
                store: None,
            };
            let got = s.get("library_600x900.jpg", |a| &a.portrait).await;
            let dims = got.as_deref().and_then(|b| {
                let img = image::load_from_memory(b).ok()?;
                Some((img.width(), img.height()))
            });
            println!("{id}: old url {legacy}, portrait {dims:?}");
            if dims.is_none() {
                missing.push(id);
            }
        }
        assert!(missing.is_empty(), "no portrait for {missing:?}");
    }

    #[test]
    fn thumbnails_are_made_once_and_are_small() {
        let t = tempfile::tempdir().unwrap();
        let full = t.path().join("7.jpg");
        let img = image::RgbImage::from_pixel(800, 1200, image::Rgb([200, 30, 30]));
        img.save(&full).unwrap();
        let th = ensure_thumb(&full);
        assert_eq!(th, t.path().join("7.thumb.jpg"));
        assert_eq!(image::image_dimensions(&th).unwrap(), (400, 600));
        assert_eq!(ensure_thumb(&full), th);
        // not an image: the full path comes back
        let bad = t.path().join("8.jpg");
        std::fs::write(&bad, b"nope").unwrap();
        assert_eq!(ensure_thumb(&bad), bad);
    }

    #[test]
    fn custom_cover_beats_everything() {
        let f = set(&["1.jpg", "1.sgdb.jpg", "1.custom.jpg"]);
        assert_eq!(
            cached(&f, 1, true, true),
            Some(("1.custom.jpg".into(), true))
        );
        assert_eq!(
            cached(&f, 1, false, false),
            Some(("1.custom.jpg".into(), true))
        );
        let id = crate::LOCAL_BIT | 3;
        let f = set(&[&format!("{id}.sgdb.jpg"), &format!("{id}.custom.jpg")]);
        assert_eq!(cached_local(&f, id), Some(format!("{id}.custom.jpg")));
        assert_eq!(cached_local(&set(&[]), id), None);
    }

    #[test]
    fn covers_are_checked_and_normalised() {
        let t = tempfile::tempdir().unwrap();
        let out = t.path().join("art");
        std::fs::create_dir(&out).unwrap();
        // a wide PNG becomes a 600x900 JPEG plus a thumbnail
        let png = t.path().join("pick.png");
        image::RgbImage::from_pixel(64, 32, image::Rgb([10, 200, 30]))
            .save_with_format(&png, image::ImageFormat::Png)
            .unwrap();
        let th = set_cover(&out, 480, &png).unwrap();
        assert_eq!(th, out.join("480.custom.thumb.jpg"));
        let full = out.join("480.custom.jpg");
        assert_eq!(image::image_dimensions(&full).unwrap(), (600, 900));
        assert_eq!(
            image::ImageReader::open(&full)
                .unwrap()
                .with_guessed_format()
                .unwrap()
                .format(),
            Some(image::ImageFormat::Jpeg)
        );
        assert_eq!(image::image_dimensions(&th).unwrap(), (400, 600));
        // a new pick replaces the old thumbnail
        let jpg = t.path().join("other.jpg");
        image::RgbImage::from_pixel(30, 30, image::Rgb([250, 0, 0]))
            .save(&jpg)
            .unwrap();
        let th2 = set_cover(&out, 480, &jpg).unwrap();
        let px = image::open(&th2).unwrap().to_rgb8().get_pixel(200, 300).0;
        assert!(px[0] > 200 && px[1] < 50, "thumbnail is stale: {px:?}");
        // not images, missing, too big, a folder
        let txt = t.path().join("notes.png");
        std::fs::write(&txt, b"hello, not a png at all").unwrap();
        assert!(set_cover(&out, 1, &txt).is_err());
        let gif = t.path().join("a.gif");
        std::fs::write(&gif, b"GIF89a\x01\x00\x01\x00\x00\x00\x00;").unwrap();
        assert!(set_cover(&out, 1, &gif).is_err());
        assert!(set_cover(&out, 1, &t.path().join("missing.png")).is_err());
        assert!(set_cover(&out, 1, t.path()).is_err());
        let big = t.path().join("big.png");
        std::fs::File::create(&big)
            .unwrap()
            .set_len(COVER_MAX_BYTES + 1)
            .unwrap();
        assert!(set_cover(&out, 1, &big).is_err());
        assert!(!out.join("1.custom.jpg").exists());
    }

    #[test]
    fn sgdb_urls_encode_names() {
        let u = sgdb_search_url("Half-Life 2: Episode/One?").unwrap();
        assert_eq!(
            u.as_str(),
            "https://www.steamgriddb.com/api/v2/search/autocomplete/Half-Life%202:%20Episode%2FOne%3F"
        );
        let g = sgdb_grids_url(42).unwrap();
        assert!(g.path().ends_with("/grids/game/42"));
        assert!(g.query().unwrap().contains("dimensions=600x900"));
        let v: SgdbData<SgdbGame> = serde_json::from_str(
            r#"{"success":true,"data":[{"id":7,"name":"X","types":["steam"],"verified":true}]}"#,
        )
        .unwrap();
        assert_eq!(v.data[0].id, 7);
        let v: SgdbData<SgdbGrid> = serde_json::from_str(r#"{"success":true}"#).unwrap();
        assert!(v.data.is_empty());
    }

    #[test]
    fn local_games_without_art_ask_sgdb_only_with_a_key() {
        let (tx, rx) = async_channel::unbounded();
        let t = tempfile::tempdir().unwrap();
        let (a, b) = (crate::LOCAL_BIT | 1, crate::LOCAL_BIT | 2);
        image::RgbImage::from_pixel(60, 90, image::Rgb([1, 1, 1]))
            .save(t.path().join(format!("{a}.sgdb.jpg")))
            .unwrap();
        let items = vec![(a, "A".to_string()), (b, "B".to_string())];
        assert!(serve_local(t.path(), items.clone(), false, &tx).is_empty());
        assert!(matches!(rx.try_recv(), Ok(Event::Art { appid, .. }) if appid == a));
        assert_eq!(
            serve_local(t.path(), items.clone(), true, &tx),
            [(b, "B".into())]
        );
        std::fs::write(t.path().join(format!("{b}.sgdb.none")), b"").unwrap();
        assert!(serve_local(t.path(), items, true, &tx).is_empty());
    }

    #[test]
    fn scan_expires_old_markers() {
        let t = tempfile::tempdir().unwrap();
        let old = t.path().join("1.sgdb.none");
        let new = t.path().join("2.sgdb.none");
        std::fs::write(&old, b"").unwrap();
        std::fs::write(&new, b"").unwrap();
        let f = std::fs::File::options().write(true).open(&old).unwrap();
        f.set_modified(SystemTime::now() - Duration::from_secs(40 * 24 * 3600))
            .unwrap();
        let names = scan(t.path());
        assert!(!names.contains("1.sgdb.none") && names.contains("2.sgdb.none"));
        assert!(!old.exists());
    }
}
