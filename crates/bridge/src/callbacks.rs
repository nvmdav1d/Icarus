//! Callback queue: what `SteamAPI_RunCallbacks` in the game's steam_api.dll polls.
use core::sync::atomic::{AtomicBool, Ordering};

const CAP: usize = 32;
const MAXLEN: usize = 256;

#[repr(C)]
pub struct CallbackMsg {
    pub user: i32,
    pub id: i32,
    pub data: *mut u8,
    pub len: i32,
}

struct Entry {
    id: i32,
    len: usize,
    call: u64,
    data: [u8; MAXLEN],
}

static LOCK: AtomicBool = AtomicBool::new(false);
const NQ: usize = 2;
static mut Q: [[Entry; CAP]; NQ] = [const { [const { Entry { id: 0, len: 0, call: 0, data: [0; MAXLEN] } }; CAP] }; NQ];
static mut HEAD: [usize; NQ] = [0; NQ];
static mut COUNT: [usize; NQ] = [0; NQ];
static mut CALLS: [Entry; CAP] = [const { Entry { id: 0, len: 0, call: 0, data: [0; MAXLEN] } }; CAP];
static mut NEXT_CALL: u64 = 1;

/// The game's client half uses pipe 1; the game-server half gets its own pipe and its own queue.
fn which(pipe: i32) -> usize {
    if pipe == 1 {
        0
    } else {
        1
    }
}
/// Entry handed to the game and not yet freed.
static mut LAST: Entry = Entry { id: 0, len: 0, call: 0, data: [0; MAXLEN] };

fn lock() {
    while LOCK.compare_exchange(false, true, Ordering::Acquire, Ordering::Relaxed).is_err() {
        core::hint::spin_loop();
    }
}
fn unlock() {
    LOCK.store(false, Ordering::Release);
}

pub fn next_call() -> u64 {
    lock();
    let id = unsafe {
        let c = *core::ptr::addr_of!(NEXT_CALL);
        *core::ptr::addr_of_mut!(NEXT_CALL) = c + 1;
        c
    };
    unlock();
    id
}

fn push_raw(w: usize, id: i32, payload: &[u8], call: u64) {
    unsafe {
        if COUNT[w] < CAP {
            let q = &mut (*core::ptr::addr_of_mut!(Q))[w];
            let e = &mut q[(HEAD[w] + COUNT[w]) % CAP];
            e.id = id;
            e.call = call;
            e.len = payload.len().min(MAXLEN);
            e.data[..e.len].copy_from_slice(&payload[..e.len]);
            COUNT[w] += 1;
        }
    }
}

/// Queue a callback (or a call result when `call` is not 0) for one pipe.
pub fn push(pipe: i32, id: i32, payload: &[u8], call: u64) {
    let w = which(pipe);
    lock();
    if call != 0 {
        unsafe {
            let calls = &mut *core::ptr::addr_of_mut!(CALLS);
            if let Some(slot) = calls.iter_mut().find(|e| e.call == 0) {
                slot.id = id;
                slot.call = call;
                slot.len = payload.len().min(MAXLEN);
                slot.data[..slot.len].copy_from_slice(&payload[..slot.len]);
            }
        }
        // SteamAPICallCompleted_t { m_hAsyncCall u64, m_iCallback i32, m_cubParam u32 }
        let mut completed = [0u8; 16];
        completed[0..8].copy_from_slice(&call.to_le_bytes());
        completed[8..12].copy_from_slice(&id.to_le_bytes());
        completed[12..16].copy_from_slice(&(payload.len().min(MAXLEN) as u32).to_le_bytes());
        push_raw(w, 703, &completed, 0);
    } else {
        push_raw(w, id, payload, 0);
    }
    unlock();
}

pub unsafe fn is_call_completed(call: u64, failed: *mut u8) -> bool {
    if call == 0 {
        return false;
    }
    lock();
    let found = (*core::ptr::addr_of!(CALLS)).iter().any(|e| e.call == call);
    unlock();
    if found && !failed.is_null() {
        *failed = 0;
    }
    found
}

pub unsafe fn get_call_result(call: u64, buf: *mut u8, len: i32, expected_id: i32, failed_u8: *mut u8, failed_i32: *mut i32) -> bool {
    if call == 0 {
        return false;
    }
    lock();
    let calls = &mut *core::ptr::addr_of_mut!(CALLS);
    let mut ok = false;
    if let Some(e) = calls.iter_mut().find(|e| e.call == call && (expected_id == 0 || e.id == expected_id)) {
        if !buf.is_null() && len > 0 {
            let n = (len as usize).min(e.len);
            core::ptr::copy_nonoverlapping(e.data.as_ptr(), buf, n);
        }
        e.call = 0;
        ok = true;
    }
    unlock();
    if ok {
        if !failed_u8.is_null() {
            *failed_u8 = 0;
        }
        if !failed_i32.is_null() {
            *failed_i32 = 0;
        }
    }
    ok
}

/// Steam_BGetCallback
pub unsafe fn pop(pipe: i32, msg: *mut CallbackMsg, call: *mut i64) -> bool {
    let w = which(pipe);
    lock();
    let mut ok = false;
    if COUNT[w] > 0 {
        let q = &mut (*core::ptr::addr_of_mut!(Q))[w];
        let e = &q[HEAD[w]];
        let last = &mut *core::ptr::addr_of_mut!(LAST);
        last.id = e.id;
        last.len = e.len;
        last.call = e.call;
        last.data[..e.len].copy_from_slice(&e.data[..e.len]);
        HEAD[w] = (HEAD[w] + 1) % CAP;
        COUNT[w] -= 1;
        if !msg.is_null() {
            (*msg).user = 1;
            (*msg).id = last.id;
            (*msg).data = last.data.as_mut_ptr();
            (*msg).len = last.len as i32;
        }
        if !call.is_null() {
            *call = last.call as i64;
        }
        ok = true;
    }
    unlock();
    ok
}
