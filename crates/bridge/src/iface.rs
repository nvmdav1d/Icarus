//! What each interface method does. Anything not listed returns 0 / false / an empty value.
use crate::callbacks;
use crate::lay::{self, Method};
use crate::log::Line;
use crate::state::{seconds_since_start, session};
use crate::stubs::object;

#[cfg(target_arch = "x86")]
pub type W = u32;
#[cfg(target_arch = "x86_64")]
pub type W = u64;

/// Reads a method's arguments in order. On 32-bit a 64-bit value takes two words; on 64-bit every
/// argument takes one slot.
pub struct Args {
    p: *const W,
    /// 64-bit only: xmm1..xmm3 as raw 64-bit values, indexed like the argument position.
    f: *const u64,
    i: usize,
}

impl Args {
    pub fn new(p: *const W, f: *const u64) -> Self {
        Args { p, f, i: 0 }
    }
    /// A 32-bit float argument, returned as its raw bits. On 64-bit the first three non-`this`
    /// arguments of float type live in xmm1..xmm3.
    pub fn f32_bits(&mut self) -> u32 {
        #[cfg(target_arch = "x86_64")]
        {
            if self.i < 3 {
                let v = unsafe { *self.f.add(self.i) } as u32;
                self.i += 1;
                return v;
            }
        }
        self.u32()
    }
    pub fn u32(&mut self) -> u32 {
        let v = unsafe { *self.p.add(self.i) } as u32;
        self.i += 1;
        v
    }
    pub fn ptr(&mut self) -> usize {
        let v = unsafe { *self.p.add(self.i) } as usize;
        self.i += 1;
        v
    }
    #[cfg(target_arch = "x86")]
    pub fn u64(&mut self) -> u64 {
        let (lo, hi) = unsafe { (*self.p.add(self.i) as u64, *self.p.add(self.i + 1) as u64) };
        self.i += 2;
        lo | (hi << 32)
    }
    #[cfg(target_arch = "x86_64")]
    pub fn u64(&mut self) -> u64 {
        let v = unsafe { *self.p.add(self.i) };
        self.i += 1;
        v
    }
}

static mut SEEN: [u64; 128] = [0; 128];

fn first_time(iface: usize, slot: u16) -> bool {
    let bit = iface * 200 + slot as usize;
    let (w, b) = (bit / 64, bit % 64);
    unsafe {
        let seen = &mut *core::ptr::addr_of_mut!(SEEN);
        if w >= seen.len() || seen[w] & (1 << b) != 0 {
            return false;
        }
        seen[w] |= 1 << b;
    }
    true
}

fn norm_letters(p: usize, out: &mut [u8; 48]) -> usize {
    let mut n = 0;
    let p = p as *const u8;
    unsafe {
        let mut i = 0;
        while *p.add(i) != 0 && i < 120 {
            let c = *p.add(i);
            if c.is_ascii_alphabetic() && n < 48 {
                out[n] = c.to_ascii_uppercase();
                n += 1;
            }
            i += 1;
        }
    }
    // old-style "STEAMAPPS_INTERFACE_VERSION008" -> drop the suffix
    let suf = b"INTERFACEVERSION";
    if n > suf.len() && &out[n - suf.len()..n] == suf {
        n -= suf.len();
    }
    n
}

/// Interface for a version string like "SteamUser019" or "STEAMAPPS_INTERFACE_VERSION008".
pub fn iface_from_version(p: usize) -> Option<usize> {
    let mut buf = [0u8; 48];
    let n = norm_letters(p, &mut buf);
    for (i, f) in lay::get().iter().enumerate() {
        let name = f.name.as_bytes(); // "ISteamUser"
        if name.len() - 1 == n && name[1..].iter().zip(&buf[..n]).all(|(a, b)| a.to_ascii_uppercase() == *b) {
            return Some(i);
        }
    }
    None
}

static EMPTY: &[u8] = b"\0";

