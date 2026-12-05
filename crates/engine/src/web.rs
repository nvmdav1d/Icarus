//! Optional online extras: SteamGridDB artwork and the Steam Web API (news, avatar).
//! Both need the user's own API key, kept in Keychain; without one these are simply skipped.
use serde::Deserialize;

pub const SGDB_KEY: &str = "steamgriddb-key";
pub const WEB_KEY: &str = "steam-web-api-key";

#[derive(Debug, Clone, PartialEq)]
pub struct NewsItem {
    pub title: String,
    pub url: String,
    pub feed: String,
    /// Unix seconds.
    pub date: u32,
}

#[derive(Clone, Copy)]
pub enum Sgdb {
    Grid,
    Hero,
}

#[derive(Deserialize)]
struct SgdbList {
    #[serde(default)]
    data: Vec<SgdbItem>,
}
#[derive(Deserialize)]
struct SgdbItem {
    url: String,
}

/// First image SteamGridDB has for a Steam app, as bytes.
pub async fn sgdb_image(
    http: &reqwest::Client,
    key: &str,
    appid: u32,
    kind: Sgdb,
) -> Option<Vec<u8>> {
    let url = match kind {
        Sgdb::Grid => format!(
            "https://www.steamgriddb.com/api/v2/grids/steam/{appid}?dimensions=600x900&types=static&nsfw=false"
        ),
        Sgdb::Hero => format!(
            "https://www.steamgriddb.com/api/v2/heroes/steam/{appid}?types=static&nsfw=false"
        ),
    };
    let list: SgdbList = http
        .get(url)
        .bearer_auth(key)
        .send()
        .await
        .ok()?
        .error_for_status()
        .ok()?
        .json()
        .await
        .ok()?;
    let img = list.data.first()?;
    // Only fetch from the CDN SteamGridDB itself names, over https.
    if !img.url.starts_with("https://") {
        return None;
    }
    let b = http
        .get(&img.url)
        .send()
        .await
        .ok()?
        .error_for_status()
        .ok()?
        .bytes()
        .await
        .ok()?;
    (b.len() > 1024).then(|| b.to_vec())
}

#[derive(Deserialize)]
struct SgdbChoiceRaw {
    url: String,
    #[serde(default)]
    thumb: String,
    #[serde(default)]
    style: String,
    #[serde(default)]
    author: Option<SgdbAuthor>,
}
#[derive(Deserialize)]
struct SgdbAuthor {
    #[serde(default)]
    name: String,
}
#[derive(Deserialize)]
struct SgdbChoiceList {
    #[serde(default)]
    data: Vec<SgdbChoiceRaw>,
}
#[derive(Deserialize)]
struct SgdbSearch {
    #[serde(default)]
    data: Vec<SgdbGameId>,
}
#[derive(Deserialize)]
struct SgdbGameId {
    id: u64,
}

fn choices_of(list: SgdbChoiceList) -> Vec<crate::CoverChoice> {
    list.data
        .into_iter()
        .take(24)
        .map(|g| {
            let by = g.author.map(|a| a.name).filter(|n| !n.is_empty());
            let label = match by {
                Some(n) if !g.style.is_empty() => format!("{} by {n}", g.style),
                Some(n) => format!("by {n}"),
                None => g.style,
            };
            let thumb = if g.thumb.is_empty() {
                g.url.clone()
            } else {
                g.thumb
            };
            crate::CoverChoice {
                url: g.url,
                thumb,
                label,
            }
        })
        .collect()
}

/// Up to 24 portrait covers for a game: by Steam appid, or (`name` given) found by name search.
/// None when SteamGridDB cannot be reached.
pub async fn sgdb_choices(
    http: &reqwest::Client,
    key: &str,
    appid: u32,
    name: Option<&str>,
) -> Option<Vec<crate::CoverChoice>> {
    sgdb_list(http, key, appid, name, Sgdb::Grid).await
}

