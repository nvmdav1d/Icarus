//! Interface objects and what their methods do. Every object points at one shared vtable of
//! trampolines; `this` tells which interface was called, the trampoline tells the slot, and the
//! slot -> method name map comes from the game's libsteam_api (slots.rs).
//! Anything not handled returns 0 (or "" for methods that return strings).
use crate::callbacks;
use crate::tramp::{entry, Frame, SLOTS};
use crate::{log, session};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Mutex, OnceLock};

const MAX: usize = 64;

/// The objects handed to the game: each is just a pointer to VTABLE.
static OBJS: [AtomicUsize; MAX] = [const { AtomicUsize::new(0) }; MAX];
static IFACES: [OnceLock<Iface>; MAX] = [const { OnceLock::new() }; MAX];
static NEW: Mutex<()> = Mutex::new(());

struct Iface {
    /// "ISteamUser", or the requested version string when we do not know the interface.
    name: String,
    names: Vec<Option<&'static str>>,
}

/// Methods we implement (or must answer with "" rather than null), per interface. Their slots are
/// looked up in the game's libsteam_api; everything else returns 0.
const KNOWN: &[(&str, &[&str])] = &[
    (
        "ISteamClient",
        &[
            "CreateSteamPipe",
            "BReleaseSteamPipe",
            "ConnectToGlobalUser",
            "CreateLocalUser",
            "ReleaseUser",
            "BShutdownIfAllPipesClosed",
            "GetISteamGenericInterface",
            "GetISteamUser",
            "GetISteamGameServer",
            "GetISteamFriends",
            "GetISteamUtils",
            "GetISteamMatchmaking",
            "GetISteamMatchmakingServers",
            "GetISteamUserStats",
            "GetISteamGameServerStats",
            "GetISteamApps",
            "GetISteamNetworking",
            "GetISteamRemoteStorage",
            "GetISteamScreenshots",
            "GetISteamHTTP",
            "GetISteamController",
            "GetISteamUGC",
            "GetISteamMusic",
            "GetISteamHTMLSurface",
            "GetISteamInventory",
            "GetISteamVideo",
            "GetISteamParentalSettings",
            "GetISteamInput",
            "GetISteamParties",
            "GetISteamRemotePlay",
            "GetISteamAppList",
            "GetISteamGameSearch",
            "GetISteamMusicRemote",
        ],
    ),
    (
        "ISteamUser",
        &[
            "GetHSteamUser",
            "BLoggedOn",
            "GetSteamID",
            "GetPlayerSteamLevel",
        ],
    ),
    (
        "ISteamUtils",
        &[
            "GetSecondsSinceAppActive",
            "GetSecondsSinceComputerActive",
            "GetConnectedUniverse",
            "GetIPCountry",
            "GetAppID",
            "GetSteamUILanguage",
            "IsAPICallCompleted",
            "GetAPICallResult",
        ],
    ),
    (
        "ISteamApps",
        &[
            "BIsSubscribed",
            "BIsSubscribedApp",
            "BIsAppInstalled",
            "GetCurrentGameLanguage",
            "GetAvailableGameLanguages",
            "GetAppOwner",
            "GetAppBuildId",
            "GetLaunchQueryParam",
        ],
    ),
    (
        "ISteamFriends",
        &[
            "GetPersonaName",
            "GetPersonaState",
            "GetFriendPersonaName",
            "GetPlayerNickname",
            "GetFriendRichPresence",
            "GetClanName",
            "GetClanTag",
        ],
    ),
    ("ISteamController", &["Init", "Shutdown"]),
    (
        "ISteamInput",
        &[
            "Init",
            "Shutdown",
            "GetStringForActionOrigin",
            "GetGlyphForActionOrigin",
        ],
    ),
    (
        "ISteamUserStats",
        &[
            "RequestCurrentStats",
            "RequestUserStats",
            "GetStat",
            "GetStat0",
            "GetStatInt32",
            "GetStatFloat",
            "SetStat",
            "SetStat0",
            "SetStatInt32",
            "SetStatFloat",
            "GetAchievement",
            "SetAchievement",
            "ClearAchievement",
            "GetAchievementAndUnlockTime",
            "StoreStats",
            "GetNumAchievements",
            "GetAchievementName",
            "GetAchievementDisplayAttribute",
            "IndicateAchievementProgress",
            "ResetAllStats",
            "GetLeaderboardName",
        ],
    ),
    ("ISteamMatchmaking", &["GetLobbyData", "GetLobbyMemberData"]),
    ("ISteamRemoteStorage", &["GetFileNameAndSize"]),
];

