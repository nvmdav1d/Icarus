//! Tiny logger. No allocation. Appends to `C:\steamac_bridge.log` (inside the prefix's drive_c).
use windows_sys::Win32::Foundation::{CloseHandle, INVALID_HANDLE_VALUE};
use windows_sys::Win32::Storage::FileSystem::{CreateFileA, WriteFile, FILE_APPEND_DATA, FILE_SHARE_READ, FILE_SHARE_WRITE, OPEN_ALWAYS};

/// 64-bit divide by 10 without a runtime helper (32-bit builds have no `__aulldiv`).
fn divmod10(v: u64) -> (u64, u8) {
    let (mut q, mut r) = (0u64, 0u64);
    for i in (0..64).rev() {
        r = (r << 1) | ((v >> i) & 1);
        if r >= 10 {
            r -= 10;
            q |= 1 << i;
        }
    }
    (q, r as u8)
}

pub struct Line {
    b: [u8; 400],
    n: usize,
}

impl Line {
    pub fn new() -> Self {
        Line { b: [0; 400], n: 0 }
    }
    pub fn s(mut self, s: &str) -> Self {
        self.bytes(s.as_bytes());
        self
    }
    pub fn bytes(&mut self, s: &[u8]) {
        for &c in s {
            if self.n < self.b.len() - 1 {
                self.b[self.n] = c;
                self.n += 1;
            }
        }
    }
    pub fn dec(mut self, mut v: u64) -> Self {
        let mut t = [0u8; 20];
        let mut i = 20;
        if v == 0 {
            i -= 1;
            t[i] = b'0';
        }
        while v > 0 {
            i -= 1;
            let (q, r) = divmod10(v);
            t[i] = b'0' + r;
            v = q;
        }
        self.bytes(&t[i..]);
        self
    }
    pub fn hex(mut self, v: u64) -> Self {
        let d = b"0123456789abcdef";
        self.bytes(b"0x");
        let mut started = false;
        for i in (0..16).rev() {
            let n = ((v >> (i * 4)) & 0xf) as usize;
            if n != 0 || started || i == 0 {
                self.bytes(&[d[n]]);
                started = true;
            }
        }
        self
    }
    /// A C string from the game, capped.
    pub fn cstr(mut self, p: usize) -> Self {
        if p == 0 {
            self.bytes(b"(null)");
            return self;
        }
        let p = p as *const u8;
        let mut n = 0;
        unsafe {
            while *p.add(n) != 0 && n < 100 {
                n += 1;
            }
            self.bytes(core::slice::from_raw_parts(p, n));
        }
        self
    }
    pub fn emit(mut self) {
        let n = self.n.min(self.b.len() - 1);
        self.b[n] = b'\n';
        unsafe {
            let h = CreateFileA(
                b"C:\\steamac_bridge.log\0".as_ptr(),
                FILE_APPEND_DATA,
                FILE_SHARE_READ | FILE_SHARE_WRITE,
                core::ptr::null(),
                OPEN_ALWAYS,
                0,
                core::ptr::null_mut(),
            );
            if h != INVALID_HANDLE_VALUE {
                let mut w = 0u32;
                WriteFile(h, self.b.as_ptr(), (n + 1) as u32, &mut w, core::ptr::null_mut());
                CloseHandle(h);
            }
        }
    }
}

pub fn line(s: &str) {
    Line::new().s(s).emit();
}
