//! Unlock a test achievement on Spacewar (480), read it back, then lock it again.
//! Proves the write path to Steam. Leaves the account as it found it.
//!   STEAMAC_NO_KEYCHAIN=1 cargo run -p engine --example stats_roundtrip
use steam::steam_vent::{Connection, ServerList};

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let (account, token) = steam::load_token()?.ok_or_else(|| anyhow::anyhow!("no saved login"))?;
    let servers = ServerList::discover().await?;
    let conn = Connection::access(&servers, &account, &token).await?;
    let appid = 480;

    let show = |label: &str, s: &steam::stats::Snapshot| {
        let a = &s.achievements[0];
        let v = s
            .stats
            .iter()
            .find(|t| t.id == a.stat_id)
            .map_or(0, |t| t.value);
        println!(
            "{label}: {} unlocked_time={} stat{}=0x{v:x} crc={}",
            a.name, a.unlock_time, a.stat_id, s.crc
        );
    };

    let s0 = steam::stats::get(&conn, appid).await?;
    show("before", &s0);
    let a = s0.achievements[0].clone();
    let base = s0
        .stats
        .iter()
        .find(|t| t.id == a.stat_id)
        .map_or(0, |t| t.value);

    let crc =
        steam::stats::store(&conn, appid, s0.crc, &[(a.stat_id, base | (1 << a.bit))]).await?;
    println!("stored unlock, new crc {crc}");
    let s1 = steam::stats::get(&conn, appid).await?;
    show("after unlock", &s1);

    let crc =
        steam::stats::store(&conn, appid, s1.crc, &[(a.stat_id, base & !(1 << a.bit))]).await?;
    println!("stored relock, new crc {crc}");
    let s2 = steam::stats::get(&conn, appid).await?;
    show("after relock", &s2);
    Ok(())
}
