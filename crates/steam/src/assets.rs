//! Library art paths from PICS app info.
//!
//! Newer apps keep their art under hashed paths (`<sha>/library_capsule_2x.jpg`) that only
//! app info (`common/library_assets_full`, `common/header_image`) or the store knows; the old
//! `steam/apps/<id>/library_600x900.jpg` URL is a 404 for them.
use keyvalues_parser::Value;
use std::collections::HashMap;
use steam_vent::{Connection, ConnectionTrait};
use steam_vent_proto::steammessages_clientserver_appinfo::{
    cmsg_client_picsproduct_info_request, CMsgClientPICSAccessTokenRequest,
    CMsgClientPICSAccessTokenResponse, CMsgClientPICSProductInfoRequest,
    CMsgClientPICSProductInfoResponse,
};

/// Where the paths below live: `{ASSET_BASE}/{appid}/{path}`.
pub const ASSET_BASE: &str = "https://shared.akamai.steamstatic.com/store_item_assets/steam/apps";

/// Art paths relative to `{ASSET_BASE}/{appid}/`, best first.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct LibraryAssets {
    /// 2:3 cover (`library_capsule_2x`, then `library_capsule`).
    pub portrait: Vec<String>,
    /// Wide hero banner (1x first: the 2x one is 3840 wide).
    pub hero: Vec<String>,
    /// 460x215 store header (`header_image`, then `library_header`).
    pub header: Vec<String>,
}

impl LibraryAssets {
    pub fn is_empty(&self) -> bool {
        self.portrait.is_empty() && self.hero.is_empty() && self.header.is_empty()
    }
}

/// Full URL of an asset path.
pub fn url(appid: u32, path: &str) -> String {
    format!("{ASSET_BASE}/{appid}/{path}")
}

fn get<'a>(v: &'a Value<'a>, key: &str) -> Option<&'a Value<'a>> {
    v.get_obj()?.get(key)?.first()
}

/// A `{ "english" "<path>" "german" "<path>" }` block: English, else any language.
fn localized(v: Option<&Value>) -> Option<String> {
    let obj = v?.get_obj()?;
    let pick = |k: &str| obj.get(k)?.first()?.get_str();
    pick("english")
        .or_else(|| obj.values().find_map(|l| l.first()?.get_str()))
        .filter(|s| !s.is_empty())
        .map(str::to_string)
}

/// `library_assets_full/<kind>/{image,image2x}`, the double size first if `big`.
fn full(lib: Option<&Value>, kind: &str, big: bool) -> Vec<String> {
    let Some(k) = lib.and_then(|l| get(l, kind)) else {
        return Vec::new();
    };
    let order = if big {
        ["image2x", "image"]
    } else {
        ["image", "image2x"]
    };
    order.iter().filter_map(|s| localized(get(k, s))).collect()
}

/// Asset paths from an app's PICS key-values text. None if the text does not parse.
pub fn parse(vdf: &str) -> Option<LibraryAssets> {
    let vdf = keyvalues_parser::parse(vdf.trim().trim_matches('\0'))
        .ok()?
        .into_vdf();
    let common = get(&vdf.value, "common");
    let lib = common.and_then(|c| get(c, "library_assets_full"));
    let mut header: Vec<String> = common
        .and_then(|c| localized(get(c, "header_image")))
        .into_iter()
        .collect();
    header.extend(full(lib, "library_header", false));
    Some(LibraryAssets {
        portrait: full(lib, "library_capsule", true),
        hero: full(lib, "library_hero", false),
        header,
    })
}

/// PICS asset paths for `appids` (batched). Apps Steam says nothing about are left out.
pub async fn fetch(conn: &Connection, appids: &[u32]) -> HashMap<u32, LibraryAssets> {
    let mut out = HashMap::new();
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
            let parsed = a
                .buffer
                .as_deref()
                .and_then(|b| parse(&String::from_utf8_lossy(b)));
            if let Some(p) = parsed.filter(|p| !p.is_empty()) {
                out.insert(a.appid(), p);
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE: &str = r#""appinfo"
{
	"appid"		"3357650"
	"common"
	{
		"name"		"PRAGMATA"
		"header_image"
		{
			"english"		"e32e168b25ed68a0cf6264c220c07e96c2abfb56/header.jpg"
		}
		"library_assets"
		{
			"library_capsule"		"en"
		}
		"library_assets_full"
		{
			"library_capsule"
			{
				"image"
				{
					"english"		"2c65f388cb3ac6631c8a38ff1a59903263fc70e9/library_capsule.jpg"
				}
				"image2x"
				{
					"english"		"2c65f388cb3ac6631c8a38ff1a59903263fc70e9/library_capsule_2x.jpg"
				}
			}
			"library_hero"
			{
				"image"
				{
					"german"		"91c6/library_hero_german.jpg"
				}
			}
			"library_header"
			{
				"image"
				{
					"english"		"1f8d/library_header.jpg"
				}
			}
		}
	}
}
"#;

    #[test]
    fn parses_hashed_library_assets() {
        let a = parse(SAMPLE).unwrap();
        assert_eq!(
            a.portrait,
            [
                "2c65f388cb3ac6631c8a38ff1a59903263fc70e9/library_capsule_2x.jpg",
                "2c65f388cb3ac6631c8a38ff1a59903263fc70e9/library_capsule.jpg"
            ]
        );
        // no English: any language will do
        assert_eq!(a.hero, ["91c6/library_hero_german.jpg"]);
        assert_eq!(
            a.header,
            [
                "e32e168b25ed68a0cf6264c220c07e96c2abfb56/header.jpg",
                "1f8d/library_header.jpg"
            ]
        );
        assert_eq!(
            url(3357650, &a.portrait[0]),
            "https://shared.akamai.steamstatic.com/store_item_assets/steam/apps/3357650/2c65f388cb3ac6631c8a38ff1a59903263fc70e9/library_capsule_2x.jpg"
        );
    }

    #[test]
    fn old_apps_have_no_assets() {
        let a = parse(r#""appinfo" { "appid" "220" "common" { "name" "HL2" } }"#).unwrap();
        assert!(a.is_empty());
        assert!(parse("not vdf {").is_none());
    }
}
