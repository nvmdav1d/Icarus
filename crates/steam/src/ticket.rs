//! App ownership tickets (`CMsgClientGetAppOwnershipTicket`) for `ISteamAppTicket`.
use crate::content::Error;
use steam_vent::{Connection, ConnectionTrait};
use steam_vent_proto::protobuf::Message;
use steam_vent_proto::steammessages_clientserver::{
    CMsgClientGetAppOwnershipTicket, CMsgClientGetAppOwnershipTicketResponse,
    CMsgClientRequestEncryptedAppTicket, CMsgClientRequestEncryptedAppTicketResponse,
};

/// Raw app ownership ticket plus the byte offsets `ISteamAppTicket::GetAppOwnershipTicketData`
/// reports to the game.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AppTicket {
    pub bytes: Vec<u8>,
    pub i_app_id: u32,
    pub i_steam_id: u32,
    pub i_signature: u32,
    pub cb_signature: u32,
}

fn u32_le(b: &[u8], off: usize) -> Option<u32> {
    Some(u32::from_le_bytes(b.get(off..off + 4)?.try_into().ok()?))
}

fn u64_le(b: &[u8], off: usize) -> Option<u64> {
    Some(u64::from_le_bytes(b.get(off..off + 8)?.try_into().ok()?))
}

/// Locate the AppID, SteamID, and 128-byte RSA signature inside a raw ownership ticket.
pub fn parse_offsets(
    bytes: &[u8],
    expected_appid: u32,
    expected_steamid: u64,
) -> Option<(u32, u32, u32, u32)> {
    // Standard Steam ownership ticket (v4):
    //   0..4   version (4)
    //   4..12  steamid (u64)
    //  12..16  appid   (u32)
    //  ...
    //  last 128 bytes: RSA-1024 signature (when total length > 128)
    let (i_steam_id, i_app_id) = if u32_le(bytes, 0) == Some(4)
        && u64_le(bytes, 4) == Some(expected_steamid)
        && u32_le(bytes, 12) == Some(expected_appid)
    {
        (4u32, 12u32)
    } else {
        // Fallback: locate the exact SteamID and AppID bytes inside the header if prefixed.
        let steam_off = bytes
            .windows(8)
            .position(|w| w == expected_steamid.to_le_bytes())? as u32;
        let app_off = bytes
            .windows(4)
            .position(|w| w == expected_appid.to_le_bytes())? as u32;
        (steam_off, app_off)
    };
    let cb_signature = if bytes.len() > 128 { 128u32 } else { 0u32 };
    let i_signature = (bytes.len() as u32).saturating_sub(cb_signature);
    Some((i_app_id, i_steam_id, i_signature, cb_signature))
}

/// Fetch the signed app ownership ticket for `appid` from Steam.
pub async fn get(conn: &Connection, appid: u32) -> Result<AppTicket, Error> {
    let r: CMsgClientGetAppOwnershipTicketResponse = conn
        .job(CMsgClientGetAppOwnershipTicket {
            app_id: Some(appid),
            ..Default::default()
        })
        .await?;
    if r.eresult() != 1 {
        return Err(Error::Eresult(r.eresult() as i32));
    }
    let bytes = r.ticket.unwrap_or_default();
    let steamid = conn.steam_id().steam64();
    let (i_app_id, i_steam_id, i_signature, cb_signature) =
        parse_offsets(&bytes, appid, steamid)
            .ok_or_else(|| Error::AppInfo("unexpected app ownership ticket format".into()))?;
    Ok(AppTicket {
        bytes,
        i_app_id,
        i_steam_id,
        i_signature,
        cb_signature,
    })
}

/// Request a Valve-signed encrypted app ticket (`ISteamUser::RequestEncryptedAppTicket`).
pub async fn request_encrypted(
    conn: &Connection,
    appid: u32,
    userdata: &[u8],
) -> Result<Vec<u8>, Error> {
    let r: CMsgClientRequestEncryptedAppTicketResponse = conn
        .job(CMsgClientRequestEncryptedAppTicket {
            app_id: Some(appid),
            userdata: Some(userdata.to_vec()),
            ..Default::default()
        })
        .await?;
    if r.eresult() != 1 {
        return Err(Error::Eresult(r.eresult()));
    }
    let ticket = r
        .encrypted_app_ticket
        .as_ref()
        .ok_or_else(|| Error::AppInfo("missing encrypted_app_ticket in response".into()))?;
    ticket
        .write_to_bytes()
        .map_err(|e| Error::AppInfo(format!("encode encrypted app ticket: {e}")))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_v4_ticket_offsets() {
        let mut t = vec![0u8; 200];
        t[0..4].copy_from_slice(&4u32.to_le_bytes());
        t[4..12].copy_from_slice(&76561198000000000u64.to_le_bytes());
        t[12..16].copy_from_slice(&204450u32.to_le_bytes());
        assert_eq!(
            parse_offsets(&t, 204450, 76561198000000000),
            Some((12, 4, 72, 128))
        );
    }
}
