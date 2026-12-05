//! App info (PICS), depot keys, CDN servers and manifest codes.
use keyvalues_parser::Value;
use steam_vent::{Connection, ConnectionTrait};
use steam_vent_proto::steammessages_clientserver_2::{
    CMsgClientGetDepotDecryptionKey, CMsgClientGetDepotDecryptionKeyResponse,
};
use steam_vent_proto::steammessages_clientserver_appinfo::{
    cmsg_client_picsproduct_info_request, CMsgClientPICSAccessTokenRequest,
    CMsgClientPICSAccessTokenResponse, CMsgClientPICSProductInfoRequest,
    CMsgClientPICSProductInfoResponse,
};
use steam_vent_proto::steammessages_contentsystem_steamclient::{
    CContentServerDirectory_GetManifestRequestCode_Request,
    CContentServerDirectory_GetServersForSteamPipe_Request,
};

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("network: {0}")]
    Net(#[from] steam_vent::NetworkError),
    #[error("app info: {0}")]
    AppInfo(String),
    #[error("steam refused (eresult {0})")]
    Eresult(i32),
    #[error("steam sent no CDN servers")]
    NoServers,
}

#[derive(Debug, Clone, PartialEq)]
pub struct DepotInfo {
    pub id: u32,
    pub manifest_id: u64,
    /// Bytes on disk when installed, if Steam says.
    pub size: u64,
}

#[derive(Debug, Clone, PartialEq)]
pub struct LaunchEntry {
    pub executable: String,
    pub arguments: String,
    pub workingdir: String,
}

