//! Calls our steamclient like a game: create the client, get ISteamUserStats, request stats,
//! unlock an achievement, store, read it back, lock it again. Prints PASS/FAIL lines.
#![no_std]
#![no_main]

mod mem;

use core::ffi::c_void;
use windows_sys::Win32::Storage::FileSystem::WriteFile;
use windows_sys::Win32::System::Console::{GetStdHandle, STD_OUTPUT_HANDLE};
use windows_sys::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryA};
use windows_sys::Win32::System::Threading::Sleep;

#[no_mangle]
pub static _fltused: i32 = 0;

#[panic_handler]
fn panic(_: &core::panic::PanicInfo) -> ! {
    loop {}
}

fn out(s: &str) {
    unsafe {
        let mut w = 0u32;
        let h = GetStdHandle(STD_OUTPUT_HANDLE);
        WriteFile(h, s.as_ptr(), s.len() as u32, &mut w, core::ptr::null_mut());
        WriteFile(h, b"\n".as_ptr(), 1, &mut w, core::ptr::null_mut());
    }
}

// A game calls interface methods through the vtable. On 32-bit those are `thiscall`; fastcall with a
// dummy second argument has the identical register and stack-cleanup behaviour.
#[cfg(target_arch = "x86")]
macro_rules! m {
    ($ret:ty; $($a:ty),*) => { unsafe extern "fastcall" fn(*mut c_void, usize $(, $a)*) -> $ret };
}
#[cfg(target_arch = "x86_64")]
macro_rules! m {
    ($ret:ty; $($a:ty),*) => { unsafe extern "C" fn(*mut c_void $(, $a)*) -> $ret };
}
#[cfg(target_arch = "x86")]
macro_rules! call {
    ($f:expr, $this:expr $(, $a:expr)*) => { $f($this, 0 $(, $a)*) };
}
#[cfg(target_arch = "x86_64")]
macro_rules! call {
    ($f:expr, $this:expr $(, $a:expr)*) => { $f($this $(, $a)*) };
}

unsafe fn slot<T>(obj: *mut c_void, i: usize) -> T {
    let vt = *(obj as *const *const usize);
    core::mem::transmute_copy(&*vt.add(i))
}

#[repr(C)]
struct Msg {
    user: i32,
    id: i32,
    data: *mut u8,
    len: i32,
}

static mut PASS: u32 = 0;
static mut FAIL: u32 = 0;

fn check(name: &str, ok: bool) {
    unsafe {
        if ok {
            PASS += 1;
        } else {
            FAIL += 1;
        }
    }
    out(if ok { "PASS " } else { "FAIL " });
    out(name);
}

type Bgc = unsafe extern "C" fn(i32, *mut Msg, *mut i64) -> i32;

/// Poll callbacks until `id` shows up (up to ~8 s). Returns the first i32 after the 8-byte game id.
unsafe fn wait_for(bgc: Bgc, pipe: i32, id: i32) -> Option<i32> {
    let mut msg = Msg { user: 0, id: 0, data: core::ptr::null_mut(), len: 0 };
    let mut call = 0i64;
    for _ in 0..80 {
        while bgc(pipe, &mut msg, &mut call) != 0 {
            if msg.id == id && msg.len >= 12 {
                return Some(*(msg.data.add(8) as *const i32));
            }
        }
        Sleep(100);
    }
    None
}

