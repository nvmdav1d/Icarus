//! Minimal Mach / bootstrap FFI (libSystem). Ports are plain u32 names.
use std::ffi::{c_char, CString};

pub type Port = u32;
/// `kern_return_t` / `mach_msg_return_t`.
pub type Kr = i32;

pub const RCV_TIMED_OUT: Kr = 0x1000_4003;
const SEND_MSG: i32 = 1;
const RCV_MSG: i32 = 2;
const SEND_TIMEOUT: i32 = 0x10;
const RCV_TIMEOUT: i32 = 0x100;
const RIGHT_RECEIVE: u32 = 1;
const MAKE_SEND: u32 = 20;

extern "C" {
    static bootstrap_port: Port;
    static mach_task_self_: Port;
    fn bootstrap_check_in(bp: Port, name: *const c_char, sp: *mut Port) -> Kr;
    fn bootstrap_look_up(bp: Port, name: *const c_char, sp: *mut Port) -> Kr;
    fn bootstrap_register(bp: Port, name: *const c_char, sp: Port) -> Kr;
    fn mach_msg(
        msg: *mut u8,
        option: i32,
        send_size: u32,
        rcv_size: u32,
        rcv_name: Port,
        timeout: u32,
        notify: Port,
    ) -> Kr;
    fn mach_port_allocate(task: Port, right: u32, name: *mut Port) -> Kr;
    fn mach_port_insert_right(task: Port, name: Port, poly: Port, poly_poly: u32) -> Kr;
    fn mach_port_deallocate(task: Port, name: Port) -> Kr;
    fn mach_port_mod_refs(task: Port, name: Port, right: u32, delta: i32) -> Kr;
}

/// Mach messages must be 4-byte aligned.
#[repr(C, align(8))]
pub struct Buf(pub [u8; 0x400]);

fn cname(name: &str) -> Result<CString, Kr> {
    CString::new(name).map_err(|_| -1)
}

fn kr(k: Kr) -> Result<(), Kr> {
    if k == 0 {
        Ok(())
    } else {
        Err(k)
    }
}

/// Receive right for a name launchd holds for us (MachServices in our job plist).
pub fn check_in(name: &str) -> Result<Port, Kr> {
    let n = cname(name)?;
    let mut p = 0;
    // SAFETY: valid C string and out pointer.
    kr(unsafe { bootstrap_check_in(bootstrap_port, n.as_ptr(), &mut p) })?;
    Ok(p)
}

/// Send right to a registered service (what the game does).
pub fn look_up(name: &str) -> Result<Port, Kr> {
    let n = cname(name)?;
    let mut p = 0;
    // SAFETY: valid C string and out pointer.
    kr(unsafe { bootstrap_look_up(bootstrap_port, n.as_ptr(), &mut p) })?;
    Ok(p)
}

/// A fresh receive right with a send right on the same name.
pub fn new_port() -> Result<Port, Kr> {
    let mut p = 0;
    // SAFETY: out pointer; task port of this process.
    unsafe {
        kr(mach_port_allocate(mach_task_self_, RIGHT_RECEIVE, &mut p))?;
        kr(mach_port_insert_right(mach_task_self_, p, p, MAKE_SEND))?;
    }
    Ok(p)
}

/// Deprecated (10.5) way to publish a name from a process launchd did not start.
pub fn register(name: &str) -> Result<Port, Kr> {
    let n = cname(name)?;
    let p = new_port()?;
    // SAFETY: valid C string; p holds a send right.
    kr(unsafe { bootstrap_register(bootstrap_port, n.as_ptr(), p) })?;
    Ok(p)
}

pub fn deallocate(p: Port) {
    // SAFETY: drops one user reference of a name we own.
    unsafe { mach_port_deallocate(mach_task_self_, p) };
}

/// Free a port made by [`new_port`] (its receive right and our send right).
pub fn destroy(p: Port) {
    // SAFETY: p is a receive right we own; afterwards the send right is a dead name we release.
    unsafe {
        mach_port_mod_refs(mach_task_self_, p, RIGHT_RECEIVE, -1);
        mach_port_deallocate(mach_task_self_, p);
    }
}

/// Receive one message on `port` into `buf`; returns its size (without trailer).
pub fn receive(port: Port, buf: &mut Buf, timeout_ms: u32) -> Result<usize, Kr> {
    let len = buf.0.len() as u32;
    // SAFETY: buf is aligned and `len` bytes long.
    kr(unsafe {
        mach_msg(
            buf.0.as_mut_ptr(),
            RCV_MSG | RCV_TIMEOUT,
            0,
            len,
            port,
            timeout_ms,
            0,
        )
    })?;
    Ok(u32::from_le_bytes([buf.0[4], buf.0[5], buf.0[6], buf.0[7]]) as usize)
}

/// Send a complete message (header first, size in the header).
pub fn send(msg: &[u8], timeout_ms: u32) -> Result<(), Kr> {
    let mut b = Buf([0; 0x400]);
    let n = msg.len().min(b.0.len());
    b.0[..n].copy_from_slice(&msg[..n]);
    // SAFETY: aligned buffer holding a well-formed message of n bytes.
    kr(unsafe {
        mach_msg(
            b.0.as_mut_ptr(),
            SEND_MSG | SEND_TIMEOUT,
            n as u32,
            0,
            0,
            timeout_ms,
            0,
        )
    })
}