/// One Auto-Cloud rule: which local files Steam keeps in the cloud for this game.
#[derive(Debug, Clone, PartialEq)]
pub struct CloudRule {
    /// A root token without the percent signs, e.g. "WinSavedGames".
    pub root: String,
    /// Folder under the root, with '/' separators. May be empty.
    pub path: String,
    /// File name pattern: `*` and `?` wildcards.
    pub pattern: String,
    pub recursive: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub struct AppInfo {
    pub appid: u32,
    pub name: String,
    pub build_id: u64,
    /// The OS these depots, launch entries and rules are for (`OS_WINDOWS` or `OS_MAC`).
    pub os: u8,
    /// Depots for `os` on the public branch. Empty when the app has no build for `os`.
    pub depots: Vec<DepotInfo>,
    /// Launch entries for `os`, in Steam's order.
    pub launch: Vec<LaunchEntry>,
    /// Auto-Cloud rules that apply on `os`.
    pub cloud: Vec<CloudRule>,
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
/// Steam's name for an OS in `oslist`.
fn os_name(os: u8) -> &'static str {
    match os {
        OS_MAC => "macos",
        OS_LINUX => "linux",
        _ => "windows",
    }
}
/// Does an `oslist` name `name`? A missing or empty list means every OS.
fn lists(oslist: Option<&str>, name: &str) -> bool {
    oslist
        .filter(|l| !l.trim().is_empty())
        .is_none_or(|l| l.split(',').any(|o| o.trim() == name))
}
/// Does an `oslist` name `name` explicitly?
fn lists_explicitly(oslist: Option<&str>, name: &str) -> bool {
    oslist.is_some_and(|l| l.split(',').any(|o| o.trim() == name))
}

/// Parse the VDF text Steam returns for one app, Windows build. See [`parse_app_info_for`].
pub fn parse_app_info(vdf: &str) -> Result<AppInfo, Error> {
    parse_app_info_for(vdf, OS_WINDOWS)
}

/// Parse the VDF text Steam returns for one app, keeping what belongs to `os`
/// (`OS_WINDOWS` or `OS_MAC`).
///
/// Depots and launch entries without an `oslist` count for every OS (shared content), as in
/// DepotDownloader. For a non-Windows OS 32-bit depots (`osarch` 32) are skipped, and the app
/// only counts as having a build for that OS when at least one depot names it explicitly;
/// otherwise `depots` is empty. Windows keeps the old behaviour (no `osarch` filter).
/// shortcut: depots shared from another app (`depotfromapp`), DLC depots and non-English
/// language depots are skipped; add when needed.
pub fn parse_app_info_for(vdf: &str, os: u8) -> Result<AppInfo, Error> {
    let osname = os_name(os);
    let bad = |m: &str| Error::AppInfo(m.to_string());
    let vdf = keyvalues_parser::parse(vdf.trim().trim_matches('\0'))
        .map_err(|e| Error::AppInfo(e.to_string()))?
        .into_vdf();
    let root = &vdf.value;

    let mut depots = Vec::new();
    let mut named = false;
    let depots_obj = get(root, "depots")
        .and_then(Value::get_obj)
        .ok_or_else(|| bad("no depots"))?;
    for (key, vals) in depots_obj.iter() {
        let (Ok(id), Some(d)) = (key.parse::<u32>(), vals.first()) else {
            continue;
        };
        let lang = text(d, &["config", "language"]).filter(|l| !l.is_empty());
        let oslist = text(d, &["config", "oslist"]);
        let arch32 = os != OS_WINDOWS && text(d, &["config", "osarch"]) == Some("32");
        if get(d, "dlcappid").is_some()
            || get(d, "depotfromapp").is_some()
            || lang.is_some_and(|l| l != "english")
            || !lists(oslist, osname)
            || arch32
        {
            continue;
        }
        let Some(m) = path(d, &["manifests", "public"]) else {
            continue;
        };
        // Old format: "public" "123". New: "public" { "gid" "123" "size" "…" }.
        let (gid, size) = match m.get_str() {
            Some(g) => (g, None),
            None => (text(m, &["gid"]).unwrap_or(""), text(m, &["size"])),
        };
        let Ok(manifest_id) = gid.parse() else {
            continue;
        };
        named |= lists_explicitly(oslist, osname);
        depots.push(DepotInfo {
            id,
            manifest_id,
            size: size.and_then(|s| s.parse().ok()).unwrap_or(0),
        });
    }
    depots.sort_by_key(|d| d.id);
    if os != OS_WINDOWS && !named {
        // Only shared depots: that is the Windows game's content, not a build for this OS.
        depots.clear();
    }

    let mut launch = Vec::new();
    if let Some(l) = path(root, &["config", "launch"]).and_then(Value::get_obj) {
        let mut entries: Vec<_> = l.iter().collect();
        entries.sort_by_key(|(k, _)| k.parse::<u32>().unwrap_or(u32::MAX));
        for (_, v) in entries {
            let Some(e) = v.first() else { continue };
            let oslist = text(e, &["config", "oslist"]);
            if !lists(oslist, osname)
                || text(e, &["config", "osarch"]) == Some("32") && os != OS_WINDOWS
            {
                continue;
            }
            let Some(exe) = text(e, &["executable"]) else {
                continue;
            };
            // An entry without an oslist that starts a Windows program is no use elsewhere.
            let lower = exe.to_ascii_lowercase();
            let windows_only = [".exe", ".bat", ".cmd"].iter().any(|x| lower.ends_with(x));
            if os != OS_WINDOWS && windows_only {
                continue;
            }
            launch.push(LaunchEntry {
                executable: exe.to_string(),
                arguments: text(e, &["arguments"]).unwrap_or("").to_string(),
                workingdir: text(e, &["workingdir"]).unwrap_or("").to_string(),
            });
        }
    }

    let mut cloud = Vec::new();
    if let Some(Value::Obj(sf)) = path(root, &["ufs", "savefiles"]) {
        for vals in sf.values() {
            let Some(r) = vals.first() else { continue };
            // `platforms` lists the systems a rule is for; no list means all.
            let ok = match get(r, "platforms").and_then(Value::get_obj) {
                Some(p) => p.iter().any(|(_, v)| {
                    v.first().and_then(Value::get_str).is_some_and(|s| {
                        s.eq_ignore_ascii_case(osname) || s.eq_ignore_ascii_case("all")
                    })
                }),
                None => true,
            };
            let Some(rootname) = text(r, &["root"]) else {
                continue;
            };
            if ok {
                cloud.push(CloudRule {
                    root: rootname.to_string(),
                    path: text(r, &["path"])
                        .unwrap_or("")
                        .replace('\\', "/")
                        .trim_matches('/')
                        .to_string(),
                    pattern: text(r, &["pattern"]).unwrap_or("*").to_string(),
                    recursive: text(r, &["recursive"]).unwrap_or("0") == "1",
                });
            }
        }
    }

    Ok(AppInfo {
        appid: text(root, &["appid"])
            .and_then(|s| s.parse().ok())
            .unwrap_or(0),
        name: text(root, &["common", "name"]).unwrap_or("").to_string(),
        build_id: text(root, &["depots", "branches", "public", "buildid"])
            .and_then(|s| s.parse().ok())
            .unwrap_or(0),
        os,
        depots,
        launch,
        cloud,
    })
}

/// PICS: ask for an access token, then the app's product info.
pub async fn app_info(conn: &Connection, appid: u32) -> Result<AppInfo, Error> {
    parse_app_info(&app_info_text(conn, appid).await?)
}

/// The raw key-values text Steam returns for an app (useful for debugging).
pub async fn app_info_text(conn: &Connection, appid: u32) -> Result<String, Error> {
    let tok: CMsgClientPICSAccessTokenResponse = conn
        .job(CMsgClientPICSAccessTokenRequest {
            appids: vec![appid],
            ..Default::default()
        })
        .await?;
    let access_token = tok
        .app_access_tokens
        .iter()
        .find(|t| t.appid() == appid)
        .map(|t| t.access_token());

    let rsp: CMsgClientPICSProductInfoResponse = conn
        .job(CMsgClientPICSProductInfoRequest {
            apps: vec![cmsg_client_picsproduct_info_request::AppInfo {
                appid: Some(appid),
                access_token,
                ..Default::default()
            }],
            single_response: Some(true),
            ..Default::default()
        })
        .await?;
    let buf = rsp
        .apps
        .first()
        .and_then(|a| a.buffer.as_deref())
        .ok_or_else(|| Error::AppInfo(format!("no info for app {appid}")))?;
    Ok(String::from_utf8_lossy(buf).into_owned())
}

/// Platform bits for `platforms`.
pub const OS_WINDOWS: u8 = 1;
pub const OS_MAC: u8 = 2;
pub const OS_LINUX: u8 = 4;

/// Which OSes an app ships for, from `common/oslist`. Steam omits the list for old
/// Windows-only apps, so a missing list means Windows. None if the text does not parse.
pub fn parse_platforms(vdf: &str) -> Option<u8> {
    let vdf = keyvalues_parser::parse(vdf.trim().trim_matches('\0'))
        .ok()?
        .into_vdf();
    let list = text(&vdf.value, &["common", "oslist"]);
    Some(match list {
        None => OS_WINDOWS,
        Some(l) => l.split(',').fold(0, |b, o| {
            b | match o.trim() {
                "windows" => OS_WINDOWS,
                "macos" => OS_MAC,
                "linux" => OS_LINUX,
                _ => 0,
            }
        }),
    })
}

/// Platform bits for many apps, 50 per PICS request. Chunks that fail are skipped, so the
/// caller retries them next time.
pub async fn platforms(conn: &Connection, appids: &[u32]) -> Vec<(u32, u8)> {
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
            let bits = a
                .buffer
                .as_deref()
                .and_then(|b| parse_platforms(&String::from_utf8_lossy(b)));
            if let Some(bits) = bits {
                out.push((a.appid(), bits));
            }
        }
    }
    out
}

