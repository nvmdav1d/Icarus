//! The game's stats and achievements, kept in memory (ported from crates/bridge/src/stats.rs).
//! Loaded from the engine (which asks Steam for the signed-in user), changed locally by the game,
//! sent back when the game calls StoreStats. Network work runs on short-lived threads so a game
//! thread never waits on Steam, except a getter called while the first load is still running
//! (newer SDKs expect stats to be there right after SteamAPI_Init; we wait up to a few seconds).
use crate::callbacks;
use crate::net::{self, OP_GET, OP_STORE};
use crate::{log, session};
use std::sync::{Condvar, Mutex, MutexGuard};
use std::time::{Duration, Instant};

pub const USER_STATS_RECEIVED: i32 = 1101;
pub const USER_STATS_STORED: i32 = 1102;
pub const USER_ACHIEVEMENT_STORED: i32 = 1103;
const RESULT_OK: i32 = 1;
const RESULT_FAIL: i32 = 2;

/// Stat kinds as the link sends them.
pub const KIND_FLOAT: u8 = 1;
pub const KIND_AVGRATE: u8 = 2;
pub const KIND_BITS: u8 = 3;

pub struct Stat {
    pub id: u32,
    pub kind: u8,
    /// Raw 32 bits: an i32 or an f32's bits.
    pub value: u32,
    /// NUL-terminated; 'static because the game may keep pointers we hand out.
    pub name: &'static [u8],
    pub dirty: bool,
}

pub struct Ach {
    pub stat_id: u32,
    pub bit: u32,
    /// Unix seconds, 0 = locked.
    pub unlock: u32,
    pub hidden: bool,
    pub name: &'static [u8],
    pub display: &'static [u8],
    pub desc: &'static [u8],
    /// Unlocked since the last store: reported (UserAchievementStored_t) when the store completes.
    pub fresh: bool,
}

#[derive(Default)]
pub struct Snap {
    pub crc: u32,
    pub stats: Vec<Stat>,
    pub achs: Vec<Ach>,
}

struct State {
    snap: Option<Snap>,
    loading: bool,
    /// RequestUserStats calls waiting for the running load.
    calls: Vec<u64>,
}

static ST: Mutex<State> = Mutex::new(State {
    snap: None,
    loading: false,
    calls: Vec::new(),
});
static LOADED: Condvar = Condvar::new();
/// One store at a time, so each uses the crc the previous one returned.
static STORING: Mutex<()> = Mutex::new(());

fn state() -> Option<MutexGuard<'static, State>> {
    ST.lock().ok()
}

// ---- snapshot from the engine (engine::link::encode_snapshot) ----

struct Rd<'a> {
    b: &'a [u8],
    i: usize,
}

impl Rd<'_> {
    fn take(&mut self, n: usize) -> Option<&[u8]> {
        let v = self.b.get(self.i..self.i.checked_add(n)?)?;
        self.i += n;
        Some(v)
    }
    fn u8(&mut self) -> Option<u8> {
        Some(self.take(1)?[0])
    }
    fn u32(&mut self) -> Option<u32> {
        Some(u32::from_le_bytes(self.take(4)?.try_into().ok()?))
    }
    /// u16 length + bytes, returned NUL-terminated and leaked (schema strings, a few KB per load).
    fn z(&mut self) -> Option<&'static [u8]> {
        let n = u16::from_le_bytes(self.take(2)?.try_into().ok()?) as usize;
        let s = self.take(n)?;
        let mut v: Vec<u8> = s.iter().copied().filter(|&c| c != 0).collect();
        v.push(0);
        Some(Box::leak(v.into_boxed_slice()))
    }
}

pub fn parse(b: &[u8]) -> Option<Snap> {
    let mut r = Rd { b, i: 0 };
    if r.u8()? != 1 {
        return None;
    }
    let crc = r.u32()?;
    let mut stats = Vec::new();
    for _ in 0..r.u32()?.min(100_000) {
        stats.push(Stat {
            id: r.u32()?,
            kind: r.u8()?,
            value: r.u32()?,
            name: r.z()?,
            dirty: false,
        });
    }
    let mut achs = Vec::new();
    for _ in 0..r.u32()?.min(100_000) {
        let (stat_id, bit, unlock, hidden) = (r.u32()?, r.u32()?, r.u32()?, r.u8()? != 0);
        achs.push(Ach {
            stat_id,
            bit,
            unlock,
            hidden,
            name: r.z()?,
            display: r.z()?,
            desc: r.z()?,
            fresh: false,
        });
    }
    Some(Snap { crc, stats, achs })
}

