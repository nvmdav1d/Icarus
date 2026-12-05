//! Friends and presence on the CM: online status, the friends list, persona states, and the
//! "now playing" game. Mirrors SteamKit2's SteamFriends / SteamUser GamesPlayed.
use crate::content::Error;
use std::time::Duration;
use steam_vent::{Connection, ConnectionTrait, NetworkError};
use steam_vent_proto::enums_clientserver::EMsg;
use steam_vent_proto::steammessages_clientserver::{
    cmsg_client_games_played, CMsgClientGamesPlayed,
};
use steam_vent_proto::steammessages_clientserver_friends::{
    cmsg_client_persona_state, CMsgClientChangeStatus, CMsgClientFriendsList,
    CMsgClientPersonaState, CMsgClientRequestFriendData,
};
use steam_vent_proto::steammessages_player_steamclient::CPlayer_GetNicknameList_Request;
use tokio::sync::mpsc;

/// What the CM tells us about friends.
#[derive(Debug, Clone, PartialEq)]
pub enum Incoming {
    List(FriendsUpdate),
    Personas(Vec<Persona>),
    /// Messages were dropped because we read too slowly: ask again.
    Lagged,
    /// The connection's message streams ended.
    Closed,
}

/// Aborts the listener task when dropped.
pub struct Listener(tokio::task::JoinHandle<()>);

impl Drop for Listener {
    fn drop(&mut self) {
        self.0.abort();
    }
}

/// Forward friends list and persona messages into a channel, starting with those that arrived
/// before anyone listened (CM sends the friends list unsolicited right after logon).
pub fn listen(conn: &Connection) -> (mpsc::UnboundedReceiver<Incoming>, Listener) {
    use futures_util::StreamExt;
    let (tx, rx) = mpsc::unbounded_channel();
    // Subscribe first, then drain the early buffer, so nothing falls in between.
    let lists = conn.on::<CMsgClientFriendsList>();
    let states = conn.on::<CMsgClientPersonaState>();
    for m in take_early(conn) {
        let _ = tx.send(m);
    }
    let task = tokio::spawn(async move {
        let lists = lists.map(|r| match r {
            Ok(m) => Incoming::List(friends_update(&m)),
            Err(_) => Incoming::Lagged,
        });
        let states = states.map(|r| match r {
            Ok(m) => Incoming::Personas(personas(&m)),
            Err(_) => Incoming::Lagged,
        });
        let mut both = futures_util::stream::select(lists, states);
        while let Some(m) = both.next().await {
            if tx.send(m).is_err() {
                return;
            }
        }
        let _ = tx.send(Incoming::Closed);
    });
    (rx, Listener(task))
}

/// EPersonaState values.
pub const OFFLINE: u8 = 0;
pub const ONLINE: u8 = 1;
pub const INVISIBLE: u8 = 7;

/// EClientPersonaStateFlag: Status | PlayerName | Presence | LastSeen | GameExtraInfo.
pub const PERSONA_FLAGS: u32 = 1 | 2 | 16 | 64 | 256;

/// EFriendRelationship::Friend.
const RELATIONSHIP_FRIEND: u32 = 3;

/// Steam has no "offline while signed in": our "0 = invisible" setting is EPersonaState
/// Invisible, which looks offline to others but still gets friend updates.
pub fn status_to_send(pref: u8) -> u32 {
    match pref {
        OFFLINE => INVISIBLE as u32,
        s => s as u32,
    }
}

/// A friend's EPersonaState as the UI shows it: invisible looks offline, unknown values online.
pub fn shown_state(state: u32) -> u8 {
    match state {
        0..=6 => state as u8,
        7 => OFFLINE,
        _ => ONLINE,
    }
}

/// Full-size avatar for an avatar hash; None for a missing or all-zero hash (default avatar).
pub fn avatar_url(hash: &[u8]) -> Option<String> {
    if hash.iter().all(|&b| b == 0) {
        return None;
    }
    let hex: String = hash.iter().map(|b| format!("{b:02x}")).collect();
    Some(format!("https://avatars.steamstatic.com/{hex}_full.jpg"))
}

/// True for an individual user's SteamID64 (the friends list also carries clans).
pub fn is_individual(steamid: u64) -> bool {
    (steamid >> 52) & 0xF == 1
}

