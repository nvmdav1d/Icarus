//! Game page details (Store API + PICS) and the per-app library facets (PICS only).
use crate::{store, AppMeta, LibMeta};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};
use steam::meta::{genre_name, PicsMeta};
use steam::steam_vent::Connection;

/// How long Store API answers and the tag list stay fresh on disk.
const MAX_AGE: Duration = Duration::from_secs(7 * 24 * 3600);

fn cache_dir() -> PathBuf {
    store::cache().join("meta")
}

/// The file's bytes if it is younger than MAX_AGE.
async fn read_fresh(file: &Path) -> Option<Vec<u8>> {
    let age = tokio::fs::metadata(file)
        .await
        .ok()?
        .modified()
        .ok()
        .and_then(|m| SystemTime::now().duration_since(m).ok())?;
    if age > MAX_AGE {
        return None;
    }
    tokio::fs::read(file).await.ok()
}

async fn write_cache(file: &Path, bytes: &[u8]) {
    if let Some(dir) = file.parent() {
        let _ = tokio::fs::create_dir_all(dir).await;
    }
    let tmp = file.with_extension("tmp");
    if tokio::fs::write(&tmp, bytes).await.is_ok() {
        let _ = tokio::fs::rename(&tmp, file).await;
    }
}

/// GET a URL as bytes, cached on disk for MAX_AGE. `ok` decides whether an answer is worth keeping.
async fn cached_get(
    http: &reqwest::Client,
    file: &Path,
    url: &str,
    ok: impl Fn(&[u8]) -> bool,
) -> Option<Vec<u8>> {
    if let Some(b) = read_fresh(file).await {
        return Some(b);
    }
    let b = http
        .get(url)
        .send()
        .await
        .ok()?
        .error_for_status()
        .ok()?
        .bytes()
        .await
        .ok()?
        .to_vec();
    if ok(&b) {
        write_cache(file, &b).await;
    }
    Some(b)
}

// ---- HTML to text --------------------------------------------------------------------------

fn entity(name: &str) -> Option<char> {
    if let Some(n) = name.strip_prefix('#') {
        let code = match n.strip_prefix(['x', 'X']) {
            Some(h) => u32::from_str_radix(h, 16).ok()?,
            None => n.parse().ok()?,
        };
        return char::from_u32(code).filter(|c| *c != '\0');
    }
    Some(match name {
        "amp" => '&',
        "lt" => '<',
        "gt" => '>',
        "quot" => '"',
        "apos" => '\'',
        "nbsp" => ' ',
        "ndash" => '\u{2013}',
        "mdash" => '\u{2014}',
        "hellip" => '\u{2026}',
        "lsquo" => '\u{2018}',
        "rsquo" => '\u{2019}',
        "ldquo" => '\u{201c}',
        "rdquo" => '\u{201d}',
        "bull" => '\u{2022}',
        "copy" => '\u{a9}',
        "reg" => '\u{ae}',
        "trade" => '\u{2122}',
        "deg" => '\u{b0}',
        "times" => '\u{d7}',
        _ => return None,
    })
}

/// Decode `&name;` and `&#123;` entities; unknown ones stay as written.
fn decode_entities(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while let Some(i) = rest.find('&') {
        out.push_str(&rest[..i]);
        rest = &rest[i..];
        let end = rest[1..].find(';').map(|e| e + 1).filter(|&e| e <= 10);
        match end.and_then(|e| entity(&rest[1..e]).map(|c| (c, e))) {
            Some((c, e)) => {
                out.push(c);
                rest = &rest[e + 1..];
            }
            None => {
                out.push('&');
                rest = &rest[1..];
            }
        }
    }
    out.push_str(rest);
    out
}

