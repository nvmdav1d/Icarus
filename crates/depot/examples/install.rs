//! Live test. Needs a saved login (run `cargo run -p steam --example owned` first).
//!   cargo run -p depot --example install -- <appid> <dir> [install|verify|repair|uninstall]
//! Ctrl+C pauses; run again to resume.
use depot::cdn::Cdn;
use depot::install::{
    install, installed_depots, load_installed, repair, uninstall, verify, Job, Progress,
};
use depot::manifest;
use std::path::PathBuf;
use std::sync::atomic::Ordering::Relaxed;
use std::sync::Arc;
use steam::content::{app_info, cdn_servers, depot_key, manifest_request_code};
use steam::steam_vent::{Connection, ServerList};

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    tracing_subscriber::fmt::init();
    let mut a = std::env::args().skip(1);
    let appid: u32 = a
        .next()
        .ok_or_else(|| anyhow::anyhow!("usage: <appid> <dir> [mode]"))?
        .parse()?;
    let dir = PathBuf::from(a.next().ok_or_else(|| anyhow::anyhow!("need <dir>"))?);
    let mode = a.next().unwrap_or_else(|| "install".into());

    if mode == "verify" || mode == "uninstall" {
        let ms = installed_depots(&dir);
        anyhow::ensure!(!ms.is_empty(), "nothing installed in {}", dir.display());
        for m in ms {
            if mode == "uninstall" {
                uninstall(&dir, &m)?;
                println!("depot {} removed", m.depot_id);
            } else {
                let bad = verify(&dir, &m, &Progress::default())?;
                println!(
                    "depot {}: {} files, {} bad {:?}",
                    m.depot_id,
                    m.files.len(),
                    bad.len(),
                    bad
                );
            }
        }
        return Ok(());
    }

    let (account, token) = steam::load_token()?
        .ok_or_else(|| anyhow::anyhow!("no saved login; run the `owned` example"))?;
    let servers = ServerList::discover().await?;
    let conn = Connection::access(&servers, &account, &token).await?;

    let info = app_info(&conn, appid).await?;
    println!(
        "{} (app {}), build {}",
        info.name, info.appid, info.build_id
    );
    for l in &info.launch {
        println!(
            "  launch: {} {} (cwd {:?})",
            l.executable, l.arguments, l.workingdir
        );
    }
    anyhow::ensure!(!info.depots.is_empty(), "no Windows depots found");

    let cdn = Arc::new(Cdn::new(cdn_servers(&conn).await?)?);
    let progress = Arc::new(Progress::default());
    {
        let p = progress.clone();
        tokio::spawn(async move {
            let _ = tokio::signal::ctrl_c().await;
            println!("\npausing...");
            p.cancel.store(true, Relaxed);
        });
    }

    for d in &info.depots {
        let old = load_installed(&dir, d.id);
        if mode == "install" && old.as_ref().is_some_and(|o| o.manifest_id == d.manifest_id) {
            println!("depot {} up to date", d.id);
            continue;
        }
        let key = depot_key(&conn, appid, d.id).await?;
        let key = depot::crypto::depot_key(&key)?;
        let code = manifest_request_code(&conn, appid, d.id, d.manifest_id).await?;
        let raw = cdn.manifest(d.id, d.manifest_id, code).await?;
        let m = match manifest::parse(&raw, Some(&key)) {
            Ok(m) => Arc::new(m),
            Err(e) => {
                let f = std::env::temp_dir().join(format!("steamac-manifest-{}.bin", d.id));
                std::fs::write(&f, &raw)?;
                let head: Vec<String> = raw.iter().take(48).map(|b| format!("{b:02x}")).collect();
                anyhow::bail!(
                    "{e}; {} bytes, saved to {}; head: {}",
                    raw.len(),
                    f.display(),
                    head.join(" ")
                );
            }
        };
        let total: u64 = m.files.iter().map(|f| f.size).sum();
        println!(
            "depot {}: {} files, {:.1} MB",
            d.id,
            m.files.len(),
            total as f64 / 1e6
        );

        progress.total.store(total, Relaxed);
        progress.done.store(0, Relaxed);
        let job = Job {
            source: cdn.clone(),
            manifest: m,
            old: old.map(Arc::new),
            key,
            dir: dir.clone(),
            concurrency: 12,
            progress: progress.clone(),
        };
        let p = progress.clone();
        let ticker = tokio::spawn(async move {
            loop {
                tokio::time::sleep(std::time::Duration::from_secs(1)).await;
                println!(
                    "  {:.1} / {:.1} MB",
                    p.done.load(Relaxed) as f64 / 1e6,
                    p.total.load(Relaxed) as f64 / 1e6
                );
            }
        });
        let res = if mode == "repair" {
            repair(job)
                .await
                .map(|b| println!("repaired {} files", b.len()))
        } else {
            install(job).await
        };
        ticker.abort();
        res?;
        println!("depot {} done", d.id);
    }
    Ok(())
}