/// Up to 24 wide banners ("heroes") for the game page, found the same way.
pub async fn sgdb_banner_choices(
    http: &reqwest::Client,
    key: &str,
    appid: u32,
    name: Option<&str>,
) -> Option<Vec<crate::CoverChoice>> {
    sgdb_list(http, key, appid, name, Sgdb::Hero).await
}

async fn sgdb_list(
    http: &reqwest::Client,
    key: &str,
    appid: u32,
    name: Option<&str>,
    kind: Sgdb,
) -> Option<Vec<crate::CoverChoice>> {
    let base = "https://www.steamgriddb.com/api/v2";
    let (path, dims) = match kind {
        Sgdb::Grid => ("grids", "600x900"),
        Sgdb::Hero => ("heroes", "1920x620,3840x1240"),
    };
    let q = format!(
        "dimensions={dims}&types=static&nsfw=false&humor=false&limit=24&mimes=image/png,image/jpeg"
    );
    let url = match name {
        None => format!("{base}/{path}/steam/{appid}?{q}"),
        Some(n) => {
            let mut u = reqwest::Url::parse(&format!("{base}/search/autocomplete")).ok()?;
            u.path_segments_mut().ok()?.push(n);
            let r = http.get(u).bearer_auth(key).send().await.ok()?;
            let found: SgdbSearch = r.error_for_status().ok()?.json().await.ok()?;
            format!("{base}/{path}/game/{}?{q}", found.data.first()?.id)
        }
    };
    let r = http.get(url).bearer_auth(key).send().await.ok()?;
    if r.status() == reqwest::StatusCode::NOT_FOUND {
        return Some(Vec::new());
    }
    let list: SgdbChoiceList = r.error_for_status().ok()?.json().await.ok()?;
    Some(choices_of(list))
}

#[cfg(test)]
mod choice_tests {
    use super::*;

    #[test]
    fn maps_choices() {
        let l: SgdbChoiceList = serde_json::from_str(
            r#"{"data":[{"url":"https://cdn2.steamgriddb.com/a.png","thumb":"https://cdn2.steamgriddb.com/t.png","style":"alternate","author":{"name":"Nacho"}},{"url":"https://x/b.png"}]}"#,
        )
        .unwrap();
        let c = choices_of(l);
        assert_eq!(c[0].label, "alternate by Nacho");
        assert_eq!(c[1].thumb, "https://x/b.png");
    }
}

#[derive(Deserialize)]
struct NewsResp {
    appnews: NewsBody,
}
#[derive(Deserialize)]
struct NewsBody {
    #[serde(default)]
    newsitems: Vec<NewsRaw>,
}
#[derive(Deserialize)]
struct NewsRaw {
    title: String,
    url: String,
    #[serde(default)]
    gid: String,
    #[serde(default)]
    feedname: String,
    #[serde(default)]
    feed_type: u32,
    #[serde(default)]
    tags: Option<Vec<String>>,
    #[serde(default)]
    date: u32,
}

/// The game's own Steam announcements feed; everything else (PC Gamer, RPS, ...) is third party.
const STEAM_FEED: &str = "steam_community_announcements";

/// Official Steam posts only, linked to the store news hub rather than the akamai redirect.
fn parse_news(json: &str, appid: u32) -> Vec<NewsItem> {
    serde_json::from_str::<NewsResp>(json)
        .map(|r| {
            r.appnews
                .newsitems
                .into_iter()
                .filter(|n| n.feedname == STEAM_FEED || n.feed_type == 1)
                // The store hides these from its own news page; so do we.
                .filter(|n| !n.tags.iter().flatten().any(|t| t == "hide_store"))
                .filter_map(|n| {
                    let url = if !n.gid.is_empty() && n.gid.bytes().all(|b| b.is_ascii_digit()) {
                        format!(
                            "https://store.steampowered.com/news/app/{appid}/view/{}",
                            n.gid
                        )
                    } else if n.url.starts_with("https://") || n.url.starts_with("http://") {
                        n.url
                    } else {
                        return None;
                    };
                    let patch = n
                        .tags
                        .as_deref()
                        .unwrap_or_default()
                        .iter()
                        .any(|t| t == "patchnotes");
                    Some(NewsItem {
                        title: n.title,
                        url,
                        feed: if patch { "Patch notes" } else { "Announcement" }.into(),
                        date: n.date,
                    })
                })
                .collect()
        })
        .unwrap_or_default()
}

