//! Small helpers: 64-bit unsigned divide (32-bit builds have no runtime helper for it).

pub fn udiv64(n: u64, d: u64) -> u64 {
    let (mut q, mut r) = (0u64, 0u64);
    for i in (0..64).rev() {
        r = (r << 1) | ((n >> i) & 1);
        if r >= d {
            r -= d;
            q |= 1 << i;
        }
    }
    q
}

/// Seconds since 1970.
pub fn unix_now() -> u32 {
    use windows_sys::Win32::Foundation::FILETIME;
    use windows_sys::Win32::System::SystemInformation::GetSystemTimeAsFileTime;
    let mut ft = FILETIME { dwLowDateTime: 0, dwHighDateTime: 0 };
    unsafe { GetSystemTimeAsFileTime(&mut ft) };
    let t = ((ft.dwHighDateTime as u64) << 32) | ft.dwLowDateTime as u64;
    udiv64(t.saturating_sub(116_444_736_000_000_000), 10_000_000) as u32
}

/// The bytes of a C string from the game, without the NUL. Capped at 4096.
pub unsafe fn cstr_bytes<'a>(p: usize) -> &'a [u8] {
    if p == 0 {
        return &[];
    }
    let p = p as *const u8;
    let mut n = 0;
    while *p.add(n) != 0 && n < 4096 {
        n += 1;
    }
    core::slice::from_raw_parts(p, n)
}

/// Whole file into memory (layout file). None if it does not exist or is over 1 MB.
pub fn read_file(path_z: &[u8]) -> Option<alloc::vec::Vec<u8>> {
    use windows_sys::Win32::Foundation::{CloseHandle, GENERIC_READ, INVALID_HANDLE_VALUE};
    use windows_sys::Win32::Storage::FileSystem::{CreateFileA, ReadFile, FILE_SHARE_READ, OPEN_EXISTING};
    unsafe {
        let h = CreateFileA(path_z.as_ptr(), GENERIC_READ, FILE_SHARE_READ, core::ptr::null(), OPEN_EXISTING, 0, core::ptr::null_mut());
        if h == INVALID_HANDLE_VALUE {
            return None;
        }
        let mut out = alloc::vec![0u8; 1 << 20];
        let mut got = 0u32;
        let ok = ReadFile(h, out.as_mut_ptr(), out.len() as u32, &mut got, core::ptr::null_mut());
        CloseHandle(h);
        if ok == 0 {
            return None;
        }
        out.truncate(got as usize);
        Some(out)
    }
}
