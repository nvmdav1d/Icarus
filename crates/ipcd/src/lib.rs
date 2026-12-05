//! The Mach service a Mac game's `libsteam_api.dylib` looks up to find Steam
//! (`com.valvesoftware.steam.ipctool`, normally Valve's `ipcserver`). Only the two messages the
//! game side sends are answered: the version check and GetSteamPath. Layouts were read from the
//! Steam-for-Mac `libsteam_api.dylib` (docs/MAC-STEAMWORKS.md, section 1.2 and "Spike results").
//!
//! Message = 0x18-byte `mach_msg_header_t`, then u32 code at +0x18, u32 argument at +0x1c.
//! The client receives into 0x28 / 0x228-byte buffers, which must also hold the kernel's 8-byte
//! trailer, so replies are 0x20 / 0x220 bytes.

pub mod mach;

pub const SERVICE: &str = "com.valvesoftware.steam.ipctool";
/// "Which ipcserver version are you?" The client wants a reply > 0x67.
pub const CODE_VERSION: u32 = 100_001;
/// One-way "please exit" the client sends before restarting a too-old server. No reply.
pub const CODE_STOP: u32 = 100_000;
/// "Where is Steam?" Reply: pid at +0x1c, path at +0x20; the client loads `<dir of path>/steamclient.dylib`.
pub const CODE_STEAM_PATH: u32 = 0xe;
/// Above every known client minimum (0x68), not u32::MAX in case some client compares signed.
pub const VERSION: u32 = 0x1000;
const HDR: usize = 0x18;
/// Request size (header + code + argument).
pub const REQ_LEN: usize = 0x20;
const PATH_REPLY_LEN: usize = 0x220;
/// Room for the path including its NUL.
pub const PATH_MAX: usize = PATH_REPLY_LEN - 0x20;
/// `MACH_MSG_TYPE_MOVE_SEND`: the reply consumes the send right the request carried.
const MOVE_SEND: u32 = 17;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Request {
    pub bits: u32,
    pub size: u32,
    /// The client's reply port (we hold a send right to it after receive).
    pub remote: u32,
    pub id: u32,
    pub code: u32,
    pub arg: u32,
}

fn u32_at(b: &[u8], off: usize) -> u32 {
    let mut w = [0u8; 4];
    w.copy_from_slice(&b[off..off + 4]);
    u32::from_le_bytes(w)
}

fn put(b: &mut [u8], off: usize, v: u32) {
    b[off..off + 4].copy_from_slice(&v.to_le_bytes());
}

/// Decode a received message; None if it is too short to be one of ours.
pub fn parse(buf: &[u8]) -> Option<Request> {
    if buf.len() < REQ_LEN {
        return None;
    }
    Some(Request {
        bits: u32_at(buf, 0),
        size: u32_at(buf, 4),
        remote: u32_at(buf, 8),
        id: u32_at(buf, 0x14),
        code: u32_at(buf, 0x18),
        arg: u32_at(buf, 0x1c),
    })
}

/// The reply to send, or None when the message needs none (unknown code, stop, no reply port).
/// `path` must be shorter than PATH_MAX (checked by the caller at start-up).
pub fn reply(req: &Request, pid: u32, path: &[u8]) -> Option<Vec<u8>> {
    if req.remote == 0 {
        return None;
    }
    let mut out = match req.code {
        CODE_VERSION => {
            let mut b = vec![0u8; REQ_LEN];
            put(&mut b, 0x1c, VERSION);
            b
        }
        CODE_STEAM_PATH if path.len() < PATH_MAX => {
            let mut b = vec![0u8; PATH_REPLY_LEN];
            put(&mut b, 0x1c, pid);
            b[0x20..0x20 + path.len()].copy_from_slice(path);
            b
        }
        _ => return None,
    };
    put(&mut out, 0, MOVE_SEND);
    let len = out.len() as u32;
    put(&mut out, 4, len);
    put(&mut out, 8, req.remote);
    put(&mut out, 0x14, req.id);
    put(&mut out, HDR, req.code);
    Some(out)
}