/// Plain text from Steam's store HTML: tags dropped, line breaks kept for <br>, <p>, <li> and
/// headings, entities decoded, blank runs collapsed. Never interprets anything.
pub fn strip_html(html: &str) -> String {
    let mut raw = String::with_capacity(html.len());
    let mut rest = html;
    // Make `raw` end in at least `n` newlines (never at the very start).
    fn ensure_nl(raw: &mut String, n: usize) {
        if raw.is_empty() {
            return;
        }
        let have = raw.bytes().rev().take_while(|b| *b == b'\n').count();
        for _ in have..n {
            raw.push('\n');
        }
    }
    while let Some(i) = rest.find('<') {
        raw.push_str(&rest[..i]);
        rest = &rest[i + 1..];
        // A tag starts with a letter, '/' or '!'; anything else ("a < b") is plain text.
        let starts_tag = rest
            .chars()
            .next()
            .is_some_and(|c| c.is_ascii_alphabetic() || c == '/' || c == '!');
        let end = rest.find('>').filter(|_| starts_tag);
        let Some(end) = end else {
            raw.push('<');
            continue;
        };
        let name: String = rest[..end]
            .trim()
            .trim_start_matches('/')
            .to_ascii_lowercase()
            .chars()
            .take_while(|c| c.is_ascii_alphanumeric())
            .collect();
        match name.as_str() {
            // Line breaks: one newline, however many of these stack up.
            "br" | "ul" | "ol" | "li" | "div" | "h1" | "h2" | "h3" | "h4" | "h5" | "h6" => {
                ensure_nl(&mut raw, 1)
            }
            // Paragraphs: a blank line between them.
            "p" => ensure_nl(&mut raw, 2),
            _ => {}
        }
        rest = &rest[end + 1..];
    }
    raw.push_str(rest);
    let text = decode_entities(&raw);
    let mut out: Vec<String> = Vec::new();
    for line in text.lines() {
        let line = line.split_whitespace().collect::<Vec<_>>().join(" ");
        if line.is_empty() && out.last().is_none_or(|l| l.is_empty()) {
            continue;
        }
        out.push(line);
    }
    while out.last().is_some_and(|l| l.is_empty()) {
        out.pop();
    }
    out.join("\n")
}

// ---- dates ---------------------------------------------------------------------------------

/// Unix seconds as Steam's store writes dates, e.g. "9 Jul, 2013" (UTC).
fn store_date(unix: u32) -> String {
    // Howard Hinnant's civil_from_days.
    let z = i64::from(unix / 86_400) + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    const M: [&str; 12] = [
        "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
    ];
    let m = M[(month as usize).saturating_sub(1).min(11)];
    format!("{day} {m}, {year}")
}

// ---- Store API -----------------------------------------------------------------------------

fn strs(v: Option<&Value>) -> Vec<String> {
    v.and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .collect()
}

/// What the Store API's appdetails says, as an AppMeta. None if Steam has no store page.
fn parse_store(json: &[u8], appid: u32) -> Option<AppMeta> {
    let v: Value = serde_json::from_slice(json).ok()?;
    let entry = v.get(appid.to_string())?;
    if entry.get("success").and_then(Value::as_bool) != Some(true) {
        return None;
    }
    let d = entry.get("data")?;
    let s = |k: &str| d.get(k).and_then(Value::as_str).unwrap_or_default();
    let mut description = strip_html(s("short_description"));
    if description.is_empty() {
        description = strip_html(s("about_the_game"));
    }
    // pc_requirements is an object, or an empty array when the app has none.
    let req = d
        .pointer("/pc_requirements/minimum")
        .and_then(Value::as_str)
        .map(strip_html)
        .unwrap_or_default();
    let requirements = req
        .strip_prefix("Minimum:")
        .map(|r| r.trim_start().to_string())
        .unwrap_or(req);
    let mut drm = Vec::new();
    for (key, prefix) in [
        ("drm_notice", "Incorporates 3rd-party DRM:"),
        ("ext_user_account_notice", "Requires 3rd-party account:"),
    ] {
        let raw = strip_html(s(key));
        if !raw.is_empty() {
            let clean = raw
                .strip_prefix(prefix)
                .map(|r| r.trim().to_string())
                .unwrap_or(raw);
            if !clean.is_empty() && !drm.iter().any(|x: &String| x.eq_ignore_ascii_case(&clean)) {
                drm.push(clean);
            }
        }
    }
    Some(AppMeta {
        description,
        developer: strs(d.get("developers")).join(", "),
        publisher: strs(d.get("publishers")).join(", "),
        release: d
            .pointer("/release_date/date")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .trim()
            .to_string(),
        genres: d
            .get("genres")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(|g| g.get("description")?.as_str())
            .map(str::to_string)
            .collect(),
        tags: Vec::new(),
        deck: 0,
        screenshots: d
            .get("screenshots")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(|x| x.get("path_full")?.as_str())
            .filter(|u| u.starts_with("https://"))
            .map(str::to_string)
            .collect(),
        dlc: d
            .get("dlc")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(|x| x.as_u64().and_then(|n| u32::try_from(n).ok()))
            .collect(),
        metacritic: d
            .pointer("/metacritic/score")
            .and_then(Value::as_u64)
            .and_then(|n| u32::try_from(n).ok())
            .unwrap_or(0),
        requirements,
        drm,
    })
}