/// Latest news posts for a game. Steam serves this without a key; one is sent when we have it.
pub async fn news(http: &reqwest::Client, key: Option<&str>, appid: u32) -> Vec<NewsItem> {
    let mut req = http
        .get("https://api.steampowered.com/ISteamNews/GetNewsForApp/v2/")
        .query(&[
            ("appid", appid.to_string()),
            ("count", "5".into()),
            ("maxlength", "1".into()),
            ("feeds", STEAM_FEED.into()),
        ]);
    if let Some(k) = key {
        req = req.query(&[("key", k)]);
    }
    let Ok(r) = req.send().await.and_then(|r| r.error_for_status()) else {
        return Vec::new();
    };
    parse_news(&r.text().await.unwrap_or_default(), appid)
}

// ---- global achievement rarity -------------------------------------------------------------

/// Achievement API name to the share of players who have it (0-100). Steam sends `percent` as
/// a string ("74.0"); a number is accepted too.
fn parse_global_percents(json: &str) -> std::collections::HashMap<String, f32> {
    let Ok(v) = serde_json::from_str::<Value>(json) else {
        return Default::default();
    };
    v.pointer("/achievementpercentages/achievements")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|a| {
            let name = a.get("name")?.as_str()?.to_string();
            let p = a.get("percent")?;
            let p = match p.as_str() {
                Some(s) => s.trim().parse::<f32>().ok()?,
                None => p.as_f64()? as f32,
            };
            p.is_finite().then(|| (name, p.clamp(0.0, 100.0)))
        })
        .collect()
}

/// Global unlock percentages for a game's achievements. Empty if Steam has none or is unreachable.
pub async fn global_percents(
    http: &reqwest::Client,
    appid: u32,
) -> std::collections::HashMap<String, f32> {
    let r = http
        .get("https://api.steampowered.com/ISteamUserStats/GetGlobalAchievementPercentagesForApp/v2/")
        .query(&[("gameid", appid.to_string())])
        .send()
        .await
        .and_then(|r| r.error_for_status());
    match r {
        Ok(r) => parse_global_percents(&r.text().await.unwrap_or_default()),
        Err(_) => Default::default(),
    }
}

// ---- profile -------------------------------------------------------------------------------

use crate::{Profile, RecentGame};
use serde_json::Value;

fn num(v: &Value, k: &str) -> Option<u32> {
    v.get(k)?.as_u64().and_then(|n| u32::try_from(n).ok())
}
fn text(v: &Value, k: &str) -> String {
    v.get(k)
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string()
}

/// GetPlayerSummaries: name, country, profile link, creation date, online state, avatar URL.
fn parse_summary(p: &mut Profile, j: &Value) -> Option<String> {
    let pl = j.pointer("/response/players/0")?;
    p.persona = text(pl, "personaname");
    p.real_name = text(pl, "realname");
    p.country = text(pl, "loccountrycode");
    p.url = Some(text(pl, "profileurl"))
        .filter(|u| u.starts_with("https://"))
        .unwrap_or_default();
    p.created = num(pl, "timecreated").unwrap_or(0);
    p.state = num(pl, "personastate").unwrap_or(0).min(6) as u8;
    Some(text(pl, "avatarfull")).filter(|u| u.starts_with("https://"))
}