/// Client side (what libsteam_api sends): remote COPY_SEND, local MAKE_SEND = 0x1413.
pub fn request(server: u32, reply_port: u32, id: u32, code: u32, arg: u32) -> [u8; REQ_LEN] {
    let mut b = [0u8; REQ_LEN];
    put(&mut b, 0, 0x1413);
    put(&mut b, 4, REQ_LEN as u32);
    put(&mut b, 8, server);
    put(&mut b, 0xc, reply_port);
    put(&mut b, 0x14, id);
    put(&mut b, 0x18, code);
    put(&mut b, 0x1c, arg);
    b
}

/// Client side: (pid, path) from a GetSteamPath reply.
pub fn parse_path_reply(buf: &[u8]) -> Option<(u32, String)> {
    if buf.len() < 0x21 {
        return None;
    }
    let tail = &buf[0x20..];
    let end = tail.iter().position(|&c| c == 0).unwrap_or(tail.len());
    Some((
        u32_at(buf, 0x1c),
        String::from_utf8_lossy(&tail[..end]).into_owned(),
    ))
}

/// What a game would see now: Err(kern code) if nobody answers the service, else
/// (version, steam pid, steam path). Same messages and timeouts as libsteam_api.
pub fn query() -> Result<(u32, u32, String), mach::Kr> {
    let server = mach::look_up(SERVICE)?;
    let me = match mach::new_port() {
        Ok(p) => p,
        Err(k) => {
            mach::deallocate(server);
            return Err(k);
        }
    };
    let r = exchange(server, me);
    mach::deallocate(server);
    mach::destroy(me);
    r
}

fn exchange(server: u32, me: u32) -> Result<(u32, u32, String), mach::Kr> {
    let id = std::process::id();
    let mut buf = mach::Buf([0; 0x400]);
    mach::send(&request(server, me, id, CODE_VERSION, id), 3000)?;
    mach::receive(me, &mut buf, 3000)?;
    let version = u32_at(&buf.0, 0x1c);
    mach::send(&request(server, me, id, CODE_STEAM_PATH, id), 5000)?;
    let n = mach::receive(me, &mut buf, 5000)?;
    let (pid, path) = parse_path_reply(&buf.0[..n.min(buf.0.len())]).ok_or(-1)?;
    Ok((version, pid, path))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn version_roundtrip() {
        // As received: the kernel puts the client's reply port in the remote field.
        let req = parse(&request(9, 7, 1234, CODE_VERSION, 1234)).unwrap();
        assert_eq!(
            (req.remote, req.id, req.code, req.arg),
            (9, 1234, CODE_VERSION, 1234)
        );
        let r = reply(&req, 42, b"/x/y").unwrap();
        assert_eq!(r.len(), 0x20);
        assert_eq!(u32_at(&r, 0), MOVE_SEND);
        assert_eq!(u32_at(&r, 4), 0x20);
        assert_eq!(u32_at(&r, 8), 9);
        assert_eq!(u32_at(&r, 0x14), 1234);
        assert_eq!(u32_at(&r, 0x1c), VERSION);
    }

    #[test]
    fn path_roundtrip() {
        let req = parse(&request(7, 9, 5, CODE_STEAM_PATH, 0)).unwrap();
        let r = reply(&req, 4242, b"/Users/a b/steamac/x").unwrap();
        assert_eq!(r.len(), 0x220);
        assert_eq!(
            parse_path_reply(&r),
            Some((4242, "/Users/a b/steamac/x".to_string()))
        );
    }

    #[test]
    fn no_reply_cases() {
        let stop = parse(&request(7, 9, 5, CODE_STOP, 1)).unwrap();
        assert!(reply(&stop, 1, b"/a").is_none());
        let unknown = parse(&request(7, 9, 5, 0x55, 1)).unwrap();
        assert!(reply(&unknown, 1, b"/a").is_none());
        let no_port = parse(&request(0, 7, 5, CODE_VERSION, 1)).unwrap();
        assert!(reply(&no_port, 1, b"/a").is_none());
        let long = vec![b'a'; PATH_MAX];
        let p = parse(&request(7, 9, 5, CODE_STEAM_PATH, 0)).unwrap();
        assert!(reply(&p, 1, &long).is_none());
        assert!(parse(&[0u8; 0x1f]).is_none());
    }
}
