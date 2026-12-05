# Steam client for macOS (Rust + GPUI)

Full plan: docs/PLAN.md. Work one phase at a time; tick tasks off in PLAN.md.

## Layout
- crates/app     GPUI UI only. No networking or file I/O. Talks to crates/engine only.
- crates/engine  Runs on its own tokio thread. UI sends Commands, gets Events. Glues the others together.
- crates/steam   Login, PICS, licenses, service calls (steam-vent).
- crates/depot   Manifests, chunks, download queue, install state.
- crates/runner  Runner trait, detection, prefixes, launching, Steamworks bridge setup.
- crates/bridge  Windows DLL (Rust, no_std): our steamclient.dll. NOT in the Mac workspace; build with tools/build-bridge.sh.
- crates/probe   Windows exe (Rust): test 'game' that drives the bridge; run by tools/test-steamworks.sh. NOT in the Mac workspace.
- crates/helper  Windows exe (Rust, no_std): stands in for steam.exe, publishes the registry keys games look for.

## Rules
- Library crates use thiserror; the app uses anyhow. No unwrap() outside tests.
- tokio runs on a background thread; UI talks to it via channels only.
- Never log or store the Steam password. Refresh token goes in Keychain (keyring).
- No DRM bypass and no Steam API emulators.
- Before finishing: cargo fmt, cargo clippy -- -D warnings, cargo test.
- When unsure how Steam does something, check DepotDownloader/SteamKit2 source first.

## Windows-side crates
- Targets: i686-pc-windows-msvc, x86_64-pc-windows-msvc with rust-lld (no MSVC/MinGW). No C runtime: no u64 divide on 32-bit, no std.
- Debug a game under CrossOver: CX_DEBUGMSG=+loaddll,+module CX_LOG=<file> (WINEDEBUG is ignored). The bridge logs to <prefix>/drive_c/steamac_bridge.log; STEAMAC_TRACE=1 logs every call.

## Commands
- Run: cargo run -p app
- Test: cargo test --workspace
- Steamworks end-to-end (needs saved login, touches one Spacewar achievement and relocks it): tools/test-steamworks.sh
- Dev: debug builds keep the token in a 0600 file by default so Keychain does not prompt on every rebuild; STEAMAC_KEYCHAIN=1 uses the Keychain (file only as fallback). Release builds use only the Keychain.
