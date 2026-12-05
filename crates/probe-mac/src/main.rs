//! Mac test "game" for the Steamworks bridge.
//!   probe-mac ipc          do the same Mach lookup + messages libsteam_api does, print the answers
//!   probe-mac api <dylib>  dlopen a real libsteam_api.dylib and run SteamAPI_InitFlat + basics
//! Prints PASS/FAIL lines and "ALL PASS" like crates/probe. Set SteamAppId (e.g. 480) first, or
//! libsteam_api may try to relaunch through Steam.
use std::ffi::{c_char, c_void, CStr, CString};
use std::process::ExitCode;

struct Checks(bool);

impl Checks {
    fn check(&mut self, name: &str, ok: bool, detail: impl std::fmt::Display) {
        println!("{} {name}: {detail}", if ok { "PASS" } else { "FAIL" });
        self.0 &= ok;
    }
}

fn ipc(c: &mut Checks) {
    match ipcd::query() {
        Ok((version, pid, path)) => {
            // SAFETY: signal 0 only checks that the process exists.
            let alive = unsafe { libc::kill(pid as i32, 0) } == 0;
            c.check("version", version > 0x67, format!("{version:#x}"));
            c.check(
                "GetSteamPath",
                alive && path.contains('/'),
                format!("pid {pid} alive={alive} path {path}"),
            );
        }
        Err(k) => c.check(ipcd::SERVICE, false, format!("{k:#x}")),
    }
}

struct Lib(*mut c_void);

impl Lib {
    fn sym(&self, name: &str) -> Option<*mut c_void> {
        let n = CString::new(name).ok()?;
        // SAFETY: valid handle and C string.
        let p = unsafe { libc::dlsym(self.0, n.as_ptr()) };
        (!p.is_null()).then_some(p)
    }
    /// Accessor for whichever interface version this libsteam_api has, e.g. SteamAPI_SteamUser_v0xx.
    fn accessor(&self, base: &str) -> Option<*mut c_void> {
        (1..40)
            .rev()
            .find_map(|v| self.sym(&format!("{base}_v{v:03}")))
    }
}

fn api(c: &mut Checks, path: &str) {
    let Ok(p) = CString::new(path) else { return };
    // SAFETY: plain dlopen of the given library.
    let h = unsafe { libc::dlopen(p.as_ptr(), libc::RTLD_NOW) };
    if h.is_null() {
        // SAFETY: dlerror returns a C string or null.
        let e = unsafe { libc::dlerror() };
        let msg = if e.is_null() {
            String::new()
        } else {
            unsafe { CStr::from_ptr(e) }.to_string_lossy().into_owned()
        };
        return c.check("dlopen libsteam_api", false, msg);
    }
    let lib = Lib(h);
    c.check("dlopen libsteam_api", true, path);
    // SAFETY (all calls below): exported C functions of libsteam_api with these signatures.
    unsafe {
        if let Some(f) = lib.sym("SteamAPI_IsSteamRunning") {
            let f: extern "C" fn() -> bool = std::mem::transmute(f);
            c.check("SteamAPI_IsSteamRunning", f(), "");
        }
        let Some(init) = lib.sym("SteamAPI_InitFlat") else {
            return c.check("SteamAPI_InitFlat", false, "missing export");
        };
        let init: extern "C" fn(*mut c_char) -> i32 = std::mem::transmute(init);
        let mut err = [0 as c_char; 1024];
        let r = init(err.as_mut_ptr());
        let msg = CStr::from_ptr(err.as_ptr()).to_string_lossy();
        c.check("SteamAPI_InitFlat", r == 0, format!("result {r} '{msg}'"));
        if r != 0 {
            return;
        }
        if let (Some(acc), Some(f)) = (
            lib.accessor("SteamAPI_SteamUser"),
            lib.sym("SteamAPI_ISteamUser_GetSteamID"),
        ) {
            let acc: extern "C" fn() -> *mut c_void = std::mem::transmute(acc);
            let f: extern "C" fn(*mut c_void) -> u64 = std::mem::transmute(f);
            let id = f(acc());
            let want = std::env::var("STEAMAC_STEAMID")
                .ok()
                .and_then(|s| s.parse::<u64>().ok());
            c.check("GetSteamID", id != 0 && want.is_none_or(|w| w == id), id);
        }
        if let (Some(acc), Some(f)) = (
            lib.accessor("SteamAPI_SteamFriends"),
            lib.sym("SteamAPI_ISteamFriends_GetPersonaName"),
        ) {
            let acc: extern "C" fn() -> *mut c_void = std::mem::transmute(acc);
            let f: extern "C" fn(*mut c_void) -> *const c_char = std::mem::transmute(f);
            let n = f(acc());
            let name = if n.is_null() {
                String::new()
            } else {
                CStr::from_ptr(n).to_string_lossy().into_owned()
            };
            c.check("GetPersonaName", !name.is_empty(), name);
        }
        if let (Some(acc), Some(f)) = (
            lib.accessor("SteamAPI_SteamUtils"),
            lib.sym("SteamAPI_ISteamUtils_GetAppID"),
        ) {
            let acc: extern "C" fn() -> *mut c_void = std::mem::transmute(acc);
            let f: extern "C" fn(*mut c_void) -> u32 = std::mem::transmute(f);
            let want = std::env::var("SteamAppId")
                .ok()
                .and_then(|s| s.parse::<u32>().ok())
                .unwrap_or(0);
            let got = f(acc());
            c.check("GetAppID", got != 0 && got == want, got);
        }
        if let Some(f) = lib.sym("SteamAPI_RunCallbacks") {
            let f: extern "C" fn() = std::mem::transmute(f);
            for _ in 0..10 {
                f();
                std::thread::sleep(std::time::Duration::from_millis(20));
            }
            c.check("SteamAPI_RunCallbacks", true, "10 rounds");
        }
        if let Some(f) = lib.sym("SteamAPI_Shutdown") {
            let f: extern "C" fn() = std::mem::transmute(f);
            f();
        }
    }
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let mut c = Checks(true);
    match (args.first().map(String::as_str), args.get(1)) {
        (Some("ipc"), _) => ipc(&mut c),
        (Some("api"), Some(p)) => api(&mut c, p),
        _ => {
            eprintln!("usage: probe-mac ipc | probe-mac api <libsteam_api.dylib>");
            return ExitCode::from(2);
        }
    }
    if c.0 {
        println!("ALL PASS");
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    }
}
