//! What the game may ask about the user. The Mac-side engine passes it in through environment
//! variables when it launches the game: STEAMAC_STEAMID, STEAMAC_PERSONA, STEAMAC_APPID, STEAMAC_LANG.
use windows_sys::Win32::System::Environment::GetEnvironmentVariableA;
use windows_sys::Win32::System::SystemInformation::GetTickCount;

pub struct Session {
    pub steamid: u64,
    pub appid: u32,
    pub persona: [u8; 64],
    pub lang: [u8; 32],
    pub started_ms: u32,
    /// STEAMAC_TRACE=1: log every call, not just the first of each method.
    pub trace: bool,
    /// Localhost port and shared secret of the engine's link.
    pub port: u16,
    pub token: u64,
}

pub static mut SESSION: Session = Session { steamid: 0, appid: 0, persona: [0; 64], lang: [0; 32], started_ms: 0, trace: false, port: 0, token: 0 };

fn env(name: &[u8], out: &mut [u8]) -> usize {
    unsafe { GetEnvironmentVariableA(name.as_ptr(), out.as_mut_ptr(), (out.len() - 1) as u32) as usize }
}

fn env_u64(name: &[u8]) -> u64 {
    let mut b = [0u8; 24];
    let n = env(name, &mut b).min(23);
    let mut v: u64 = 0;
    for &c in &b[..n] {
        if c.is_ascii_digit() {
            v = v.wrapping_mul(10).wrapping_add((c - b'0') as u64);
        }
    }
    v
}

pub fn init() {
    unsafe {
        let s = &mut *core::ptr::addr_of_mut!(SESSION);
        s.steamid = env_u64(b"STEAMAC_STEAMID\0");
        s.appid = env_u64(b"STEAMAC_APPID\0") as u32;
        if s.appid == 0 {
            s.appid = env_u64(b"SteamAppId\0") as u32;
        }
        if env(b"STEAMAC_PERSONA\0", &mut s.persona) == 0 {
            s.persona[..6].copy_from_slice(b"Player");
        }
        if env(b"STEAMAC_LANG\0", &mut s.lang) == 0 {
            s.lang[..7].copy_from_slice(b"english");
        }
        s.started_ms = GetTickCount();
        s.trace = env_u64(b"STEAMAC_TRACE\0") != 0;
        s.port = env_u64(b"STEAMAC_PORT\0") as u16;
        s.token = env_u64(b"STEAMAC_TOKEN\0");
    }
}

pub fn session() -> &'static Session {
    unsafe { &*core::ptr::addr_of!(SESSION) }
}

pub fn seconds_since_start() -> u32 {
    unsafe { GetTickCount().wrapping_sub(session().started_ms) / 1000 }
}
