# Steamworks for native Mac builds (design)

Status: Phase 0 spike passed (go) and Phase 1 (SteamAPI_Init + identity) built and verified on
2026-12-06 against Valve's real libsteam_api.dylib; see "Spike results" at the end. Design text
below is the original plan; where the results differ, the results win.
Goal: Mac builds that ship `libsteam_api.dylib` pass `SteamAPI_Init` and get the signed-in user,
stats, achievements and cloud files from our engine, the same way Windows games do through
`crates/bridge`. Same rules as the Windows bridge: no emulator, no DRM bypass, no Steamworks SDK
headers. We only answer the game's calls from the user's real, signed-in session.

Evidence tags used below:
- **VERIFIED** = checked on this Mac (command or disassembly given).
- **FROM X** = from a public source or spec I know; not re-checked here.
- **UNVERIFIED** = my expectation; must be tested before we rely on it.

## 0. What we have to look at on this machine

- No installed Mac game ships `libsteam_api.dylib` (searched `~/Library/Application Support`,
  `~/Games`, `/Applications`, `~/Downloads`, `~/Desktop`, `~/Documents`). **VERIFIED**
- Valve's Steam for Mac is installed (not running). Its bundle has:
  - `~/Library/Application Support/Steam/Steam.AppBundle/Steam/Contents/MacOS/steamclient.dylib`
    (universal x86_64 + arm64, 51 MB, Developer ID "Valve Corporation (MXGJJ98X76)", code
    directory flags 0x0 = no hardened runtime). **VERIFIED** (`file`, `codesign -dv`)
  - `.../MacOS/Frameworks/Steam Helper.app/Contents/MacOS/libsteam_api.dylib`: a real Steamworks
    `libsteam_api.dylib` (universal x86_64 + arm64, 387 KB, Valve-signed, 947 flat-API wrappers,
    interface strings `SteamClient023`, `SteamUser024`, `STEAMUSERSTATS_INTERFACE_VERSION013`,
    i.e. a recent SDK, around 1.6x). **VERIFIED** (`nm -gU`, `strings`). This is the sample all
    findings in section 1 come from.
  - `.../MacOS/ipcserver` (universal, Valve-signed) and
    `~/Library/Application Support/Steam/com.valvesoftware.steam.ipctool.plist`, a launchd job with
    `MachServices = { com.valvesoftware.steam.ipctool }`, `Program = .../MacOS/ipcserver`,
    `LimitLoadToSessionType = Background`. **VERIFIED** (file contents)
  - `~/Library/Application Support/Steam/registry.vdf` with `HKLM/Software/Valve/Steam/SteamPID`.
    **VERIFIED**. (Not read by libsteam_api, see 1.2.)
- `launchctl print gui/501/com.valvesoftware.steam.ipctool` and `user/501/...`: "Could not find
  service". So Steam loads that job only while it runs. **VERIFIED**
- Toolchain: rustc 1.99.1, installed targets `aarch64-apple-darwin` (host) and the two Windows
  targets. `x86_64-apple-darwin` is **not** installed yet. macOS 27.2.1 on arm64, SIP enabled.
  **VERIFIED**

Caveat: one libsteam_api sample. Older games ship older SDKs; their init path may differ (see 3.1).

## 1. How a Mac game finds Steam

### 1.1 Summary

```
game -> libsteam_api.dylib: SteamAPI_Init()
  1. bootstrap_look_up("com.valvesoftware.steam.ipctool")           (Mach service via launchd)
  2. mach_msg: "version?"  (body code 100001)  -> reply version, must be >= 0x68
  3. mach_msg: "GetSteamPath" (body code 0xe)  -> reply { pid, path[] }
  4. kill(pid, 0) must succeed (pid alive)                          = SteamAPI_IsSteamRunning
  5. path: cut after the last '/', append "steamclient.dylib"
  6. dlopen(that path); dlsym "CreateInterface", "Steam_ReleaseThreadLocalMemory", ...
  7. CreateInterface("SteamClient0xx") -> ISteamClient; then the same flow as on Windows
```

No files are read to find Steam: not `registry.vdf`, not `~/.steam`, not `steam.pid`, not
`/tmp/steam_chrome_shmem*` (that string is in steamclient.dylib, used by Steam itself for the web
helper, not by libsteam_api). **VERIFIED**: the libsteam_api strings contain none of `registry`,
`SteamPID`, `steam.pid`, `.steam`, `/tmp`; the only lookup is the Mach service.

### 1.2 Evidence (x86_64 slice, `otool -tV`; the arm64 slice has the same strings)

All addresses are in the x86_64 slice of the Steam Helper `libsteam_api.dylib`.

- `0x26a4` (connect): `bootstrap_look_up(bootstrap_port, "com.valvesoftware.steam.ipctool")`,
  allocates its own receive port (`mach_port_allocate`), then asks for the version (`0x4848`).
  Accepts the reply if `version > 0x67`; otherwise prints `ipcserver restart: expected: %d, got: %d`
  after sending launchd `StopJob` for the job and retrying (`launch_msg`, `0x4902..0x4932`).
  **VERIFIED**. So the check is a *minimum* version: answering a large number satisfies it.
- Version request (`0x4848`): 0x20-byte message, body u32 at +0x18 = `0x186a1` (100001), u32 at
  +0x1c = a connection field; 3000 ms timeout; reply is 0x28 bytes, version = u32 at +0x1c.
  **VERIFIED**
