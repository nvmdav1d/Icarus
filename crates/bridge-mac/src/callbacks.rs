//! Callback queues polled by SteamAPI_RunCallbacks through Steam_BGetCallback (one per pipe:
//! 1 = the game's client half, 2 = its game-server half), and call results: a method that returns
//! a SteamAPICall_t gets a handle now; when the work is done we queue SteamAPICallCompleted_t
//! (703) and keep the result until libsteam_api fetches it with Steam_GetAPICallResult.
use std::collections::{HashMap, VecDeque};
use std::sync::Mutex;

/// SteamAPICallCompleted_t
pub const CALL_COMPLETED: i32 = 703;

/// CallbackMsg_t
#[repr(C)]
pub struct CallbackMsg {
    pub user: i32,
    pub id: i32,
    pub data: *mut u8,
    pub len: i32,
}

struct Entry {
    id: i32,
    data: Vec<u8>,
}

struct Queues {
    q: [VecDeque<Entry>; 2],
    /// The entry handed to the game; its data must stay valid until the next pop.
    last: Vec<u8>,
    next_call: u64,
    /// Started calls: None while running, Some((callback id, payload)) once done.
    calls: HashMap<u64, Option<(i32, Vec<u8>)>>,
}

static Q: Mutex<Option<Queues>> = Mutex::new(None);
const CAP: usize = 256;
/// Finished results nobody fetched are dropped beyond this many.
const MAX_CALLS: usize = 1024;

fn which(pipe: i32) -> usize {
    usize::from(pipe != 1)
}

fn with<R>(f: impl FnOnce(&mut Queues) -> R) -> Option<R> {
    let mut g = Q.lock().ok()?;
    let q = g.get_or_insert_with(|| Queues {
        q: [VecDeque::new(), VecDeque::new()],
        last: Vec::new(),
        next_call: 1,
        calls: HashMap::new(),
    });
    Some(f(q))
}

/// Queue a callback for one pipe.
pub fn push(pipe: i32, id: i32, payload: &[u8]) {
    with(|g| {
        let q = &mut g.q[which(pipe)];
        if q.len() < CAP {
            q.push_back(Entry {
                id,
                data: payload.to_vec(),
            });
        }
    });
}

/// A new call handle (never 0, which means "no call" to the game).
pub fn begin_call() -> u64 {
    with(|g| {
        let h = g.next_call;
        g.next_call += 1;
        if g.calls.len() >= MAX_CALLS {
            g.calls.retain(|_, v| v.is_none());
        }
        g.calls.insert(h, None);
        h
    })
    .unwrap_or(0)
}

/// Finish a call: store its result and tell the game's client pipe (SteamAPICallCompleted_t).
pub fn complete_call(call: u64, id: i32, payload: &[u8]) {
    if call == 0 {
        return;
    }
    with(|g| {
        g.calls.insert(call, Some((id, payload.to_vec())));
    });
    push(
        1,
        CALL_COMPLETED,
        &call_completed(call, id, payload.len() as u32),
    );
}

/// A call that finishes right away.
pub fn call_now(id: i32, payload: &[u8]) -> u64 {
    let h = begin_call();
    complete_call(h, id, payload);
    h
}

/// SteamAPICallCompleted_t { u64 call, i32 callback id, u32 size } (pack 4 on Mac: 16 bytes).
pub fn call_completed(call: u64, id: i32, size: u32) -> [u8; 16] {
    let mut p = [0u8; 16];
    p[0..8].copy_from_slice(&call.to_le_bytes());
    p[8..12].copy_from_slice(&id.to_le_bytes());
    p[12..16].copy_from_slice(&size.to_le_bytes());
    p
}

/// None = unknown call, Some(done) otherwise (ISteamUtils::IsAPICallCompleted).
pub fn call_state(call: u64) -> Option<bool> {
    with(|g| g.calls.get(&call).map(Option::is_some)).flatten()
}

