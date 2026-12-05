//! Store-facing details from PICS app info: genres, tags, Steam Deck rating, release date,
//! developer/publisher and DLC. Read from the `common` and `extended` sections.
use keyvalues_parser::Value;
use steam_vent::{Connection, ConnectionTrait};
use steam_vent_proto::steammessages_clientserver_appinfo::{
    cmsg_client_picsproduct_info_request, CMsgClientPICSAccessTokenRequest,
    CMsgClientPICSAccessTokenResponse, CMsgClientPICSProductInfoRequest,
    CMsgClientPICSProductInfoResponse,
};

#[derive(Debug, Clone, Default, PartialEq)]
pub struct PicsMeta {
    /// Store genre ids (see [`genre_name`]).
    pub genres: Vec<u32>,
    /// Store tag ids, most voted first (names come from IStoreService/GetTagList).
    pub tags: Vec<u32>,
    /// 0 unknown, 1 unsupported, 2 playable, 3 verified.
    pub deck: u8,
    /// Unix seconds, 0 = unknown.
    pub released: u32,
    pub developers: Vec<String>,
    pub publishers: Vec<String>,
    pub dlc: Vec<u32>,
}

fn get<'a>(v: &'a Value<'a>, key: &str) -> Option<&'a Value<'a>> {
    v.get_obj()?.get(key)?.first()
}
fn path<'a>(v: &'a Value<'a>, keys: &[&str]) -> Option<&'a Value<'a>> {
    keys.iter().try_fold(v, |v, k| get(v, k))
}
fn text<'a>(v: &'a Value<'a>, keys: &[&str]) -> Option<&'a str> {
    path(v, keys)?.get_str()
}

/// Values of a `"0" "x" "1" "y"` list, in key order.
fn list<'a>(v: Option<&'a Value<'a>>) -> Vec<&'a str> {
    let Some(obj) = v.and_then(Value::get_obj) else {
        return Vec::new();
    };
    let mut items: Vec<(u32, &str)> = obj
        .iter()
        .filter_map(|(k, v)| Some((k.parse().ok()?, v.first()?.get_str()?)))
        .collect();
    items.sort_by_key(|(k, _)| *k);
    items.into_iter().map(|(_, v)| v).collect()
}

/// Parse one app's PICS text. None if it does not parse.
pub fn parse_pics_meta(vdf: &str) -> Option<PicsMeta> {
    let vdf = keyvalues_parser::parse(vdf.trim().trim_matches('\0'))
        .ok()?
        .into_vdf();
    let root = &vdf.value;
    let common = get(root, "common");
    let ids = |key: &str| -> Vec<u32> {
        list(common.and_then(|c| get(c, key)))
            .into_iter()
            .filter_map(|s| s.trim().parse().ok())
            .collect()
    };
    let mut m = PicsMeta {
        genres: ids("genres"),
        tags: ids("store_tags"),
        ..Default::default()
    };
    if let Some(c) = common {
        m.deck = text(c, &["steam_deck_compatibility", "category"])
            .and_then(|s| s.parse::<u8>().ok())
            .filter(|&d| d <= 3)
            .unwrap_or(0);
        m.released = ["steam_release_date", "original_release_date"]
            .iter()
            .find_map(|k| text(c, &[k])?.parse::<u32>().ok().filter(|&t| t > 0))
            .unwrap_or(0);
        if let Some(a) = get(c, "associations").and_then(Value::get_obj) {
            let mut entries: Vec<_> = a
                .iter()
                .filter_map(|(k, v)| Some((k.parse::<u32>().ok()?, v.first()?)))
                .collect();
            entries.sort_by_key(|(k, _)| *k);
            for (_, e) in entries {
                let (Some(kind), Some(name)) = (text(e, &["type"]), text(e, &["name"])) else {
                    continue;
                };
                let name = name.trim().to_string();
                if name.is_empty() {
                    continue;
                }
                match kind {
                    "developer" => m.developers.push(name),
                    "publisher" => m.publishers.push(name),
                    _ => {}
                }
            }
        }
    }
    m.dlc = text(root, &["extended", "listofdlc"])
        .unwrap_or("")
        .split(',')
        .filter_map(|s| s.trim().parse().ok())
        .collect();
    Some(m)
}

