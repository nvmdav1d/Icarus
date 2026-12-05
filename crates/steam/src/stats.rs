//! Stats and achievements. Steam sends a schema (binary key-values) plus the user's values; an
//! achievement is one bit of a bit-field stat, with its unlock time kept next to it.
use crate::content::Error;
use steam_vent::{Connection, ConnectionTrait};
use steam_vent_proto::steammessages_clientserver_userstats::{
    cmsg_client_store_user_stats2, CMsgClientGetUserStats, CMsgClientGetUserStatsResponse,
    CMsgClientStoreUserStats2, CMsgClientStoreUserStatsResponse,
};

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum StatKind {
    Int,
    Float,
    AvgRate,
    /// A bit-field holding up to 32 achievements.
    Bits,
}

#[derive(Debug, Clone, PartialEq)]
pub struct StatDef {
    pub id: u32,
    pub name: String,
    pub kind: StatKind,
    /// Raw 32 bits: an i32, or an f32's bits.
    pub value: u32,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Achievement {
    pub stat_id: u32,
    pub bit: u32,
    pub name: String,
    pub display: String,
    pub desc: String,
    pub hidden: bool,
    /// Unix seconds, 0 = locked.
    pub unlock_time: u32,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Snapshot {
    pub crc: u32,
    pub stats: Vec<StatDef>,
    pub achievements: Vec<Achievement>,
}

// ---- binary key-values ----

#[derive(Debug, Clone, PartialEq)]
pub enum Kv {
    Obj(Vec<(String, Kv)>),
    Str(String),
    Int(i64),
    Float(f32),
}

impl Kv {
    pub fn get(&self, key: &str) -> Option<&Kv> {
        match self {
            Kv::Obj(v) => v.iter().find(|(k, _)| k == key).map(|(_, v)| v),
            _ => None,
        }
    }
    pub fn str(&self) -> Option<&str> {
        match self {
            Kv::Str(s) => Some(s),
            _ => None,
        }
    }
    pub fn int(&self) -> Option<i64> {
        match self {
            Kv::Int(i) => Some(*i),
            Kv::Str(s) => s.parse().ok(),
            _ => None,
        }
    }
}

fn cstr(d: &[u8], i: &mut usize) -> Option<String> {
    let rest = d.get(*i..)?;
    let n = rest.iter().position(|&b| b == 0)?;
    *i += n + 1;
    Some(String::from_utf8_lossy(&rest[..n]).into_owned())
}

fn obj(d: &[u8], i: &mut usize, depth: usize) -> Option<Vec<(String, Kv)>> {
    if depth > 32 {
        return None;
    }
    let mut out = Vec::new();
    loop {
        let t = *d.get(*i)?;
        *i += 1;
        if t == 8 {
            return Some(out);
        }
        let key = cstr(d, i)?;
        let v = match t {
            0 => Kv::Obj(obj(d, i, depth + 1)?),
            1 => Kv::Str(cstr(d, i)?),
            2 | 4 | 6 => {
                let b = d.get(*i..*i + 4)?;
                *i += 4;
                Kv::Int(i32::from_le_bytes(b.try_into().ok()?) as i64)
            }
            3 => {
                let b = d.get(*i..*i + 4)?;
                *i += 4;
                Kv::Float(f32::from_le_bytes(b.try_into().ok()?))
            }
            7 | 10 => {
                let b = d.get(*i..*i + 8)?;
                *i += 8;
                Kv::Int(i64::from_le_bytes(b.try_into().ok()?))
            }
            _ => return None,
        };
        out.push((key, v));
    }
}

/// Parse Steam's binary key-values: a sequence of (type, key, value) ending in type 8.
pub fn parse_kv(d: &[u8]) -> Option<Kv> {
    let mut i = 0;
    Some(Kv::Obj(obj(d, &mut i, 0)?))
}

/// Schema -> stat definitions (value 0) and achievements (locked).
pub fn parse_schema(bytes: &[u8]) -> Result<(Vec<StatDef>, Vec<Achievement>), Error> {
    let root = parse_kv(bytes).ok_or_else(|| Error::AppInfo("bad stats schema".into()))?;
    // root -> "<appid>" -> "stats" -> "<statid>"
    let Kv::Obj(top) = &root else { unreachable!() };
    let stats = top
        .iter()
        .find_map(|(_, v)| v.get("stats"))
        .ok_or_else(|| Error::AppInfo("schema has no stats".into()))?;
    let (mut defs, mut achs) = (Vec::new(), Vec::new());
    let Kv::Obj(entries) = stats else {
        return Ok((defs, achs));
    };
    for (key, v) in entries {
        let Ok(id) = key.parse::<u32>() else { continue };
        let kind = match v.get("type_int").or(v.get("type")).and_then(|t| t.int()) {
            Some(2) => StatKind::Float,
            Some(3) => StatKind::AvgRate,
            Some(4) => StatKind::Bits,
            _ => match v.get("type").and_then(Kv::str) {
                Some("ACHIEVEMENTS") => StatKind::Bits,
                Some("FLOAT") => StatKind::Float,
                Some("AVGRATE") => StatKind::AvgRate,
                _ => StatKind::Int,
            },
        };
        let name = v.get("name").and_then(Kv::str).unwrap_or("").to_string();
        if kind == StatKind::Bits {
            if let Some(Kv::Obj(bits)) = v.get("bits") {
                for (bk, b) in bits {
                    let Ok(bit) = bk.parse::<u32>() else { continue };
                    let disp = |field: &str| {
                        b.get("display")
                            .and_then(|d| d.get(field))
                            .map(|n| {
                                n.get("english")
                                    .or(Some(n))
                                    .and_then(Kv::str)
                                    .unwrap_or("")
                                    .to_string()
                            })
                            .unwrap_or_default()
                    };
                    achs.push(Achievement {
                        stat_id: id,
                        bit,
                        name: b.get("name").and_then(Kv::str).unwrap_or("").to_string(),
                        display: disp("name"),
                        desc: disp("desc"),
                        hidden: b
                            .get("display")
                            .and_then(|d| d.get("hidden"))
                            .and_then(|h| h.int())
                            .unwrap_or(0)
                            != 0,
                        unlock_time: 0,
                    });
                }
            }
        }
        defs.push(StatDef {
            id,
            name,
            kind,
            value: 0,
        });
    }
    Ok((defs, achs))
}

// ---- Steam calls ----

pub async fn get(conn: &Connection, appid: u32) -> Result<Snapshot, Error> {
    let r: CMsgClientGetUserStatsResponse = conn
        .job(CMsgClientGetUserStats {
            game_id: Some(appid as u64),
            crc_stats: Some(0),
            schema_local_version: Some(-1),
            steam_id_for_user: Some(conn.steam_id().steam64()),
            ..Default::default()
        })
        .await?;
    if r.eresult() != 1 {
        return Err(Error::Eresult(r.eresult()));
    }
    let (mut stats, mut achievements) = parse_schema(r.schema.as_deref().unwrap_or_default())?;
    for s in &r.stats {
        if let Some(d) = stats.iter_mut().find(|d| d.id == s.stat_id()) {
            d.value = s.stat_value();
        }
    }
    for a in &mut achievements {
        let time = r
            .achievement_blocks
            .iter()
            .find(|b| b.achievement_id() == a.stat_id)
            .and_then(|b| b.unlock_time.get(a.bit as usize).copied())
            .unwrap_or(0);
        let bit_set = stats
            .iter()
            .find(|d| d.id == a.stat_id)
            .is_some_and(|d| d.value >> a.bit & 1 == 1);
        a.unlock_time = if bit_set { time.max(1) } else { 0 };
    }
    Ok(Snapshot {
        crc: r.crc_stats(),
        stats,
        achievements,
    })
}

/// Send changed stat values (raw 32 bits each). Returns the new CRC.
pub async fn store(
    conn: &Connection,
    appid: u32,
    crc: u32,
    changes: &[(u32, u32)],
) -> Result<u32, Error> {
    let me = conn.steam_id().steam64();
    let r: CMsgClientStoreUserStatsResponse = conn
        .job(CMsgClientStoreUserStats2 {
            game_id: Some(appid as u64),
            settor_steam_id: Some(me),
            settee_steam_id: Some(me),
            crc_stats: Some(crc),
            explicit_reset: Some(false),
            stats: changes
                .iter()
                .map(|&(id, v)| cmsg_client_store_user_stats2::Stats {
                    stat_id: Some(id),
                    stat_value: Some(v),
                    ..Default::default()
                })
                .collect(),
            ..Default::default()
        })
        .await?;
    if r.eresult() != 1 {
        return Err(Error::Eresult(r.eresult()));
    }
    Ok(r.crc_stats())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn s(out: &mut Vec<u8>, t: u8, k: &str, v: &[u8]) {
        out.push(t);
        out.extend(k.as_bytes());
        out.push(0);
        out.extend(v);
    }
    fn cs(x: &str) -> Vec<u8> {
        let mut v = x.as_bytes().to_vec();
        v.push(0);
        v
    }

    /// {"480": {"stats": {"1": {"type_int":"1","name":"kills"},
    ///                    "2": {"type":"4","name":"ach","bits":{"0":{"name":"ACH_WIN","display":{"name":{"english":"Winner"},"desc":{"english":"Win"},"hidden":"1"}}}}}}}
    fn schema() -> Vec<u8> {
        let mut d = Vec::new();
        s(&mut d, 0, "480", &[]);
        s(&mut d, 0, "stats", &[]);
        s(&mut d, 0, "1", &[]);
        s(&mut d, 1, "type_int", &cs("1"));
        s(&mut d, 1, "name", &cs("kills"));
        d.push(8);
        s(&mut d, 0, "2", &[]);
        s(&mut d, 1, "type", &cs("4"));
        s(&mut d, 1, "name", &cs("ach"));
        s(&mut d, 0, "bits", &[]);
        s(&mut d, 0, "0", &[]);
        s(&mut d, 1, "name", &cs("ACH_WIN"));
        s(&mut d, 0, "display", &[]);
        s(&mut d, 0, "name", &[]);
        s(&mut d, 1, "english", &cs("Winner"));
        d.push(8);
        s(&mut d, 0, "desc", &[]);
        s(&mut d, 1, "english", &cs("Win"));
        d.push(8);
        s(&mut d, 1, "hidden", &cs("1"));
        d.extend([8, 8, 8, 8, 8, 8, 8, 8]); // display, bit 0, bits, stat 2, stats, 480, root
        d
    }

    #[test]
    fn parses_stats_and_achievements() {
        let (stats, achs) = parse_schema(&schema()).unwrap();
        assert_eq!(stats.len(), 2);
        assert_eq!(
            (stats[0].id, stats[0].name.as_str(), stats[0].kind),
            (1, "kills", StatKind::Int)
        );
        assert_eq!(stats[1].kind, StatKind::Bits);
        assert_eq!(achs.len(), 1);
        let a = &achs[0];
        assert_eq!((a.stat_id, a.bit, a.name.as_str()), (2, 0, "ACH_WIN"));
        assert_eq!(
            (a.display.as_str(), a.desc.as_str(), a.hidden),
            ("Winner", "Win", true)
        );
    }

    #[test]
    fn truncated_schema_is_error() {
        let d = schema();
        assert!(parse_schema(&d[..d.len() / 2]).is_err());
        assert!(parse_schema(&[]).is_err());
    }
}
