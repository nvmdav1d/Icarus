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

/// Queue a callback (or a call result when `call` is not 0) for one pipe.
pub fn push(pipe: i32, id: i32, payload: &[u8], call: u64) {
    let w = which(pipe);
    lock();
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
    unlock();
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