/// Return "" (not null) for these: games print them without checking.
const STR_METHODS: &[&str] = &[
    "GetFriendPersonaName",
    "GetPlayerNickname",
    "GetFriendRichPresence",
    "GetClanName",
    "GetClanTag",
    "GetLaunchQueryParam",
    "GetAchievementName",
    "GetAchievementDisplayAttribute",
    "GetLeaderboardName",
    "GetLobbyData",
    "GetLobbyMemberData",
    "GetFileNameAndSize",
    "GetStringForActionOrigin",
    "GetGlyphForActionOrigin",
];

static EMPTY: &[u8] = b"\0";
static US: &[u8] = b"US\0";

/// Upper-case letters only, minus an old-style "_INTERFACE_VERSION" suffix:
/// "SteamUser024" and "STEAMUSER_INTERFACE_VERSION024" both give "STEAMUSER".
fn norm(version: &str) -> String {
    let mut s: String = version
        .chars()
        .filter(char::is_ascii_alphabetic)
        .map(|c| c.to_ascii_uppercase())
        .collect();
    if s.len() > 16 && s.ends_with("INTERFACEVERSION") {
        s.truncate(s.len() - 16);
    }
    s
}

/// Interface name ("ISteamUser") for a version string, if we know it.
pub fn iface_name(version: &str) -> Option<&'static str> {
    let n = norm(version);
    KNOWN
        .iter()
        .map(|(i, _)| *i)
        .find(|i| i[1..].eq_ignore_ascii_case(&n))
}

fn vtable() -> usize {
    static VT: OnceLock<Box<[usize; SLOTS]>> = OnceLock::new();
    VT.get_or_init(|| Box::new(std::array::from_fn(entry)))
        .as_ptr() as usize
}

/// The object for an interface version string (one object per interface, made on first request).
pub fn object(version: &str) -> usize {
    let name = iface_name(version).map_or_else(|| version.to_string(), str::to_string);
    let _g = NEW.lock();
    for i in 0..MAX {
        match IFACES[i].get() {
            Some(f) if f.name == name => return OBJS[i].as_ptr() as usize,
            Some(_) => continue,
            None => {}
        }
        let mut names = vec![None; SLOTS];
        let methods = KNOWN
            .iter()
            .find(|(n, _)| *n == name)
            .map_or(&[][..], |(_, m)| m);
        let mut found = 0;
        for m in methods {
            if let Some(s) = crate::slots::slot_of(&name, m).filter(|&s| (s as usize) < SLOTS) {
                names[s as usize] = Some(*m);
                found += 1;
            }
        }
        log(&format!(
            "interface {version} -> {name}: {found}/{} known methods found",
            methods.len()
        ));
        let _ = IFACES[i].set(Iface { name, names });
        OBJS[i].store(vtable(), Ordering::Release);
        return OBJS[i].as_ptr() as usize;
    }
    log("too many interfaces");
    0
}

fn index(this: u64) -> Option<usize> {
    let base = OBJS.as_ptr() as u64;
    let off = this.checked_sub(base)?;
    let size = std::mem::size_of::<AtomicUsize>() as u64;
    let i = (off / size) as usize;
    (off % size == 0 && i < MAX && IFACES[i].get().is_some()).then_some(i)
}

/// Integer arguments after `this`, in order. Float arguments (d0-d7 / xmm0-7, a separate
/// register counter) are in `Frame::f` for the methods that will need them (stats, phase 2).
pub struct Args<'a> {
    fr: &'a Frame,
    i: usize,
    si: usize,
    /// Float registers used so far.
    fi: usize,
}

const INT_REGS: usize = if cfg!(target_arch = "x86_64") { 6 } else { 8 };

impl Args<'_> {
    pub fn u64(&mut self) -> u64 {
        if self.i < INT_REGS {
            self.i += 1;
            return self.fr.x[self.i - 1];
        }
        // shortcut: stack args read as 8-byte slots; Apple arm64 packs small ones at natural size.
        // Fine for every method handled here (none has > 6 integer args); fix when one does.
        self.si += 1;
        // SAFETY: the caller pushed its stack arguments there.
        unsafe { *self.fr.stack.add(self.si - 1) }
    }
    pub fn ptr(&mut self) -> usize {
        self.u64() as usize
    }
    /// 32-bit integer argument: the upper half of the register is undefined, so truncate.
    pub fn u32(&mut self) -> u32 {
        self.u64() as u32
    }
    /// A float argument (separate register counter), as its raw f32 bits.
    pub fn f32_bits(&mut self) -> u32 {
        // shortcut: float args beyond the 8 float registers are not read from the stack.
        let v = self.fr.f.get(self.fi).copied().unwrap_or(0) as u32;
        self.fi += 1;
        v
    }
}