/// GetBadges: level, XP and badge count in one call.
fn parse_badges(p: &mut Profile, j: &Value) {
    let Some(r) = j.get("response") else { return };
    p.level = num(r, "player_level");
    p.xp = num(r, "player_xp");
    p.xp_to_next = num(r, "player_xp_needed_to_level_up");
    p.badges = r
        .get("badges")
        .and_then(Value::as_array)
        .map(|b| b.len() as u32);
}

fn parse_recent(p: &mut Profile, j: &Value) {
    let games = j.pointer("/response/games").and_then(Value::as_array);
    p.recent = games
        .into_iter()
        .flatten()
        .filter_map(|g| {
            Some(RecentGame {
                appid: num(g, "appid")?,
                name: text(g, "name"),
                minutes_2weeks: num(g, "playtime_2weeks").unwrap_or(0),
                minutes_total: num(g, "playtime_forever").unwrap_or(0),
            })
        })
        .collect();
}

fn parse_friends(p: &mut Profile, j: &Value) {
    p.friends = j
        .pointer("/friendslist/friends")
        .and_then(Value::as_array)
        .map(|f| f.len() as u32);
}

async fn get_json(http: &reqwest::Client, url: &str, q: &[(&str, String)]) -> Option<Value> {
    http.get(url)
        .query(q)
        .send()
        .await
        .ok()?
        .error_for_status()
        .ok()?
        .json()
        .await
        .ok()
}

