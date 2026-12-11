//! The interface layout in use: read from `C:\steamac_layout.bin` (written by the Mac side from the
//! game's own steam_api DLL), or the built-in table from the SDK the project was developed against.
use crate::layout::FALLBACK;
use alloc::string::String;
use alloc::vec::Vec;

pub struct Method {
    pub slot: u16,
    pub words: u8,
    pub sret: bool,
    pub name: String,
}

pub struct Iface {
    pub name: String,
    pub slots: u16,
    pub methods: Vec<Method>,
}

static mut LAYOUT: Vec<Iface> = Vec::new();
static mut READY: bool = false;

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
    fn s(&mut self) -> Option<String> {
        let n = self.u16()? as usize;
        let v = self.b.get(self.i..self.i + n)?;
        self.i += n;
        Some(String::from_utf8_lossy(v).into_owned())
    }
}

fn from_file(b: &[u8]) -> Option<Vec<Iface>> {
    let mut r = Rd { b, i: 0 };
    if b.get(..4)? != b"SLAY" {
        return None;
    }
    r.i = 8; // magic + is64 flag
    let n = r.u32()?;
    if n > 200 {
        return None;
    }
    let mut out = Vec::new();
    for _ in 0..n {
        let name = r.s()?;
        let mc = r.u16()?;
        let mut methods = Vec::new();
        for _ in 0..mc {
            let (slot, words, sret) = (r.u16()?, r.u8()?, r.u8()? != 0);
            methods.push(Method { slot, words, sret, name: r.s()? });
        }
        let slots = methods.iter().map(|m| m.slot + 1).max().unwrap_or(0);
        if slots > 200 {
            return None;
        }
        out.push(Iface { name, slots, methods });
    }
    Some(out)
}

fn from_static() -> Vec<Iface> {
    FALLBACK
        .iter()
        .map(|f| Iface {
            name: String::from(f.name),
            slots: f.slots,
            methods: f.methods.iter().map(|m| Method { slot: m.slot, words: m.words, sret: m.sret, name: String::from(m.name) }).collect(),
        })
        .collect()
}

/// The layout, loaded on first use.
pub fn get() -> &'static [Iface] {
    unsafe {
        if !READY {
            let loaded = crate::util::read_file(b"C:\\steamac_layout.bin\0").and_then(|b| from_file(&b));
            let from_game = loaded.is_some();
            let mut list = loaded.unwrap_or_else(from_static);
            if !list.iter().any(|f| f.name == "ISteamAppTicket") {
                list.push(Iface {
                    name: String::from("ISteamAppTicket"),
                    slots: 1,
                    methods: alloc::vec![Method {
                        slot: 0,
                        words: 7,
                        sret: false,
                        name: String::from("GetAppOwnershipTicketData"),
                    }],
                });
            }
            *core::ptr::addr_of_mut!(LAYOUT) = list;
            READY = true;
            crate::log::Line::new().s(if from_game { "layout: from the game's own steam_api" } else { "layout: built-in (no layout file)" }).emit();
        }
        (*core::ptr::addr_of!(LAYOUT)).as_slice()
    }
}