/// One update to a friend's persona. Only fields Steam sent are Some: an update for some flags
/// leaves the others out, and they must keep their old values.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Persona {
    pub steamid: u64,
    pub state: Option<u8>,
    pub name: Option<String>,
    pub appid: Option<u32>,
    pub game: Option<String>,
    /// Some("") for the default avatar.
    pub avatar: Option<String>,
    pub last_logoff: Option<u32>,
}

impl Persona {
    pub fn from_proto(f: &cmsg_client_persona_state::Friend) -> Self {
        // A GameID is app id (low 24 bits), type (2 bits), mod id; only type 0 is a Steam app.
        let appid = f.game_played_app_id.or_else(|| {
            f.gameid.map(|g| {
                if (g >> 24) & 3 == 0 {
                    (g & 0xFF_FFFF) as u32
                } else {
                    0
                }
            })
        });
        Persona {
            steamid: f.friendid(),
            state: f.persona_state.map(shown_state),
            name: f.player_name.clone(),
            appid,
            game: f.game_name.clone(),
            avatar: f
                .avatar_hash
                .as_deref()
                .map(|h| avatar_url(h).unwrap_or_default()),
            last_logoff: f.last_logoff,
        }
    }
}

pub fn personas(msg: &CMsgClientPersonaState) -> Vec<Persona> {
    msg.friends.iter().map(Persona::from_proto).collect()
}

/// A friends list message: `incremental` lists only changes. Each entry is (steamid, is_friend);
/// is_friend false means they are no longer a friend.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct FriendsUpdate {
    pub incremental: bool,
    pub friends: Vec<(u64, bool)>,
}

pub fn friends_update(msg: &CMsgClientFriendsList) -> FriendsUpdate {
    FriendsUpdate {
        incremental: msg.bincremental(),
        friends: msg
            .friends
            .iter()
            .filter(|f| is_individual(f.ulfriendid()))
            .map(|f| {
                (
                    f.ulfriendid(),
                    f.efriendrelationship() == RELATIONSHIP_FRIEND,
                )
            })
            .collect(),
    }
}

/// Set our online status (EPersonaState, see [`status_to_send`]).
pub async fn change_status(conn: &Connection, state: u32) -> Result<(), Error> {
    let msg = CMsgClientChangeStatus {
        persona_state: Some(state),
        persona_set_by_user: Some(true),
        need_persona_response: Some(true),
        ..Default::default()
    };
    Ok(conn.send(msg).await?)
}

/// Ask for these users' persona states; answers arrive as CMsgClientPersonaState.
pub async fn request_personas(conn: &Connection, ids: &[u64]) -> Result<(), Error> {
    if ids.is_empty() {
        return Ok(());
    }
    // The CM takes large requests, but keep each message a sensible size.
    for chunk in ids.chunks(200) {
        let msg = CMsgClientRequestFriendData {
            persona_state_requested: Some(PERSONA_FLAGS),
            friends: chunk.to_vec(),
            ..Default::default()
        };
        conn.send(msg).await?;
    }
    Ok(())
}

/// Tell Steam which games we are playing (empty: none). This is what shows "In-game" on the
/// profile and counts playtime.
pub async fn games_played(conn: &Connection, games: &[(u32, u32)]) -> Result<(), Error> {
    let msg = CMsgClientGamesPlayed {
        games_played: games
            .iter()
            .map(|&(appid, pid)| cmsg_client_games_played::GamePlayed {
                game_id: Some(appid as u64),
                process_id: Some(pid),
                ..Default::default()
            })
            .collect(),
        // Same OS type steam-vent logs on with.
        client_os_type: Some(203),
        ..Default::default()
    };
    Ok(conn.send(msg).await?)
}

/// Friends list and persona messages that arrived before anyone listened for them.
/// Note: this empties steam-vent's whole unprocessed buffer; other kinds are dropped.
fn take_early(conn: &Connection) -> Vec<Incoming> {
    let mut out = Vec::new();
    for raw in conn.take_unprocessed() {
        if raw.kind == EMsg::k_EMsgClientFriendsList {
            if let Ok(m) = raw.into_message::<CMsgClientFriendsList>() {
                out.push(Incoming::List(friends_update(&m)));
            }
        } else if raw.kind == EMsg::k_EMsgClientPersonaState {
            if let Ok(m) = raw.into_message::<CMsgClientPersonaState>() {
                out.push(Incoming::Personas(personas(&m)));
            }
        }
    }
    out
}