pub async fn depot_key(conn: &Connection, appid: u32, depot: u32) -> Result<Vec<u8>, Error> {
    let r: CMsgClientGetDepotDecryptionKeyResponse = conn
        .job(CMsgClientGetDepotDecryptionKey {
            depot_id: Some(depot),
            app_id: Some(appid),
            ..Default::default()
        })
        .await?;
    match r.eresult() {
        1 => Ok(r.depot_encryption_key().to_vec()),
        e => Err(Error::Eresult(e)),
    }
}

/// CDN base URLs, least loaded first. shortcut: ignores proxy/vhost entries, uses plain CDN hosts only.
pub async fn cdn_servers(conn: &Connection) -> Result<Vec<String>, Error> {
    let r = conn
        .service_method(CContentServerDirectory_GetServersForSteamPipe_Request {
            cell_id: Some(conn.cell_id()),
            max_servers: Some(20),
            ..Default::default()
        })
        .await?;
    let mut s: Vec<_> = r
        .servers
        .iter()
        .filter(|s| {
            matches!(s.type_(), "CDN" | "SteamCache") && !s.use_as_proxy() && !s.host().is_empty()
        })
        .collect();
    s.sort_by(|a, b| a.weighted_load().total_cmp(&b.weighted_load()));
    let urls: Vec<String> = s
        .iter()
        .map(|s| {
            let scheme = if s.https_support() == "unsupported" {
                "http"
            } else {
                "https"
            };
            format!("{scheme}://{}", s.host())
        })
        .collect();
    if urls.is_empty() {
        Err(Error::NoServers)
    } else {
        Ok(urls)
    }
}

pub async fn manifest_request_code(
    conn: &Connection,
    appid: u32,
    depot: u32,
    manifest_id: u64,
) -> Result<u64, Error> {
    let r = conn
        .service_method(CContentServerDirectory_GetManifestRequestCode_Request {
            app_id: Some(appid),
            depot_id: Some(depot),
            manifest_id: Some(manifest_id),
            app_branch: Some("public".into()),
            ..Default::default()
        })
        .await?;
    Ok(r.manifest_request_code())
}

