//! Print name, Windows download size and launch exe for some app ids (no downloads).
//!   STEAMAC_NO_KEYCHAIN=1 cargo run -p engine --example info -- 561770 2021910 ...
use steam::steam_vent::{Connection, ServerList};

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let (account, token) = steam::load_token()?.ok_or_else(|| anyhow::anyhow!("no saved login"))?;
    let servers = ServerList::discover().await?;
    let conn = Connection::access(&servers, &account, &token).await?;
    for a in std::env::args().skip(1) {
        let id: u32 = a.parse()?;
        match steam::content::app_info(&conn, id).await {
            Ok(i) => {
                let mb: u64 = i.depots.iter().map(|d| d.size).sum::<u64>() / 1_000_000;
                for r in i.cloud.iter().take(3) {
                    println!(
                        "   cloud rule: %{}% / {} / {} / recursive={}",
                        r.root, r.path, r.pattern, r.recursive
                    );
                }
                println!(
                    "{id}\t{}\t{} MB\t{}",
                    i.name,
                    mb,
                    i.launch
                        .first()
                        .map(|l| l.executable.as_str())
                        .unwrap_or("-")
                );
            }
            Err(e) => println!("{id}\terror: {e}"),
        }
    }
    Ok(())
}
