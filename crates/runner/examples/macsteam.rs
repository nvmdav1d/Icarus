//! Launch a native Mac "game" through runner::native with Steamworks on, the way the engine does,
//! wait for it and print its log. Used by tools/test-steamworks-mac.sh with crates/probe-mac.
//!   cargo run -p runner --example macsteam -- <game dir> <exe in dir> [args]
//! Session from STEAMAC_STEAMID / STEAMAC_PERSONA (test values otherwise); app 480.
use runner::native::{launch, NativeRequest};
use runner::SteamSession;

fn main() -> anyhow::Result<()> {
    let a: Vec<String> = std::env::args().skip(1).collect();
    let (Some(dir), Some(exe)) = (a.first(), a.get(1)) else {
        anyhow::bail!("usage: macsteam <game dir> <exe> [args]");
    };
    let steam = SteamSession {
        steamid: std::env::var("STEAMAC_STEAMID")
            .ok()
            .and_then(|s| s.parse().ok())
            .unwrap_or(76561197960287930),
        persona: std::env::var("STEAMAC_PERSONA").unwrap_or_else(|_| "Probe".into()),
        appid: 480,
        language: "english".into(),
        link_port: 0,
        link_token: 0,
    };
    let req = NativeRequest {
        appid: 480,
        dir: dir.into(),
        exe: exe.clone(),
        args: a[2..].join(" "),
        steam: Some(steam),
        ..Default::default()
    };
    let mut game = launch(&req)?;
    let status = game.wait()?;
    // Ends steamac-ipcd, as the engine's watch loop does.
    let _ = game.is_running();
    print!("{}", std::fs::read_to_string(&game.log)?);
    println!("exit: {status}");
    Ok(())
}