/// A reload must not lose what the game changed but has not stored yet.
fn merge(old: Option<Snap>, mut new: Snap) -> Snap {
    let Some(old) = old else { return new };
    for st in new.stats.iter_mut() {
        if let Some(o) = old.stats.iter().find(|o| o.id == st.id && o.dirty) {
            st.value = o.value;
            st.dirty = true;
        }
    }
    for a in new.achs.iter_mut() {
        if let Some(o) = old.achs.iter().find(|o| o.name == a.name && o.fresh) {
            a.unlock = o.unlock;
            a.fresh = true;
        }
    }
    new
}

/// NUL-terminated `z` equals `name` (no NUL).
pub fn same(z: &[u8], name: &[u8]) -> bool {
    z.len() == name.len() + 1 && &z[..name.len()] == name
}

// ---- callback payloads (Mac packs Steam callbacks to 4 bytes) ----

/// UserStatsReceived_t { u64 game id, i32 result, CSteamID user } = 20 bytes.
pub fn stats_received(appid: u32, ok: bool, steamid: u64) -> [u8; 20] {
    let mut p = [0u8; 20];
    p[0..8].copy_from_slice(&(appid as u64).to_le_bytes());
    p[8..12].copy_from_slice(&(if ok { RESULT_OK } else { RESULT_FAIL }).to_le_bytes());
    p[12..20].copy_from_slice(&steamid.to_le_bytes());
    p
}

/// UserStatsStored_t { u64 game id, i32 result } = 12 bytes.
pub fn stats_stored(appid: u32, ok: bool) -> [u8; 12] {
    let mut p = [0u8; 12];
    p[0..8].copy_from_slice(&(appid as u64).to_le_bytes());
    p[8..12].copy_from_slice(&(if ok { RESULT_OK } else { RESULT_FAIL }).to_le_bytes());
    p
}

/// UserAchievementStored_t { u64 game id, bool group, char name[128], u32 cur, u32 max } = 148.
pub fn ach_stored(appid: u32, name: &[u8], cur: u32, max: u32) -> [u8; 148] {
    let mut p = [0u8; 148];
    p[0..8].copy_from_slice(&(appid as u64).to_le_bytes());
    let name = name.strip_suffix(&[0]).unwrap_or(name);
    let n = name.len().min(127);
    p[9..9 + n].copy_from_slice(&name[..n]);
    p[140..144].copy_from_slice(&cur.to_le_bytes());
    p[144..148].copy_from_slice(&max.to_le_bytes());
    p
}

fn spawn(name: &str, f: impl FnOnce() + Send + 'static) {
    // A thread that cannot start (should not happen) runs the work inline instead.
    let f = std::sync::Arc::new(Mutex::new(Some(f)));
    let f2 = f.clone();
    let started = std::thread::Builder::new()
        .name(format!("steamac-{name}"))
        .spawn(move || {
            if let Some(f) = f2.lock().ok().and_then(|mut g| g.take()) {
                f();
            }
        });
    if started.is_err() {
        if let Some(f) = f.lock().ok().and_then(|mut g| g.take()) {
            f();
        }
    }
}

// ---- load ----

/// Ask the engine for the user's stats (unless a load is already running). When it finishes,
/// UserStatsReceived_t goes out as a callback and as the result of `call` (0 = no call).
pub fn start_load(call: u64) {
    let Some(mut g) = state() else { return };
    if call != 0 {
        g.calls.push(call);
    }
    if g.loading {
        return;
    }
    g.loading = true;
    drop(g);
    spawn("stats", || {
        let got = net::request(OP_GET, &[]).and_then(|b| parse(&b));
        let ok = got.is_some();
        let calls = match state() {
            Some(mut g) => {
                if let Some(n) = got {
                    log(&format!(
                        "stats loaded: {} stats, {} achievements",
                        n.stats.len(),
                        n.achs.len()
                    ));
                    let old = g.snap.take();
                    g.snap = Some(merge(old, n));
                } else {
                    log("stats load failed (no link, or Steam refused)");
                }
                g.loading = false;
                std::mem::take(&mut g.calls)
            }
            None => Vec::new(),
        };
        LOADED.notify_all();
        let s = session();
        let p = stats_received(s.appid, ok, s.steamid);
        callbacks::push(1, USER_STATS_RECEIVED, &p);
        for c in calls {
            callbacks::complete_call(c, USER_STATS_RECEIVED, &p);
        }
    });
}

/// True once stats are in memory.
pub fn loaded() -> bool {
    state().is_some_and(|g| g.snap.is_some())
}