/// Methods that return `const char*`: an empty string is safe, null is not.
const STR_METHODS: &[&str] = &[
    "GetFriendPersonaName",
    "GetFriendPersonaNameHistory",
    "GetPlayerNickname",
    "GetFriendsGroupName",
    "GetClanName",
    "GetClanTag",
    "GetFriendRichPresence",
    "GetFriendRichPresenceKeyByIndex",
    "GetLobbyData",
    "GetLobbyMemberData",
    "GetFileNameAndSize",
    "GetLaunchQueryParam",
    "GetAchievementName",
    "GetAchievementDisplayAttribute",
    "GetLeaderboardName",
    "GetStringForDigitalActionName",
    "GetStringForAnalogActionName",
    "GetStringForXboxOrigin",
    "GetGlyphForXboxOrigin",
    "GetStringForActionOrigin",
    "GetGlyphForActionOrigin",
];
static US: &[u8] = b"US\0";

/// Newer SDKs name the overloads explicitly; fold them onto the names the handlers use.
fn canon(n: &str) -> &str {
    match n {
        "GetStatInt32" | "GetStatFloat" => "GetStat",
        "SetStatInt32" => "SetStat",
        "SetStatFloat" => "SetStat0",
        o => o,
    }
}

struct CachedTicket {
    appid: u32,
    i_app_id: u32,
    i_steam_id: u32,
    i_signature: u32,
    cb_signature: u32,
    bytes: alloc::vec::Vec<u8>,
}

static mut TICKETS: alloc::vec::Vec<CachedTicket> = alloc::vec::Vec::new();

fn read_u32(b: &[u8], off: usize) -> Option<u32> {
    let s = b.get(off..off + 4)?;
    Some(u32::from_le_bytes([s[0], s[1], s[2], s[3]]))
}

fn fetch_ticket(appid: u32) -> Option<&'static CachedTicket> {
    unsafe {
        let list = &mut *core::ptr::addr_of_mut!(TICKETS);
        if let Some(i) = list.iter().position(|t| t.appid == appid) {
            return Some(&list[i]);
        }
        let reply = crate::net::request(3, &appid.to_le_bytes())?;
        if reply.first().copied() != Some(1) {
            return None;
        }
        let i_app_id = read_u32(&reply, 1)?;
        let i_steam_id = read_u32(&reply, 5)?;
        let i_signature = read_u32(&reply, 9)?;
        let cb_signature = read_u32(&reply, 13)?;
        let len = read_u32(&reply, 17)? as usize;
        let bytes = reply.get(21..21 + len)?.to_vec();
        list.push(CachedTicket {
            appid,
            i_app_id,
            i_steam_id,
            i_signature,
            cb_signature,
            bytes,
        });
        list.last()
    }
}

fn get_app_ownership_ticket(
    n_appid: u32,
    pv_buf: usize,
    cb_buf: usize,
    pi_app: usize,
    pi_steam: usize,
    pi_sig: usize,
    pcb_sig: usize,
) -> u64 {
    let Some(t) = fetch_ticket(n_appid) else {
        return 0;
    };
    if pv_buf == 0 || cb_buf < t.bytes.len() {
        return 0;
    }
    unsafe {
        core::ptr::copy_nonoverlapping(t.bytes.as_ptr(), pv_buf as *mut u8, t.bytes.len());
        if pi_app != 0 {
            *(pi_app as *mut u32) = t.i_app_id;
        }
        if pi_steam != 0 {
            *(pi_steam as *mut u32) = t.i_steam_id;
        }
        if pi_sig != 0 {
            *(pi_sig as *mut u32) = t.i_signature;
        }
        if pcb_sig != 0 {
            *(pcb_sig as *mut u32) = t.cb_signature;
        }
    }
    t.bytes.len() as u64
}

static mut ENCRYPTED_TICKET: alloc::vec::Vec<u8> = alloc::vec::Vec::new();

