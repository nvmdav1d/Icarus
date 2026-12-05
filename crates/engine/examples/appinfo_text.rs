//! Print the raw app info text for an app, optionally only the lines around a key.
//!   cargo run -p engine --example appinfo_text -- 1091500 ufs
use steam::steam_vent::{Connection, ServerList};

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let mut a = std::env::args().skip(1);
    let id: u32 = a.next().ok_or_else(|| anyhow::anyhow!("app id"))?.parse()?;
    let key = a.next();
    let (account, token) = steam::load_token()?.ok_or_else(|| anyhow::anyhow!("no saved login"))?;
    let servers = ServerList::discover().await?;
    let conn = Connection::access(&servers, &account, &token).await?;
    let text = steam::content::app_info_text(&conn, id).await?;
    match key {
        Some(k) => {
            let lines: Vec<&str> = text.lines().collect();
            for (i, l) in lines.iter().enumerate() {
                if l.contains(&format!("\"{k}\"")) {
                    for x in &lines[i..lines.len().min(i + 40)] {
                        println!("{x}");
                    }
                    break;
                }
            }
        }
        None => println!("{text}"),
    }
    Ok(())
}