#[cfg(test)]
mod tests {
    #[test]
    fn platforms_from_oslist() {
        let p = |l: &str| parse_platforms(&format!(r#""appinfo" {{ "common" {{ {l} }} }}"#));
        assert_eq!(p(r#""oslist" "windows,macos""#), Some(OS_WINDOWS | OS_MAC));
        assert_eq!(p(r#""oslist" "macos,linux""#), Some(OS_MAC | OS_LINUX));
        assert_eq!(p(r#""name" "Old""#), Some(OS_WINDOWS));
        assert_eq!(parse_platforms("{{{"), None);
    }

    use super::*;

    const SAMPLE: &str = r#"
"appinfo"
{
	"appid"		"480"
	"common" { "name" "Spacewar" }
	"config"
	{
		"launch"
		{
			"1" { "executable" "Mac/game" "config" { "oslist" "macos" } }
			"0" { "executable" "spacewar.exe" "arguments" "-x" "workingdir" "bin" "config" { "oslist" "windows" } }
			"2" { "executable" "Spacewar.app" "config" { "oslist" "macos" "osarch" "64" } }
			"3" { "executable" "Mac/old32" "config" { "oslist" "macos" "osarch" "32" } }
		}
	}
	"ufs" { "quota" "1000" "savefiles" { "0" { "root" "WinSavedGames" "path" "Game/Saves" "pattern" "*.sav" "recursive" "1" } "1" { "root" "MacHome" "path" "x" "platforms" { "1" "MacOS" } } } }
	"depots"
	{
		"228990" { "config" { "oslist" "windows" } "manifests" { "public" { "gid" "1111" "size" "5000" "download" "10" } } }
		"481"    { "config" { "oslist" "macos" }   "manifests" { "public" "2222" } }
		"482"    { "manifests" { "public" "3333" } }
		"483"    { "config" { "oslist" "windows" "language" "german" } "manifests" { "public" "4444" } }
		"484"    { "dlcappid" "999" "manifests" { "public" "5555" } }
		"485"    { "depotfromapp" "228980" }
			"486"    { "config" { "oslist" "macos" "osarch" "32" } "manifests" { "public" "6666" } }
			"487"    { "config" { "oslist" "windows,macos" "osarch" "64" } "manifests" { "public" "7777" } }
		"baselanguages" "english"
		"branches" { "public" { "buildid" "777" } }
	}
}
"#;

    #[test]
    fn parses_windows_depots_and_launch() {
        let a = parse_app_info(SAMPLE).unwrap();
        assert_eq!(
            (a.appid, a.name.as_str(), a.build_id),
            (480, "Spacewar", 777)
        );
        let got: Vec<_> = a
            .depots
            .iter()
            .map(|d| (d.id, d.manifest_id, d.size))
            .collect();
        assert_eq!(
            got,
            vec![(482, 3333, 0), (487, 7777, 0), (228990, 1111, 5000)]
        );
        assert_eq!(a.os, OS_WINDOWS);
        assert_eq!(a.launch.len(), 1);
        assert_eq!(a.launch[0].executable, "spacewar.exe");
        assert_eq!(a.launch[0].workingdir, "bin");
        assert_eq!(
            a.cloud,
            vec![CloudRule {
                root: "WinSavedGames".into(),
                path: "Game/Saves".into(),
                pattern: "*.sav".into(),
                recursive: true
            }]
        );
    }

    #[test]
    fn parses_mac_depots_and_launch() {
        let a = parse_app_info_for(SAMPLE, OS_MAC).unwrap();
        assert_eq!((a.os, a.build_id), (OS_MAC, 777));
        let ids: Vec<_> = a.depots.iter().map(|d| d.id).collect();
        // 481 mac, 482 shared, 487 both; 486 is 32-bit, the rest are Windows/DLC/language.
        assert_eq!(ids, vec![481, 482, 487]);
        let exes: Vec<_> = a.launch.iter().map(|l| l.executable.as_str()).collect();
        assert_eq!(exes, vec!["Mac/game", "Spacewar.app"]);
        // The rule without `platforms` applies everywhere; the MacOS one only here.
        let roots: Vec<_> = a.cloud.iter().map(|c| c.root.as_str()).collect();
        assert_eq!(roots, vec!["WinSavedGames", "MacHome"]);
    }

    #[test]
    fn windows_only_app_has_no_mac_build() {
        let vdf = r#""appinfo" { "appid" "5" "config" { "launch" {
            "0" { "executable" "game.exe" }
            "1" { "executable" "tool.sh" "config" { "oslist" "linux" } } } }
            "depots" {
                "6" { "config" { "oslist" "windows" } "manifests" { "public" "1" } }
                "7" { "manifests" { "public" "2" } } } }"#;
        let mac = parse_app_info_for(vdf, OS_MAC).unwrap();
        assert!(
            mac.depots.is_empty(),
            "shared depots alone are not a Mac build"
        );
        assert!(
            mac.launch.is_empty(),
            "a .exe entry without oslist is Windows-only"
        );
        let win = parse_app_info(vdf).unwrap();
        assert_eq!(win.depots.len(), 2);
        assert_eq!(win.launch.len(), 1);
    }

    #[test]
    fn no_depots_is_error() {
        assert!(parse_app_info("\"appinfo\" { \"appid\" \"1\" }").is_err());
        assert!(parse_app_info("garbage {{{").is_err());
    }
}