/// A Store API answer is worth caching when Steam actually answered for this app.
fn store_answered(b: &[u8], appid: u32) -> bool {
    serde_json::from_slice::<Value>(b)
        .ok()
        .and_then(|v| v.get(appid.to_string())?.get("success")?.as_bool())
        .is_some()
}

async fn store_meta(http: &reqwest::Client, appid: u32) -> Option<AppMeta> {
    let url = format!("https://store.steampowered.com/api/appdetails?appids={appid}&l=english");
    let file = cache_dir().join(format!("{appid}.json"));
    let b = cached_get(http, &file, &url, |b| store_answered(b, appid)).await?;
    parse_store(&b, appid)
}

/// Tag id to name, from IStoreService/GetTagList (no key needed).
fn parse_tag_list(b: &[u8]) -> HashMap<u32, String> {
    serde_json::from_slice::<Value>(b)
        .ok()
        .and_then(|v| v.pointer("/response/tags")?.as_array().cloned())
        .into_iter()
        .flatten()
        .filter_map(|t| {
            let id = u32::try_from(t.get("tagid")?.as_u64()?).ok()?;
            Some((id, t.get("name")?.as_str()?.to_string()))
        })
        .collect()
}

async fn tag_names(http: &reqwest::Client) -> HashMap<u32, String> {
    let url = "https://api.steampowered.com/IStoreService/GetTagList/v1/?language=english";
    let file = cache_dir().join("tags.json");
    let b = cached_get(http, &file, url, |b| !parse_tag_list(b).is_empty()).await;
    b.map(|b| parse_tag_list(&b)).unwrap_or_default()
}

/// PICS fills what the store left out (and is the only source of tags and the Deck rating).
fn merge(mut m: AppMeta, p: &PicsMeta, tags: &HashMap<u32, String>) -> AppMeta {
    m.deck = p.deck;
    m.tags = p.tags.iter().filter_map(|t| tags.get(t).cloned()).collect();
    if m.genres.is_empty() {
        m.genres = genres(p);
    }
    if m.developer.is_empty() {
        m.developer = p.developers.join(", ");
    }
    if m.publisher.is_empty() {
        m.publisher = p.publishers.join(", ");
    }
    if m.release.is_empty() && p.released > 0 {
        m.release = store_date(p.released);
    }
    if m.dlc.is_empty() {
        m.dlc = p.dlc.clone();
    }
    m
}

fn genres(p: &PicsMeta) -> Vec<String> {
    p.genres
        .iter()
        .filter_map(|&g| genre_name(g))
        .map(str::to_string)
        .collect()
}

/// Everything for the game page. Parts that fail (offline, no store page, signed out) stay empty.
pub async fn app_meta(http: &reqwest::Client, conn: Option<&Connection>, appid: u32) -> AppMeta {
    let pics = async {
        let conn = conn?;
        steam::meta::pics_meta(conn, &[appid])
            .await
            .into_iter()
            .find(|(id, _)| *id == appid)
            .map(|(_, m)| m)
    };
    let (store, pics, tags) = tokio::join!(store_meta(http, appid), pics, tag_names(http));
    let m = store.unwrap_or_default();
    match pics {
        Some(p) => merge(m, &p, &tags),
        None => m,
    }
}