/// A cheap round trip to the CM. Err means the connection is gone (a Steam error reply still
/// proves it is alive).
pub async fn ping(conn: &Connection) -> Result<(), NetworkError> {
    let call = conn.service_method(CPlayer_GetNicknameList_Request::new());
    match tokio::time::timeout(Duration::from_secs(20), call).await {
        Ok(Ok(_)) | Ok(Err(NetworkError::ApiError(_))) => Ok(()),
        Ok(Err(e)) => Err(e),
        Err(_) => Err(NetworkError::Timeout),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn avatar_urls() {
        assert_eq!(avatar_url(&[0; 20]), None);
        assert_eq!(avatar_url(&[]), None);
        let mut h = [0u8; 20];
        h[0] = 0xfe;
        h[19] = 0x0a;
        assert_eq!(
            avatar_url(&h).unwrap(),
            "https://avatars.steamstatic.com/fe0000000000000000000000000000000000000a_full.jpg"
        );
    }

    #[test]
    fn states() {
        assert_eq!(status_to_send(0), 7);
        assert_eq!(status_to_send(1), 1);
        assert_eq!(status_to_send(3), 3);
        assert_eq!(shown_state(7), 0);
        assert_eq!(shown_state(3), 3);
        assert_eq!(shown_state(42), 1);
    }

    #[test]
    fn persona_keeps_absent_fields_absent() {
        let f = cmsg_client_persona_state::Friend {
            friendid: Some(76561197960287930),
            persona_state: Some(1),
            gameid: Some(440),
            avatar_hash: Some(vec![0; 20]),
            ..Default::default()
        };
        let p = Persona::from_proto(&f);
        assert_eq!(p.state, Some(1));
        assert_eq!(p.name, None);
        assert_eq!(p.appid, Some(440));
        assert_eq!(p.avatar.as_deref(), Some(""));
    }

    #[test]
    fn friends_list_skips_clans() {
        use steam_vent_proto::steammessages_clientserver_friends::cmsg_client_friends_list::Friend;
        let msg = CMsgClientFriendsList {
            bincremental: Some(true),
            friends: vec![
                Friend {
                    ulfriendid: Some(76561197960287930),
                    efriendrelationship: Some(3),
                    ..Default::default()
                },
                Friend {
                    ulfriendid: Some(76561197960287931),
                    efriendrelationship: Some(0),
                    ..Default::default()
                },
                Friend {
                    ulfriendid: Some(103582791429521412), // a clan
                    efriendrelationship: Some(3),
                    ..Default::default()
                },
            ],
            ..Default::default()
        };
        let u = friends_update(&msg);
        assert!(u.incremental);
        assert_eq!(
            u.friends,
            vec![(76561197960287930, true), (76561197960287931, false)]
        );
    }

    /// Live: STEAMAC_NO_KEYCHAIN=1 cargo test -p steam --lib social::tests::live -- --ignored --nocapture
    /// Uses the saved dev sign-in; prints only counts, never the token.
    #[tokio::test]
    #[ignore]
    async fn live_friends_and_presence() {
        let (account, token) = crate::load_token().unwrap().expect("saved sign-in");
        let servers = steam_vent::ServerList::discover().await.unwrap();
        let conn = Connection::access(&servers, &account, &token)
            .await
            .unwrap();
        let (mut rx, _l) = listen(&conn);
        change_status(&conn, status_to_send(ONLINE)).await.unwrap();
        ping(&conn).await.unwrap();
        let (mut lists, mut personas, mut named, mut ids) = (0, 0, 0, Vec::new());
        let end = tokio::time::Instant::now() + Duration::from_secs(10);
        while let Ok(Some(m)) = tokio::time::timeout_at(end, rx.recv()).await {
            match m {
                Incoming::List(u) => {
                    lists += 1;
                    ids.extend(u.friends.iter().filter(|f| f.1).map(|f| f.0));
                    request_personas(&conn, &ids).await.unwrap();
                }
                Incoming::Personas(p) => {
                    personas += p.len();
                    named += p.iter().filter(|p| p.name.is_some()).count();
                }
                other => println!("{other:?}"),
            }
        }
        println!(
            "lists {lists}, friends {}, persona updates {personas}, with names {named}",
            ids.len()
        );
        games_played(&conn, &[(480, 0)]).await.unwrap();
        tokio::time::sleep(Duration::from_secs(3)).await;
        games_played(&conn, &[]).await.unwrap();
        assert!(lists > 0, "no friends list");
    }
}