fn request_encrypted_app_ticket(p_data: usize, cb_data: usize) -> u64 {
    let userdata = if p_data != 0 && cb_data > 0 && cb_data <= 4096 {
        unsafe { core::slice::from_raw_parts(p_data as *const u8, cb_data) }
    } else {
        &[]
    };
    let eresult: i32 = match crate::net::request(4, userdata) {
        Some(reply) if reply.first().copied() == Some(1) => {
            if let Some(len) = read_u32(&reply, 1).map(|n| n as usize) {
                if let Some(bytes) = reply.get(5..5 + len) {
                    unsafe {
                        let buf = &mut *core::ptr::addr_of_mut!(ENCRYPTED_TICKET);
                        buf.clear();
                        buf.extend_from_slice(bytes);
                    }
                    1 // k_EResultOK
                } else {
                    2
                }
            } else {
                2
            }
        }
        Some(reply) => read_u32(&reply, 1).map_or(2, |r| r as i32),
        None => 2,
    };
    let call = callbacks::next_call();
    // EncryptedAppTicketResponse_t { EResult m_eResult } (callback 154)
    callbacks::push(1, 154, &eresult.to_le_bytes(), call);
    call
}

fn get_encrypted_app_ticket(p_ticket: usize, cb_max: usize, pcb_ticket: usize) -> u64 {
    unsafe {
        let buf = &*core::ptr::addr_of!(ENCRYPTED_TICKET);
        if buf.is_empty() {
            return 0;
        }
        if pcb_ticket != 0 {
            *(pcb_ticket as *mut u32) = buf.len() as u32;
        }
        if p_ticket == 0 || cb_max < buf.len() {
            return 0;
        }
        core::ptr::copy_nonoverlapping(buf.as_ptr(), p_ticket as *mut u8, buf.len());
    }
    1
}