fn bytes(p: usize) -> Vec<u8> {
    if p == 0 {
        return Vec::new();
    }
    // SAFETY: the game passes a NUL-terminated string.
    unsafe { std::ffi::CStr::from_ptr(p as *const std::ffi::c_char) }
        .to_bytes()
        .to_vec()
}

/// ISteamUserStats, backed by stats.rs. `name` is the method name, overloads folded.
fn user_stats(name: &str, a: &mut Args) -> u64 {
    use crate::stats::{self as st, KIND_AVGRATE, KIND_FLOAT};
    let s = session();
    let name = match name {
        "GetStat" => "GetStatInt32",
        "GetStat0" => "GetStatFloat",
        "SetStat" => "SetStatInt32",
        "SetStat0" => "SetStatFloat",
        n => n,
    };
    match name {
        "RequestCurrentStats" => {
            if st::loaded() {
                let p = st::stats_received(s.appid, true, s.steamid);
                callbacks::push(1, st::USER_STATS_RECEIVED, &p);
            } else {
                st::start_load(0);
            }
            1
        }
        "RequestUserStats" => {
            let who = a.u64();
            if who == s.steamid {
                let h = callbacks::begin_call();
                st::start_load(h);
                h
            } else {
                // Other users' stats are not available through the link.
                let p = st::stats_received(s.appid, false, who);
                callbacks::call_now(st::USER_STATS_RECEIVED, &p)
            }
        }
        "GetStatInt32" | "GetStatFloat" => {
            let (n, out) = (bytes(a.ptr()), a.ptr());
            let float = name == "GetStatFloat";
            st::with(|sn| match st::find_stat(sn, &n) {
                Some(t) if out != 0 && float == matches!(t.kind, KIND_FLOAT | KIND_AVGRATE) => {
                    // SAFETY: the game passes an int32* / float* to fill.
                    unsafe { *(out as *mut u32) = t.value };
                    1
                }
                _ => 0,
            })
            .unwrap_or(0)
        }
        "SetStatInt32" | "SetStatFloat" => {
            let n = bytes(a.ptr());
            let float = name == "SetStatFloat";
            let v = if float { a.f32_bits() } else { a.u32() };
            st::with(|sn| match st::find_stat(sn, &n) {
                Some(t) if float == matches!(t.kind, KIND_FLOAT | KIND_AVGRATE) => {
                    t.value = v;
                    t.dirty = true;
                    1
                }
                _ => 0,
            })
            .unwrap_or(0)
        }
        "GetAchievement" | "GetAchievementAndUnlockTime" => {
            let (n, out) = (bytes(a.ptr()), a.ptr());
            let time = if name == "GetAchievement" { 0 } else { a.ptr() };
            st::with(|sn| match st::find_ach(sn, &n) {
                Some(ac) => {
                    // SAFETY: bool* and uint32* out-params from the game, or null.
                    unsafe {
                        if out != 0 {
                            *(out as *mut u8) = u8::from(ac.unlock != 0);
                        }
                        if time != 0 {
                            *(time as *mut u32) = ac.unlock;
                        }
                    }
                    1
                }
                None => 0,
            })
            .unwrap_or(0)
        }
        "SetAchievement" | "ClearAchievement" => {
            let n = bytes(a.ptr());
            let on = name == "SetAchievement";
            st::with(|sn| u64::from(st::set_achievement(sn, &n, on))).unwrap_or(0)
        }
        "StoreStats" => u64::from(st::store()),
        "GetNumAchievements" => st::with(|sn| sn.achs.len() as u64).unwrap_or(0),
        "GetAchievementName" => {
            let i = a.u32() as usize;
            st::with(|sn| sn.achs.get(i).map(|ac| ac.name.as_ptr() as u64))
                .flatten()
                .unwrap_or(EMPTY.as_ptr() as u64)
        }
        "GetAchievementDisplayAttribute" => {
            let (n, key) = (bytes(a.ptr()), bytes(a.ptr()));
            st::with(|sn| {
                st::find_ach(sn, &n).map(|ac| match key.as_slice() {
                    b"name" => ac.display.as_ptr(),
                    b"desc" => ac.desc.as_ptr(),
                    b"hidden" if ac.hidden => c"1".as_ptr().cast(),
                    b"hidden" => c"0".as_ptr().cast(),
                    _ => EMPTY.as_ptr(),
                } as u64)
            })
            .flatten()
            .unwrap_or(EMPTY.as_ptr() as u64)
        }
        "IndicateAchievementProgress" => {
            let (n, cur, max) = (bytes(a.ptr()), a.u32(), a.u32());
            let known = st::with(|sn| st::find_ach(sn, &n).is_some()).unwrap_or(false);
            if known {
                let p = st::ach_stored(s.appid, &n, cur, max);
                callbacks::push(1, st::USER_ACHIEVEMENT_STORED, &p);
            }
            u64::from(known)
        }
        "ResetAllStats" => {
            let also = a.u32() & 0xff != 0;
            st::with(|sn| st::reset_all(sn, also)).map_or(0, |_| 1)
        }
        "GetLeaderboardName" => EMPTY.as_ptr() as u64,
        _ => 0,
    }
}

