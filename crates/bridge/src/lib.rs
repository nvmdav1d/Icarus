//! steamclient: stands in for Valve's Steam client library inside Wine.
//! The game's steam_api.dll loads this, asks for `SteamClient0xx`, and calls interface methods.
//! Rust, no C runtime: built for 32- and 64-bit Windows with rust-lld.
#![no_std]
#![allow(static_mut_refs, dead_code, dangerous_implicit_autorefs)]

extern crate alloc;

mod callbacks;
mod cloud;
mod iface;
mod lay;
mod layout;
mod log;
mod mem;
mod state;
mod stats;
mod stubs;
mod util;
mod net;

use core::alloc::{GlobalAlloc, Layout};
use core::ffi::c_void;
use log::Line;
use windows_sys::Win32::System::Memory::{GetProcessHeap, HeapAlloc, HeapFree, HeapReAlloc};

struct Heap;

unsafe impl GlobalAlloc for Heap {
    unsafe fn alloc(&self, l: Layout) -> *mut u8 {
        HeapAlloc(GetProcessHeap(), 0, l.size()) as *mut u8
    }
    unsafe fn dealloc(&self, p: *mut u8, _: Layout) {
        HeapFree(GetProcessHeap(), 0, p as *const c_void);
    }
    unsafe fn realloc(&self, p: *mut u8, _: Layout, n: usize) -> *mut u8 {
        HeapReAlloc(GetProcessHeap(), 0, p as *const c_void, n) as *mut u8
    }
}

#[global_allocator]
static HEAP: Heap = Heap;

#[panic_handler]
fn panic(_: &core::panic::PanicInfo) -> ! {
    loop {}
}

#[no_mangle]
pub extern "system" fn DllMain(_h: *mut c_void, reason: u32, _r: *mut c_void) -> i32 {
    if reason == 1 {
        state::init();
        let s = state::session();
        Line::new().s("attach steamid=").dec(s.steamid).s(" appid=").dec(s.appid as u64).emit();
    }
    1
}

#[no_mangle]
pub extern "C" fn Steam_ReleaseThreadLocalMemory(_x: i32) {}

#[no_mangle]
pub unsafe extern "C" fn CreateInterface(name: *const u8, code: *mut i32) -> *mut c_void {
    Line::new().s("CreateInterface ").cstr(name as usize).emit();
    if !code.is_null() {
        *code = 0;
    }
    match iface::iface_from_version(name as usize) {
        Some(i) => stubs::object(i) as *mut c_void,
        None => core::ptr::null_mut(),
    }
}

#[no_mangle]
pub unsafe extern "C" fn Steam_BGetCallback(pipe: i32, msg: *mut callbacks::CallbackMsg, call: *mut i64) -> i32 {
    callbacks::pop(pipe, msg, call) as i32
}

#[no_mangle]
pub extern "C" fn Steam_FreeLastCallback(_pipe: i32) -> i32 {
    1
}

#[no_mangle]
pub unsafe extern "C" fn Steam_GetAPICallResult(_p: i32, c: i64, b: *mut c_void, n: i32, e: i32, f: *mut i32) -> i32 {
    callbacks::get_call_result(c as u64, b as *mut u8, n, e, core::ptr::null_mut(), f) as i32
}