/// The whole profile, the five calls in parallel. Parts a private profile hides stay None.
/// Returns the avatar URL too. None if even the summary failed (bad key, offline).
pub async fn profile(
    http: &reqwest::Client,
    key: &str,
    steamid: u64,
) -> Option<(Profile, Option<String>)> {
    let q = |extra: &[(&'static str, &str)]| {
        let mut v = vec![("key", key.to_string()), ("steamid", steamid.to_string())];
        v.extend(extra.iter().map(|(k, x)| (*k, x.to_string())));
        v
    };
    let summary_q = [("key", key.to_string()), ("steamids", steamid.to_string())];
    let (badges_q, recent_q, friends_q) = (
        q(&[]),
        q(&[("count", "6")]),
        q(&[("relationship", "friend")]),
    );
    let (summary, badges, recent, friends) = tokio::join!(
        get_json(
            http,
            "https://api.steampowered.com/ISteamUser/GetPlayerSummaries/v2/",
            &summary_q
        ),
        get_json(
            http,
            "https://api.steampowered.com/IPlayerService/GetBadges/v1/",
            &badges_q
        ),
        get_json(
            http,
            "https://api.steampowered.com/IPlayerService/GetRecentlyPlayedGames/v1/",
            &recent_q
        ),
        get_json(
            http,
            "https://api.steampowered.com/ISteamUser/GetFriendList/v1/",
            &friends_q
        ),
    );
    let mut p = Profile::default();
    let avatar = parse_summary(&mut p, &summary?);
    if let Some(j) = badges {
        parse_badges(&mut p, &j);
    }
    if let Some(j) = recent {
        parse_recent(&mut p, &j);
    }
    if let Some(j) = friends {
        parse_friends(&mut p, &j);
    }
    Some((p, avatar))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn news_keeps_only_steam_posts() {
        let j = r#"{"appnews":{"appid":570,"newsitems":[
            {"gid":"1850460852979142","title":"7.42a Gameplay Patch","url":"https://steamstore-a.akamaihd.net/news/externalpost/steam_community_announcements/1850460852979142","feedname":"steam_community_announcements","feed_type":1,"tags":["patchnotes","mod_reviewed"],"date":5},
            {"gid":"1849827110439479","title":"Third party","url":"https://steamstore-a.akamaihd.net/news/externalpost/PC Gamer/1849827110439479","feedname":"PC Gamer","feed_type":0,"tags":null,"date":6},
            {"gid":"1846018067924633","title":"Event","url":"https://x/y","feedname":"steam_community_announcements","feed_type":1,"tags":null,"date":7}]}}"#;
        let n = parse_news(j, 570);
        assert_eq!(n.len(), 2);
        assert_eq!(n[0].title, "7.42a Gameplay Patch");
        assert_eq!(n[0].feed, "Patch notes");
        assert_eq!(
            n[0].url,
            "https://store.steampowered.com/news/app/570/view/1850460852979142"
        );
        assert_eq!(n[1].feed, "Announcement");
        assert!(parse_news("nonsense", 1).is_empty());
    }

    #[test]
    fn news_without_gid_keeps_http_url_and_drops_bad_ones() {
        let j = r#"{"appnews":{"appid":1,"newsitems":[
            {"title":"Ok","url":"https://x/y","feedname":"steam_community_announcements","date":5},
            {"title":"Bad","url":"javascript:alert(1)","feed_type":1,"date":6},
            {"title":"Odd gid","gid":"../evil","url":"https://x/z","feed_type":1,"date":7}]}}"#;
        let n = parse_news(j, 1);
        assert_eq!(n.len(), 2);
        assert_eq!(n[0].url, "https://x/y");
        assert_eq!(n[1].url, "https://x/z");
    }

    #[test]
    fn global_percents_accept_strings_and_numbers() {
        let j = r#"{"achievementpercentages":{"achievements":[
            {"name":"ACH.WAKE_UP","percent":"64.6"},{"name":"NUM","percent":12.5},
            {"name":"BAD","percent":"x"},{"percent":"1.0"},{"name":"BIG","percent":"250"}]}}"#;
        let m = parse_global_percents(j);
        assert_eq!(m.len(), 3);
        assert_eq!(m["ACH.WAKE_UP"], 64.6);
        assert_eq!(m["NUM"], 12.5);
        assert_eq!(m["BIG"], 100.0);
        assert!(
            parse_global_percents(r#"{"achievementpercentages":{"achievements":[]}}"#).is_empty()
        );
        assert!(parse_global_percents("<html>").is_empty());
    }

    #[test]
    fn profile_parts_parse_and_tolerate_gaps() {
        let mut p = Profile::default();
        let sum: Value = serde_json::from_str(
            r#"{"response":{"players":[{"personaname":"Gabe",
            "profileurl":"https://steamcommunity.com/id/gabe/","avatarfull":"https://a/b.jpg",
            "personastate":1,"timecreated":1063407589,"loccountrycode":"US"}]}}"#,
        )
        .unwrap();
        assert_eq!(
            parse_summary(&mut p, &sum).as_deref(),
            Some("https://a/b.jpg")
        );
        assert_eq!(
            (p.persona.as_str(), p.state, p.created),
            ("Gabe", 1, 1063407589)
        );
        let b: Value = serde_json::from_str(
            r#"{"response":{"badges":[{},{}],"player_xp":1200,
            "player_level":12,"player_xp_needed_to_level_up":100}}"#,
        )
        .unwrap();
        parse_badges(&mut p, &b);
        assert_eq!(
            (p.level, p.xp, p.badges, p.xp_to_next),
            (Some(12), Some(1200), Some(2), Some(100))
        );
        let r: Value = serde_json::from_str(r#"{"response":{"total_count":1,"games":[
            {"appid":570,"name":"Dota 2","playtime_2weeks":90,"playtime_forever":5000},{"name":"no id"}]}}"#).unwrap();
        parse_recent(&mut p, &r);
        assert_eq!(p.recent.len(), 1);
        assert_eq!(p.recent[0].minutes_2weeks, 90);
        // Private profile: empty response objects leave the fields unset.
        let mut q = Profile::default();
        parse_badges(&mut q, &serde_json::json!({"response":{}}));
        parse_friends(&mut q, &serde_json::json!({}));
        assert_eq!((q.level, q.friends), (None, None));
        let bad: Value = serde_json::json!({"response":{"players":[{"profileurl":"javascript:x","avatarfull":"http://x"}]}});
        assert_eq!(parse_summary(&mut q, &bad), None);
        assert_eq!(q.url, "");
    }
}
