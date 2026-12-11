//! Wire format between the engine and the Windows-side bridge (crates/bridge/src/net.rs, stats.rs).
//! Request:  u32 length | u64 token | u8 op | u32 appid | payload.   Reply: u32 length | bytes.
//!   op 1: get stats        -> 1, snapshot            (or 0)
//!   op 2: store stats      payload: crc u32, n u32, n x (id u32, value u32) -> 1, new crc u32 (or 0)
//!   op 3: app ticket       payload: [appid u32] -> 1, i_app_id u32, i_steam_id u32, i_sig u32, cb_sig u32, len u32, bytes (or 0)
//!   op 4: encrypted ticket payload: userdata -> 1, len u32, bytes (or 0, eresult i32)
use steam::stats::{Snapshot, StatKind};
use steam::ticket::AppTicket;

pub const OP_GET: u8 = 1;
pub const OP_STORE: u8 = 2;
pub const OP_TICKET: u8 = 3;
pub const OP_ENCRYPTED_TICKET: u8 = 4;

pub struct Request<'a> {
    pub token: u64,
    pub op: u8,
    pub appid: u32,
    pub payload: &'a [u8],
}

pub fn parse_request(b: &[u8]) -> Option<Request<'_>> {
    if b.len() < 13 {
        return None;
    }
    Some(Request {
        token: u64::from_le_bytes(b[0..8].try_into().ok()?),
        op: b[8],
        appid: u32::from_le_bytes(b[9..13].try_into().ok()?),
        payload: &b[13..],
    })
}

fn put_str(out: &mut Vec<u8>, s: &str) {
    let b = &s.as_bytes()[..s.len().min(u16::MAX as usize)];
    out.extend((b.len() as u16).to_le_bytes());
    out.extend(b);
}

pub fn encode_snapshot(s: &Snapshot) -> Vec<u8> {
    let mut o = vec![1u8];
    o.extend(s.crc.to_le_bytes());
    o.extend((s.stats.len() as u32).to_le_bytes());
    for t in &s.stats {
        o.extend(t.id.to_le_bytes());
        o.push(match t.kind {
            StatKind::Int => 0,
            StatKind::Float => 1,
            StatKind::AvgRate => 2,
            StatKind::Bits => 3,
        });
        o.extend(t.value.to_le_bytes());
        put_str(&mut o, &t.name);
    }
    o.extend((s.achievements.len() as u32).to_le_bytes());
    for a in &s.achievements {
        o.extend(a.stat_id.to_le_bytes());
        o.extend(a.bit.to_le_bytes());
        o.extend(a.unlock_time.to_le_bytes());
        o.push(a.hidden as u8);
        put_str(&mut o, &a.name);
        put_str(&mut o, &a.display);
        put_str(&mut o, &a.desc);
    }
    o
}

/// (crc, [(stat id, raw value)])
pub fn parse_store(p: &[u8]) -> Option<(u32, Vec<(u32, u32)>)> {
    let crc = u32::from_le_bytes(p.get(0..4)?.try_into().ok()?);
    let n = u32::from_le_bytes(p.get(4..8)?.try_into().ok()?) as usize;
    if n > 100_000 || p.len() != 8 + n * 8 {
        return None;
    }
    let v = (0..n)
        .map(|i| {
            let o = 8 + i * 8;
            (
                u32::from_le_bytes(p[o..o + 4].try_into().unwrap_or([0; 4])),
                u32::from_le_bytes(p[o + 4..o + 8].try_into().unwrap_or([0; 4])),
            )
        })
        .collect();
    Some((crc, v))
}

pub fn encode_store_ok(new_crc: u32) -> Vec<u8> {
    let mut o = vec![1u8];
    o.extend(new_crc.to_le_bytes());
    o
}

pub fn encode_ticket(t: &AppTicket) -> Vec<u8> {
    let mut o = Vec::with_capacity(21 + t.bytes.len());
    o.push(1);
    o.extend(t.i_app_id.to_le_bytes());
    o.extend(t.i_steam_id.to_le_bytes());
    o.extend(t.i_signature.to_le_bytes());
    o.extend(t.cb_signature.to_le_bytes());
    o.extend((t.bytes.len() as u32).to_le_bytes());
    o.extend(&t.bytes);
    o
}

pub fn encode_encrypted_ticket(bytes: &[u8]) -> Vec<u8> {
    let mut o = Vec::with_capacity(5 + bytes.len());
    o.push(1);
    o.extend((bytes.len() as u32).to_le_bytes());
    o.extend(bytes);
    o
}

