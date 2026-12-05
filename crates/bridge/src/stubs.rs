//! Builds the interface objects the game calls. Every vtable slot is a tiny machine-code stub made
//! at run time. It collects the arguments, passes them to `dispatch`, then returns with the right
//! stack clean-up (32-bit methods are callee-cleanup, so the argument count must be exact).
use crate::iface::{handle, Args, W};
use crate::lay::{self, Method};
use alloc::vec::Vec;
use windows_sys::Win32::System::Memory::{VirtualAlloc, MEM_COMMIT, MEM_RESERVE, PAGE_EXECUTE_READWRITE};

const CODE_SIZE: usize = 256 * 1024;

static mut CODE: *mut u8 = core::ptr::null_mut();
static mut CODE_USED: usize = 0;
/// Per interface: its vtable and the object (a pointer to that vtable). Vectors are sized once,
/// before any pointer into them is handed out, and never grown after.
static mut VT: Vec<Vec<usize>> = Vec::new();
static mut OBJ: Vec<usize> = Vec::new();
static mut BUILT: Vec<bool> = Vec::new();
/// Stub id -> (interface, slot)
static mut STUBS: Vec<(u16, u16)> = Vec::new();

fn ensure_tables() {
    unsafe {
        let vt = &mut *core::ptr::addr_of_mut!(VT);
        if vt.is_empty() {
            let lay = lay::get();
            for f in lay {
                vt.push(alloc::vec![0usize; f.slots as usize]);
            }
            *core::ptr::addr_of_mut!(OBJ) = alloc::vec![0usize; lay.len()];
            *core::ptr::addr_of_mut!(BUILT) = alloc::vec![false; lay.len()];
            (*core::ptr::addr_of_mut!(STUBS)).reserve(2048);
        }
    }
}

unsafe fn put(bytes: &[u8]) {
    let dst = CODE.add(CODE_USED);
    for (i, b) in bytes.iter().enumerate() {
        *dst.add(i) = *b;
    }
    CODE_USED += bytes.len();
}

unsafe fn emit(id: u32, words: u8) -> usize {
    if CODE.is_null() {
        CODE = VirtualAlloc(core::ptr::null(), CODE_SIZE, MEM_COMMIT | MEM_RESERVE, PAGE_EXECUTE_READWRITE) as *mut u8;
    }
    let start = CODE.add(CODE_USED) as usize;
    #[cfg(target_arch = "x86")]
    {
        put(&[0x89, 0xE0, 0x83, 0xC0, 0x04, 0x50, 0x51, 0x68]); // mov eax,esp; add eax,4; push eax; push ecx; push id
        put(&id.to_le_bytes());
        put(&[0xE8]);
        let next = CODE.add(CODE_USED + 4) as usize;
        let rel = (dispatch as *const () as usize).wrapping_sub(next) as u32;
        put(&rel.to_le_bytes());
        put(&[0x83, 0xC4, 0x0C]); // add esp,12
        if words == 0 {
            put(&[0xC3]);
        } else {
            put(&[0xC2]);
            put(&((words as u16) * 4).to_le_bytes());
        }
    }
    #[cfg(target_arch = "x86_64")]
    {
        let _ = words; // caller cleans the stack on x64
        put(&[0x48, 0x89, 0x54, 0x24, 0x10]); // mov [rsp+10h], rdx
        put(&[0x4C, 0x89, 0x44, 0x24, 0x18]); // mov [rsp+18h], r8
        put(&[0x4C, 0x89, 0x4C, 0x24, 0x20]); // mov [rsp+20h], r9
        put(&[0x4C, 0x8D, 0x44, 0x24, 0x10]); // lea r8,[rsp+10h]   integer args
        put(&[0x48, 0x89, 0xCA]); // mov rdx,rcx                      this
        put(&[0xB9]); // mov ecx,id
        put(&id.to_le_bytes());
        put(&[0x48, 0x83, 0xEC, 0x48]); // sub rsp,48h
        put(&[0xF2, 0x0F, 0x11, 0x4C, 0x24, 0x28]); // movsd [rsp+28h], xmm1   float args
        put(&[0xF2, 0x0F, 0x11, 0x54, 0x24, 0x30]); // movsd [rsp+30h], xmm2
        put(&[0xF2, 0x0F, 0x11, 0x5C, 0x24, 0x38]); // movsd [rsp+38h], xmm3
        put(&[0x4C, 0x8D, 0x4C, 0x24, 0x28]); // lea r9,[rsp+28h]
        put(&[0x48, 0xB8]); // mov rax,dispatch
        put(&(dispatch as *const () as usize as u64).to_le_bytes());
        put(&[0xFF, 0xD0]); // call rax
        put(&[0x48, 0x83, 0xC4, 0x48]); // add rsp,48h
        put(&[0xC3]);
    }
    start
}

/// The object for interface number `iface` (index into the layout). Built on first use.
pub fn object(iface: usize) -> usize {
    ensure_tables();
    unsafe {
        let built = &mut *core::ptr::addr_of_mut!(BUILT);
        if !built[iface] {
            let vt = &mut (*core::ptr::addr_of_mut!(VT))[iface];
            let info = &lay::get()[iface];
            let stubs = &mut *core::ptr::addr_of_mut!(STUBS);
            for slot in 0..info.slots as usize {
                let words = info.methods.iter().find(|m| m.slot as usize == slot).map_or(0, |m| m.words);
                let id = stubs.len();
                stubs.push((iface as u16, slot as u16));
                vt[slot] = emit(id as u32, words);
            }
            (*core::ptr::addr_of_mut!(OBJ))[iface] = vt.as_ptr() as usize;
            built[iface] = true;
        }
        core::ptr::addr_of!((*core::ptr::addr_of!(OBJ))[iface]) as usize
    }
}

fn method(iface: usize, slot: u16) -> Option<&'static Method> {
    lay::get()[iface].methods.iter().find(|m| m.slot == slot)
}

/// `fargs` is only meaningful on 64-bit (the XMM argument registers); 32-bit passes floats on the stack.
extern "C" fn dispatch(id: u32, this: usize, args: *const W, fargs: *const u64) -> u64 {
    let (iface, slot) = unsafe { (*core::ptr::addr_of!(STUBS))[id as usize] };
    let (iface, slot) = (iface as usize, slot);
    let mut a = Args::new(args, fargs);
    handle(iface, method(iface, slot), slot, this, &mut a)
}
