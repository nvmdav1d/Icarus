//! Phase 1 test: log in (saved token or password) and print owned games.
//! Run: cargo run -p steam --example owned [-- logout]
use std::io::Write;
use steam::{clear_token, load_token, save_token};
use steam_vent::auth::{
    AuthConfirmationHandler, ConsoleAuthConfirmationHandler, DeviceConfirmationHandler,
    FileGuardDataStore,
};
use steam_vent::{Connection, ConnectionTrait, ServerList};
use steam_vent_proto::steammessages_player_steamclient::CPlayer_GetOwnedGames_Request;

fn prompt(label: &str) -> anyhow::Result<String> {
    print!("{label}: ");
    std::io::stdout().flush()?;
    let mut s = String::new();
    std::io::stdin().read_line(&mut s)?;
    Ok(s.trim().to_owned())
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    tracing_subscriber::fmt::init();
    if std::env::args().nth(1).as_deref() == Some("logout") {
        clear_token()?;
        println!("logged out");
        return Ok(());
    }
    let servers = ServerList::discover().await?;

    let stored = load_token().unwrap_or_else(|e| {
        eprintln!("keychain read failed ({e}); using password login");
        None
    });
    let saved = match stored {
        Some((account, token)) => match Connection::access(&servers, &account, &token).await {
            Ok(c) => {
                println!("auto-login as {account}");
                Some(c)
            }
            Err(e) => {
                eprintln!("saved token failed ({e}); falling back to password");
                None
            }
        },
        None => None,
    };

    let conn = match saved {
        Some(c) => c,
        None => {
            let account = prompt("Steam username")?;
            print!("Password for {account}: ");
            std::io::stdout().flush()?;
            let password = rpassword::read_password()?;
            let c = Connection::login(
                &servers,
                &account,
                &password,
                FileGuardDataStore::user_cache(),
                ConsoleAuthConfirmationHandler::default().or(DeviceConfirmationHandler),
            )
            .await?;
            // After password login this is the long-lived refresh token.
            if let Some(t) = c.access_token() {
                match save_token(&account, t) {
                    Ok(()) => println!("token saved to Keychain"),
                    Err(e) => {
                        eprintln!("could not save token ({e}); you will log in again next time")
                    }
                }
            }
            c
        }
    };

    let req = CPlayer_GetOwnedGames_Request {
        steamid: Some(conn.steam_id().into()),
        include_appinfo: Some(true),
        include_played_free_games: Some(true),
        ..Default::default()
    };
    let games = conn.service_method(req).await?;
    println!(
        "{} owns {} games",
        conn.steam_id().steam3(),
        games.game_count()
    );
    Ok(())
}
