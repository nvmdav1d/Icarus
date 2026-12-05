//! Reads a game's own `steam_api(64).dll` to learn the vtable layout of the Steamworks SDK it was
//! built with: for every interface method, the slot, how many 32-bit argument words it takes, and
//! whether it returns through a hidden pointer. The flat-API wrappers in that DLL are tiny functions
//! that call exactly one vtable slot, so the answer is in plain sight.
//! The bridge needs this because slot numbers and counts differ between SDK versions.
use crate::Error;
use iced_x86::{Code, Decoder, DecoderOptions, Instruction, Mnemonic, OpKind, Register};
use object::{Object, ObjectSection};
use std::collections::BTreeMap;
use std::path::Path;

#[derive(Debug, Clone, PartialEq)]
pub struct Method {
    pub slot: u16,
    pub words: u8,
    pub sret: bool,
    pub name: String,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Iface {
    pub name: String,
    pub methods: Vec<Method>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Layout {
    pub is64: bool,
    pub ifaces: Vec<Iface>,
}

/// Interfaces the game implements itself (callbacks), not ones the client provides.
const SKIP: [&str; 4] = [
    "ISteamMatchmakingPingResponse",
    "ISteamMatchmakingPlayersResponse",
    "ISteamMatchmakingRulesResponse",
    "ISteamMatchmakingServerListResponse",
];

struct Found {
    slot: u16,
    words: u8,
    sret: bool,
}

fn bytes_at<'a>(file: &'a object::File<'a>, va: u64, want: usize) -> Option<Vec<u8>> {
    for s in file.sections() {
        let (a, n) = (s.address(), s.size());
        if va >= a && va < a + n {
            let d = s.data().ok()?;
            let off = (va - a) as usize;
            return Some(d[off..d.len().min(off + want)].to_vec());
        }
    }
    None
}

fn is_float_op(i: &Instruction) -> bool {
    use Mnemonic::*;
    match i.mnemonic() {
        Fld | Fstp | Fld1 | Fldz | Fild | Fist | Fistp | Fst | Movss | Cvtss2sd | Cvtsd2ss
        | Cvtsi2ss | Cvtsi2sd | Cvttss2si | Cvttsd2si => true,
        // Only the SSE scalar move; `rep movsd` is a string copy and has the same mnemonic.
        Movsd => matches!(i.code(), Code::Movsd_xmm_xmmm64 | Code::Movsd_xmmm64_xmm),
        _ => false,
    }
}

fn analyze(code: &[u8], ip: u64, is64: bool) -> Option<Found> {
    let mut dec = Decoder::with_ip(if is64 { 64 } else { 32 }, code, ip, DecoderOptions::NONE);
    let mut ins: Vec<Instruction> = Vec::new();
    while dec.can_decode() && ins.len() < 48 {
        let i = dec.decode();
        let stop =
            matches!(i.mnemonic(), Mnemonic::Ret | Mnemonic::Int3) || i.code() == Code::INVALID;
        ins.push(i);
        if stop {
            break;
        }
    }
    let (acc, ptr) = if is64 {
        (Register::RAX, 8i64)
    } else {
        (Register::EAX, 4i64)
    };
    let (ebp, edx) = if is64 {
        (Register::RBP, Register::RDX)
    } else {
        (Register::EBP, Register::EDX)
    };

    // The dispatch: call/jmp [acc+disp], or a register call/jmp after `mov acc,[acc+disp]`.
    let mut idx = None;
    let mut slot = 0i64;
    for (n, i) in ins.iter().enumerate() {
        if !matches!(i.mnemonic(), Mnemonic::Call | Mnemonic::Jmp) {
            continue;
        }
        if i.op0_kind() == OpKind::Memory && i.memory_base() == acc {
            slot = i.memory_displacement64() as i64 / ptr;
            idx = Some(n);
            break;
        }
        if i.op0_kind() == OpKind::Register && i.op0_register() == acc {
            let prev = ins[..n].iter().rev().find(|p| {
                p.mnemonic() == Mnemonic::Mov
                    && p.op0_register() == acc
                    && p.op1_kind() == OpKind::Memory
                    && p.memory_base() == acc
            })?;
            slot = prev.memory_displacement64() as i64 / ptr;
            idx = Some(n);
            break;
        }
    }
    let idx = idx?;
    if !(0..4096).contains(&slot) {
        return None;
    }

    // Hidden return pointer: `lea edx/rdx,[...]` before the call, and (64-bit) the result read back.
    let lea_edx = ins[..idx]
        .iter()
        .any(|i| i.mnemonic() == Mnemonic::Lea && i.op0_register() == edx);
    let sret = if is64 {
        lea_edx
            && ins[idx + 1..].iter().take(4).any(|i| {
                i.mnemonic() == Mnemonic::Mov
                    && i.op1_kind() == OpKind::Memory
                    && i.memory_base() == acc
                    && i.memory_displacement64() == 0
            })
    } else {
        lea_edx
            && ins[..idx].iter().any(|i| {
                i.mnemonic() == Mnemonic::Push
                    && i.op0_kind() == OpKind::Register
                    && i.op0_register() == edx
            })
    };

    let mut words = 0usize;
    if !is64 {
        if ins.iter().any(is_float_op) {
            // Floats are loaded rather than pushed: count by the highest cdecl argument read.
            let mut end = 8i64;
            for i in &ins {
                let has_mem = i.op0_kind() == OpKind::Memory || i.op1_kind() == OpKind::Memory;
                if has_mem && i.memory_base() == ebp {
                    let d = i.memory_displacement64() as i32 as i64;
                    if d >= 8 {
                        let wide =
                            matches!(i.mnemonic(), Mnemonic::Fld) && i.memory_size().size() == 8;
                        end = end.max(d + if wide { 8 } else { 4 });
                    }
                }
            }
            words = ((end - 8) / 4 - 1) as usize + sret as usize;
        } else {
            // A push of ebx/esi/edi that is popped again later only saves a register: not an argument.
            let popped: Vec<Register> = ins
                .iter()
                .filter(|i| i.mnemonic() == Mnemonic::Pop)
                .map(|i| i.op0_register())
                .collect();
            for (n, i) in ins[..idx].iter().enumerate() {
                if i.mnemonic() != Mnemonic::Push {
                    continue;
                }
                let r = i.op0_register();
                if n == 0 && r == Register::EBP {
                    continue;
                }
                if matches!(r, Register::EBX | Register::ESI | Register::EDI) && popped.contains(&r)
                {
                    continue;
                }
                words += 1;
            }
        }
    }
    Some(Found {
        slot: slot as u16,
        words: words.min(32) as u8,
        sret,
    })
}

/// Read the layout from a game's steam_api.dll / steam_api64.dll.
pub fn extract(path: &Path) -> Result<Layout, Error> {
    let data = std::fs::read(path)?;
    let file =
        object::File::parse(&*data).map_err(|e| Error::Wine(format!("{}: {e}", path.display())))?;
    let is64 = file.is_64();
    let exports = file.exports().map_err(|e| Error::Wine(e.to_string()))?;
    let mut map: BTreeMap<String, BTreeMap<u16, Method>> = BTreeMap::new();
    for e in exports {
        let Ok(e) = e else { continue };
        let object::NameOrOrdinal::Name(raw) = e.name() else {
            continue;
        };
        let Ok(name) = std::str::from_utf8(raw) else {
            continue;
        };
        let object::ExportTarget::Address { address } = e.target() else {
            continue;
        };
        let Some(rest) = name.strip_prefix("SteamAPI_ISteam") else {
            continue;
        };
        let Some((iface, method)) = rest.split_once('_') else {
            continue;
        };
        let iface = format!("ISteam{iface}");
        if SKIP.contains(&iface.as_str()) {
            continue;
        }
        let Some(code) = bytes_at(&file, address, 160) else {
            continue;
        };
        if let Some(f) = analyze(&code, address, is64) {
            map.entry(iface).or_default().insert(
                f.slot,
                Method {
                    slot: f.slot,
                    words: f.words,
                    sret: f.sret,
                    name: method.to_string(),
                },
            );
        }
    }
    let mut ifaces: Vec<Iface> = map
        .into_iter()
        .map(|(name, m)| Iface {
            name,
            methods: m.into_values().collect(),
        })
        .collect();
    fill_internal(&mut ifaces, is64);
    Ok(Layout { is64, ifaces })
}

/// Slots with no public wrapper are internal methods the game still calls through the vtable.
/// Only ISteamClient has ones that take arguments (three hooks, one word each).
fn fill_internal(ifaces: &mut [Iface], is64: bool) {
    for f in ifaces.iter_mut() {
        let max = f.methods.last().map_or(0, |m| m.slot);
        let have: Vec<u16> = f.methods.iter().map(|m| m.slot).collect();
        let ipc = f
            .methods
            .iter()
            .find(|m| m.name == "GetIPCCallCount")
            .map(|m| m.slot);
        for s in 0..max {
            if have.contains(&s) {
                continue;
            }
            let (name, words) = if f.name == "ISteamClient" && Some(s + 1) != ipc && !is64 {
                (format!("Internal{s}"), 1)
            } else if (f.name == "ISteamClient" && Some(s + 1) == ipc) || f.name == "ISteamUtils" {
                ("RunFrame".to_string(), 0)
            } else {
                (format!("Internal{s}"), 0)
            };
            f.methods.push(Method {
                slot: s,
                words,
                sret: false,
                name,
            });
        }
        f.methods.sort_by_key(|m| m.slot);
    }
}

// ---- file the bridge reads: u32 flags(is64) | u32 n | per iface: str name, u16 n, per method: u16 slot, u8 words, u8 sret, str name

fn put_str(o: &mut Vec<u8>, s: &str) {
    o.extend((s.len() as u16).to_le_bytes());
    o.extend(s.as_bytes());
}

pub fn encode(l: &Layout) -> Vec<u8> {
    let mut o = Vec::new();
    o.extend(b"SLAY");
    o.extend((l.is64 as u32).to_le_bytes());
    o.extend((l.ifaces.len() as u32).to_le_bytes());
    for f in &l.ifaces {
        put_str(&mut o, &f.name);
        o.extend((f.methods.len() as u16).to_le_bytes());
        for m in &f.methods {
            o.extend(m.slot.to_le_bytes());
            o.push(m.words);
            o.push(m.sret as u8);
            put_str(&mut o, &m.name);
        }
    }
    o
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 32-bit wrapper shapes seen in Valve's DLLs, hand-assembled.
    #[test]
    fn tail_jump_is_slot_with_no_args() {
        // mov ecx,[esp+4]; mov eax,[ecx]; jmp [eax+0x24]   (slot 9)
        let code = [0x8B, 0x4C, 0x24, 0x04, 0x8B, 0x01, 0xFF, 0x60, 0x24, 0xCC];
        let f = analyze(&code, 0x1000, false).unwrap();
        assert_eq!((f.slot, f.words, f.sret), (9, 0, false));
    }

    #[test]
    fn counts_pushed_arguments_and_register_call() {
        // push ebp; mov ebp,esp; mov ecx,[ebp+8]; push [ebp+0x10]; push [ebp+0xc]; mov eax,[ecx]; mov eax,[eax+0x1c]; call eax; pop ebp; ret
        let code = [
            0x55, 0x8B, 0xEC, 0x8B, 0x4D, 0x08, 0xFF, 0x75, 0x10, 0xFF, 0x75, 0x0C, 0x8B, 0x01,
            0x8B, 0x40, 0x1C, 0xFF, 0xD0, 0x5D, 0xC3,
        ];
        let f = analyze(&code, 0x1000, false).unwrap();
        assert_eq!((f.slot, f.words, f.sret), (7, 2, false));
    }

    #[test]
    fn saved_registers_are_not_arguments() {
        // push ebp; mov ebp,esp; push esi; push [ebp+8]; mov ecx,[ebp+0xc]; mov eax,[ecx]; call [eax+0x10]; pop esi; pop ebp; ret
        let code = [
            0x55, 0x8B, 0xEC, 0x56, 0xFF, 0x75, 0x08, 0x8B, 0x4D, 0x0C, 0x8B, 0x01, 0xFF, 0x50,
            0x10, 0x5E, 0x5D, 0xC3,
        ];
        let f = analyze(&code, 0x1000, false).unwrap();
        assert_eq!((f.slot, f.words), (4, 1));
    }

    #[test]
    fn x64_tail_jump() {
        // mov rax,[rcx]; jmp [rax+0xd8]   (slot 27)
        let code = [0x48, 0x8B, 0x01, 0xFF, 0xA0, 0xD8, 0x00, 0x00, 0x00, 0xCC];
        let f = analyze(&code, 0x1000, true).unwrap();
        assert_eq!((f.slot, f.sret), (27, false));
    }

    #[test]
    fn encode_has_magic_and_counts() {
        let l = Layout {
            is64: true,
            ifaces: vec![Iface {
                name: "ISteamUser".into(),
                methods: vec![Method {
                    slot: 2,
                    words: 1,
                    sret: true,
                    name: "GetSteamID".into(),
                }],
            }],
        };
        let b = encode(&l);
        assert_eq!(&b[..4], b"SLAY");
        assert_eq!(&b[4..8], &[1, 0, 0, 0]);
        assert_eq!(&b[8..12], &[1, 0, 0, 0]);
    }
}