/// Read PE section names from the header (first 4 KB) of an executable without loading the file.
fn pe_sections(path: &Path) -> Vec<String> {
    use std::io::Read;
    let Ok(mut f) = std::fs::File::open(path) else {
        return Vec::new();
    };
    let mut buf = [0u8; 4096];
    let Ok(n) = f.read(&mut buf) else {
        return Vec::new();
    };
    let b = &buf[..n];
    if b.get(0..2) != Some(b"MZ") {
        return Vec::new();
    }
    let Some(pe_bytes) = b.get(0x3c..0x40).and_then(|s| s.try_into().ok()) else {
        return Vec::new();
    };
    let pe = u32::from_le_bytes(pe_bytes) as usize;
    if b.get(pe..pe + 4) != Some(b"PE\0\0") {
        return Vec::new();
    }
    let Some(nsec_bytes) = b.get(pe + 6..pe + 8).and_then(|s| s.try_into().ok()) else {
        return Vec::new();
    };
    let Some(opt_bytes) = b.get(pe + 20..pe + 22).and_then(|s| s.try_into().ok()) else {
        return Vec::new();
    };
    let nsec = (u16::from_le_bytes(nsec_bytes) as usize).min(32);
    let table = pe + 24 + u16::from_le_bytes(opt_bytes) as usize;
    let mut out = Vec::new();
    for i in 0..nsec {
        let off = table + i * 40;
        let Some(raw) = b.get(off..off + 8) else {
            break;
        };
        let end = raw.iter().position(|&c| c == 0).unwrap_or(8);
        if let Ok(name) = std::str::from_utf8(&raw[..end]) {
            out.push(name.to_string());
        }
    }
    out
}

fn push_drm(out: &mut Vec<String>, label: &str) {
    let low = label.to_ascii_lowercase();
    if !out.iter().any(|x| {
        let xl = x.to_ascii_lowercase();
        xl == low || xl.contains(&low) || low.contains(&xl)
    }) {
        out.push(label.to_string());
    }
}

/// Inspect an installed game folder (PE section headers + known DLL/folder names) for DRM and
/// anti-cheat. Fast (~1 ms) and non-invasive.
pub fn detect_local_drm(dir: &Path) -> Vec<String> {
    let mut out = Vec::new();
    let mut stack = vec![(dir.to_path_buf(), 0usize)];
    let mut exes = 0usize;
    while let Some((cur, depth)) = stack.pop() {
        let Ok(rd) = std::fs::read_dir(&cur) else {
            continue;
        };
        for e in rd.flatten() {
            let p = e.path();
            let name = e.file_name().to_string_lossy().to_ascii_lowercase();
            if p.is_dir() {
                if name == "easyanticheat" {
                    push_drm(&mut out, "Easy Anti-Cheat");
                } else if name == "battleye" {
                    push_drm(&mut out, "BattlEye");
                } else if depth < 2 && name != ".steamac" {
                    stack.push((p, depth + 1));
                }
                continue;
            }
            if matches!(
                name.as_str(),
                "steam_api.dll" | "steam_api64.dll" | "libsteam_api.dylib"
            ) {
                push_drm(&mut out, "Steamworks");
            } else if name == "dbdata.dll" || (name.starts_with("denuvo") && name.ends_with(".dll"))
            {
                push_drm(&mut out, "Denuvo");
            } else if name.starts_with("easyanticheat") && name.ends_with(".dll") {
                push_drm(&mut out, "Easy Anti-Cheat");
            } else if name.starts_with("beclient") && name.ends_with(".dll") {
                push_drm(&mut out, "BattlEye");
            } else if name.ends_with(".exe") && exes < 16 {
                exes += 1;
                for sec in pe_sections(&p) {
                    match sec.as_str() {
                        ".bind" => push_drm(&mut out, "SteamStub"),
                        ".arch" | ".denuvo" => push_drm(&mut out, "Denuvo"),
                        ".vmp0" | ".vmp1" => push_drm(&mut out, "VMProtect"),
                        _ => {}
                    }
                }
            }
        }
    }
    out
}

pub fn merge_drm(dst: &mut Vec<String>, extra: Vec<String>) {
    for item in extra {
        push_drm(dst, &item);
    }
}

// ---- library facets ------------------------------------------------------------------------

/// libmeta.json form of LibMeta (the public type stays free of serde).
#[derive(Serialize, Deserialize)]
struct Saved {
    #[serde(default)]
    genres: Vec<String>,
    #[serde(default)]
    deck: u8,
    #[serde(default)]
    released: u32,
}