/// Steam_GetAPICallResult / ISteamUtils::GetAPICallResult: copy a finished result into `buf`.
/// False if the call is unknown, still running, or not of the expected callback type.
///
/// # Safety
/// `buf` is null or valid for `size` bytes of writes.
pub unsafe fn take_result(call: u64, buf: *mut u8, size: i32, expected: i32) -> bool {
    let got = with(|g| match g.calls.get(&call) {
        Some(Some((id, _))) if *id == expected || expected <= 0 => {
            g.calls.remove(&call).flatten().map(|(_, d)| d)
        }
        _ => None,
    })
    .flatten();
    let Some(data) = got else { return false };
    if !buf.is_null() && size > 0 {
        let n = data.len().min(size as usize);
        std::ptr::copy_nonoverlapping(data.as_ptr(), buf, n);
    }
    true
}

/// Steam_BGetCallback. On Mac, libsteam_api passes a pointer to a 4-byte local (HSteamCall, an
/// int32; verified in its arm64 code), so only 4 bytes may be written there. Call results do not
/// use it: they arrive as SteamAPICallCompleted_t.
///
/// # Safety
/// `msg` and `call` are null or valid for writes.
pub unsafe fn pop(pipe: i32, msg: *mut CallbackMsg, call: *mut i32) -> bool {
    let Ok(mut g) = Q.lock() else { return false };
    let Some(g) = g.as_mut() else { return false };
    let Some(e) = g.q[which(pipe)].pop_front() else {
        return false;
    };
    g.last = e.data;
    if !msg.is_null() {
        (*msg).user = 1;
        (*msg).id = e.id;
        (*msg).data = g.last.as_mut_ptr();
        (*msg).len = g.last.len() as i32;
    }
    if !call.is_null() {
        *call = 0;
    }
    true
}

#[cfg(test)]
pub fn drain(pipe: i32) -> Vec<(i32, Vec<u8>)> {
    let mut out = Vec::new();
    with(|g| {
        out.extend(g.q[which(pipe)].drain(..).map(|e| (e.id, e.data)));
    });
    out
}

#[cfg(test)]
pub static TEST_LOCK: Mutex<()> = Mutex::new(());

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn per_pipe_fifo() {
        let _g = TEST_LOCK.lock();
        drain(1);
        drain(2);
        push(1, 101, &[]);
        push(2, 102, &[1, 2]);
        push(1, 103, &[9]);
        let mut m = CallbackMsg {
            user: 0,
            id: 0,
            data: std::ptr::null_mut(),
            len: 0,
        };
        let mut c = 0i32;
        // SAFETY: valid out pointers.
        unsafe {
            assert!(pop(1, &mut m, &mut c));
            assert_eq!((m.id, m.len), (101, 0));
            assert!(pop(1, &mut m, &mut c));
            assert_eq!((m.id, *m.data), (103, 9));
            assert!(!pop(1, &mut m, &mut c));
            assert!(pop(2, &mut m, std::ptr::null_mut()));
            assert_eq!((m.id, m.len), (102, 2));
        }
    }

    #[test]
    fn call_results_complete_once() {
        let _g = TEST_LOCK.lock();
        drain(1);
        let h = begin_call();
        assert!(h != 0);
        assert_eq!(call_state(h), Some(false));
        let mut buf = [0u8; 8];
        // SAFETY: buf is 8 writable bytes.
        unsafe {
            assert!(!take_result(h, buf.as_mut_ptr(), 8, 1101));
            complete_call(h, 1101, &[1, 2, 3]);
            assert_eq!(call_state(h), Some(true));
            let q = drain(1);
            assert_eq!(q.len(), 1);
            assert_eq!(q[0].0, CALL_COMPLETED);
            assert_eq!(&q[0].1[..], &call_completed(h, 1101, 3)[..]);
            assert!(!take_result(h, buf.as_mut_ptr(), 8, 1102), "wrong type");
            assert!(take_result(h, buf.as_mut_ptr(), 8, 1101));
            assert_eq!(&buf[..3], &[1, 2, 3]);
            assert!(!take_result(h, buf.as_mut_ptr(), 8, 1101), "only once");
        }
        assert_eq!(call_state(h), None);
    }
}
