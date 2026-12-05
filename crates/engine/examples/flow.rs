//! Headless test of the engine: sign in with the saved login, install an app, play it, stop it.
//!   STEAMAC_NO_KEYCHAIN=1 cargo run -p engine --example flow -- 480
use engine::{Command, Event, InstallState, RunState, Session};
use std::time::Duration;

fn main() {
    let appid: u32 = std::env::args()
        .nth(1)
        .and_then(|a| a.parse().ok())
        .unwrap_or(480);
    let (eng, rx) = engine::start();
    let wait =
        |rx: &async_channel::Receiver<Event>, secs: u64, mut f: Box<dyn FnMut(&Event) -> bool>| {
            let end = std::time::Instant::now() + Duration::from_secs(secs);
            while std::time::Instant::now() < end {
                std::thread::sleep(Duration::from_millis(100));
                while let Ok(e) = rx.try_recv() {
                    if !matches!(e, Event::Art { .. } | Event::Library(_)) {
                        println!("{e:?}");
                    }
                    if f(&e) {
                        return true;
                    }
                }
            }
            false
        };
    assert!(
        wait(
            &rx,
            30,
            Box::new(|e| matches!(e, Event::Session(Session::SignedIn { .. })))
        ),
        "not signed in"
    );
    eng.send(Command::Install(appid));
    let ok = wait(
        &rx,
        300,
        Box::new(|e| {
            matches!(
                e,
                Event::Install {
                    state: InstallState::Installed { .. } | InstallState::Failed(_),
                    ..
                }
            )
        }),
    );
    assert!(ok, "install did not finish");
    eng.send(Command::Play(appid));
    assert!(
        wait(
            &rx,
            90,
            Box::new(|e| matches!(
                e,
                Event::Run {
                    state: RunState::Running,
                    ..
                }
            ))
        ),
        "never ran"
    );
    let hold: u64 = std::env::var("FLOW_HOLD")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(8);
    std::thread::sleep(Duration::from_secs(hold));
    eng.send(Command::Stop(appid));
    wait(
        &rx,
        20,
        Box::new(|e| {
            matches!(
                e,
                Event::Run {
                    state: RunState::Stopped,
                    ..
                }
            )
        }),
    );
}
