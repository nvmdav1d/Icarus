//! Lives next to steamclient.dll / steamclient64.dll in `C:\Program Files (x86)\Steam`.
//! Games find Steam through HKCU\Software\Valve\Steam\ActiveProcess and check that the pid is
//! alive, so this process writes its own pid there and then just waits.
#![no_std]
#![no_main]

mod mem;

use core::ffi::c_void;
use windows_sys::Win32::Foundation::CloseHandle;
use windows_sys::Win32::Storage::FileSystem::{CreateFileA, CREATE_ALWAYS};
use windows_sys::Win32::System::Diagnostics::ToolHelp::{CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, PROCESSENTRY32W, TH32CS_SNAPPROCESS};
use windows_sys::Win32::System::LibraryLoader::GetModuleFileNameA;
use windows_sys::Win32::System::Registry::{
    RegCloseKey, RegCreateKeyExA, RegSetValueExA, HKEY, HKEY_CURRENT_USER, KEY_WRITE, REG_DWORD, REG_OPTION_NON_VOLATILE, REG_SZ,
};
use windows_sys::Win32::System::Threading::{GetCurrentProcessId, Sleep};

#[panic_handler]
fn panic(_: &core::panic::PanicInfo) -> ! {
    loop {}
}

/// Programs Wine itself keeps running. Anything else in the prefix is a game (or its launcher).
const SYSTEM: [&[u8]; 11] = [
    b"services.exe",
    b"winedevice.exe",
    b"plugplay.exe",
    b"svchost.exe",
    b"rpcss.exe",
    b"explorer.exe",
    b"conhost.exe",
    b"steam.exe",
    b"wineboot.exe",
    b"start.exe",
    b"winewrapper.exe",
];

fn is_system(name: &[u16]) -> bool {
    let n = name.iter().position(|&c| c == 0).unwrap_or(name.len());
    SYSTEM.iter().any(|s| s.len() == n && s.iter().zip(&name[..n]).all(|(&a, &b)| b < 128 && (b as u8).to_ascii_lowercase() == a))
}

/// How many programs other than Wine's own are running in this prefix.
unsafe fn others() -> u32 {
    let snap = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0);
    if snap.is_null() || snap as isize == -1 {
        return 1; // cannot tell: assume something is running
    }
    let mut e: PROCESSENTRY32W = core::mem::zeroed();
    e.dwSize = core::mem::size_of::<PROCESSENTRY32W>() as u32;
    let mut n = 0;
    let mut ok = Process32FirstW(snap, &mut e);
    while ok != 0 {
        if !is_system(&e.szExeFile) {
            n += 1;
        }
        ok = Process32NextW(snap, &mut e);
    }
    CloseHandle(snap);
    n
}

struct Buf {
    b: [u8; 520],
    n: usize,
}

impl Buf {
    fn new() -> Self {
        Buf { b: [0; 520], n: 0 }
    }
    fn push(&mut self, s: &[u8]) -> &mut Self {
        for &c in s {
            if self.n < 518 {
                self.b[self.n] = c;
                self.n += 1;
            }
        }
        self
    }
    fn ptr(&self) -> *const u8 {
        self.b.as_ptr()
    }
    /// Length including the terminating NUL (buffer is zero-filled).
    fn len_z(&self) -> u32 {
        self.n as u32 + 1
    }
}

unsafe fn set_str(k: HKEY, name: &[u8], v: &Buf) {
    RegSetValueExA(k, name.as_ptr(), 0, REG_SZ, v.ptr(), v.len_z());
}

unsafe fn set_dword(k: HKEY, name: &[u8], v: u32) {
    RegSetValueExA(k, name.as_ptr(), 0, REG_DWORD, &v as *const u32 as *const u8, 4);
}

unsafe fn open(path: &[u8]) -> HKEY {
    let mut k: HKEY = core::ptr::null_mut();
    RegCreateKeyExA(HKEY_CURRENT_USER, path.as_ptr(), 0, core::ptr::null(), REG_OPTION_NON_VOLATILE, KEY_WRITE, core::ptr::null(), &mut k, core::ptr::null_mut());
    k
}

#[no_mangle]
pub unsafe extern "C" fn main() -> i32 {
    // Our own path: <dir>\steam.exe
    let mut exe = [0u8; 520];
    let n = GetModuleFileNameA(core::ptr::null_mut(), exe.as_mut_ptr(), 519) as usize;
    let mut dir_len = n;
    while dir_len > 0 && exe[dir_len - 1] != b'\\' {
        dir_len -= 1;
    }
    let dir = &exe[..dir_len.saturating_sub(1)]; // without trailing backslash

    let mut path = Buf::new();
    path.push(dir);
    let mut exe_path = Buf::new();
    exe_path.push(&exe[..n]);
    let mut dll32 = Buf::new();
    dll32.push(dir).push(b"\\steamclient.dll");
    let mut dll64 = Buf::new();
    dll64.push(dir).push(b"\\steamclient64.dll");

    let steam = open(b"Software\\Valve\\Steam\0");
    set_str(steam, b"SteamPath\0", &path);
    set_str(steam, b"SteamExe\0", &exe_path);
    let mut lang = Buf::new();
    lang.push(b"english");
    set_str(steam, b"Language\0", &lang);
    RegCloseKey(steam);

    let active = open(b"Software\\Valve\\Steam\\ActiveProcess\0");
    set_dword(active, b"pid\0", GetCurrentProcessId());
    set_str(active, b"SteamClientDll\0", &dll32);
    set_str(active, b"SteamClientDll64\0", &dll64);
    set_dword(active, b"ActiveUser\0", 1);
    RegCloseKey(active);

    // Tell the Mac side the keys are in place: it waits for this file before starting the game.
    let h = CreateFileA(b"C:\\steamac_ready\0".as_ptr(), 0x4000_0000, 0, core::ptr::null(), CREATE_ALWAYS, 0, core::ptr::null_mut());
    CloseHandle(h);

    let _: *const c_void = core::ptr::null();
    // Stay alive while a game (or its launcher, or the game the launcher started) is running, so the
    // Mac side knows when the *game* is over, not just the first program. Exit once nothing but
    // Wine's own processes has been left for 4 seconds; or after 90 seconds if no game ever started.
    let (mut seen, mut idle, mut waited) = (false, 0u32, 0u32);
    loop {
        Sleep(1000);
        waited += 1;
        if others() > 0 {
            seen = true;
            idle = 0;
        } else if seen {
            idle += 1;
            if idle >= 4 {
                return 0;
            }
        } else if waited >= 90 {
            return 0;
        }
    }
}
