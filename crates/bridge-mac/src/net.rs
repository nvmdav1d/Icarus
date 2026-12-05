//! Talks to the engine over the localhost link (crates/engine/src/link.rs), like
//! crates/bridge/src/net.rs on Windows. One short connection per request.
//! Request: u32 length | u64 token | u8 op | u32 appid | payload.  Reply: u32 length | bytes.
use crate::session;
use std::io::{Read, Write};
use std::net::{Ipv4Addr, SocketAddr, TcpStream};
use std::time::Duration;

pub const OP_GET: u8 = 1;
pub const OP_STORE: u8 = 2;

/// The request frame, length prefix included.
pub fn frame(token: u64, op: u8, appid: u32, payload: &[u8]) -> Vec<u8> {
    let mut f = Vec::with_capacity(17 + payload.len());
    f.extend_from_slice(&((13 + payload.len()) as u32).to_le_bytes());
    f.extend_from_slice(&token.to_le_bytes());
    f.push(op);
    f.extend_from_slice(&appid.to_le_bytes());
    f.extend_from_slice(payload);
    f
}

/// Send one request to the engine; None if there is no link or it failed.
pub fn request(op: u8, payload: &[u8]) -> Option<Vec<u8>> {
    let s = session();
    if s.port == 0 {
        return None;
    }
    let addr = SocketAddr::from((Ipv4Addr::LOCALHOST, s.port));
    let mut sock = TcpStream::connect_timeout(&addr, Duration::from_secs(3)).ok()?;
    // The engine asks Steam; give it time, but never hang a game thread forever.
    sock.set_read_timeout(Some(Duration::from_secs(30))).ok()?;
    sock.set_write_timeout(Some(Duration::from_secs(10))).ok()?;
    sock.write_all(&frame(s.token, op, s.appid, payload)).ok()?;
    let mut len = [0u8; 4];
    sock.read_exact(&mut len).ok()?;
    let n = u32::from_le_bytes(len) as usize;
    if n > 16 * 1024 * 1024 {
        return None;
    }
    let mut body = vec![0u8; n];
    sock.read_exact(&mut body).ok()?;
    Some(body)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn frame_matches_engine_parse_request() {
        // Same bytes engine::link::parse_request reads after the length prefix.
        let f = frame(42, 2, 480, &[1, 2, 3]);
        assert_eq!(&f[..4], &16u32.to_le_bytes());
        assert_eq!(&f[4..12], &42u64.to_le_bytes());
        assert_eq!(f[12], 2);
        assert_eq!(&f[13..17], &480u32.to_le_bytes());
        assert_eq!(&f[17..], &[1, 2, 3]);
    }
}