/// Run `f` on the loaded stats. Waits (up to 10 s) if the first load is still running.
pub fn with<R>(f: impl FnOnce(&mut Snap) -> R) -> Option<R> {
    let mut g = state()?;
    let end = Instant::now() + Duration::from_secs(10);
    while g.snap.is_none() && g.loading {
        let left = end.checked_duration_since(Instant::now())?;
        g = LOADED.wait_timeout(g, left).ok()?.0;
    }
    g.snap.as_mut().map(f)
}

pub fn find_stat<'a>(s: &'a mut Snap, name: &[u8]) -> Option<&'a mut Stat> {
    s.stats.iter_mut().find(|t| same(t.name, name))
}

pub fn find_ach<'a>(s: &'a mut Snap, name: &[u8]) -> Option<&'a mut Ach> {
    s.achs.iter_mut().find(|a| same(a.name, name))
}

fn unix_now() -> u32 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(1, |d| d.as_secs() as u32)
}

/// SetAchievement / ClearAchievement: flip the achievement and its bit in the bit-field stat.
pub fn set_achievement(s: &mut Snap, name: &[u8], on: bool) -> bool {
    let Some(a) = s.achs.iter_mut().find(|a| same(a.name, name)) else {
        return false;
    };
    let (stat_id, bit) = (a.stat_id, a.bit);
    let was = a.unlock != 0;
    if on == was {
        return true;
    }
    a.unlock = if on { unix_now().max(1) } else { 0 };
    a.fresh = on;
    if let Some(st) = s.stats.iter_mut().find(|t| t.id == stat_id) {
        let m = 1u32.checked_shl(bit).unwrap_or(0);
        if on {
            st.value |= m;
        } else {
            st.value &= !m;
        }
        st.dirty = true;
    }
    true
}

/// ResetAllStats: zero every stat (and, if asked, every achievement); StoreStats sends it.
pub fn reset_all(s: &mut Snap, achievements_too: bool) {
    for st in s.stats.iter_mut() {
        if st.kind != KIND_BITS || achievements_too {
            st.value = 0;
            st.dirty = true;
        }
    }
    if achievements_too {
        for a in s.achs.iter_mut() {
            a.unlock = 0;
            a.fresh = false;
        }
    }
}

/// The link's store payload: crc, count, (id, value) for every changed stat.
pub fn store_payload(s: &Snap) -> (Vec<u8>, Vec<(u32, u32)>) {
    let changed: Vec<(u32, u32)> = s
        .stats
        .iter()
        .filter(|t| t.dirty)
        .map(|t| (t.id, t.value))
        .collect();
    let mut p = Vec::with_capacity(8 + changed.len() * 8);
    p.extend_from_slice(&s.crc.to_le_bytes());
    p.extend_from_slice(&(changed.len() as u32).to_le_bytes());
    for (id, v) in &changed {
        p.extend_from_slice(&id.to_le_bytes());
        p.extend_from_slice(&v.to_le_bytes());
    }
    (p, changed)
}

