//! steamclient.dylib for native Mac games. The game's own libsteam_api finds it through the Mach
//! service steamac-ipcd answers (crates/ipcd), dlopens it and asks for `SteamClient0xx`. We answer
//! as the signed-in user the engine passes in (STEAMAC_STEAMID, STEAMAC_PERSONA, STEAMAC_APPID,
//! STEAMAC_LANG), the Mac counterpart of crates/bridge. No emulation: no session = no answers.
//! Logs go to stderr, which runner::native writes to the per-launch log.
use std::ffi::{c_char, c_void, CStr};
use std::sync::OnceLock;
use std::time::Instant;

mod callbacks;
mod iface;
mod net;
mod slots;
mod stats;
mod tramp;

pub struct Session {
    pub steamid: u64,
    pub appid: u32,
    /// NUL-terminated.
    pub persona: Vec<u8>,
    pub lang: Vec<u8>,
    pub started: Instant,
    pub trace: bool,
    /// Localhost port and shared secret of the engine's link (0 = no link).
    pub port: u16,
    pub token: u64,
}

fn env_or(name: &str, default: &str) -> String {
    std::env::var(name)
        .ok()
        .filter(|v| !v.is_empty())
        .unwrap_or_else(|| default.to_string())
}

fn nul(s: String) -> Vec<u8> {
    let mut v: Vec<u8> = s.into_bytes().into_iter().filter(|&b| b != 0).collect();
    v.push(0);
    v
}

pub fn session() -> &'static Session {
    static S: OnceLock<Session> = OnceLock::new();
    S.get_or_init(|| {
        let num = |n: &str| env_or(n, "0").parse::<u64>().unwrap_or(0);
        let appid = match num("STEAMAC_APPID") {
            0 => num("SteamAppId"),
            a => a,
        };
        Session {
            steamid: num("STEAMAC_STEAMID"),
            appid: appid as u32,
            persona: nul(env_or("STEAMAC_PERSONA", "Player")),
            lang: nul(env_or("STEAMAC_LANG", "english")),
            started: Instant::now(),
            trace: num("STEAMAC_TRACE") != 0,
            port: num("STEAMAC_PORT") as u16,
            token: num("STEAMAC_TOKEN"),
        }
    })
}

fn trace() -> bool {
    session().trace
}

fn log(msg: &str) {
    eprintln!("[steamac] {msg}");
}

/// # Safety
/// `name` is a C string or null; `code` is null or writable.
#[no_mangle]
pub unsafe extern "C" fn CreateInterface(name: *const c_char, code: *mut i32) -> *mut c_void {
    if !code.is_null() {
        *code = 0;
    }
    if name.is_null() {
        return std::ptr::null_mut();
    }
    let v = CStr::from_ptr(name).to_string_lossy();
    let s = session();
    log(&format!(
        "CreateInterface {v} (steamid {} appid {})",
        s.steamid, s.appid
    ));
    // libsteam_api asks for SteamClient017 first for its crash reporter. Our slot map comes from
    // its current (newer) wrappers, so serving 017 with it would call the wrong methods.
    // shortcut: an old SDK whose real client version is 017 gets nothing; handle when we meet one.
    if v == "SteamClient017" || iface::iface_name(&v) != Some("ISteamClient") {
        return std::ptr::null_mut();
    }
    iface::object(&v) as *mut c_void
}

#[no_mangle]
pub extern "C" fn Steam_ReleaseThreadLocalMemory(_thread_exit: bool) {}

/// # Safety
/// Pointers from libsteam_api: null or writable.
#[no_mangle]
pub unsafe extern "C" fn Steam_BGetCallback(
    pipe: i32,
    msg: *mut callbacks::CallbackMsg,
    call: *mut i32,
) -> bool {
    callbacks::pop(pipe, msg, call)
}

#[no_mangle]
pub extern "C" fn Steam_FreeLastCallback(_pipe: i32) -> bool {
    true
}

#[no_mangle]
/// # Safety
/// `buf` is null or valid for `size` bytes; `failed` is null or writable.
pub unsafe extern "C" fn Steam_GetAPICallResult(
    _pipe: i32,
    call: u64,
    buf: *mut c_void,
    size: i32,
    expected: i32,
    failed: *mut bool,
) -> bool {
    let ok = callbacks::take_result(call, buf as *mut u8, size, expected);
    if !failed.is_null() {
        *failed = !ok;
    }
    ok
}

#[no_mangle]
pub extern "C" fn Steam_IsKnownInterface(_version: *const c_char) -> bool {
    true
}

/// # Safety
/// `version` is a C string or null.
#[no_mangle]
pub unsafe extern "C" fn Steam_NotifyMissingInterface(_pipe: i32, version: *const c_char) {
    if !version.is_null() {
        log(&format!(
            "missing interface {}",
            CStr::from_ptr(version).to_string_lossy()
        ));
    }
}

// Crash-reporter hooks libsteam_api looks up; we report nothing.
#[no_mangle]
pub extern "C" fn Breakpad_SteamMiniDumpInit() -> u64 {
    0
}
#[no_mangle]
pub extern "C" fn Breakpad_SteamSendMiniDump() -> u64 {
    0
}
#[no_mangle]
pub extern "C" fn Breakpad_SteamSetAppID() -> u64 {
    0
}
#[no_mangle]
pub extern "C" fn Breakpad_SteamSetSteamID() -> u64 {
    0
}
#[no_mangle]
pub extern "C" fn Breakpad_SteamWriteMiniDumpSetComment() -> u64 {
    0
}
#[no_mangle]
pub extern "C" fn Breakpad_SteamWriteMiniDumpUsingExceptionInfoWithBuildId() -> u64 {
    0
}