fn load_saved(support: &Path) -> HashMap<u32, Saved> {
    std::fs::read(support.join("libmeta.json"))
        .ok()
        .and_then(|b| serde_json::from_slice(&b).ok())
        .unwrap_or_default()
}

fn to_public(m: &HashMap<u32, Saved>) -> HashMap<u32, LibMeta> {
    m.iter()
        .map(|(&id, s)| {
            (
                id,
                LibMeta {
                    genres: s.genres.clone(),
                    deck: s.deck,
                    released: s.released,
                },
            )
        })
        .collect()
}

/// What libmeta.json holds, for the first paint before sign-in. None if nothing is saved.
pub fn cached_lib_meta(support: &Path) -> Option<HashMap<u32, LibMeta>> {
    let m = load_saved(support);
    (!m.is_empty()).then(|| to_public(&m))
}

/// Facets for every owned app: libmeta.json, plus PICS for apps it does not know yet.
pub async fn lib_meta(conn: &Connection, support: &Path, ids: &[u32]) -> HashMap<u32, LibMeta> {
    let mut map = load_saved(support);
    let missing: Vec<u32> = ids
        .iter()
        .copied()
        .filter(|i| !crate::is_local(*i) && !map.contains_key(i))
        .collect();
    if !missing.is_empty() {
        for (id, p) in steam::meta::pics_meta(conn, &missing).await {
            map.insert(
                id,
                Saved {
                    genres: genres(&p),
                    deck: p.deck,
                    released: p.released,
                },
            );
        }
        if let Ok(b) = serde_json::to_vec(&map) {
            let _ = store::write_atomic(&support.join("libmeta.json"), &b);
        }
    }
    to_public(&map)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn strips_steam_requirements_html() {
        let h = r#"<strong>Minimum:</strong><br><ul class="bb_ul"><li><strong>OS *:</strong> Windows 7 or newer<br></li><li><strong>Memory:</strong> 4&nbsp;GB RAM<br></li></ul>"#;
        assert_eq!(
            strip_html(h),
            "Minimum:\nOS *: Windows 7 or newer\nMemory: 4 GB RAM"
        );
    }

    #[test]
    fn strip_html_edge_cases() {
        assert_eq!(
            strip_html("The &quot;Perpetual&quot; &amp; co &#39;x&#x27; &bogus; &"),
            "The \"Perpetual\" & co 'x' &bogus; &"
        );
        assert_eq!(strip_html("a < b and <b>c</b>"), "a < b and c");
        assert_eq!(strip_html("<p>one</p><p></p><p>two</p>"), "one\n\ntwo");
        assert_eq!(
            strip_html("&#0; &#99999999; &lt;script&gt;"),
            "&#0; &#99999999; <script>"
        );
        assert_eq!(
            strip_html("<a href=\"x\">link</a>   text\n\n\n\nend"),
            "link text\n\nend"
        );
        assert_eq!(strip_html(""), "");
    }

    #[test]
    fn store_dates() {
        assert_eq!(store_date(1373389200), "9 Jul, 2013");
        assert_eq!(store_date(1607558400), "10 Dec, 2020");
        assert_eq!(store_date(0), "1 Jan, 1970");
        assert_eq!(store_date(951782400), "29 Feb, 2000");
    }

    #[test]
    fn parses_appdetails() {
        let j = br#"{"570":{"success":true,"data":{"type":"game","name":"Dota 2",
            "dlc":[1241930,652720],"about_the_game":"<p>Long</p>",
            "short_description":"Every day, &quot;millions&quot;.",
            "pc_requirements":{"minimum":"<strong>Minimum:</strong><br><ul class=\"bb_ul\"><li><strong>OS *:</strong> Windows 7<br></li></ul>"},
            "developers":["Valve"],"publishers":["Valve"],
            "metacritic":{"score":90,"url":"https://x"},
            "genres":[{"id":"1","description":"Action"},{"id":"37","description":"Free To Play"}],
            "screenshots":[{"id":0,"path_thumbnail":"https://t","path_full":"https://f/1.jpg"},{"id":1,"path_full":"http://insecure"}],
            "release_date":{"coming_soon":false,"date":"9 Jul, 2013"}}}}"#;
        let m = parse_store(j, 570).unwrap();
        assert_eq!(m.description, "Every day, \"millions\".");
        assert_eq!(
            (m.developer.as_str(), m.publisher.as_str()),
            ("Valve", "Valve")
        );
        assert_eq!(m.release, "9 Jul, 2013");
        assert_eq!(m.genres, vec!["Action", "Free To Play"]);
        assert_eq!(m.screenshots, vec!["https://f/1.jpg"]);
        assert_eq!(m.dlc, vec![1241930, 652720]);
        assert_eq!(m.metacritic, 90);
        assert_eq!(m.requirements, "OS *: Windows 7");
        assert!(store_answered(j, 570));
        assert!(!store_answered(j, 571));

        let none = br#"{"480":{"success":false}}"#;
        assert_eq!(parse_store(none, 480), None);
        assert!(store_answered(none, 480));
        // No short description, requirements as an empty array, no metacritic.
        let bare = br#"{"7":{"success":true,"data":{"about_the_game":"<h2>Hi</h2>there","pc_requirements":[]}}}"#;
        let m = parse_store(bare, 7).unwrap();
        assert_eq!(m.description, "Hi\nthere");
        assert_eq!((m.requirements.as_str(), m.metacritic), ("", 0));
    }

    #[test]
    fn merge_fills_gaps_from_pics() {
        let p = PicsMeta {
            genres: vec![1, 999],
            tags: vec![19, 5],
            deck: 3,
            released: 1607558400,
            developers: vec!["A".into(), "B".into()],
            publishers: vec!["P".into()],
            dlc: vec![9],
        };
        let tags = parse_tag_list(br#"{"response":{"version_hash":"1","tags":[{"tagid":19,"name":"Action"},{"tagid":9,"name":"Strategy"}]}}"#);
        let m = merge(AppMeta::default(), &p, &tags);
        assert_eq!(m.genres, vec!["Action"]);
        assert_eq!(m.tags, vec!["Action"]);
        assert_eq!((m.deck, m.release.as_str()), (3, "10 Dec, 2020"));
        assert_eq!((m.developer.as_str(), m.publisher.as_str()), ("A, B", "P"));
        assert_eq!(m.dlc, vec![9]);
        // Store values win.
        let store = AppMeta {
            developer: "Store".into(),
            release: "Soon".into(),
            ..Default::default()
        };
        let m = merge(store, &p, &tags);
        assert_eq!(
            (m.developer.as_str(), m.release.as_str()),
            ("Store", "Soon")
        );
    }

    #[test]
    fn libmeta_cache_round_trip() {
        let dir = tempfile::tempdir().unwrap();
        assert!(cached_lib_meta(dir.path()).is_none());
        std::fs::write(
            dir.path().join("libmeta.json"),
            r#"{"570":{"genres":["Action"],"deck":2,"released":5}}"#,
        )
        .unwrap();
        let m = cached_lib_meta(dir.path()).unwrap();
        assert_eq!(
            m[&570],
            LibMeta {
                genres: vec!["Action".into()],
                deck: 2,
                released: 5
            }
        );
    }

    #[test]
    fn detects_local_drm_files_and_pe_sections() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("steam_api64.dll"), b"").unwrap();
        std::fs::create_dir(dir.path().join("EasyAntiCheat")).unwrap();
        // Minimal PE with a `.bind` section (SteamStub).
        let mut pe = vec![0u8; 512];
        pe[0..2].copy_from_slice(b"MZ");
        pe[0x3c..0x40].copy_from_slice(&0x80u32.to_le_bytes());
        pe[0x80..0x84].copy_from_slice(b"PE\0\0");
        pe[0x86..0x88].copy_from_slice(&1u16.to_le_bytes()); // 1 section
        pe[0x94..0x96].copy_from_slice(&0x20u16.to_le_bytes()); // opt header size
        let sec = 0x80 + 24 + 0x20;
        pe[sec..sec + 5].copy_from_slice(b".bind");
        std::fs::write(dir.path().join("game.exe"), &pe).unwrap();

        let drm = detect_local_drm(dir.path());
        assert!(drm.contains(&"Steamworks".to_string()));
        assert!(drm.contains(&"Easy Anti-Cheat".to_string()));
        assert!(drm.contains(&"SteamStub".to_string()));
    }
}
