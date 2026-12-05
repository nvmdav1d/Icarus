# **Icarus**

A standalone Steam client for macOS, written in Rust with [GPUI](https://www.gpui.rs). It logs into Steam, shows your library, downloads and updates your games, and launches them: Windows builds through a Wine runner you already have, and native Mac builds directly.

***Icarus*** is being devoloped to be a full replacment of steams heavy launcher which uses more than 1gb of idle ram and takes 5+ seconds to open. Valves steam launcher uses the CEF (Chromium Embeded Framework) which packs a whole chromium bundle making steam take up gigabytes of storage. Icaruses binary takes up less than 80mb and uses around 300 ish mb of ram. *(Peformance will be refinded further in)*. I am hoping this project could replace lots of peoples steam client espically with lower specs or mac users.

There is no Windows Steam client involved. For Windows games that need Steamworks, steamac ships its own Steamworks bridge (a small Rust `steamclient.dll` plus a stand-in `steam.exe`) that runs inside the game's Wine prefix. There is no DRM bypass and no Steam API emulator: you sign in with your own account and only your own licenses are used.

Status: early, under active development. See `docs/PLAN.md` for the roadmap.

## Features

- Library grid with cover art, search, sorting, filters (installed, unplayed), favorites, hidden games, local collections, and grid / list / compact views
- Downloads: install, update (changed chunks only), verify, uninstall; queue with progress, pause and cancel; resumes after quit
- Steam Cloud save sync before launch and after exit (never deletes remote files)
- Achievements through the Steamworks bridge
- Friends and profile
- Themes (follows the macOS appearance, plus a set of fixed light and dark themes)
- Add your own `.exe` or `.app` from disk
- Wine tools per game prefix: winetricks runtimes, winecfg, run an extra program, kill all processes, move the prefix to the Trash
- Per-game settings (runner, graphics backend, environment variables, arguments, Windows or native Mac build)
- Optional SteamGridDB artwork and Steam Web API data (news, avatars)

## Requirements

- macOS on Apple Silicon (the plan targets macOS 14+)
- Rust stable
- A Wine runner for Windows games: CrossOver or a Wine build of your own. steamac detects what is installed and never bundles Wine.

## Build and run

```sh
cargo run -p app
```

Environment knobs:

| Variable | Effect |
| --- | --- |
| `STEAMAC_NO_KEYCHAIN=1` | Debug builds keep the refresh token in a file instead of the Keychain, so rebuilds do not prompt for access. Development only. |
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

## Where data lives

- `~/Library/Application Support/steamac`: settings, prefixes, the built bridge, per-launch game logs
- `~/Library/Caches/steamac`: cached library data and artwork
- macOS Keychain: the Steam refresh token and any optional API keys (SteamGridDB, Steam Web API)

## Privacy

- Your Steam password is never stored or logged. It is used for the login exchange only.
- The refresh token is kept in the Keychain (unless you set the development knob above).
- Optional API keys are kept in the Keychain.
- steamac talks to Steam's servers and CDN, plus SteamGridDB and the Steam Web API only if you add keys.

## Keyboard shortcuts

App-wide (menu bar):

| Shortcut | Action |
| --- | --- |
| Cmd-1 / Cmd-2 | Library / Downloads |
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

- Native Mac games that need Steamworks may not start: the bridge covers Windows games under Wine.
- No Steam overlay.
- No voice or chat.
- Windows games with kernel-level anti-cheat will not run under Wine.
- Compatibility of any Windows game depends on the Wine runner you pick.
- Early software: expect rough edges.
-- Steam family games dont show up yet 
