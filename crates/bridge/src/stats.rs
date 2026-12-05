//! The game's stats and achievements, kept in memory. Loaded from the engine (which asks Steam),
//! changed locally by the game, and sent back when the game calls StoreStats.
use crate::net;
use crate::util::{cstr_bytes, unix_now};
use alloc::vec::Vec;

pub struct Stat {
    pub id: u32,
    pub kind: u8,
    pub value: u32,
    pub name: Vec<u8>,
    pub dirty: bool,
}

pub struct Ach {
    pub stat_id: u32,
    pub bit: u32,
    pub unlock: u32,
    pub hidden: bool,
    pub name: Vec<u8>,
    pub display: Vec<u8>,
    pub desc: Vec<u8>,
    /// Unlocked since the last store: reported to the game when the store completes.
    pub fresh: bool,
}

pub struct Snap {
    pub crc: u32,
    pub stats: Vec<Stat>,
    pub achs: Vec<Ach>,
}

static mut SNAP: Option<Snap> = None;

pub fn snap() -> Option<&'static mut Snap> {
    unsafe { (*core::ptr::addr_of_mut!(SNAP)).as_mut() }
}

struct Rd<'a> {
    b: &'a [u8],
    i: usize,
}

impl Rd<'_> {
    fn u8(&mut self) -> Option<u8> {
        let v = *self.b.get(self.i)?;
        self.i += 1;
        Some(v)
    }
    fn u16(&mut self) -> Option<u16> {
        let v = self.b.get(self.i..self.i + 2)?;
        self.i += 2;
        Some(u16::from_le_bytes([v[0], v[1]]))
    }
    fn u32(&mut self) -> Option<u32> {
        let v = self.b.get(self.i..self.i + 4)?;
        self.i += 4;
        Some(u32::from_le_bytes([v[0], v[1], v[2], v[3]]))
    }
    /// u16 length + bytes, returned NUL-terminated so the game can hold the pointer.
    fn z(&mut self) -> Option<Vec<u8>> {
        let n = self.u16()? as usize;
        let s = self.b.get(self.i..self.i + n)?;
        self.i += n;
        let mut v = Vec::with_capacity(n + 1);
        v.extend_from_slice(s);
        v.push(0);
        Some(v)
    }
}

fn parse(b: &[u8]) -> Option<Snap> {
    let mut r = Rd { b, i: 0 };
    if r.u8()? != 1 {
        return None;
    }
    let crc = r.u32()?;
    let mut stats = Vec::new();
    for _ in 0..r.u32()? {
        stats.push(Stat { id: r.u32()?, kind: r.u8()?, value: r.u32()?, name: r.z()?, dirty: false });
    }
    let mut achs = Vec::new();
    for _ in 0..r.u32()? {
        let (stat_id, bit, unlock, hidden) = (r.u32()?, r.u32()?, r.u32()?, r.u8()? != 0);
        achs.push(Ach { stat_id, bit, unlock, hidden, name: r.z()?, display: r.z()?, desc: r.z()?, fresh: false });
    }
    Some(Snap { crc, stats, achs })
}

/// Ask the engine for the current stats. True when a snapshot is now loaded.
pub fn load() -> bool {
    match net::request(1, &[]).and_then(|b| parse(&b)) {
        Some(s) => {
            crate::log::Line::new().s("stats loaded: ").dec(s.stats.len() as u64).s(" stats, ").dec(s.achs.len() as u64).s(" achievements").emit();
            unsafe { *core::ptr::addr_of_mut!(SNAP) = Some(s) };
            true
        }
        None => {
            crate::log::line("stats load failed (no link or Steam refused)");
            false
        }
    }
}

fn same(z: &[u8], name: &[u8]) -> bool {
    z.len() == name.len() + 1 && &z[..name.len()] == name
}

pub fn find_stat(name_ptr: usize) -> Option<&'static mut Stat> {
    let name = unsafe { cstr_bytes(name_ptr) };
    snap()?.stats.iter_mut().find(|s| same(&s.name, name))
}

pub fn find_ach(name_ptr: usize) -> Option<&'static mut Ach> {
    let name = unsafe { cstr_bytes(name_ptr) };
    snap()?.achs.iter_mut().find(|a| same(&a.name, name))
}

pub fn set_achievement(name_ptr: usize, on: bool) -> bool {
    let Some(s) = snap() else { return false };
    let name = unsafe { cstr_bytes(name_ptr) };
    let Some(a) = s.achs.iter_mut().find(|a| same(&a.name, name)) else { return false };
    let (stat_id, bit) = (a.stat_id, a.bit);
    let was = a.unlock != 0;
    if on && !was {
        a.unlock = unix_now().max(1);
        a.fresh = true;
    } else if !on && was {
        a.unlock = 0;
        a.fresh = false;
    } else {
        return true;
    }
    if let Some(st) = s.stats.iter_mut().find(|t| t.id == stat_id) {
        if on {
            st.value |= 1 << bit;
        } else {
            st.value &= !(1 << bit);
        }
        st.dirty = true;
    }
    true
}

/// Send changed stats to Steam through the engine. Returns (ok, names of achievements unlocked).
pub fn store() -> bool {
    let Some(s) = snap() else { return false };
    let mut p: Vec<u8> = Vec::new();
    p.extend_from_slice(&s.crc.to_le_bytes());
    let changed: Vec<&Stat> = s.stats.iter().filter(|t| t.dirty).collect();
    p.extend_from_slice(&(changed.len() as u32).to_le_bytes());
    for t in &changed {
        p.extend_from_slice(&t.id.to_le_bytes());
        p.extend_from_slice(&t.value.to_le_bytes());
    }
    if changed.is_empty() {
        return true;
    }
    match net::request(2, &p) {
        Some(r) if r.first() == Some(&1) && r.len() >= 5 => {
            s.crc = u32::from_le_bytes([r[1], r[2], r[3], r[4]]);
            for t in s.stats.iter_mut() {
                t.dirty = false;
            }
            true
        }
        _ => false,
    }
}