/// Achievements newly unlocked by a store: the bit is set in the new value but not in the old one.
/// Returns indexes into `snap.achievements`.
pub fn newly_unlocked(snap: &Snapshot, changes: &[(u32, u32)]) -> Vec<usize> {
    snap.achievements
        .iter()
        .enumerate()
        .filter(|(_, a)| {
            let old = snap
                .stats
                .iter()
                .find(|t| t.id == a.stat_id)
                .map_or(0, |t| t.value);
            changes
                .iter()
                .any(|&(id, new)| id == a.stat_id && new >> a.bit & 1 == 1 && old >> a.bit & 1 == 0)
        })
        .map(|(i, _)| i)
        .collect()
}

/// Text safe to put inside an AppleScript string literal.
pub fn applescript_escape(s: &str) -> String {
    s.chars()
        .filter(|c| !c.is_control())
        .collect::<String>()
        .replace('\\', "\\\\")
        .replace('"', "\\\"")
}

/// 128 bits of unguessable data for the link token.
pub fn random_token() -> u64 {
    use std::io::Read;
    let mut b = [0u8; 8];
    if std::fs::File::open("/dev/urandom")
        .and_then(|mut f| f.read_exact(&mut b))
        .is_err()
    {
        // Fall back to the clock; the link only listens on localhost.
        let t = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(1, |d| d.as_nanos() as u64);
        return t | 1;
    }
    u64::from_le_bytes(b) | 1
}

#[cfg(test)]
mod tests {
    use super::*;
    use steam::stats::{Achievement, StatDef};

    #[test]
    fn snapshot_layout_matches_what_the_bridge_reads() {
        let s = Snapshot {
            crc: 7,
            stats: vec![StatDef {
                id: 3,
                name: "kills".into(),
                kind: StatKind::Float,
                value: 0x3f800000,
            }],
            achievements: vec![Achievement {
                stat_id: 5,
                bit: 2,
                name: "ACH".into(),
                display: "Disp".into(),
                desc: "d".into(),
                hidden: true,
                unlock_time: 99,
            }],
        };
        let b = encode_snapshot(&s);
        assert_eq!(&b[..9], &[1, 7, 0, 0, 0, 1, 0, 0, 0]); // ok, crc, n_stats
        assert_eq!(&b[9..14], &[3, 0, 0, 0, 1]); // id, kind float
        assert_eq!(&b[14..18], &0x3f800000u32.to_le_bytes());
        assert_eq!(&b[18..25], &[5, 0, b'k', b'i', b'l', b'l', b's']); // name: u16 length + bytes
    }

    #[test]
    fn store_payload_roundtrip_and_validation() {
        let mut p = 9u32.to_le_bytes().to_vec();
        p.extend(2u32.to_le_bytes());
        for (id, v) in [(1u32, 10u32), (2, 20)] {
            p.extend(id.to_le_bytes());
            p.extend(v.to_le_bytes());
        }
        assert_eq!(parse_store(&p), Some((9, vec![(1, 10), (2, 20)])));
        assert!(parse_store(&p[..p.len() - 1]).is_none());
        assert!(parse_store(&[0; 3]).is_none());
    }

    #[test]
    fn finds_new_unlocks_only() {
        let s = Snapshot {
            crc: 0,
            stats: vec![StatDef {
                id: 5,
                name: "b".into(),
                kind: StatKind::Bits,
                value: 0b01,
            }],
            achievements: vec![
                Achievement {
                    stat_id: 5,
                    bit: 0,
                    name: "A".into(),
                    display: "".into(),
                    desc: "".into(),
                    hidden: false,
                    unlock_time: 1,
                },
                Achievement {
                    stat_id: 5,
                    bit: 1,
                    name: "B".into(),
                    display: "".into(),
                    desc: "".into(),
                    hidden: false,
                    unlock_time: 0,
                },
                Achievement {
                    stat_id: 5,
                    bit: 2,
                    name: "C".into(),
                    display: "".into(),
                    desc: "".into(),
                    hidden: false,
                    unlock_time: 0,
                },
            ],
        };
        // bit 0 already set, bit 1 newly set, bit 2 still clear
        assert_eq!(newly_unlocked(&s, &[(5, 0b011)]), vec![1]);
        assert!(newly_unlocked(&s, &[(9, 0b111)]).is_empty());
    }

    #[test]
    fn applescript_text_is_escaped() {
        let out = applescript_escape("Say \"hi\" \\ now");
        assert_eq!(out, "Say \\\"hi\\\" \\\\ now");
        assert!(!applescript_escape("line\nbreak").contains('\n'));
    }

    #[test]
    fn request_parse() {
        let mut b = 42u64.to_le_bytes().to_vec();
        b.push(2);
        b.extend(480u32.to_le_bytes());
        b.extend([1, 2, 3]);
        let r = parse_request(&b).unwrap();
        assert_eq!(
            (r.token, r.op, r.appid, r.payload),
            (42, 2, 480, &[1u8, 2, 3][..])
        );
        assert!(parse_request(&b[..12]).is_none());
    }
}
