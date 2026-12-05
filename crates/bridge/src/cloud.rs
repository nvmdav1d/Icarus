//! ISteamRemoteStorage on local disk: files live in `C:\steamac_cloud\<appid>\` inside the prefix.
//! shortcut: nothing syncs with Steam Cloud yet. Saves persist per prefix, which is what a game needs
//! to keep working; add a sync through the engine when real cloud saves matter.
use crate::state::session;
use crate::util::{cstr_bytes, udiv64};
use alloc::vec::Vec;
use windows_sys::Win32::Foundation::{CloseHandle, GENERIC_READ, GENERIC_WRITE, INVALID_HANDLE_VALUE};
use windows_sys::Win32::Storage::FileSystem::{
    CreateDirectoryA, CreateFileA, DeleteFileA, FindClose, FindFirstFileA, FindNextFileA, ReadFile, WriteFile, CREATE_ALWAYS, FILE_ATTRIBUTE_DIRECTORY,
    FILE_SHARE_READ, OPEN_EXISTING, WIN32_FIND_DATAA,
};

const ROOT: &[u8] = b"C:\\steamac_cloud\\";

fn push_dec(v: &mut Vec<u8>, mut n: u32) {
    let mut t = [0u8; 10];
    let mut i = 10;
    if n == 0 {
        i -= 1;
        t[i] = b'0';
    }
    while n > 0 {
        i -= 1;
        t[i] = b'0' + (n % 10) as u8;
        n /= 10;
    }
    v.extend_from_slice(&t[i..]);
}

/// `C:\steamac_cloud\<appid>` (no trailing slash, not NUL-terminated).
fn app_dir() -> Vec<u8> {
    let mut v = Vec::from(ROOT);
    push_dec(&mut v, session().appid);
    v
}

/// Full NUL-terminated path for a game-supplied name, or None if it tries to escape the folder.
fn path_for(name: &[u8]) -> Option<Vec<u8>> {
    if name.is_empty() || name[0] == b'/' || name[0] == b'\\' {
        return None;
    }
    let mut p = app_dir();
    p.push(b'\\');
    let start = p.len();
    for &c in name {
        if c == b':' {
            return None;
        }
        p.push(if c == b'/' { b'\\' } else { c });
    }
    // no ".." components
    for part in p[start..].split(|&c| c == b'\\') {
        if part == b".." {
            return None;
        }
    }
    p.push(0);
    Some(p)
}

fn make_dirs(path: &[u8]) {
    // path is NUL-terminated; create every folder in it except the file itself.
    let mut buf = Vec::from(&path[..path.len() - 1]);
    let mut i = ROOT.len();
    while i < buf.len() {
        if buf[i] == b'\\' {
            let saved = buf[i];
            buf[i] = 0;
            unsafe { CreateDirectoryA(buf.as_ptr(), core::ptr::null()) };
            buf[i] = saved;
        }
        i += 1;
    }
    let _ = buf;
}

fn ensure_app_dir() {
    let mut d = Vec::from(ROOT);
    d.push(0);
    unsafe { CreateDirectoryA(d.as_ptr(), core::ptr::null()) };
    let mut a = app_dir();
    a.push(0);
    unsafe { CreateDirectoryA(a.as_ptr(), core::ptr::null()) };
}

pub fn write(name_ptr: usize, data: usize, cb: i32) -> bool {
    write_bytes(unsafe { cstr_bytes(name_ptr) }, data as *const u8, cb.max(0) as usize)
}

pub fn write_bytes(name: &[u8], data: *const u8, len: usize) -> bool {
    let Some(path) = path_for(name) else { return false };
    ensure_app_dir();
    make_dirs(&path);
    unsafe {
        let h = CreateFileA(path.as_ptr(), GENERIC_WRITE, 0, core::ptr::null(), CREATE_ALWAYS, 0, core::ptr::null_mut());
        if h == INVALID_HANDLE_VALUE {
            return false;
        }
        let mut done = 0usize;
        let mut ok = true;
        while done < len {
            let mut w = 0u32;
            if WriteFile(h, data.add(done), (len - done).min(1 << 20) as u32, &mut w, core::ptr::null_mut()) == 0 || w == 0 {
                ok = false;
                break;
            }
            done += w as usize;
        }
        CloseHandle(h);
        ok
    }
}

pub fn read(name_ptr: usize, buf: usize, cb: i32) -> i32 {
    let Some(path) = path_for(unsafe { cstr_bytes(name_ptr) }) else { return 0 };
    unsafe {
        let h = CreateFileA(path.as_ptr(), GENERIC_READ, FILE_SHARE_READ, core::ptr::null(), OPEN_EXISTING, 0, core::ptr::null_mut());
        if h == INVALID_HANDLE_VALUE {
            return 0;
        }
        let mut got = 0u32;
        ReadFile(h, buf as *mut u8, cb.max(0) as u32, &mut got, core::ptr::null_mut());
        CloseHandle(h);
        got as i32
    }
}

