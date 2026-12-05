//! READ-ONLY look at Steam Cloud for some apps: how many files, names, and (with a 2nd arg) one download.
//!   STEAMAC_NO_KEYCHAIN=1 cargo run -p engine --example cloud_probe -- 1091500 620 ...
use steam::steam_vent::{Connection, ServerList};

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let (account, token) = steam::load_token()?.ok_or_else(|| anyhow::anyhow!("no saved login"))?;
    let servers = ServerList::discover().await?;
    let conn = Connection::access(&servers, &account, &token).await?;
    let http = reqwest::Client::new();
    for a in std::env::args().skip(1) {
        let id: u32 = a.parse()?;
        match steam::cloud::changelist(&conn, id, 0).await {
            Ok(c) => {
                println!(
                    "{id}: change {} , {} API files",
                    c.change_number,
                    c.files.len()
                );
                for f in c.files.iter().take(4) {
                    println!(
                        "   {} {} bytes t={} deleted={}",
                        f.name, f.size, f.time, f.deleted
                    );
                }
                for f in c
                    .files
                    .iter()
                    .filter(|f| !f.deleted && f.size < 300_000)
                    .take(1)
                {
                    match steam::cloud::download(&conn, &http, id, &f.name).await {
                        Ok(d) => println!("   downloaded {} -> {} bytes ok", f.name, d.len()),
                        Err(e) => println!("   download {} failed: {e}", f.name),
                    }
                }
            }
            Err(e) => println!("{id}: error {e}"),
        }
    }
    Ok(())
}
