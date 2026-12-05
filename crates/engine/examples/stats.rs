//! Print a game's stats and achievements from Steam. STEAMAC_NO_KEYCHAIN=1 cargo run -p engine --example stats -- 480
use steam::steam_vent::{Connection, ServerList};

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let appid: u32 = std::env::args()
        .nth(1)
        .and_then(|a| a.parse().ok())
        .unwrap_or(480);
    let (account, token) = steam::load_token()?.ok_or_else(|| anyhow::anyhow!("no saved login"))?;
    let servers = ServerList::discover().await?;
    let conn = Connection::access(&servers, &account, &token).await?;
    let snap = steam::stats::get(&conn, appid).await?;
    println!(
        "crc {}  {} stats  {} achievements",
        snap.crc,
        snap.stats.len(),
        snap.achievements.len()
    );
    for s in snap.stats.iter().take(12) {
        println!(
            "  stat {:>3} {:?} {} = {:#x}",
            s.id, s.kind, s.name, s.value
        );
    }
    for a in snap.achievements.iter().take(12) {
        println!(
            "  ach  {} bit {} {:?} / {:?} hidden={} unlocked={}",
            a.name, a.bit, a.display, a.desc, a.hidden, a.unlock_time
        );
    }
    Ok(())
}