/// StoreStats: send changed stats to Steam through the engine, then post UserStatsStored_t and
/// one UserAchievementStored_t per newly unlocked achievement. False if nothing is loaded.
pub fn store() -> bool {
    if !loaded() {
        return false;
    }
    spawn("store", || {
        let _one = STORING.lock();
        let s = session();
        // Take what to send; the game may keep changing stats meanwhile.
        let Some((payload, sent, fresh)) = with(|sn| {
            let (p, sent) = store_payload(sn);
            for t in sn.stats.iter_mut() {
                t.dirty = false;
            }
            let fresh: Vec<&'static [u8]> = sn
                .achs
                .iter_mut()
                .filter(|a| a.fresh)
                .map(|a| {
                    a.fresh = false;
                    a.name
                })
                .collect();
            (p, sent, fresh)
        }) else {
            return;
        };
        let reply = if sent.is_empty() {
            Some(None)
        } else {
            match net::request(OP_STORE, &payload) {
                Some(r) if r.first() == Some(&1) && r.len() >= 5 => {
                    Some(Some(u32::from_le_bytes([r[1], r[2], r[3], r[4]])))
                }
                _ => None,
            }
        };
        let ok = reply.is_some();
        with(|sn| match reply {
            Some(Some(crc)) => sn.crc = crc,
            Some(None) => {}
            None => {
                // Not stored: mark it changed again (unless the game changed it since).
                for (id, v) in &sent {
                    if let Some(t) = sn.stats.iter_mut().find(|t| t.id == *id) {
                        t.dirty |= t.value == *v;
                    }
                }
                for a in sn.achs.iter_mut() {
                    a.fresh |= a.unlock != 0 && fresh.contains(&a.name);
                }
            }
        });
        if !ok {
            log("stats store failed");
        }
        callbacks::push(1, USER_STATS_STORED, &stats_stored(s.appid, ok));
        if ok {
            for name in fresh {
                callbacks::push(1, USER_ACHIEVEMENT_STORED, &ach_stored(s.appid, name, 0, 0));
            }
        }
    });
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    fn put_str(o: &mut Vec<u8>, s: &str) {
        o.extend((s.len() as u16).to_le_bytes());
        o.extend(s.as_bytes());
    }

    /// Bytes as engine::link::encode_snapshot writes them.
    fn snapshot() -> Vec<u8> {
        let mut o = vec![1u8];
        o.extend(7u32.to_le_bytes());
        o.extend(2u32.to_le_bytes());
        for (id, kind, v, n) in [(1u32, 0u8, 5u32, "NumGames"), (9, 3, 0b10, "bits")] {
            o.extend(id.to_le_bytes());
            o.push(kind);
            o.extend(v.to_le_bytes());
            put_str(&mut o, n);
        }
        o.extend(2u32.to_le_bytes());
        for (bit, t, n) in [(0u32, 0u32, "ACH_A"), (1, 99, "ACH_B")] {
            o.extend(9u32.to_le_bytes());
            o.extend(bit.to_le_bytes());
            o.extend(t.to_le_bytes());
            o.push(0);
            put_str(&mut o, n);
            put_str(&mut o, "Display");
            put_str(&mut o, "Desc");
        }
        o
    }

    #[test]
    fn parses_engine_snapshot() {
        let s = parse(&snapshot()).expect("parse");
        assert_eq!(s.crc, 7);
        assert_eq!(s.stats.len(), 2);
        assert_eq!(s.stats[0].name, b"NumGames\0");
        assert_eq!((s.stats[1].kind, s.stats[1].value), (KIND_BITS, 0b10));
        assert_eq!(s.achs[1].name, b"ACH_B\0");
        assert_eq!((s.achs[1].bit, s.achs[1].unlock), (1, 99));
        assert_eq!(s.achs[0].display, b"Display\0");
        let b = snapshot();
        assert!(parse(&b[..b.len() - 1]).is_none());
        assert!(parse(&[0]).is_none());
    }

    #[test]
    fn achievements_flip_their_bit_and_store_sends_changes() {
        let mut s = parse(&snapshot()).expect("parse");
        assert!(set_achievement(&mut s, b"ACH_A", true));
        assert_eq!(s.stats[1].value, 0b11);
        assert!(s.achs[0].fresh && s.achs[0].unlock > 0);
        assert!(set_achievement(&mut s, b"ACH_B", false));
        assert_eq!(s.stats[1].value, 0b01);
        assert!(!set_achievement(&mut s, b"NOPE", true));
        let (p, sent) = store_payload(&s);
        assert_eq!(sent, vec![(9, 0b01)]);
        assert_eq!(&p[..8], &[7, 0, 0, 0, 1, 0, 0, 0]);
        assert_eq!(&p[8..], &[9, 0, 0, 0, 1, 0, 0, 0]);
    }

    #[test]
    fn reload_keeps_unsaved_changes() {
        let mut old = parse(&snapshot()).expect("parse");
        find_stat(&mut old, b"NumGames").expect("stat").value = 6;
        find_stat(&mut old, b"NumGames").expect("stat").dirty = true;
        let m = merge(Some(old), parse(&snapshot()).expect("parse"));
        assert_eq!((m.stats[0].value, m.stats[0].dirty), (6, true));
        assert_eq!((m.stats[1].value, m.stats[1].dirty), (0b10, false));
    }

    #[test]
    fn reset_all_keeps_achievements_unless_asked() {
        let mut s = parse(&snapshot()).expect("parse");
        reset_all(&mut s, false);
        assert_eq!((s.stats[0].value, s.stats[1].value), (0, 0b10));
        reset_all(&mut s, true);
        assert_eq!(s.stats[1].value, 0);
        assert_eq!(s.achs[1].unlock, 0);
    }

    #[test]
    fn callback_layouts_use_mac_packing() {
        let r = stats_received(480, true, 0x0110_0001_0000_0001);
        assert_eq!(&r[0..8], &480u64.to_le_bytes());
        assert_eq!(&r[8..12], &1i32.to_le_bytes());
        assert_eq!(&r[12..20], &0x0110_0001_0000_0001u64.to_le_bytes());
        assert_eq!(&stats_stored(480, false)[8..12], &2i32.to_le_bytes());
        let a = ach_stored(480, b"ACH_WIN\0", 3, 10);
        assert_eq!(&a[9..17], b"ACH_WIN\0");
        assert_eq!(&a[140..148], &[3, 0, 0, 0, 10, 0, 0, 0]);
    }
}