/// Unknown slots are logged once each (some are polled every frame).
fn first_time(iface: usize, slot: usize) -> bool {
    static SEEN: Mutex<Vec<(usize, usize)>> = Mutex::new(Vec::new());
    let Ok(mut seen) = SEEN.lock() else {
        return false;
    };
    if seen.contains(&(iface, slot)) {
        return false;
    }
    seen.push((iface, slot));
    true
}

fn cstr(p: usize) -> String {
    if p == 0 {
        return String::new();
    }
    // SAFETY: the game passes a NUL-terminated string.
    unsafe { std::ffi::CStr::from_ptr(p as *const std::ffi::c_char) }
        .to_string_lossy()
        .into_owned()
}

/// Called by every trampoline.
pub fn dispatch(slot: usize, fr: &mut Frame) -> u64 {
    let (i, first) = match index(fr.x[0]) {
        Some(i) => (i, 1),
        // x86_64 returns big structs through a hidden pointer in rdi, which moves `this` to rsi.
        None => match index(fr.x[1]) {
            Some(i) if cfg!(target_arch = "x86_64") => {
                let Some(f) = IFACES[i].get() else { return 0 };
                log(&format!(
                    "{}::slot {slot} (struct return) not handled",
                    f.name
                ));
                return fr.x[0];
            }
            _ => return 0,
        },
    };
    let Some(f) = IFACES[i].get() else { return 0 };
    let method = f.names.get(slot).copied().flatten();
    let mut a = Args {
        fr,
        i: first,
        si: 0,
        fi: 0,
    };
    let v = handle(&f.name, method.unwrap_or("?"), &mut a);
    if crate::trace() || (method.is_none() && first_time(i, slot)) {
        log(&format!(
            "{}::{} (slot {slot}) -> {v:#x}",
            f.name,
            method.unwrap_or("?")
        ));
    }
    v
}

