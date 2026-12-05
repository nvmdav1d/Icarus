# Rust Steam Client for Mac — Build Plan

Dec 4, 2026 · @David

## Overview

We are building an open-source, native macOS Steam client in Rust with a GPUI interface. It logs into Steam, shows the library, downloads the Windows builds of owned games, and launches them through a Wine-based runner the user picks (CrossOver, Apple's Game Porting Toolkit, NotProton or plain Wine). Target: Apple Silicon, macOS 14+.

**In scope**

- Steam login (password + Steam Guard, QR code), token kept in Keychain
- Library grid with cover art, search, sort, collections
- Downloading, updating, verifying and uninstalling Windows depots
- Runner detection, one Wine prefix per game, per-game settings, launch
- Running the Windows Steam client in a shared prefix for games that need Steamworks
- Already native mac games

**Not in scope (for now)**

- Store purchases, trading, community, chat, workshop
- Replacing the Steam client for DRM checks (no Steam API emulators)
- Writing our own Wine/translation layer

## Tech stack

Rust stable, a Cargo workspace, and GPUI for the UI. Check crate versions and APIs before coding; several of these move fast.

| Area | Crate / tool | Notes |
| --- | --- | --- |
| UI | `gpui` (Zed) | GPU-accelerated, Metal on macOS. Needs full Xcode, not just Command Line Tools |
| UI widgets | `gpui-component` | Optional ready-made inputs, lists, buttons |
| Steam protocol | `steam-vent` | Login, PICS app info, licenses, service methods |
| Async runtime | `tokio` | Runs on its own thread; GPUI has its own executor |
| HTTP / CDN | `reqwest` | Depot manifests and chunks, artwork, Web API |
| Steam VDF/KeyValues | `keyvalues-parser` | Reading app info and local Steam files |
| Crypto | `aes`, `cbc`, `ecb`, `sha1` | Chunk decryption and verification |
| Compression | `lzma-rs`, `zip`, `zstd` | Chunk formats Steam uses |
| Protobuf | `prost` | Depot manifests are protobuf |
| Secrets | `keyring` | Steam refresh token in macOS Keychain |
| Config / cache | `serde`, `toml`, `rusqlite` | Settings, library cache, install state |
| Logging | `tracing`, `tracing-subscriber` | Logs to `~/Library/Logs/<app>` |
| Errors | `anyhow`, `thiserror` | `thiserror` in libraries, `anyhow` in the app |

**Reference code to read (not to copy):** DepotDownloader and SteamKit2 (C#) for the download flow; Zed's repo for GPUI patterns.

## Architecture

&#91;embedded content: architecture · 4 crates, 3 outside systems\]

The UI never touches the network or disk directly; `depot` asks `steam` for depot keys and CDN tokens, and only `runner` knows about Wine.

```text
steam-mac/
├── Cargo.toml          # workspace
├── CLAUDE.md
├── docs/PLAN.md        # this doc
└── crates/
    ├── app/            # GPUI: views and state only
    ├── engine/         # tokio thread; commands in, events out; ties the crates together
    ├── steam/          # client, auth, pics, licenses
    ├── depot/          # manifest, chunk, queue, install_state
    └── runner/         # trait, crossover, gptk, notproton, custom, prefix
```

App data lives in `~/Library/Application Support/<app>/` (settings, SQLite cache, prefixes) and games install to a user-chosen library folder.

## Roadmap

Six phases, each ending in something you can run. Do them in order; the first playable game lands at the end of Phase 4. Times assume part-time work with Claude Code.

### Phase 0 — Setup (1 day)

- [x] Confirm Rust stable, full Xcode and the Metal toolchain (`xcrun --find metal`)
- [x] Create the workspace with the four crates (see Architecture)
- [x] GPUI hello-world window with a sidebar and empty grid
- [x] `tracing` logging, `clippy` and `rustfmt` in CI or a pre-commit script

**Done when:** `cargo run -p app` opens a window.

### Phase 1 — Login and library (about 1 week)

- [x] Connect to a Steam CM server with `steam-vent`
- [x] Password + Steam Guard (email code, mobile code, mobile confirm) login screen
- [ ] QR-code login as a second option
- [x] Store the refresh token in Keychain; auto-login on launch; logout
- [x] Fetch owned app IDs (licenses → packages → apps) and app names via PICS
- [x] Library grid with cover art (`library_600x900` from Steam's CDN), disk cache
- [x] Search box and sort (name, recently played)

**Done when:** you log in once, restart the app, and see your whole library without logging in again.

### Phase 2 — Downloader (2–3 weeks, hardest)

- [x] Read app info: Windows depots, sizes, branches, launch configs
- [x] Get depot decryption keys and manifest request codes
- [x] Download and parse manifests (protobuf), list files and chunks
- [x] Download chunks in parallel (8–16 at once), decrypt, decompress, verify SHA-1
- [x] Write files into the install folder; resume after quit or crash
- [x] Download queue with progress, speed, pause, cancel
- [x] Updates: diff old vs new manifest, fetch only changed chunks
- [x] Verify files and uninstall

**Done when:** a small free game (e.g. a free-to-play title) installs, survives a mid-download quit, and verifies clean.

### Phase 3 — Runners (about 1 week)

- [x] `Runner` trait and detection of CrossOver, GPTK, NotProton, custom Wine
- [x] Create one prefix per game; install base dependencies when needed
- [x] Launch from the app info launch config (exe, args, working dir)
- [x] Per-game settings: runner, graphics backend, env vars, args
- [x] Capture game and Wine logs per launch; show "Running" and a Stop button

**Done when:** a DRM-free Windows game launches from the library with one click.

### Phase 4 — Games that need Steam (replaced: own Steamworks bridge, no Windows Steam client)

- [x] ~~Shared Steam prefix with the Windows Steam client~~ → our own Rust `steamclient.dll` bridge + `steam.exe` helper (crates/bridge, crates/helper)
- [x] Games get Steamworks through the bridge on every launch (init, SteamID, callbacks verified on a 32-bit and a 64-bit game)
- [x] Not needed: no Windows Steam client
- [x] Not needed: every launch gets our own Steamworks bridge (no "through Steam" mode)

**Done when:** a Steamworks game you own launches and its achievements unlock.

### Phase 5 — Polish

- [x] Steam Cloud save sync before launch and after exit (API files and Auto-Cloud rules; never deletes remote files)
- [x] Settings screen with toggles; SteamGridDB art and Steam Web API (news, avatar), keys in Keychain
- [x] Collections (local), favorites, hidden, filters, installed/unplayed only, grid/list/compact views, right-click menus
- [x] Game detail page: about text, screenshots, DLC, achievements, update detection
- [x] Native Mac builds: per-game Build setting (Windows/Mac), separate '<name> (Mac)' folder, native launch (runner::native); Steamworks games may not start natively
- [ ] Controller navigation in the UI (moved to Backlog)
- [x] Playtime tracking, settings screen
- [x] Themes (system plus fixed light/dark), friends and profile pages, add a game from disk (.exe/.app), Wine tools per prefix (winetricks, winecfg, run program, kill, trash), macOS menu bar and keyboard shortcuts
- [ ] First-run setup wizard (moved to Backlog)
- [ ] Signed, notarized `.app` and a Homebrew cask (moved to Backlog)

### Backlog

- [ ] Mac Steamworks bridge for native Mac games (see docs/MAC-STEAMWORKS.md when it appears)
- [ ] QR-code login
- [ ] Controller navigation
- [ ] First-run setup wizard
- [ ] Signed, notarized `.app` and a Homebrew cask
- [ ] Chat
- [ ] Overlay

## Runners

Every runner is a Wine build with a different graphics path, so one trait covers them all. The app never bundles Wine; it detects what the user already has.

```rust
pub trait Runner {
    fn id(&self) -> &str;                 // "crossover", "gptk", "notproton", "wine"
    fn name(&self) -> &str;
    fn detect() -> Option<Self> where Self: Sized;
    fn wine_binary(&self) -> PathBuf;
    fn create_prefix(&self, prefix: &Path) -> Result<()>;
    fn launch(&self, prefix: &Path, exe: &Path, args: &[String],
              cwd: &Path, env: &HashMap<String, String>) -> Result<Child>;
}
```

| Runner | Where to look | Graphics | Notes |
| --- | --- | --- | --- |
| CrossOver | `/Applications/CrossOver.app` | D3DMetal, DXMT, DXVK | Paid, best compatibility. Has its own "bottles"; we can use plain `WINEPREFIX` folders with its Wine instead |
| Game Porting Toolkit | Homebrew prefix or a user-chosen folder | D3DMetal | Apple's toolkit; best for DX11/DX12 games |
| NotProton | `/Applications/NotProton.app` | Unknown | Check how it ships Wine before writing support; fall back to the Custom runner |
| Custom Wine | User picks a `wine64` / `wine` path | Whatever the build has | Covers Wine-staging, Kegworks builds and anything else |

**Prefixes.** One per game at `~/Library/Application Support/<app>/prefixes/<appid>`, plus one shared `steam` prefix for Phase 4. Create with `wineboot --init`. Set `WINEPREFIX`, `WINEDEBUG=-all` by default, and `WINEESYNC`/`WINEMSYNC` where the runner supports them.

**Launching.** Take the Windows launch config from app info (`executable`, `arguments`, `workingdir`), pick the first entry whose `oslist` includes Windows, run it with the game folder as the working directory, and pipe stdout/stderr into a per-launch log file.

**Per-game settings:** runner, graphics backend, extra env vars, extra args, launch directly vs through Steam, Retina mode on/off.

## Steam protocol and downloads

A download is a chain of eight steps. Copy the flow from DepotDownloader's source and check each step against it; exact endpoints and formats change, so treat the details below as a map, not a spec.

1. **Log in** to a CM server (`steam-vent`) and keep the refresh token.
2. **Licenses → packages → apps:** the account's licenses list package IDs; PICS product info for those packages lists app IDs.
3. **App info (PICS):** for one app, read its `depots` (filter `oslist` = windows), the public branch's manifest IDs, sizes, and the `config.launch` entries.
4. **Depot key:** ask for each depot's decryption key (the `GetDepotDecryptionKey` call). Cache it.
5. **CDN servers:** get content servers from the content server directory service, plus any CDN auth tokens they need.
6. **Manifest:** get a manifest request code, download the manifest, decompress, parse the protobuf, and decrypt file names with the depot key.
7. **Chunks:** for every chunk not already on disk, download, AES-decrypt with the depot key, decompress (LZMA, zip or zstd depending on the header), and check the SHA-1 against the manifest.
8. **Assemble:** write each chunk at its file offset, preallocate files, keep a state file of finished chunks so a restart resumes.

**Updates** compare the old and new manifests: unchanged chunks are copied locally, only new ones are downloaded, and removed files are deleted.

**Rules for the downloader:** never hold a whole file in memory; cap parallel connections (8–16); retry with backoff and switch CDN server on errors; write to a temp file then rename; respect Steam's rate limits.

## Risks and open questions

| Risk | Impact | Mitigation |
| --- | --- | --- |
| Unofficial Steam client | Valve could change the protocol or object to it | Use only your own account's licenses, official login, no DRM bypass; keep protocol code in one crate |
| Downloader complexity | Phase 2 could take much longer | Port DepotDownloader step by step; test on small free games first |
| Game compatibility | Many games won't run, whatever the client does | Per-game runner choice; link to compatibility reports; it's the runner's job |
| GPUI is young, few docs | Slow UI work | Read Zed's source and `gpui-component` examples; keep UI simple early |
| Async mismatch | GPUI executor vs tokio | Run tokio on a background thread; talk to the UI through channels |
| Account safety | Bad login handling could lock the account | Never store the password; respect Steam Guard; back off on login errors |
| GameHub for Mac already exists | Less reason to use ours | Be open source, fast, and runner-agnostic |

**Open questions**

- How does NotProton ship Wine, and can we call it directly?
- Does `steam-vent` cover every service call the downloader needs, or do we add raw protobuf calls?
- Which Wine prefix layout works best with CrossOver: our own folders, or its bottles?
- License: GPL-3.0 or MIT/Apache-2.0?

## Using this with Claude Code

Export this doc as Markdown into the repo as `docs/PLAN.md`, add the `CLAUDE.md` below at the repo root, then give Claude Code one phase at a time.

**CLAUDE.md**

```markdown
# Steam client for macOS (Rust + GPUI)

Full plan: docs/PLAN.md. Work one phase at a time; tick tasks off in PLAN.md.

## Layout
- crates/app     GPUI UI only. No networking or file I/O directly.
- crates/steam   Login, PICS, licenses, service calls (steam-vent).
- crates/depot   Manifests, chunks, download queue, install state.
- crates/runner  Runner trait, detection, prefixes, launching.

## Rules
- Library crates use thiserror; the app uses anyhow. No unwrap() outside tests.
- tokio runs on a background thread; UI talks to it via channels only.
- Never log or store the Steam password. Refresh token goes in Keychain (keyring).
- No DRM bypass and no Steam API emulators.
- Before finishing: cargo fmt, cargo clippy -- -D warnings, cargo test.
- When unsure how Steam does something, check DepotDownloader/SteamKit2 source first.

## Commands
- Run: cargo run -p app
- Test: cargo test --workspace
```

**Prompts, one per session**

1. *Phase 0:* "Read docs/PLAN.md and CLAUDE.md. Do Phase 0: check my toolchain, create the workspace and a GPUI window with a sidebar and empty grid."
2. *Phase 1:* "Do Phase 1. Start with a CLI test binary that logs in and prints my owned games, then build the GPUI login screen and library grid."
3. *Phase 2:* "Do Phase 2 in small steps: manifest parsing with tests first, then chunk download/decrypt/verify, then the queue. Test with a small free game."
4. *Phase 3:* "Do Phase 3. Detect my installed runners, create a prefix, and launch an installed game."
5. *Phase 4 and 5:* one prompt per checklist item.

**Tips:** use plan mode before each phase; commit after each working step; ask for a short test binary before UI for anything network-related.