- Send/receive (`0x4976`, `0x4a0a`): `msgh_bits = 0x1413` (remote COPY_SEND, local MAKE_SEND of
  the client's own port), `msgh_id` = a per-connection sequence; then `mach_msg` receive on the
  client port with timeout, looping until the reply's `msgh_id` matches. If the caller's pid changed
  (fork), it reconnects (`pid %d != %d, re-initing before send`). **VERIFIED**
- GetSteamPath (`0x2736`): request 0x20 bytes with body code `0xe` at +0x18; 5000 ms timeout; reply
  0x228 bytes: u32 pid at +0x1c, NUL-terminated path at +0x20 (up to 0x208 bytes). **VERIFIED**
- `0x240a` (used by Init): connect fails -> `[S_API FAIL] SteamAPI_Init() failed; ipcserver init
  failed`; GetSteamPath fails or pid 0 -> `... ipcserver GetSteamPath failed`; `kill(pid,0) != 0`
  -> `... steam found, but process is dead`. Then `rindex(path,'/')` and the tail is replaced by
  the global string at `0xd000` -> `"steamclient.dylib"` (`__cstring` at `0x9fa4`). No `/` ->
  `steam path (%s) missing directory separator`. **VERIFIED**
- `SteamAPI_IsSteamRunning` (`0x3ca5`): same GetSteamPath message; true iff pid != 0, pid != a
  cached value (very likely the game's own pid; **UNVERIFIED** which), and `kill(pid,0) == 0`.
  **VERIFIED**
- Loader (`0x28d4`): if a "try local" flag is set, first `dlopen("steamclient.dylib")` (bare name,
  i.e. dyld search path / cwd) and, if that loads, **skips** IsSteamRunning. The client path
  `SteamInternal_SteamAPI_Init -> 0x2d1f` passes flag 0; only the game-server path
  (`SteamInternal_GameServer_Init_V2 -> 0x2bc1`) can set it. So a normal game cannot be satisfied
  by dropping `steamclient.dylib` next to it. **VERIFIED** (moderate confidence: read from
  disassembly, not run). Matches Linux, where a local steamclient.so is for dedicated servers
  (**FROM** SteamKit2/DepotDownloader-era community knowledge).
- After dlopen: `dlsym(h,"CreateInterface")` (else `Unable to locate interface factory in
  steamclient.dylib`), calls it with `"SteamClient017"` (breakpad lookup), then `dlsym` of
  `Steam_ReleaseThreadLocalMemory`; init later asks `CreateInterface("SteamClient023")`.
  Exports looked up by name (strings in the dylib): `CreateInterface`,
  `Steam_ReleaseThreadLocalMemory`, `Steam_BGetCallback`, `Steam_FreeLastCallback`,
  `Steam_GetAPICallResult`, `Steam_IsKnownInterface`, `Steam_NotifyMissingInterface`, and the
  `Breakpad_Steam*` set. **VERIFIED** (strings and dlsym call sites)
- Environment: init reads `SteamAppId`; if empty sets it from `ISteamUtils::GetAppID` (vtable call
  at `0x2ebd`), and sets `SteamGameId` and `SteamOverlayGameId` the same way (`getenv`/`setenv`
  at `0x2ecb..0x2fce`). **VERIFIED**
- `SteamAPI_RestartAppIfNecessary(appid)` (`0x3243`): returns early (no restart) if `SteamAppId`
  is a non-zero number, or `steam_appid.txt` exists in the cwd; otherwise it can run
  `/usr/bin/open 'steam://run/%u'` and tell the game to quit. **VERIFIED** (strings + call
  sequence; the exact branch conditions only skimmed). `runner::native::launch` already sets
  `SteamAppId` and `SteamGameId`, so this is covered.
- `SteamClientLaunch`, `STEAM_RUNTIME`, `DYLD_*`: not used by libsteam_api. **VERIFIED** (not in
  its strings). `DYLD_INSERT_LIBRARIES` appears in steamclient.dylib; that is how real Steam
  injects its overlay (`gameoverlayrenderer.dylib`). **FROM** strings; we need no injection.

### 1.3 What we must provide (the Mac equivalent of the Windows `ActiveProcess` keys)

| Windows (done)                                    | macOS (to do)                                              |
|---------------------------------------------------|------------------------------------------------------------|
| `HKCU\...\ActiveProcess\SteamClientDll` (path)    | Mach service `com.valvesoftware.steam.ipctool` answering GetSteamPath with `<dir>/<any name>`; libsteam_api loads `<dir>/steamclient.dylib` |
| `ActiveProcess\pid` = live process (crates/helper) | same reply carries a pid; must be alive (`kill(pid,0)`) and not the game. Use the steamac app's pid |
| helper publishes keys, writes `C:\steamac_ready`  | a launchd job for our small Mach server, loaded before the game starts, unloaded after |
| `steamclient.dll` / `steamclient64.dll`           | one universal `steamclient.dylib` (arm64 + x86_64)         |
| env `SteamAppId`, `STEAMAC_*`                     | same env, passed by `runner::native` (already sets SteamAppId/SteamGameId) |

The Mach server only needs two messages (version, GetSteamPath). Valve's ipcserver also brokers
shared memory and semaphores for the real steamclient (strings `[ShmOSRemove]`, `ClaimLock`,
`Cleanse`, **VERIFIED**), but our steamclient.dylib never uses those, just as the Windows bridge
does not use Steam's Windows IPC.

Registering the name (the one open question, **UNVERIFIED**, spike in Phase 0):
- Preferred: write a plist (Label `dev.steamac.ipctool`, `MachServices` =
  `{com.valvesoftware.steam.ipctool: true}`, `Program` = our server binary) and
  `launchctl bootstrap gui/<uid> <plist>`; the server calls `bootstrap_check_in`. Remove with
  `launchctl bootout gui/<uid>/dev.steamac.ipctool` when the game exits. Public, documented route
  (**FROM** launchd.plist(5), launchctl(1)).
- Which domain: games started by our GUI app look up in `gui/<uid>`. Valve's plist says
  `LimitLoadToSessionType=Background`, which suggests lookups from the GUI session also reach the
  background/user domain. **UNVERIFIED**: test both `gui/` and `user/`.
- Fallback: `bootstrap_register` from a running process. Deprecated since 10.5 and may be refused.
  **UNVERIFIED**; do not plan on it.

Coexistence with real Steam:
- If Valve's Steam is running, its job owns the name, games load Valve's steamclient.dylib and use
  that session. We must detect this (`bootstrap_look_up` succeeds before we load our job) and then
  not load ours; tell the user "Steam for Mac is running; it will handle Steamworks".
- If Steam starts while our job is loaded, its job load will likely fail on the duplicate Mach
  name (**UNVERIFIED**). Keep our job loaded only while a game runs, and always boot it out on game
  exit and on steamac start (stale job after a crash).
- We use our own Label, so we never touch Valve's job or plist.

## 2. Does the Windows design carry over?

Yes, and several parts get simpler. Same split: a game-side library (`steamclient.dylib`) that
answers interface calls, talks to the engine over the existing token-protected localhost link
(`crates/engine/src/link.rs`), plus a tiny always-running helper (Mach server instead of the
registry helper).

### 2.1 What changes

1. **Discovery**: Mach service instead of registry keys (section 1). New small binary.
2. **ABI**: macOS uses the Itanium C++ ABI. Virtual calls pass `this` as the first integer argument
   (`rdi` / `x0`); no thiscall, no stdcall. **FROM** Itanium C++ ABI, System V AMD64 psABI,
   Apple arm64 ABI docs.
   - All calls are caller-cleanup. The Windows i686 problem (exact argument word count or the stack
     breaks) does not exist. A stub that ignores extra arguments is safe.
   - Integer and float arguments use separate register counters: x86_64 `rdi rsi rdx rcx r8 r9` +
     `xmm0-7`; arm64 `x0-x7` + `v0-v7`. Windows x64 shared positions (why the bridge reads
     xmm1..xmm3 by position). `iface::Args` keeps its API (`u32/ptr/u64/f32_bits`) but tracks two
     counters.
   - Stack arguments: x86_64 8-byte slots; **Apple arm64 packs stack arguments at natural size**
     (two u32 can share one 8-byte slot), unlike standard AAPCS64. **FROM** Apple "Writing ARM64
     code for Apple platforms". Only matters for methods with more than 8 integer args (e.g.
     `ISteamUser::TrackAppUsageEvent`-like or `ISteamRemoteStorage::PublishWorkshopFile`); the arm64
     wrappers for those are the non-trivial ones (see 2.2).
   - Struct returns: trivially copyable structs up to 16 bytes come back in registers (`rax:rdx`,
     `x0:x1`), e.g. `CSteamID` as one u64. Larger ones use a hidden pointer: **x8 on arm64**
     (`this` stays in x0), but **rdi on x86_64** (`this` moves to rsi). MSVC instead used a hidden
     pointer for every class return (the `sret` flag in our Windows layout). **VERIFIED** on arm64:
     `SteamAPI_ISteamInput_GetMotionData` loads the vtable through `x9` (`ldr x9,[x0]`) because x8
     holds the result pointer; `GetAnalogActionData` returns in `x0:x1`
     (`and x1, x1, #0xffffffffff`).
3. **Vtable order**: Itanium lists overloads in declaration order; MSVC groups and reverses them.
   **VERIFIED**: Mac `GetStatInt32=0, GetStatFloat=1, SetStatInt32=2, SetStatFloat=3`
   (`ldr xN,[x8,#0x00/0x08/0x10/0x18]`) vs our Windows 1.4x table where `SetStat0` (float) is slot 3
   before `SetStat` (int) slot 4. Also the Mac sample is a newer SDK (`ISteamUserStats` v013 has no
   `RequestCurrentStats`, so all slots are 1 lower than in `tools/steam_api_1.4x.layout.json`).
   Conclusion: the Windows built-in table cannot be reused; derive the layout from each game's
   dylib, as we already do on Windows.
4. **No runtime code generation.** The Windows bridge writes stubs into RWX memory. On macOS arm64
   writable+executable memory needs `MAP_JIT`, and in a hardened-runtime game also the *game's*
   `com.apple.security.cs.allow-jit` entitlement, which we do not control. **FROM** Apple Hardened
   Runtime docs. Design instead: ~512 precompiled trampolines (one per slot index, built with
   `global_asm!` / `#[unsafe(naked)]`), shared by all interfaces. Each saves the argument
   registers (and on x86_64 also rdi/rsi for the sret case) into a frame, calls
   `dispatch(slot, &frame)`, then loads `rax,rdx,xmm0` / `x0,x1,v0` from the frame. `dispatch`
   finds the interface from `this`: our objects live in one static array, so a range check on
   x0/rdi (or rsi when rdi is not ours: x86_64 sret) gives the interface id. No JIT, no entitlement.
5. **Not `no_std`**. The dylib can use `std` (threads, `TcpStream`, `std::fs`, env). It must not
   panic across FFI (`panic = "abort"`), and must not start a tokio runtime inside the game.
6. **Arch**: arm64 games load the arm64 slice; x86_64 games run under Rosetta 2 and load the x86_64
   slice. Build both and `lipo -create`. Valve ships its steamclient.dylib the same way.
   **VERIFIED** (Valve's file is universal x86_64+arm64). 32-bit Mac games (i386) cannot run on
   macOS 10.15+ at all (**FROM** Apple); out of scope (Valve's own legacy `libsteam.dylib` here is
   i386, **VERIFIED**).
7. **arm64e**: third-party Mac apps are built arm64; arm64e for third parties is not a shipping ABI
   (**FROM** Apple/Xcode notes). Not a concern for games. **UNVERIFIED** whether any game ships
   arm64e; detect with `lipo -archs` and refuse with a clear message.

### 2.2 Layout extraction on Mac (extends `crates/runner/src/layout.rs`)

The flat wrappers make this easier than on Windows. In the arm64 slice, **914 of 947**
`SteamAPI_ISteam*` wrappers are exactly `ldr x8,[x0]; ldr xN,[x8,#off]; br xN` (slot = off/8).
**VERIFIED** (scripted scan of `llvm-objdump -d`). The 33 others:
- `ldr x9,[x0]; ldr xN,[x9,#off]; br xN` = method returns through x8 (sret). **VERIFIED**
- `stp x29,x30...; ldr x8,[x0]; ldr x8,[x8,#off]; blr x8; ...; ret` = converts the return value
  (e.g. GetAnalogActionData) or rearranges arguments (TrackAppUsageEvent spills a u64 to the stack,
  CreateListenSocket, SetGlobalConfigValue*). Slot is still the `#off` before `blr`.
The x86_64 slice has the same slots (`mov (%rdi),%rax; jmp *off(%rax)` or
`mov off(%rax),%rax; jmp *%rax`). **VERIFIED** for 4 samples (SetAchievement 0x30,
GetSteamID 0x10, SetStatFloat 0x18, GetImageRGBA 0x30 in both slices).

Tail-call wrappers do not reveal argument counts. We do not need them on Mac (caller-cleanup, see
2.1); `iface.rs` already knows the signatures of every method it implements, and unknown methods
return 0. What we need per method: slot, sret yes/no. Both are visible in arm64 code; for
x86_64-only dylibs (old Intel-only games) sret must come from the arm64 rule's equivalent
(wrapper uses `rsi` for `this`) or a small known-list. **UNVERIFIED** for old SDKs.

Implementation: `object` already parses Mach-O and fat files. arm64 decoding needs only three
instruction patterns (fixed 32-bit encodings), no new disassembler crate; x86_64 reuses iced-x86.
The output stays `runner::layout::Layout` (`is64`, ifaces, methods with slot/sret), written to a
file the dylib reads at load (on Windows `C:\steamac_layout.bin`; on Mac
`~/Library/Application Support/steamac/run/<appid>/layout.bin`, path passed in
`STEAMAC_LAYOUT`). Words count becomes unused on Mac.

Old SDKs without flat wrappers (pre-flat-API, roughly before SDK 1.37, **UNVERIFIED** cutoff)
need built-in tables keyed by interface version string, written by hand from public interface
descriptions (not copied headers) or extracted from a game that has both. Defer until we meet one.

### 2.3 Code signing, library validation, Gatekeeper, SIP

- We do **not** inject anything: no `DYLD_INSERT_LIBRARIES`, no change to the game bundle. The
  game's own libsteam_api dlopens our dylib through a public interface (the Mach service). So
  hardened-runtime stripping of `DYLD_*` variables and SIP do not matter. **FROM** Apple docs
  (dyld env vars are ignored for hardened/restricted processes; SIP protects system paths only).
- Library validation: a hardened-runtime game without
  `com.apple.security.cs.disable-library-validation` can load only Apple- or same-team-signed
  dylibs (**FROM** Apple Hardened Runtime docs). Such a game also could not load **Valve's**
  steamclient.dylib (Team MXGJJ98X76, **VERIFIED**), so every Mac game that works with Steam must
  either not use the hardened runtime or carry that entitlement. Conclusion: any game that works with
  real Steam can load a third-party-signed steamclient.dylib. **UNVERIFIED** detail: whether an
  **ad-hoc** signed dylib is accepted under `disable-library-validation` (I expect yes); if not,
  sign with the steamac Developer ID (release builds are signed and notarized anyway).
  Test matrix in Phase 4.
- arm64 requires every loaded image to be signed; the Apple linker ad-hoc signs arm64 output
  automatically (**FROM** Apple). After `lipo`, re-sign: `codesign -s - -f steamclient.dylib`
  (or our Developer ID).
- Gatekeeper/quarantine: only files with `com.apple.quarantine` are checked. A dylib we build or
  ship inside our notarized app bundle is fine. `runner::native` already clears quarantine on
  games. **FROM** Apple docs.
- Sandboxed games (Mac App Store style) cannot look up arbitrary Mach services; Steam games are not
  sandboxed in practice. **UNVERIFIED** for every game; check `codesign -d --entitlements` for
  `com.apple.security.app-sandbox` and warn.
- Example, unrelated to Steam: `/Applications/osu!.app` uses the hardened runtime (flags 0x10000)
  with `allow-dyld-environment-variables`. Shows entitlements vary per game. **VERIFIED**

### 2.4 What carries over unchanged

- Engine side: `link.rs` wire format, `steam::stats`, `engine::cloud`, achievement notices,
  `SteamSession`, `game_env`. The dylib connects to `127.0.0.1:$STEAMAC_PORT` with
  `$STEAMAC_TOKEN` exactly like `crates/bridge/src/net.rs`.
- Interface semantics in `crates/bridge/src/iface.rs`, `callbacks.rs`, `stats.rs`, `cloud.rs`,
  `state.rs`: platform-independent logic, today mixed with Windows calls (`windows_sys` file I/O,
  heap, winsock) and the i686/x64 argument model. Plan: move that logic into a shared `no_std +
  alloc` crate with a small platform trait (file read/write, TCP request, log, time), used by both
  the Windows and Mac libraries. Until then, copying is acceptable for a spike.
- Cloud: local API files go to `~/Library/Application Support/steamac/cloud/<appid>/` instead of
  `<prefix>/drive_c/steamac_cloud/<appid>`. Auto-Cloud for Mac needs the Mac root names from
  appinfo `ufs.savefiles` (Mac roots such as `MacHome`, `MacAppSupport`, `MacDocuments`:
  **UNVERIFIED** names, check real appinfo) mapped to real Mac folders.

## 3. Risks, licensing, ToS, anti-cheat

### 3.1 Technical risks

| Risk | Likelihood | Effect | Mitigation |
|---|---|---|---|
| Registering `com.valvesoftware.steam.ipctool` from our launchd job does not work / not visible to games | low-med | blocks everything | Phase 0 spike first (2 days). Try gui/ and user/ domains |
| Older libsteam_api uses a different discovery (older protocol, other message codes, files) | medium | old games fail init | Collect 3-5 samples across SDK years (from games the user owns, at run time only), read the init path the same way. Minimum-version check makes the version reply future-proof |
| Real Steam installed and started while our job is loaded | medium | Steam or game confusion | Load only during play; detect running Steam; bootout on exit and on steamac start |
| Interface methods we do not implement (Steam Input, overlay, networking, auth tickets, UGC, leaderboards) | high | game features off, some games refuse to start | Same as Windows: implement on demand; log every unknown slot with `STEAMAC_TRACE=1` |
| Steam Input: Mac games that rely on it for controllers lose controller support | medium | no gamepad | document; out of scope |
| Layout extraction wrong for unusual wrappers | low | crash in a method | sret detection + fallback to "return 0" for unknown slots; probe tests |
| Games whose `this`-pointer reaches us through `SteamInternal_ContextInit` / accessors cache objects across our reload | low | crash | keep objects static for process lifetime |
| x86_64 sret detection (this in rsi) | low | crash on a few methods | range-check both rdi and rsi in the trampoline |
| Fork/exec games (launcher stub that execs the real game) | low | init in child | libsteam_api reconnects on pid change (**VERIFIED** string); env passes through exec |

### 3.2 Licensing

- Do not copy Steamworks SDK headers, sample code, or Valve binaries into the repo. Layouts come
  from the game's own binary at run time (interoperability), as on Windows.
- Do not redistribute `libsteam_api.dylib` or `steamclient.dylib`. For tests, use the copy already
  installed with Steam for Mac on the developer's machine at its installed path (the Steam Helper
  one above), or a game's copy, never committed. If neither exists, the Mac probe test is skipped.
- Constants we use (`0x186a1`, `0xe`, `0x68`, offsets) are facts read from the binary for
  interoperability, not copyrighted code. **FROM** general reverse-engineering-for-interop
  principles (e.g. EU Software Directive art. 6, US DMCA 1201(f)); not legal advice.
- No emulator projects (Goldberg and similar) are used or copied. Their design is different anyway:
  they *replace* libsteam_api and fake the account; we keep Valve's library and answer from the
  real signed-in session.

### 3.3 Steam ToS and conduct

- Same position as the Windows bridge: the user logs in with their own account, only owned games
  run, stats and cloud go to Valve's real servers. Third-party clients are not explicitly blessed by
  the Steam Subscriber Agreement; that risk already exists for the whole project, the Mac bridge
  adds no new kind of risk.
- Using Valve's Mach service name is the interface the game expects, like the Windows registry key
  names. We never claim to be Valve in UI, never touch Valve's job or files.
- No DRM bypass: games with extra DRM (encrypted app tickets via `libsdkencryptedappticket.dylib`,
  publisher DRM) will fail until we implement the real ticket from Steam, or never.

### 3.4 Anti-cheat

- VAC lives in Valve's client; we have none. VAC-secured multiplayer needs real auth tickets and
  will not work. EasyAntiCheat/BattlEye Mac builds exist but are rare; treat all anti-cheat games as
  unsupported and do not attempt workarounds. **UNVERIFIED** how they react to a non-Valve
  steamclient; do not test on live multiplayer accounts (ban risk).

## 4. Implementation plan

### 4.1 Crate and file layout

```
crates/bridge-mac/        NEW. cdylib "steamclient", std, panic=abort. Built for
                          aarch64-apple-darwin + x86_64-apple-darwin, lipo'd. Excluded from the
                          workspace like crates/bridge (needs two targets + lipo; keeps
                          `cargo test --workspace` simple). Has its own unit tests run on host.
  src/lib.rs              exports: CreateInterface, Steam_ReleaseThreadLocalMemory,
                          Steam_BGetCallback, Steam_FreeLastCallback, Steam_GetAPICallResult,
                          Steam_IsKnownInterface, Steam_NotifyMissingInterface, Breakpad_* no-ops
  src/tramp.rs            precompiled per-slot trampolines (global_asm, one block per arch)
  src/abi.rs              Frame (saved regs + stack pointer), Args with int/float counters,
                          Apple arm64 stack packing, return registers
  src/objects.rs          static object table, `this` -> interface id
  src/platform.rs         std-based file/TCP/log/time for the shared core
crates/ipcd/              NEW. Small Mac binary "steamac-ipcd": bootstrap_check_in, answers
                          version (see 4.3) and GetSteamPath(pid, path).
                          Can live in the workspace (normal Mac binary, needs `mach2`-style FFI
                          via libc; no new big deps).
crates/bridge-core/       LATER (Phase 3). no_std + alloc: iface/callbacks/stats/cloud/lay logic
                          moved out of crates/bridge, used by bridge and bridge-mac.
crates/probe-mac/         NEW. Mac test "game" (Rust bin): dlopens a real libsteam_api.dylib
                          (path from env), runs SteamAPI_InitFlat / SteamInternal_SteamAPI_Init,
                          gets interfaces via SteamInternal_FindOrCreateUserInterface + version
                          strings, calls flat wrappers, prints PASS/FAIL like crates/probe.
tools/build-bridge-mac.sh NEW. rustup target check, build both arches, lipo -create, codesign -s -,
                          install to ~/Library/Application Support/steamac/bridge/mac/
                          {steamclient.dylib, steamac-ipcd}.
tools/test-steamworks-mac.sh NEW. Like tools/test-steamworks.sh, runs probe-mac through the engine.
crates/runner/src/macsteam.rs NEW. Mac counterpart of steamworks.rs: bridge_dir_mac(),
                          find_libsteam_api(), write_layout_mac(), job plist write,
                          launchctl bootstrap/bootout, real-Steam detection, game_env reuse.
crates/runner/src/layout.rs  EXTEND: Mach-O (fat, arm64 patterns, x86_64 via iced-x86).
crates/runner/src/native.rs  EXTEND: NativeRequest gets `steam: Option<SteamSession>`.
crates/engine/src/core.rs    EXTEND: play-native path fills session + link like Windows play(),
                          cloud sync_down/up for Mac paths, replace the "needs Steam" notice.
docs/PLAN.md                 add a "Mac Steamworks" section with these tasks.
```

### 4.2 Phases

**Phase 0 - spike: can we be "Steam" to a Mac game? (1-2 days, go/no-go gate)**
- [x] `rustup target add x86_64-apple-darwin`.
- [x] `crates/ipcd`: check in the service, log every message (bits, id, size, body words), answer
      code 100001 with a version and code 0xe with `{pid of steamac, ".../bridge/mac/x"}`.
      Reply to the message's remote (reply) port with the same `msgh_id`, sizes 0x28 / 0x228,
      fields at +0x1c / +0x20 (section 1.2).
- [x] Throwaway `steamclient.dylib` exporting `CreateInterface` (returns null, logs the name).
- [x] `crates/probe-mac` minimal: dlopen the Steam Helper libsteam_api, call `SteamAPI_InitFlat`,
      print its error string.
- [x] Load the job with `launchctl bootstrap gui/$UID`; success = stderr shows
      `[S_API] SteamAPI_Init(): Loaded '.../steamclient.dylib' OK.` and our dylib logs
      `CreateInterface SteamClient017` / `SteamClient023`. Repeat with `user/$UID`. Boot out after.
- Exit: if the name cannot be registered or is not visible to the probe, stop and write down why
  (no-go). Otherwise go.

**Phase 1 - SteamAPI_Init passes with the real user (3-5 days)**
- [x] `bridge-mac`: trampolines (arm64 first, then x86_64), Frame/Args, object table, dispatch.
- [ ] Copy (temporarily) the Windows `iface.rs` / `callbacks.rs` / `state.rs` logic; adapt Args.
- [ ] `runner::layout`: Mach-O arm64 + x86_64 extraction; unit tests on synthetic byte patterns
      (no Valve binaries in the repo) plus an ignored test reading the installed Steam Helper
      dylib when present.
- [x] `runner::macsteam` + `native.rs` + engine: write layout, load ipcd job, pass session env,
      boot out on exit; detect running Valve Steam.
- [x] Probe checks: Init OK, GetSteamID == signed-in id, GetPersonaName, GetAppID == 480,
      callbacks pumped (`SteamAPI_RunCallbacks` returns without crash).

**Phase 2 - stats, achievements, cloud (2-4 days)**
- [ ] Link client in the dylib (std `TcpStream`, same wire format as `link.rs`).
- [ ] Probe: RequestUserStats/GetAchievement/SetAchievement/StoreStats/ClearAchievement on
      Spacewar (480), same single-achievement unlock+relock as the Windows probe.
- [ ] Remote storage on local disk + engine Steam Cloud sync for Mac paths; Auto-Cloud Mac roots.
- [ ] `tools/test-steamworks-mac.sh` runs probe-mac (arm64 and, via `arch -x86_64`, the x86_64
      build under Rosetta) through the engine: `ALL PASS` x2.

**Phase 3 - share code with the Windows bridge (3-5 days, optional but recommended)**
- [ ] Extract `crates/bridge-core`; Windows bridge and bridge-mac become thin platform layers.
- [ ] Re-run `tools/test-steamworks.sh` (Windows, 22 checks) and the Mac script.

**Phase 4 - real games and signing matrix (3-5 days, depends on owned Mac games)**
- [ ] Probe signing matrix: unsigned; ad-hoc; hardened runtime without entitlement (expect
      dlopen refused; confirm the error is clear); hardened + `disable-library-validation` with
      ad-hoc dylib; same with Developer-ID dylib.
- [ ] Try owned games that have Mac depots (candidates in this library: Hotline Miami 219150,
      Geometry Dash 322170; **UNVERIFIED** that their Mac depots use Steamworks / are owned for Mac).
      Record SDK version (interface strings), init log, unknown slots.
- [ ] Collect init-path notes for older libsteam_api versions found in those games.
- [ ] UI: replace the "needs Steam for Mac" notice with real status; settings switch to turn the
      Mac bridge off (fallback to Valve's Steam if installed).

### 4.3 Details to get right

- Version reply: send a value comfortably above the newest known (e.g. `0x1000`), since clients
  check `> 0x67`. Do not send `u32::MAX` in case another version compares signed. **UNVERIFIED**
  for older clients; log what each client sends.
- pid in GetSteamPath: the steamac process (alive while the user plays). If steamac quits, the
  game sees "Steam" gone, which is the honest answer.
- Path in GetSteamPath must contain a `/`, be < 0x208 bytes; spaces are fine for dlopen.
- ipcd must handle many connections and repeated GetSteamPath (some games poll
  `SteamAPI_IsSteamRunning`). Single-threaded `mach_msg` receive loop is enough.
- Exports must use `extern "C"` and exact names (Mach-O adds the leading `_` automatically).
- Never `unwrap()` / panic in the dylib (abort kills the game); thiserror/anyhow rules as usual.
- Logging: `~/Library/Application Support/steamac/logs/<appid>/bridge.log`, `STEAMAC_TRACE=1`
  logs every call (same knob as Windows).
- Keep `ipcd` tiny and dependency-light; it runs under launchd with the user's rights only.

### 4.4 Test plan

1. Unit (host, `cargo test`): Mach-O layout extraction on hand-assembled wrapper bytes; Args
   decoding for both ABIs (int/float counters, Apple stack packing, sret in x8 / rdi); object
   table lookups; ipcd message encode/decode (pure functions, no launchd).
2. Integration (manual/scripted, needs saved login): `tools/test-steamworks-mac.sh` with probe-mac
   against the Steam Helper libsteam_api: arm64 native and x86_64 under Rosetta. Probe touches one
   Spacewar achievement and relocks it, like the Windows probe.
3. Signing matrix (Phase 4 list) using `codesign --options runtime` on the probe.
4. Coexistence: start probe with Valve's Steam running (expect: we do not load our job, probe uses
   Valve's client); start Valve's Steam while our job is loaded (record behaviour); kill steamac
   mid-game, restart steamac (stale job cleaned).
5. Real games from the user's library with Mac depots; record per-game result in PLAN.md.

### 4.5 Effort estimate (part-time with Claude Code, like PLAN.md)

| Phase | Estimate | Confidence |
|---|---|---|
| 0 spike | 1-2 days | medium (launchd behaviour unknown) |
| 1 init + identity | 3-5 days | medium |
| 2 stats/achievements/cloud | 2-4 days | high (engine side exists) |
| 3 shared core refactor | 3-5 days | medium (touches the working Windows bridge) |
| 4 real games + signing | 3-5 days | low (depends on which games, SDK ages) |
| **Total** | **~2.5-4 weeks** | without Phase 3: ~2-3 weeks |

## 5. Recommendation

**Go, gated on the Phase 0 spike.** The evidence says the Mac path is the same idea as Windows and
in several ways easier: one Mach service with two messages replaces registry keys and the Wine
helper; caller-cleanup calls remove the exact-word-count problem; flat wrappers give slots
directly; no Wine, no prefix. The real unknowns are (a) registering Valve's Mach service name from
our own launchd job and making it visible to games (Phase 0 answers this in 1-2 days), (b) older
SDKs' init paths, and (c) coexistence with an installed Valve Steam. If Phase 0 fails, the honest
fallback is what the app does today: tell the user to run Steam for Mac or install the Windows
build.

## Appendix: commands used (read-only)

```
mdfind -name libsteam_api; mdfind -name steamclient.dylib
find <roots> -iname 'libsteam_api*' -o -name steamclient.dylib
file / codesign -dv / otool -L / nm -gU  on steamclient.dylib and the Steam Helper libsteam_api.dylib
strings -a (both files); otool -tV on `lipo -thin x86_64` copy (scratch dir, not the repo)
llvm-objdump -d --no-show-raw-insn on `lipo -thin arm64` copy; python scan of flat wrappers
launchctl print gui/501/com.valvesoftware.steam.ipctool (and user/501): not loaded
cat ~/Library/Application Support/Steam/{registry.vdf, com.valvesoftware.steam.ipctool.plist}
```

## Spike results (2026-12-06)

All on this Mac (macOS 27.2, arm64, SIP on), Valve's Steam for Mac installed but **not running**
(checked with `pgrep` before every run). The test "game" is `crates/probe-mac`, which dlopens Valve's
own `libsteam_api.dylib` from `.../Steam Helper.app/Contents/MacOS/` (read only, used in place) and
calls `SteamAPI_IsSteamRunning`, `SteamAPI_InitFlat`, the flat `GetSteamID` / `GetPersonaName` /
`GetAppID`, `SteamAPI_RunCallbacks` and `SteamAPI_Shutdown`.

### Phase 0: go

| Test | Result |
|---|---|
| Lookup before anything is loaded | `bootstrap_look_up` = 0x44e (`BOOTSTRAP_UNKNOWN_SERVICE`). **VERIFIED** |
| (a) launchd job (`MachServices` = the Valve name, own Label) via `launchctl bootstrap gui/501` | Works. Lookup succeeds, ipcd answers, Valve's libsteam_api loads our dylib. `launchctl bootout` removes it. **VERIFIED** |
| (a) same plist via `launchctl bootstrap user/501` | Refused: `Bootstrap failed: 5: Input/output error`. Not needed. **VERIFIED** |
| (b1) plain child process calling `bootstrap_check_in` (no launchd job) | **Works**, and the name disappears when the process exits (lookup gives 0x44e again). **VERIFIED** |
| (b2) plain child process calling deprecated `bootstrap_register` | Also works. **VERIFIED** (not used) |
| Version message | Client sends `msgh_bits 0x1111` as received (sent as 0x1413), size 0x20, code 0x186a1, `msgh_id` = argument = a per-connection value (its pid on first connect, later 0x68). Reply 0x20 bytes, version 0x1000 at +0x1c, same `msgh_id`: accepted. **VERIFIED** |
| GetSteamPath | Code 0xe; reply 0x220 bytes, pid at +0x1c, path at +0x20: accepted; it loads `<dir of path>/steamclient.dylib`. **VERIFIED** |
| Reply sizes | The client's 0x28 / 0x228 receive buffers include the kernel's 8-byte trailer, so the messages themselves are 0x20 / 0x220 (sending 0x28/0x228 would be MACH_RCV_TOO_LARGE). **VERIFIED** (disassembly + working replies) |
| Code 100000 | One-way "stop" the client sends to a server whose version is too old, followed by launchd `StopJob`. We never see it with version 0x1000. **VERIFIED** (disassembly) |
| Ad-hoc signed `steamclient.dylib` (linker-signed Rust cdylib, and `codesign -s -` after `lipo`) | Loaded: `[S_API] SteamAPI_Init(): Loaded '.../steamclient.dylib' OK.`, then `CreateInterface SteamClient017` and `SteamClient023`. **VERIFIED** |
| Probe signed with hardened runtime, no entitlement | dlopen of Valve's libsteam_api itself fails: `mapping process and mapped file (non-platform) have different Team IDs`. Such a game could not use Valve's Steam either. **VERIFIED** |
| Hardened runtime + `com.apple.security.cs.disable-library-validation` | Loads Valve's libsteam_api and our ad-hoc dylib. **VERIFIED** |

Gotcha found: a launchd-started ipcd whose binary sat under `~/Desktop` hung in dyld `open()` of
its own executable (privacy/TCC protection of Desktop; seen with `sample`). Binaries must live
outside Desktop/Documents/Downloads: `tools/build-bridge-mac.sh` installs to
`~/Library/Application Support/steamac/bridge/mac/`.

Decision: **no launchd job**. `runner::macsteam::start` spawns `steamac-ipcd <steamac pid>
<bridge dir>/steamclient.dylib` as a normal child before the game starts and kills it when the
game ends. Nothing is installed in launchd, nothing can be left behind after a crash (ipcd also
exits within 5 s once the steamac pid is gone), and Valve's job and files are never touched.
Before starting, it asks the service itself (`ipcd::query`, the same two messages a game sends);
if anyone answers (Valve's Steam, or our ipcd for another running game) it does not start its own.

### Phase 1: SteamAPI_Init passes with our dylib (arm64 and x86_64)

`tools/test-steamworks-mac.sh` runs `probe-mac` through `runner::native::launch` (the engine's code
path, via `crates/runner/examples/macsteam.rs`) for both arches; result `ALL PASS` x2 (x86_64 under
Rosetta), and the service is gone afterwards. **VERIFIED**. Init trace (arm64):
`CreateInterface SteamClient023` -> `CreateSteamPipe` (slot 0) -> `ConnectToGlobalUser` (2) ->
`GetISteamGenericInterface` (12) for `SteamUtils011`, `SteamUser024` -> `GetAppID` (8) ->
ISteamClient slot 30 (no flat wrapper, returns 0) -> `GetSteamID` (2). Then RunCallbacks touches
`SteamController008` / `SteamInput007` (Init, RunFrame-like slots return 0).

What differs from the design above:
- Slots are read **inside the game process** from the already-loaded libsteam_api (found via the
  dyld image list, `dlopen(RTLD_NOLOAD)`, `dlsym` of each flat wrapper we implement, decode the
  vtable load). No layout file, no runner::layout change; always the right arch and SDK.
  x86_64 wrappers are `push rbp; mov rbp,rsp; mov rax,[rdi]; pop rbp; jmp [rax+off]` (the `pop rbp`
  was not in the earlier notes).
- All interfaces share one vtable of 256 precompiled trampolines (`global_asm!`, 8-byte entries
  on arm64, 16 on x86_64); `this` (one of 64 static object slots) tells the interface.
- `CreateInterface("SteamClient017")` (libsteam_api's crash-reporter lookup) returns null: our slot
  map is for its current client version. Init does not need it. **VERIFIED**
- `Steam_BGetCallback`'s third argument points at a **4-byte** local in libsteam_api (arm64
  disassembly at 0x1d64); the Windows bridge writes 8 bytes there. The Mac bridge writes 4.

Not done / not verified:
- Identity comes from the environment (STEAMAC_STEAMID/PERSONA/APPID/LANG, set by the engine from
  the signed-in session, as on Windows). The test used test values, not a live login. Stats,
  achievements, cloud through the localhost link (Phase 2) are not ported yet.
- The engine (`play_native`) now passes the session and the bridge is started for games that ship
  libsteam_api, but **no real Mac game has been launched** (none with libsteam_api is installed).
- Only one libsteam_api sample (SDK ~1.6x). Older SDKs may use other wrappers or init paths.
- Struct-returning methods (hidden pointer) are not handled; stack arguments beyond the registers
  are read as 8-byte slots (fine for every handled method; Apple arm64 packs them).
- Two Mac games at once: the second reuses the first game's ipcd and loses it when the first ends.
- Valve's Steam starting while our ipcd holds the name: not tested.

### Phase 2 (partial, 2026-12-06)

Done in `crates/bridge-mac` (unit-tested, built universal, Phase 1 e2e still `ALL PASS` x2):
- `net.rs`: link client (std `TcpStream`), same wire format as `engine/src/link.rs`, which is unchanged.
- `stats.rs`: stats/achievements ported from the Windows bridge. Loading starts at
  `ConnectToGlobalUser` on a background thread (newer SDKs have no RequestCurrentStats); getters
  wait up to 10 s for the first load. StoreStats runs on a thread, one at a time, and posts
  UserStatsStored_t and UserAchievementStored_t. Callback structs use Mac packing (pack 4):
  UserStatsReceived_t 20 bytes, UserStatsStored_t 12, UserAchievementStored_t 148.
- `callbacks.rs`: call results. A handle is returned now, then SteamAPICallCompleted_t (703) is
  posted and `Steam_GetAPICallResult` / `ISteamUtils::GetAPICallResult` hand out the payload.
- ISteamUserStats: RequestCurrentStats, RequestUserStats (own user; others fail), Get/SetStat
  (Int32/Float, old `GetStat`/`GetStat0` names too; floats read from d0/xmm0), Get/Set/ClearAchievement,
  GetAchievementAndUnlockTime, StoreStats, GetNumAchievements, GetAchievementName,
  GetAchievementDisplayAttribute, IndicateAchievementProgress, ResetAllStats.

**Not verified end to end**: no run against the real signed-in account yet (probe-mac has no stats
checks). Not done: ISteamRemoteStorage on `<support>/cloud-files/<appid>`, ISteamApps
GetAppInstallDir / BIsDlcInstalled, ISteamUtils IsOverlayEnabled, probe-mac stats and cloud checks,
and an engine-driven Mac test (idea: a debug-only `STEAMAC_DEV_MAC_EXE` hook in `core.rs play()` that
calls `play_native`, with cloud sync off).