pub fn delete(name_ptr: usize) -> bool {
    match path_for(unsafe { cstr_bytes(name_ptr) }) {
        Some(p) => unsafe { DeleteFileA(p.as_ptr()) != 0 },
        None => false,
    }
}

/// (size, unix time) of a stored file.
pub fn stat(name_ptr: usize) -> Option<(u32, u64)> {
    let path = path_for(unsafe { cstr_bytes(name_ptr) })?;
    unsafe {
        let mut fd: WIN32_FIND_DATAA = core::mem::zeroed();
        let h = FindFirstFileA(path.as_ptr(), &mut fd);
        if h == INVALID_HANDLE_VALUE {
            return None;
        }
        FindClose(h);
        Some((fd.nFileSizeLow, unix_of(&fd)))
    }
}

fn unix_of(fd: &WIN32_FIND_DATAA) -> u64 {
    let t = ((fd.ftLastWriteTime.dwHighDateTime as u64) << 32) | fd.ftLastWriteTime.dwLowDateTime as u64;
    udiv64(t.saturating_sub(116_444_736_000_000_000), 10_000_000)
}

pub struct Entry {
    /// NUL-terminated, '/' separators.
    pub name: Vec<u8>,
    pub size: i32,
}

static mut LIST: Vec<Entry> = Vec::new();

/// Rescan the folder (recursively) and return the entries.
pub fn list() -> &'static [Entry] {
    unsafe {
        let out = &mut *core::ptr::addr_of_mut!(LIST);
        out.clear();
        let base = app_dir();
        let mut dirs: Vec<Vec<u8>> = alloc::vec![Vec::new()]; // relative folders still to scan
        while let Some(rel) = dirs.pop() {
            let mut pat = base.clone();
            pat.push(b'\\');
            pat.extend_from_slice(&rel);
            pat.extend_from_slice(b"*\0");
            let mut fd: WIN32_FIND_DATAA = core::mem::zeroed();
            let h = FindFirstFileA(pat.as_ptr(), &mut fd);
            if h == INVALID_HANDLE_VALUE {
                continue;
            }
            loop {
                let n = fd.cFileName.iter().position(|&c| c == 0).unwrap_or(0);
                let nm: Vec<u8> = fd.cFileName[..n].iter().map(|&c| c as u8).collect();
                if nm != b"." && nm != b".." {
                    let mut r = rel.clone();
                    r.extend_from_slice(&nm);
                    if fd.dwFileAttributes & FILE_ATTRIBUTE_DIRECTORY != 0 {
                        r.push(b'\\');
                        dirs.push(r);
                    } else {
                        let mut name: Vec<u8> = r.iter().map(|&c| if c == b'\\' { b'/' } else { c }).collect();
                        name.push(0);
                        out.push(Entry { name, size: fd.nFileSizeLow as i32 });
                    }
                }
                if FindNextFileA(h, &mut fd) == 0 {
                    break;
                }
            }
            FindClose(h);
        }
        out.as_slice()
    }
}

// ---- write streams ----

struct Stream {
    id: u64,
    name: Vec<u8>,
    data: Vec<u8>,
}

static mut STREAMS: Vec<Stream> = Vec::new();
static mut NEXT_STREAM: u64 = 1;

pub fn stream_open(name_ptr: usize) -> u64 {
    let name = unsafe { cstr_bytes(name_ptr) };
    if path_for(name).is_none() {
        return 0;
    }
    unsafe {
        let id = NEXT_STREAM;
        NEXT_STREAM += 1;
        (*core::ptr::addr_of_mut!(STREAMS)).push(Stream { id, name: Vec::from(name), data: Vec::new() });
        id
    }
}

pub fn stream_write(id: u64, data: usize, cb: i32) -> bool {
    unsafe {
        match (*core::ptr::addr_of_mut!(STREAMS)).iter_mut().find(|s| s.id == id) {
            Some(s) if data != 0 && cb >= 0 => {
                s.data.extend_from_slice(core::slice::from_raw_parts(data as *const u8, cb as usize));
                true
            }
            _ => false,
        }
    }
}

pub fn stream_close(id: u64, commit: bool) -> bool {
    unsafe {
        let v = &mut *core::ptr::addr_of_mut!(STREAMS);
        let Some(i) = v.iter().position(|s| s.id == id) else { return false };
        let s = v.remove(i);
        commit && write_bytes(&s.name, s.data.as_ptr(), s.data.len())
    }
}
