# **Icarus**

A standalone Steam client for macOS, written in Rust with [GPUI](https://www.gpui.rs). It logs into Steam, shows your library, downloads and updates your games, and launches them: Windows builds through a Wine runner you already have, and native Mac builds directly.

***Icarus*** is being developed to be a full replacement for Steam's heavy launcher, which uses more than 1 GB of idle RAM and takes 5+ seconds to open. Valve's launcher is built on CEF (the Chromium Embedded Framework), which packs a whole Chromium bundle and makes Steam take up gigabytes of storage. Icarus is a native Rust app: the release binary is about 14 MB and it uses roughly 150 MB of RAM when idle with a full library (measured on Apple Silicon; these numbers will keep improving). I hope this project can replace Steam for lots of people, especially on lower-spec machines and Macs.

There is no Windows Steam client involved. For Windows games that need Steamworks, Icarus ships its own Steamworks bridge (a small Rust `steamclient.dll` plus a stand-in `steam.exe`) that runs inside the game's Wine prefix. Native Mac games get a matching bridge (a Rust `steamclient.dylib` and a small helper process) so they do not need Valve's Steam for Mac running. There is no DRM bypass and no Steam API emulator: you sign in with your own account and only your own licenses are used.

Status: early, under active development. See `docs/PLAN.md` for the roadmap.

## Features

- Home page with shelves (continue playing, favorites, unplayed, friends playing) and a library grid with cover art, search, sorting, filters (installed, unplayed, platform), favorites, hidden games, collections, and grid / list / compact views
- Steam Family Sharing: games shared with you appear in the library under **Family Shared**
- Command palette (Cmd-K): jump to any game, page or action
- Downloads: install, update (changed chunks only), verify, uninstall; queue with progress, pause and cancel; resumes after quit
- Steam Cloud save sync before launch and after exit, plus a **Sync Cloud Saves** button on each game's page (never deletes remote files; works for Windows and native Mac builds)
- Stats and achievements through the Steamworks bridge (Windows games; Mac games are in progress)
- Friends and profile
- Themes: follows the macOS appearance, plus built-in light and dark themes and a theme editor (create, import and export your own, with live preview)
- Metal HUD toggle (FPS and GPU use over a game), globally or per game
- Add your own `.exe` or `.app` from disk
- Wine tools per game prefix: winetricks runtimes, winecfg, run an extra program, kill all processes, move the prefix to the Trash
- Per-game settings (runner, graphics backend, environment variables, arguments, Windows or native Mac build)
- Optional SteamGridDB artwork: pick a game's cover and its page banner. Optional Steam Web API data (profile, avatar). Steam news shows official posts only

## Requirements

- macOS on Apple Silicon (the plan targets macOS 14+)
- Rust stable
- A Wine runner for Windows games: CrossOver or a Wine build of your own. Icarus detects what is installed and never bundles Wine.

## Build and run

```sh
cargo run -p app
```

Environment knobs:

| Variable | Effect |
| --- | --- |
| `STEAMAC_KEYCHAIN=1` | Debug builds keep the refresh token and API keys in a private file by default, so rebuilds do not prompt for Keychain access. Set this to use the Keychain in a debug build. Release builds always use the Keychain. |
| `STEAMAC_PERF=1` | Logs renders per second and list rebuild time. |

Tests and checks: `cargo test --workspace`, `cargo fmt`, `cargo clippy -- -D warnings`.

### Windows bridge

The bridge, helper and probe are Windows crates and are not part of the Mac workspace. They build from the Mac with pure Rust (no MSVC or MinGW):

```sh
rustup target add i686-pc-windows-msvc x86_64-pc-windows-msvc
tools/build-bridge.sh
```

This installs `steamclient.dll`, `steamclient64.dll` and `steam.exe` into `~/Library/Application Support/steamac/bridge`.

End-to-end check (32- and 64-bit; needs a saved login; unlocks one Spacewar achievement and relocks it):

```sh
tools/test-steamworks.sh
```

### Mac bridge

Native Mac games that call `SteamAPI_Init` find our `steamclient.dylib` through a helper process. Build and check it with:

```sh
tools/build-bridge-mac.sh
tools/test-steamworks-mac.sh   # needs Valve's Steam for Mac installed (not running) for its libsteam_api.dylib
```

## Crates

| Crate | Role |
| --- | --- |
| `crates/app` | GPUI user interface only. Talks to the engine through channels. |
| `crates/engine` | Runs on its own tokio thread. The UI sends commands and receives events; ties the other crates together (cloud saves, artwork, playtime). |
| `crates/steam` | Login, PICS, licenses, service calls (`steam-vent`). |
| `crates/depot` | Manifests, chunks, download queue, install state. |
| `crates/runner` | Runner detection, prefixes, launching, native launch, Wine tools, Steamworks bridge setup. |
| `crates/bridge` | Windows DLL (Rust, `no_std`): our `steamclient.dll`. Built with `tools/build-bridge.sh`. |
| `crates/helper` | Windows exe (Rust, `no_std`): stands in for `steam.exe` and publishes the registry keys games look for. |
| `crates/probe` | Windows exe: a test "game" that drives the bridge, used by `tools/test-steamworks.sh`. |
| `crates/bridge-mac` | Rust `cdylib` (`steamclient.dylib`) for native Mac games, built with `tools/build-bridge-mac.sh`. |
| `crates/ipcd` | Small helper process that answers the Mach service a Mac game uses to find Steam. |
| `crates/probe-mac` | Test "game" for the Mac bridge, used by `tools/test-steamworks-mac.sh`. |

## Where data lives

- `~/Library/Application Support/steamac`: settings, custom themes, prefixes, the built bridges, per-launch game logs
- `~/Library/Caches/steamac`: cached library data and artwork
- macOS Keychain: the Steam refresh token and any optional API keys (SteamGridDB, Steam Web API)

## Privacy

- Your Steam password is never stored or logged. It is used for the login exchange only.
- The refresh token is kept in the Keychain (unless you set the development knob above).
- Optional API keys are kept in the Keychain.
- Icarus talks to Steam's servers and CDN. It talks to SteamGridDB and the Steam Web API only if you add keys.

## Keyboard shortcuts

App-wide (menu bar):

| Shortcut | Action |
| --- | --- |
| Cmd-0 / Cmd-1 / Cmd-2 / Cmd-3 | Home / Library / Downloads / Friends |
| Cmd-K | Command palette |
| Cmd-, | Settings |
| Cmd-F | Focus search |
| Cmd-R | Refresh library |
| Cmd-O | Add a game from disk |
| Cmd-[ or Cmd-Left | Back |
| Cmd-W / Cmd-M / Cmd-H / Opt-Cmd-H / Cmd-Q | Close / Minimize / Hide / Hide others / Quit |
| Ctrl-Cmd-F | Toggle full screen |

In the library (when no menu is open):

| Key | Action |
| --- | --- |
| Arrow keys | Move the selection |
| Return | Open the selected game |
| Space | Play or install the selected game |
| Backspace / Delete | Uninstall the selected game (asks first; only if installed) |
| / | Focus search |
| G / L / C | Grid / list / compact view |
| Esc | Clear selection (or close a menu) |

On a game's page: Esc goes back, Return or Space plays or installs.

## Limitations

- Native Mac Steamworks support is new: starting up, your identity, stats and achievements are built, but stats and achievements have not yet been tested against a live account, and the Steam Cloud file API and some app queries are not done. Some games may not start.
- No Steam overlay.
- No voice or chat.
- Windows games with kernel-level anti-cheat will not run under Wine.
- Compatibility of any Windows game depends on the Wine runner you pick.
- Early software: expect rough edges. 
