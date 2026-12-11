//! Vtable slot numbers, read from the game's own libsteam_api at run time. Its flat wrappers
//! (`SteamAPI_ISteamUser_GetSteamID` and so on) are tiny: load the vtable from `this`, then call or
//! jump through one slot. Decoding that one load gives the slot for exactly the SDK the game uses.
use std::ffi::{c_char, c_void, CStr, CString};
use std::sync::OnceLock;

/// arm64: `ldr Xa, [x0]` then `ldr Xb, [Xa, #off]` (within the next few instructions); slot = off/8.
pub fn decode_arm64(code: &[u8]) -> Option<u16> {
    let w: Vec<u32> = code
        .as_chunks::<4>()
        .0
        .iter()
        .map(|&c| u32::from_le_bytes(c))
        .collect();
    // LDR (immediate, unsigned offset, 64-bit): 0xF9400000 | imm12<<10 | Rn<<5 | Rt
    let is_ldr = |x: u32| x & 0xFFC0_0000 == 0xF940_0000;
    for (i, &a) in w.iter().enumerate() {
        if is_ldr(a) && (a >> 5) & 31 == 0 && (a >> 10) & 0xFFF == 0 {
            let vt = a & 31;
            for &b in w.iter().skip(i + 1).take(4) {
                if is_ldr(b) && (b >> 5) & 31 == vt {
                    return Some(((b >> 10) & 0xFFF) as u16);
                }
            }
        }
    }
    None
}

/// x86_64: `mov rax, [rdi]` then `jmp/call [rax+off]` or `mov rax, [rax+off]`; slot = off/8.
pub fn decode_x86_64(code: &[u8]) -> Option<u16> {
    let mut i = code.windows(3).position(|w| w == [0x48, 0x8B, 0x07])? + 3;
    // Frame-pointer wrappers restore rbp (`pop rbp`) before the tail jump.
    if code.get(i) == Some(&0x5D) {
        i += 1;
    }
    // `FF /4` jmp or `FF /2` call, or `48 8B` mov rax; then a ModRM byte whose base is rax.
    let m = match code.get(i..)? {
        [0xFF, m @ ..] | [0x48, 0x8B, m @ ..] => m,
        _ => return None,
    };
    let (&modrm, tail) = m.split_first()?;
    if modrm & 7 != 0 {
        return None;
    }
    let off = match modrm >> 6 {
        0 => 0,
        1 => *tail.first()? as i8 as i64,
        2 => i32::from_le_bytes(tail.get(..4)?.try_into().ok()?) as i64,
        _ => return None,
    };
    (off >= 0 && off % 8 == 0).then_some((off / 8) as u16)
}

extern "C" {
    fn _dyld_image_count() -> u32;
    fn _dyld_get_image_name(i: u32) -> *const c_char;
}

/// Handle of the libsteam_api already loaded in this process (the one that loaded us).
fn steam_api() -> Option<usize> {
    static H: OnceLock<Option<usize>> = OnceLock::new();
    *H.get_or_init(|| {
        // SAFETY: dyld image list calls; names are C strings owned by dyld.
        unsafe {
            for i in 0.._dyld_image_count() {
                let p = _dyld_get_image_name(i);
                if p.is_null()
                    || !CStr::from_ptr(p)
                        .to_bytes()
                        .ends_with(b"libsteam_api.dylib")
                {
                    continue;
                }
                let h = libc::dlopen(p, libc::RTLD_NOLOAD | libc::RTLD_LAZY);
                if !h.is_null() {
                    return Some(h as usize);
                }
            }
        }
        crate::log("no libsteam_api.dylib loaded in this process: no method slots");
        None
    })
}

/// Slot of `iface::method` in the game's SDK, from its flat wrapper.
pub fn slot_of(iface: &str, method: &str) -> Option<u16> {
    let h = steam_api()?;
    let name = CString::new(format!("SteamAPI_{iface}_{method}")).ok()?;
    // SAFETY: valid handle and C string.
    let f = unsafe { libc::dlsym(h as *mut c_void, name.as_ptr()) };
    if f.is_null() {
        return None;
    }
    // SAFETY: wrappers are a few instructions inside __TEXT; 64 bytes stay within mapped code.
    let code = unsafe { std::slice::from_raw_parts(f as *const u8, 64) };
    if cfg!(target_arch = "aarch64") {
        decode_arm64(code)
    } else {
        decode_x86_64(code)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ldr(rt: u32, rn: u32, off: u32) -> u32 {
        0xF940_0000 | ((off / 8) << 10) | (rn << 5) | rt
    }
    fn bytes(ws: &[u32]) -> Vec<u8> {
        ws.iter().flat_map(|w| w.to_le_bytes()).collect()
    }

    #[test]
    fn arm64_tail_call() {
        // ldr x8,[x0]; ldr x16,[x8,#0x30]; br x16
        assert_eq!(
            decode_arm64(&bytes(&[ldr(8, 0, 0), ldr(16, 8, 0x30), 0xD61F_0200])),
            Some(6)
        );
        // sret form: ldr x9,[x0]; ldr x2,[x9,#0x10]; br x2
        assert_eq!(
            decode_arm64(&bytes(&[ldr(9, 0, 0), ldr(2, 9, 0x10), 0xD61F_0040])),
            Some(2)
        );
    }

    #[test]
    fn arm64_with_prologue() {
        // stp x29,x30,[sp,#-16]!; mov x29,sp; ldr x8,[x0]; ldr x8,[x8,#0x1f8]; blr x8
        let code = bytes(&[
            0xA9BF_7BFD,
            0x9100_03FD,
            ldr(8, 0, 0),
            ldr(8, 8, 0x1f8),
            0xD63F_0100,
        ]);
        assert_eq!(decode_arm64(&code), Some(63));
        assert_eq!(decode_arm64(&bytes(&[0xD65F_03C0])), None);
    }

    #[test]
    fn x86_64_forms() {
        // mov rax,[rdi]; jmp [rax+0x30]
        assert_eq!(
            decode_x86_64(&[0x48, 0x8B, 0x07, 0xFF, 0x60, 0x30]),
            Some(6)
        );
        // mov rax,[rdi]; jmp [rax]
        assert_eq!(decode_x86_64(&[0x48, 0x8B, 0x07, 0xFF, 0x20]), Some(0));
        // mov rax,[rdi]; mov rax,[rax+0x1f8]; jmp rax
        assert_eq!(
            decode_x86_64(&[0x48, 0x8B, 0x07, 0x48, 0x8B, 0x80, 0xF8, 0x01, 0, 0, 0xFF, 0xE0]),
            Some(63)
        );
        // push rbp; mov rbp,rsp; mov rax,[rdi]; call [rax+0x10]
        assert_eq!(
            decode_x86_64(&[0x55, 0x48, 0x89, 0xE5, 0x48, 0x8B, 0x07, 0xFF, 0x50, 0x10]),
            Some(2)
        );
        // push rbp; mov rbp,rsp; mov rax,[rdi]; pop rbp; jmp [rax+0xb0]  (Valve's SDK 1.6x)
        assert_eq!(
            decode_x86_64(&[
                0x55, 0x48, 0x89, 0xE5, 0x48, 0x8B, 0x07, 0x5D, 0xFF, 0xA0, 0xB0, 0, 0, 0
            ]),
            Some(22)
        );
        assert_eq!(decode_x86_64(&[0xC3]), None);
    }
}