/// Steam's store genre names by id (the ids `common/genres` and the Store API use).
pub fn genre_name(id: u32) -> Option<&'static str> {
    Some(match id {
        1 => "Action",
        2 => "Strategy",
        3 => "RPG",
        4 => "Casual",
        9 => "Racing",
        18 => "Sports",
        23 => "Indie",
        25 => "Adventure",
        28 => "Simulation",
        29 => "Massively Multiplayer",
        37 => "Free to Play",
        51 => "Animation & Modeling",
        52 => "Audio Production",
        53 => "Design & Illustration",
        54 => "Education",
        55 => "Photo Editing",
        56 => "Software Training",
        57 => "Utilities",
        58 => "Video Production",
        59 => "Web Publishing",
        60 => "Game Development",
        70 => "Early Access",
        _ => return None,
    })
}

/// Raw PICS text for many apps, 50 per request. Chunks that fail are skipped.
pub async fn product_info(conn: &Connection, appids: &[u32]) -> Vec<(u32, String)> {
    let mut out = Vec::new();
    for chunk in appids.chunks(50) {
        let Ok(tok) = conn
            .job::<_, CMsgClientPICSAccessTokenResponse>(CMsgClientPICSAccessTokenRequest {
                appids: chunk.to_vec(),
                ..Default::default()
            })
            .await
        else {
            continue;
        };
        let apps = chunk
            .iter()
            .map(|&id| cmsg_client_picsproduct_info_request::AppInfo {
                appid: Some(id),
                access_token: tok
                    .app_access_tokens
                    .iter()
                    .find(|t| t.appid() == id)
                    .map(|t| t.access_token()),
                ..Default::default()
            })
            .collect();
        let Ok(rsp) = conn
            .job::<_, CMsgClientPICSProductInfoResponse>(CMsgClientPICSProductInfoRequest {
                apps,
                single_response: Some(true),
                ..Default::default()
            })
            .await
        else {
            continue;
        };
        for a in &rsp.apps {
            if let Some(b) = a.buffer.as_deref() {
                out.push((a.appid(), String::from_utf8_lossy(b).into_owned()));
            }
        }
    }
    out
}

/// PICS details for many apps. Apps Steam sends nothing for are left out (retry later).
pub async fn pics_meta(conn: &Connection, appids: &[u32]) -> Vec<(u32, PicsMeta)> {
    product_info(conn, appids)
        .await
        .into_iter()
        .filter_map(|(id, t)| Some((id, parse_pics_meta(&t)?)))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_common_and_extended() {
        let vdf = r#""appinfo" {
            "appid" "570"
            "common" {
                "name" "Dota 2"
                "genres" { "1" "2" "0" "1" "2" "37" }
                "store_tags" { "0" "1663" "1" "3859" }
                "steam_release_date" "1373414400"
                "steam_deck_compatibility" { "category" "3" "test_timestamp" "1" }
                "associations" {
                    "1" { "type" "publisher" "name" "Valve" }
                    "0" { "type" "developer" "name" "Valve" }
                    "2" { "type" "franchise" "name" "Dota" }
                }
            }
            "extended" { "listofdlc" "1241930, 652720" }
        }"#;
        let m = parse_pics_meta(vdf).unwrap();
        assert_eq!(m.genres, vec![1, 2, 37]);
        assert_eq!(m.tags, vec![1663, 3859]);
        assert_eq!((m.deck, m.released), (3, 1373414400));
        assert_eq!(m.developers, vec!["Valve"]);
        assert_eq!(m.publishers, vec!["Valve"]);
        assert_eq!(m.dlc, vec![1241930, 652720]);
        let names: Vec<_> = m.genres.iter().filter_map(|&g| genre_name(g)).collect();
        assert_eq!(names, vec!["Action", "Strategy", "Free to Play"]);
    }

    #[test]
    fn missing_sections_are_defaults() {
        let m = parse_pics_meta(r#""appinfo" { "appid" "5" "common" { "original_release_date" "100" "steam_deck_compatibility" { "category" "9" } } }"#).unwrap();
        assert_eq!(m.released, 100);
        assert_eq!(m.deck, 0);
        assert!(m.genres.is_empty() && m.dlc.is_empty() && m.developers.is_empty());
        assert_eq!(parse_pics_meta("{{{"), None);
    }

    /// Dumps anonymous PICS for a few public apps. Run with --ignored --nocapture.
    #[tokio::test]
    #[ignore]
    async fn live_pics_dump() -> anyhow::Result<()> {
        let servers = steam_vent::ServerList::discover().await?;
        let conn = Connection::anonymous(&servers).await?;
        for (id, t) in product_info(&conn, &[570, 1091500, 620]).await {
            println!("=== {id}\n{t}");
            println!("{:?}", parse_pics_meta(&t));
        }
        Ok(())
    }
}
