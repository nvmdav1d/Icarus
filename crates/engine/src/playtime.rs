//! Play time for games added from disk (Steam keeps its own for Steam games): support/playtime.json.
use crate::store::write_atomic;
use crate::Error;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::Path;
use std::sync::Mutex;
use std::time::{SystemTime, UNIX_EPOCH};

#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Played {
    pub minutes: u32,
    /// Unix seconds the last session ended, 0 = never.
    pub last_played: u32,
    /// Seconds short of a full minute, carried to the next session.
    pub rest_secs: u32,
}

pub type Playtime = BTreeMap<u32, Played>;

const FILE: &str = "playtime.json";

/// Two games ending at once must not both load-modify-save the file.
static WRITE: Mutex<()> = Mutex::new(());

pub fn now() -> u32 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| u32::try_from(d.as_secs()).unwrap_or(u32::MAX))
}

pub fn load(dir: &Path) -> Playtime {
    std::fs::read(dir.join(FILE))
        .ok()
        .and_then(|b| serde_json::from_slice(&b).ok())
        .unwrap_or_default()
}

fn save(dir: &Path, p: &Playtime) -> Result<(), Error> {
    let b = serde_json::to_vec_pretty(p).map_err(|e| Error::Other(e.to_string()))?;
    write_atomic(&dir.join(FILE), &b)
}

/// Add one session (unix seconds) to `appid`.
fn add(p: &mut Playtime, appid: u32, start: u32, end: u32) {
    let e = p.entry(appid).or_default();
    let secs = u64::from(end.saturating_sub(start)) + u64::from(e.rest_secs);
    let mins = u32::try_from(secs / 60).unwrap_or(u32::MAX);
    e.minutes = e.minutes.saturating_add(mins);
    e.rest_secs = (secs % 60) as u32;
    e.last_played = e.last_played.max(end);
}

/// Record a session that ran from `start` to `end` (unix seconds) and save. Blocking.
pub fn record(dir: &Path, appid: u32, start: u32, end: u32) -> Result<Played, Error> {
    let _g = WRITE.lock().unwrap_or_else(|e| e.into_inner());
    let mut p = load(dir);
    add(&mut p, appid, start, end);
    save(dir, &p)?;
    Ok(p.get(&appid).copied().unwrap_or_default())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sessions_accumulate_and_carry_seconds() {
        let mut p = Playtime::new();
        add(&mut p, 7, 1000, 1000 + 90);
        assert_eq!((p[&7].minutes, p[&7].rest_secs), (1, 30));
        add(&mut p, 7, 2000, 2000 + 45);
        assert_eq!((p[&7].minutes, p[&7].rest_secs), (2, 15));
        assert_eq!(p[&7].last_played, 2045);
        // a clock that went backwards adds nothing and keeps the later date
        add(&mut p, 7, 5000, 10);
        assert_eq!((p[&7].minutes, p[&7].last_played), (2, 2045));
    }

    #[test]
    fn playtime_persists() {
        let t = tempfile::tempdir().unwrap();
        assert!(load(t.path()).is_empty());
        record(t.path(), 0x8000_0001, 100, 100 + 600).unwrap();
        let got = record(t.path(), 0x8000_0001, 1000, 1000 + 120).unwrap();
        assert_eq!((got.minutes, got.last_played), (12, 1120));
        let p = load(t.path());
        assert_eq!(p[&0x8000_0001].minutes, 12);
        assert_eq!(p.len(), 1);
    }
}