fn handle(iface: &str, name: &str, a: &mut Args) -> u64 {
    let s = session();
    match (iface, name) {
        ("ISteamClient", "CreateSteamPipe") => 1,
        ("ISteamClient", "BReleaseSteamPipe") | ("ISteamClient", "BShutdownIfAllPipesClosed") => 1,
        ("ISteamClient", "ConnectToGlobalUser") => {
            // SteamServersConnected_t (101, empty): "you are online".
            callbacks::push(1, 101, &[]);
            // Newer SDKs expect stats without asking: start loading them now.
            crate::stats::start_load(0);
            1
        }
        ("ISteamClient", "CreateLocalUser") => {
            let out_pipe = a.ptr();
            if out_pipe != 0 {
                // SAFETY: the game passes an HSteamPipe* to fill.
                unsafe { *(out_pipe as *mut i32) = 2 };
            }
            callbacks::push(2, 101, &[]);
            2
        }
        ("ISteamClient", n) if n.starts_with("GetISteam") => {
            // (user, pipe, version) or (pipe, version): handles are small ints, the version a pointer.
            let ver = (0..3).map(|_| a.ptr()).find(|&p| p > 0x10000).unwrap_or(0);
            let v = cstr(ver);
            if v.is_empty() {
                return 0;
            }
            object(&v) as u64
        }

        ("ISteamUser", "GetHSteamUser") | ("ISteamUser", "BLoggedOn") => 1,
        ("ISteamUser", "GetSteamID") => s.steamid,
        ("ISteamUser", "GetPlayerSteamLevel") => 1,

        ("ISteamUtils", "GetSecondsSinceAppActive")
        | ("ISteamUtils", "GetSecondsSinceComputerActive") => s.started.elapsed().as_secs(),
        ("ISteamUtils", "GetConnectedUniverse") => 1,
        ("ISteamUtils", "GetIPCountry") => US.as_ptr() as u64,
        ("ISteamUtils", "GetAppID") => s.appid as u64,
        ("ISteamUtils", "GetSteamUILanguage") => s.lang.as_ptr() as u64,

        ("ISteamApps", "BIsSubscribed")
        | ("ISteamApps", "BIsSubscribedApp")
        | ("ISteamApps", "BIsAppInstalled") => 1,
        ("ISteamApps", "GetCurrentGameLanguage") | ("ISteamApps", "GetAvailableGameLanguages") => {
            s.lang.as_ptr() as u64
        }
        ("ISteamApps", "GetAppOwner") => s.steamid,
        ("ISteamApps", "GetAppBuildId") => 1,

        ("ISteamFriends", "GetPersonaName") => s.persona.as_ptr() as u64,
        ("ISteamFriends", "GetPersonaState") => 1,

        ("ISteamUserStats", n) => user_stats(n, a),
        ("ISteamUtils", "IsAPICallCompleted") => {
            let (call, failed) = (a.u64(), a.ptr());
            let state = callbacks::call_state(call);
            if failed != 0 {
                // SAFETY: bool* out-param from the game.
                unsafe { *(failed as *mut u8) = u8::from(state.is_none()) };
            }
            u64::from(state == Some(true))
        }
        ("ISteamUtils", "GetAPICallResult") => {
            let (call, buf, size, expected, failed) =
                (a.u64(), a.ptr(), a.u32() as i32, a.u32() as i32, a.ptr());
            // SAFETY: the game's result buffer of `size` bytes and bool* out-param.
            let ok = unsafe { callbacks::take_result(call, buf as *mut u8, size, expected) };
            if failed != 0 {
                // SAFETY: as above.
                unsafe { *(failed as *mut u8) = u8::from(!ok) };
            }
            u64::from(ok)
        }
        ("ISteamController", "Init")
        | ("ISteamController", "Shutdown")
        | ("ISteamInput", "Init")
        | ("ISteamInput", "Shutdown") => 1,

        (_, n) if STR_METHODS.contains(&n) => EMPTY.as_ptr() as u64,
        _ => 0,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn version_strings_map_to_interfaces() {
        assert_eq!(iface_name("SteamUser024"), Some("ISteamUser"));
        assert_eq!(iface_name("SteamClient023"), Some("ISteamClient"));
        assert_eq!(
            iface_name("STEAMUSERSTATS_INTERFACE_VERSION013"),
            Some("ISteamUserStats")
        );
        assert_eq!(
            iface_name("STEAMAPPS_INTERFACE_VERSION008"),
            Some("ISteamApps")
        );
        assert_eq!(iface_name("SteamNetworkingSockets012"), None);
    }

    #[test]
    fn objects_are_reused_and_recognised() {
        let a = object("SteamUtils010");
        assert_eq!(object("SteamUtils011"), a);
        assert_ne!(object("SteamNetworkingUtils004"), a);
        assert!(index(a as u64).is_some());
        assert!(index(a as u64 + 1).is_none());
        assert!(index(0).is_none());
        // Each object points at the shared trampoline vtable.
        // SAFETY: `a` is the address of one of our AtomicUsize objects.
        assert_eq!(unsafe { *(a as *const usize) }, vtable());
    }

    #[test]
    fn args_come_from_registers_then_stack() {
        let mut fr = Frame {
            x: [0; 8],
            f: [0; 8],
            x8: 0,
            stack: std::ptr::null(),
        };
        fr.x[1] = 11;
        fr.x[2] = 22;
        let mut a = Args {
            fr: &fr,
            i: 1,
            si: 0,
            fi: 0,
        };
        assert_eq!((a.u64(), a.ptr()), (11, 22));
        let stack = [7u64, 8];
        fr.stack = stack.as_ptr();
        let mut a = Args {
            fr: &fr,
            i: INT_REGS,
            si: 0,
            fi: 0,
        };
        assert_eq!((a.u64(), a.u64()), (7, 8));
    }
}
