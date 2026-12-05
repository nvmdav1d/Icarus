//! Talks to the Mac-side engine over localhost TCP. One short connection per request.
//! Frame: u32 length | u64 token | u8 op | u32 appid | payload.  Reply: u32 length | bytes.
use crate::state::session;
use alloc::vec::Vec;
use windows_sys::Win32::Networking::WinSock::{closesocket, connect, recv, send, socket, WSAStartup, INVALID_SOCKET, SOCKADDR, WSADATA};

unsafe fn send_all(s: usize, mut b: &[u8]) -> bool {
    while !b.is_empty() {
        let n = send(s, b.as_ptr(), b.len() as i32, 0);
        if n <= 0 {
            return false;
        }
        b = &b[n as usize..];
    }
    true
}

unsafe fn recv_exact(s: usize, out: &mut [u8]) -> bool {
    let mut got = 0;
    while got < out.len() {
        let n = recv(s, out.as_mut_ptr().add(got), (out.len() - got) as i32, 0);
        if n <= 0 {
            return false;
        }
        got += n as usize;
    }
    true
}

pub fn request(op: u8, payload: &[u8]) -> Option<Vec<u8>> {
    let sess = session();
    if sess.port == 0 {
        return None;
    }
    unsafe {
        let mut wsa: WSADATA = core::mem::zeroed();
        WSAStartup(0x0202, &mut wsa);
        let sock = socket(2, 1, 6);
        if sock == INVALID_SOCKET {
            return None;
        }
        let mut addr = [0u8; 16];
        addr[0] = 2; // AF_INET
        addr[2..4].copy_from_slice(&sess.port.to_be_bytes());
        addr[4..8].copy_from_slice(&[127, 0, 0, 1]);
        if connect(sock, addr.as_ptr() as *const SOCKADDR, 16) != 0 {
            closesocket(sock);
            return None;
        }
        let mut frame = Vec::with_capacity(17 + payload.len());
        frame.extend_from_slice(&((13 + payload.len()) as u32).to_le_bytes());
        frame.extend_from_slice(&sess.token.to_le_bytes());
        frame.push(op);
        frame.extend_from_slice(&sess.appid.to_le_bytes());
        frame.extend_from_slice(payload);
        let mut reply = None;
        if send_all(sock, &frame) {
            let mut len = [0u8; 4];
            if recv_exact(sock, &mut len) {
                let n = u32::from_le_bytes(len) as usize;
                if n <= 4 * 1024 * 1024 {
                    let mut body = alloc::vec![0u8; n];
                    if recv_exact(sock, &mut body) {
                        reply = Some(body);
                    }
                }
            }
        }
        closesocket(sock);
        reply
    }
}