pub fn handle(iface: usize, m: Option<&Method>, slot: u16, _this: usize, a: &mut Args) -> u64 {
    let name = m.map_or("?", |m| m.name.as_str());
    let iname = lay::get()[iface].name.as_str();
    let sret = m.is_some_and(|m| m.sret);
    let out = if sret { Some(a.ptr()) } else { None };
    let s = session();

    let name = canon(name);
    let v: u64 = match (iname, name) {
        // ---- ISteamClient ----
        ("ISteamClient", "CreateSteamPipe") => 1,
        ("ISteamClient", "BReleaseSteamPipe") => 1,
        ("ISteamClient", "ConnectToGlobalUser") => {
            // SteamServersConnected_t (callback 101, empty): "you are online".
            callbacks::push(1, 101, &[], 0);
            1
        }
        ("ISteamClient", "CreateLocalUser") => {
            // CreateLocalUser(HSteamPipe* out_pipe, EAccountType): hands the pipe back through the pointer.
            let out_pipe = a.ptr();
            if out_pipe != 0 {
                unsafe { *(out_pipe as *mut i32) = 2 };
            }
            // The game-server half is told it is connected, too.
            callbacks::push(2, 101, &[], 0);
            2
        }
        ("ISteamClient", "BShutdownIfAllPipesClosed") => 1,
        ("ISteamClient", "GetISteamGenericInterface") => {
            let (_u, _p, ver) = (a.u32(), a.u32(), a.ptr());
            let r = iface_from_version(ver).map_or(0, object) as u64;
            Line::new().s("  generic interface ").cstr(ver).s(" -> ").hex(r).emit();
            r
        }
        ("ISteamClient", n) if n.starts_with("GetISteam") => {
            // (user, pipe, version) or (pipe, version): the version string is the last argument.
            let words = m.map_or(3, |m| m.words) as usize;
            let mut last = 0;
            for _ in 0..words {
                last = a.ptr();
            }
            match lay::get().iter().position(|f| f.name.len() > 6 && f.name[6..] == n[9..]) {
                Some(i) => {
                    Line::new().s("  ").s(n).s(" ").cstr(last).emit();
                    object(i) as u64
                }
                None => 0,
            }
        }

        // ---- ISteamUser ----
        ("ISteamUser", "GetHSteamUser") => 1,
        ("ISteamUser", "BLoggedOn") => 1,
        ("ISteamUser", "GetSteamID") => s.steamid,
        ("ISteamUser", "GetPlayerSteamLevel") => 1,
        ("ISteamUser", "RequestEncryptedAppTicket") => {
            let (p_data, cb_data) = (a.ptr(), a.u32() as usize);
            request_encrypted_app_ticket(p_data, cb_data)
        }
        ("ISteamUser", "GetEncryptedAppTicket") => {
            let (p_ticket, cb_max, pcb_ticket) = (a.ptr(), a.u32() as usize, a.ptr());
            get_encrypted_app_ticket(p_ticket, cb_max, pcb_ticket)
        }

        // ---- ISteamUtils ----
        ("ISteamUtils", "GetSecondsSinceAppActive") | ("ISteamUtils", "GetSecondsSinceComputerActive") => seconds_since_start() as u64,
        ("ISteamUtils", "GetConnectedUniverse") => 1,
        ("ISteamUtils", "GetServerRealTime") => 0,
        ("ISteamUtils", "GetIPCountry") => US.as_ptr() as u64,
        ("ISteamUtils", "GetAppID") => s.appid as u64,
        ("ISteamUtils", "GetSteamUILanguage") => s.lang.as_ptr() as u64,
        ("ISteamUtils", "IsAPICallCompleted") => {
            let (call, pb_failed) = (a.u64(), a.ptr() as *mut u8);
            unsafe { callbacks::is_call_completed(call, pb_failed) as u64 }
        }
        ("ISteamUtils", "GetAPICallFailureReason") => 0,
        ("ISteamUtils", "GetAPICallResult") => {
            let (call, p_cb, cub_cb, expected, pb_failed) =
                (a.u64(), a.ptr() as *mut u8, a.u32() as i32, a.u32() as i32, a.ptr() as *mut u8);
            unsafe {
                callbacks::get_call_result(call, p_cb, cub_cb, expected, pb_failed, core::ptr::null_mut()) as u64
            }
        }

        // ---- ISteamApps ----
        ("ISteamApps", "BIsSubscribed") | ("ISteamApps", "BIsSubscribedApp") | ("ISteamApps", "BIsAppInstalled") => 1,
        ("ISteamApps", "GetCurrentGameLanguage") => s.lang.as_ptr() as u64,
        ("ISteamApps", "GetAvailableGameLanguages") => s.lang.as_ptr() as u64,
        ("ISteamApps", "GetAppOwner") => s.steamid,
        ("ISteamApps", "GetAppBuildId") => 1,

        // ---- ISteamAppTicket ----
        ("ISteamAppTicket", "GetAppOwnershipTicketData") => {
            let (n_appid, pv_buf, cb_buf, pi_app, pi_steam, pi_sig, pcb_sig) = (
                a.u32(),
                a.ptr(),
                a.u32() as usize,
                a.ptr(),
                a.ptr(),
                a.ptr(),
                a.ptr(),
            );
            get_app_ownership_ticket(n_appid, pv_buf, cb_buf, pi_app, pi_steam, pi_sig, pcb_sig)
        }

        // ---- ISteamController (Steam Input): initialises, but no controllers ----
        ("ISteamController", "Init") | ("ISteamController", "Shutdown") => 1,

        // ---- ISteamFriends ----
        ("ISteamFriends", "GetPersonaName") => s.persona.as_ptr() as u64,
        ("ISteamFriends", "GetPersonaState") => 1,

        // ---- ISteamUserStats ----
        ("ISteamUserStats", "RequestCurrentStats") => {
            // UserStatsReceived_t { gameID u64, result i32, steamIDUser u64 }, packed to 8.
            let ok = crate::stats::load();
            let mut p = [0u8; 24];
            p[0..8].copy_from_slice(&(s.appid as u64).to_le_bytes());
            p[8..12].copy_from_slice(&(if ok { 1i32 } else { 2 }).to_le_bytes());
            p[16..24].copy_from_slice(&s.steamid.to_le_bytes());
            callbacks::push(1, 1101, &p, 0);
            1
        }
        // GetStat0 / GetStat are the float and int overloads: both copy the same 4 bytes.
        ("ISteamUserStats", "GetStat") | ("ISteamUserStats", "GetStat0") => {
            let (name, out) = (a.ptr(), a.ptr());
            match crate::stats::find_stat(name) {
                Some(st) if out != 0 => {
                    unsafe { *(out as *mut u32) = st.value };
                    1
                }
                _ => 0,
            }
        }
        ("ISteamUserStats", "SetStat") | ("ISteamUserStats", "SetStat0") => {
            let nptr = a.ptr();
            // SetStat0 is the float overload (an xmm register on 64-bit); SetStat takes an int.
            let v = if name == "SetStat0" { a.f32_bits() } else { a.u32() };
            match crate::stats::find_stat(nptr) {
                Some(st) => {
                    st.value = v;
                    st.dirty = true;
                    1
                }
                None => 0,
            }
        }
        ("ISteamUserStats", "GetAchievement") => {
            let (name, out) = (a.ptr(), a.ptr());
            match crate::stats::find_ach(name) {
                Some(ac) => {
                    if out != 0 {
                        unsafe { *(out as *mut u8) = (ac.unlock != 0) as u8 };
                    }
                    1
                }
                None => 0,
            }
        }
        ("ISteamUserStats", "GetAchievementAndUnlockTime") => {
            let (name, out, time) = (a.ptr(), a.ptr(), a.ptr());
            match crate::stats::find_ach(name) {
                Some(ac) => {
                    if out != 0 {
                        unsafe { *(out as *mut u8) = (ac.unlock != 0) as u8 };
                    }
                    if time != 0 {
                        unsafe { *(time as *mut u32) = ac.unlock };
                    }
                    1
                }
                None => 0,
            }
        }
        ("ISteamUserStats", "SetAchievement") => crate::stats::set_achievement(a.ptr(), true) as u64,
        ("ISteamUserStats", "ClearAchievement") => crate::stats::set_achievement(a.ptr(), false) as u64,
        ("ISteamUserStats", "GetNumAchievements") => crate::stats::snap().map_or(0, |sn| sn.achs.len() as u64),
        ("ISteamUserStats", "GetAchievementName") => {
            let i = a.u32() as usize;
            crate::stats::snap().and_then(|sn| sn.achs.get(i)).map_or(EMPTY.as_ptr() as u64, |ac| ac.name.as_ptr() as u64)
        }
        ("ISteamUserStats", "GetAchievementDisplayAttribute") => {
            let (name, key) = (a.ptr(), a.ptr());
            let key = unsafe { crate::util::cstr_bytes(key) };
            match crate::stats::find_ach(name) {
                Some(ac) if key == b"name" => ac.display.as_ptr() as u64,
                Some(ac) if key == b"desc" => ac.desc.as_ptr() as u64,
                Some(ac) if key == b"hidden" => (if ac.hidden { b"1\0".as_ptr() } else { b"0\0".as_ptr() }) as u64,
                _ => EMPTY.as_ptr() as u64,
            }
        }
        ("ISteamUserStats", "IndicateAchievementProgress") => 1,
        ("ISteamUserStats", "StoreStats") => {
            let ok = crate::stats::store();
            // UserStatsStored_t { gameID u64, result i32 }
            let mut p = [0u8; 16];
            p[0..8].copy_from_slice(&(s.appid as u64).to_le_bytes());
            p[8..12].copy_from_slice(&(if ok { 1i32 } else { 2 }).to_le_bytes());
            callbacks::push(1, 1102, &p, 0);
            if ok {
                if let Some(sn) = crate::stats::snap() {
                    for ac in sn.achs.iter_mut().filter(|x| x.fresh) {
                        ac.fresh = false;
                        // UserAchievementStored_t { gameID u64, bGroupAchievement bool, name[128], cur u32, max u32 }
                        let mut q = [0u8; 152];
                        q[0..8].copy_from_slice(&(s.appid as u64).to_le_bytes());
                        let n = (ac.name.len() - 1).min(127);
                        q[9..9 + n].copy_from_slice(&ac.name[..n]);
                        callbacks::push(1, 1103, &q, 0);
                    }
                }
            }
            1
        }
        ("ISteamUserStats", "ResetAllStats") => {
            let also_ach = a.u32() & 0xff != 0;
            if let Some(sn) = crate::stats::snap() {
                for st in sn.stats.iter_mut() {
                    if st.kind != 3 || also_ach {
                        st.value = 0;
                        st.dirty = true;
                    }
                }
                if also_ach {
                    for ac in sn.achs.iter_mut() {
                        ac.unlock = 0;
                        ac.fresh = false;
                    }
                }
            }
            1
        }

        // ---- ISteamRemoteStorage: local files, see cloud.rs ----
        ("ISteamRemoteStorage", "FileWrite") => {
            let (n, d, c) = (a.ptr(), a.ptr(), a.u32());
            crate::cloud::write(n, d, c as i32) as u64
        }
        ("ISteamRemoteStorage", "FileRead") => {
            let (n, b, c) = (a.ptr(), a.ptr(), a.u32());
            crate::cloud::read(n, b, c as i32) as u64
        }
        ("ISteamRemoteStorage", "FileDelete") => crate::cloud::delete(a.ptr()) as u64,
        ("ISteamRemoteStorage", "FileForget") => 1,
        ("ISteamRemoteStorage", "FileExists") | ("ISteamRemoteStorage", "FilePersisted") => crate::cloud::stat(a.ptr()).is_some() as u64,
        ("ISteamRemoteStorage", "GetFileSize") => crate::cloud::stat(a.ptr()).map_or(0, |(sz, _)| sz as u64),
        ("ISteamRemoteStorage", "GetFileTimestamp") => crate::cloud::stat(a.ptr()).map_or(0, |(_, t)| t),
        ("ISteamRemoteStorage", "GetFileCount") => crate::cloud::list().len() as u64,
        ("ISteamRemoteStorage", "GetFileNameAndSize") => {
            let (i, size_out) = (a.u32() as usize, a.ptr());
            match crate::cloud::list().get(i) {
                Some(e) => {
                    if size_out != 0 {
                        unsafe { *(size_out as *mut i32) = e.size };
                    }
                    e.name.as_ptr() as u64
                }
                None => EMPTY.as_ptr() as u64,
            }
        }
        ("ISteamRemoteStorage", "GetQuota") => {
            let (total, avail) = (a.ptr(), a.ptr());
            unsafe {
                if total != 0 {
                    *(total as *mut u64) = 1 << 30;
                }
                if avail != 0 {
                    *(avail as *mut u64) = 1 << 30;
                }
            }
            1
        }
        ("ISteamRemoteStorage", "IsCloudEnabledForAccount") | ("ISteamRemoteStorage", "IsCloudEnabledForApp") => 1,
        ("ISteamRemoteStorage", "FileWriteStreamOpen") => crate::cloud::stream_open(a.ptr()),
        ("ISteamRemoteStorage", "FileWriteStreamWriteChunk") => {
            let (h, d, c) = (a.u64(), a.ptr(), a.u32());
            crate::cloud::stream_write(h, d, c as i32) as u64
        }
        ("ISteamRemoteStorage", "FileWriteStreamClose") => crate::cloud::stream_close(a.u64(), true) as u64,
        ("ISteamRemoteStorage", "FileWriteStreamCancel") => crate::cloud::stream_close(a.u64(), false) as u64,

        (_, n) if STR_METHODS.contains(&n) => EMPTY.as_ptr() as u64,

        _ => 0,
    };

    if first_time(iface, slot) || s.trace {
        Line::new().s(iname).s("::").s(name).s(" -> ").hex(v).emit();
    }
    let _ = (EMPTY, slot);
    match out {
        Some(o) => {
            unsafe { *(o as *mut u64) = v };
            o as u64
        }
        None => v,
    }
}