#[no_mangle]
pub unsafe extern "C" fn main() -> i32 {
    #[cfg(target_arch = "x86")]
    let path = b"C:\\Program Files (x86)\\Steam\\steamclient.dll\0";
    #[cfg(target_arch = "x86_64")]
    let path = b"C:\\Program Files (x86)\\Steam\\steamclient64.dll\0";
    let lib = LoadLibraryA(path.as_ptr());
    check("load steamclient", !lib.is_null());
    if lib.is_null() {
        return 1;
    }
    let create: Option<unsafe extern "C" fn(*const u8, *mut i32) -> *mut c_void> = core::mem::transmute(GetProcAddress(lib, b"CreateInterface\0".as_ptr()));
    let bgc: Bgc = core::mem::transmute(GetProcAddress(lib, b"Steam_BGetCallback\0".as_ptr()));
    let Some(create) = create else { return 1 };
    let client = create(b"SteamClient017\0".as_ptr(), core::ptr::null_mut());
    check("CreateInterface SteamClient017", !client.is_null());

    let create_pipe: m!(i32;) = slot(client, 0);
    let connect: m!(i32; i32) = slot(client, 2);
    let get_stats: m!(*mut c_void; i32, i32, *const u8) = slot(client, 13);
    let get_user: m!(*mut c_void; i32, i32, *const u8) = slot(client, 5);
    let pipe = call!(create_pipe, client);
    let user = call!(connect, client, pipe);
    check("pipe and user", pipe != 0 && user != 0);

    let su = call!(get_user, client, user, pipe, b"SteamUser019\0".as_ptr());
    let logged_on: m!(u8;) = slot(su, 1);
    check("BLoggedOn", call!(logged_on, su) != 0);

    let st = call!(get_stats, client, user, pipe, b"STEAMUSERSTATS_INTERFACE_VERSION011\0".as_ptr());
    let request: m!(u8;) = slot(st, 0);
    let get_ach: m!(u8; *const u8, *mut u8) = slot(st, 6);
    let set_ach: m!(u8; *const u8) = slot(st, 7);
    let clear_ach: m!(u8; *const u8) = slot(st, 8);
    let store: m!(u8;) = slot(st, 10);
    let n_ach: m!(u32;) = slot(st, 14);

    call!(request, st);
    check("UserStatsReceived result OK", wait_for(bgc, pipe, 1101) == Some(1));
    check("achievements loaded", call!(n_ach, st) > 0);

    let name = b"ACH_WIN_ONE_GAME\0".as_ptr();
    let mut got = 0u8;
    check("GetAchievement known", call!(get_ach, st, name, &mut got) != 0);
    let before = got;
    check("starts locked", before == 0);

    check("SetAchievement", call!(set_ach, st, name) != 0);
    check("GetAchievement sees unlock", call!(get_ach, st, name, &mut got) != 0 && got == 1);
    call!(store, st);
    check("UserStatsStored result OK", wait_for(bgc, pipe, 1102) == Some(1));

    // Put the account back the way it was.
    check("ClearAchievement", call!(clear_ach, st, name) != 0);
    call!(store, st);
    check("relock stored OK", wait_for(bgc, pipe, 1102) == Some(1));
    check("GetAchievement sees lock", call!(get_ach, st, name, &mut got) != 0 && got == 0);

    // ---- cloud saves ----
    let get_rs: m!(*mut c_void; i32, i32, *const u8) = slot(client, 17);
    let rs = call!(get_rs, client, user, pipe, b"STEAMREMOTESTORAGE_INTERFACE_VERSION014\0".as_ptr());
    let file_write: m!(u8; *const u8, *const u8, i32) = slot(rs, 0);
    let file_read: m!(i32; *const u8, *mut u8, i32) = slot(rs, 1);
    let file_delete: m!(u8; *const u8) = slot(rs, 6);
    let file_exists: m!(u8; *const u8) = slot(rs, 13);
    let file_size: m!(i32; *const u8) = slot(rs, 15);
    let file_count: m!(i32;) = slot(rs, 18);
    let fname = b"saves/slot1.dat\0".as_ptr();
    let payload = b"hello cloud";
    check("cloud FileWrite", call!(file_write, rs, fname, payload.as_ptr(), 11) != 0);
    check("cloud FileExists", call!(file_exists, rs, fname) != 0);
    check("cloud GetFileSize", call!(file_size, rs, fname) == 11);
    let mut buf = [0u8; 32];
    let n = call!(file_read, rs, fname, buf.as_mut_ptr(), 32);
    check("cloud FileRead contents", n == 11 && &buf[..11] == payload);
    check("cloud GetFileCount", call!(file_count, rs) >= 1);
    check("cloud path escape refused", call!(file_write, rs, b"../evil.dat\0".as_ptr(), payload.as_ptr(), 11) == 0);
    check("cloud FileDelete", call!(file_delete, rs, fname) != 0);
    check("cloud gone after delete", call!(file_exists, rs, fname) == 0);

    if FAIL == 0 {
        out("ALL PASS");
        0
    } else {
        out("SOME FAILED");
        1
    }
}
