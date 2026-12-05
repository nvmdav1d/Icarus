//! Live test: cargo run -p runner --example run -- list
//!   ... run <runner-id> <prefix-dir> <exe> [args...]      (waits for exit)
//!   ... stop <runner-id> <prefix-dir> <seconds> <exe> [args...]  (stops it after N seconds)
use runner::detect::detect_all;
use runner::{Graphics, LaunchRequest};
use std::path::PathBuf;
use std::time::{Duration, Instant};

fn main() -> anyhow::Result<()> {
    let mut a: Vec<String> = std::env::args().skip(1).collect();
    let runners = detect_all();
    if a.first().map(String::as_str) == Some("list") || a.is_empty() {
        for r in &runners {
            println!(
                "{:10} {:24} {}",
                r.id(),
                r.name(),
                r.wine_binary().display()
            );
        }
        return Ok(());
    }
    let mode = a.remove(0);
    let id = a.remove(0);
    let prefix = PathBuf::from(a.remove(0));
    let stop_after: Option<u64> = (mode == "stop").then(|| a.remove(0).parse()).transpose()?;
    let exe = PathBuf::from(a.remove(0));
    let r = runners
        .iter()
        .find(|r| r.id() == id)
        .ok_or_else(|| anyhow::anyhow!("no runner {id}"))?;

    let t = Instant::now();
    r.create_prefix(&prefix)?;
    println!("prefix ready in {:.1}s", t.elapsed().as_secs_f32());
    let log = prefix.with_extension("log");
    let req = LaunchRequest {
        prefix: prefix.clone(),
        exe: exe.clone(),
        args: a,
        cwd: std::env::var_os("GAME_DIR")
            .map(PathBuf::from)
            .unwrap_or_else(|| prefix.clone()),
        env: Default::default(),
        graphics: Graphics::Auto,
        log: log.clone(),
        steam: std::env::var("TEST_STEAMID")
            .ok()
            .map(|id| runner::SteamSession {
                steamid: id.parse().unwrap_or(0),
                persona: "Tester".into(),
                appid: std::env::var("TEST_APPID")
                    .ok()
                    .and_then(|a| a.parse().ok())
                    .unwrap_or(480),
                language: "english".into(),
                link_port: 0,
                link_token: 0,
            }),
    };
    let mut game = r.launch(&req)?;
    println!("running, pid {}", game.pid());
    match stop_after {
        Some(s) => {
            std::thread::sleep(Duration::from_secs(s));
            println!("running after {s}s: {}", game.is_running());
            game.stop()?;
            println!("running after stop: {}", game.is_running());
        }
        None => println!("exit: {}", game.wait()?),
    }
    println!("--- log ---\n{}", std::fs::read_to_string(&log)?);
    Ok(())
}
