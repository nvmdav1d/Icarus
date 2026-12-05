//! Live Steam Cloud check.
//!  1. Pull Portal 2's cloud files into a temp folder (read-only on Steam's side).
//!  2. On Spacewar (480): upload one test file, read it back, delete it again.
//!
//! Run: STEAMAC_NO_KEYCHAIN=1 cargo run -p engine --example cloud_check
use engine::cloud::{sync_down, Remote, Roots, SteamRemote};
use steam::steam_vent::{Connection, ServerList};

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let (account, token) = steam::load_token()?.ok_or_else(|| anyhow::anyhow!("no saved login"))?;
    let servers = ServerList::discover().await?;
    let conn = Connection::access(&servers, &account, &token).await?;
    let http = reqwest::Client::new();

    // 1. read-only pull
    let tmp = std::env::temp_dir().join(format!("steamac-cloud-check-{}", std::process::id()));
    let (prefix, game, state) = (tmp.join("prefix"), tmp.join("game"), tmp.join("state"));
    std::fs::create_dir_all(prefix.join("drive_c/users/crossover"))?;
    std::fs::create_dir_all(&game)?;
    let roots = Roots::for_prefix(&prefix, 620, &game, conn.steam_id().steam64());
    let remote = SteamRemote {
        conn: conn.clone(),
        http: http.clone(),
        appid: 620,
    };
    let rep = sync_down(&remote, &roots, &state, 620).await?;
    println!("Portal 2 pull: {rep:?}");
    for f in walk(&roots.api) {
        println!(
            "   {} ({} bytes)",
            f.display(),
            std::fs::metadata(&f)?.len()
        );
    }
    let again = sync_down(&remote, &roots, &state, 620).await?;
    println!("second pull (should be empty): {again:?}");

    // 2. upload / read back / delete on Spacewar
    let name = "steamac_test/hello.txt";
    let body = format!("steamac cloud test {}", std::process::id()).into_bytes();
    steam::cloud::upload(
        &conn,
        &http,
        480,
        &[(name.to_string(), body.clone(), 1_700_000_000)],
        &[],
    )
    .await?;
    println!("uploaded {name}");
    let cl = steam::cloud::changelist(&conn, 480, 0).await?;
    let there = cl.files.iter().any(|f| f.name == name && !f.deleted);
    println!("listed in changelist: {there}");
    let got = steam::cloud::download(&conn, &http, 480, name).await?;
    println!("read back equals what we sent: {}", got == body);
    steam::cloud::upload(&conn, &http, 480, &[], &[name.to_string()]).await?;
    let cl = steam::cloud::changelist(&conn, 480, 0).await?;
    println!(
        "after delete, still listed as live: {}",
        cl.files.iter().any(|f| f.name == name && !f.deleted)
    );
    let _ = std::fs::remove_dir_all(&tmp);
    let _ = remote.changelist(0).await?;
    Ok(())
}

fn walk(d: &std::path::Path) -> Vec<std::path::PathBuf> {
    let mut out = vec![];
    if let Ok(rd) = std::fs::read_dir(d) {
        for e in rd.flatten() {
            let p = e.path();
            if p.is_dir() {
                out.extend(walk(&p));
            } else {
                out.push(p);
            }
        }
    }
    out
}
