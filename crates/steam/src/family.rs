//! Family Sharing: the games other members of your Steam Family let you play.
use crate::content::Error;
use steam_vent::{Connection, ConnectionTrait};
use steam_vent_proto::steammessages_familygroups_steamclient::{
    CFamilyGroups_GetFamilyGroupForUser_Request, CFamilyGroups_GetSharedLibraryApps_Request,
};

/// One game shared with the signed-in user.
#[derive(Debug, Clone, PartialEq)]
pub struct Shared {
    pub appid: u32,
    pub name: String,
    pub playtime_min: u32,
    pub last_played: u32,
}

/// Games in your family group's shared library that you do not own yourself. Empty when you are
/// not in a family group.
pub async fn shared_apps(conn: &Connection) -> Result<Vec<Shared>, Error> {
    let me: u64 = conn.steam_id().steam64();
    let group = conn
        .service_method(CFamilyGroups_GetFamilyGroupForUser_Request {
            steamid: Some(me),
            ..Default::default()
        })
        .await?;
    let Some(group_id) = group.family_groupid.filter(|id| *id != 0) else {
        return Ok(Vec::new());
    };
    let r = conn
        .service_method(CFamilyGroups_GetSharedLibraryApps_Request {
            family_groupid: Some(group_id),
            include_own: Some(false),
            include_excluded: Some(false),
            include_non_games: Some(false),
            language: Some("english".into()),
            steamid: Some(me),
            ..Default::default()
        })
        .await?;
    Ok(r.apps
        .iter()
        .filter_map(|a| {
            // Skip anything the family owner marks as unshareable or that has no usable name.
            let appid = a.appid?;
            let name = a.name.clone().filter(|n| !n.is_empty())?;
            Some(Shared {
                appid,
                name,
                playtime_min: a.rt_playtime(),
                last_played: a.rt_last_played(),
            })
        })
        .collect())
}
