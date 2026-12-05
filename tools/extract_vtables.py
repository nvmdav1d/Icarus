#!/usr/bin/env python3
"""Read the flat-API wrappers in a game's own 32-bit steam_api.dll disassembly and print, for every
interface method: interface, method, vtable slot, number of 32-bit argument words (not counting
`this`), and whether the result comes back through a hidden pointer (sret).

Usage: llvm-objdump -d --no-show-raw-insn steam_api.dll > api.asm; llvm-objdump -p steam_api.dll > exp.txt
       extract_vtables.py api.asm exp.txt > vt.json
These are facts about the binary interface, needed so our own steamclient can match it.
"""
import json, re, sys
from collections import defaultdict

# Argument 1: disassembly (llvm-objdump -d --no-show-raw-insn). Argument 2: export list
# (llvm-objdump -p). Names are matched to code by address, because the linker merges
# identical wrappers and only labels one name per address.
asm = {}
order = []
for ln in open(sys.argv[1]).read().split("\n"):
    m = re.match(r"^([0-9a-f]+):\s*(.*)$", ln)
    if m and m.group(2).strip():
        asm[int(m.group(1), 16)] = m.group(2).strip()
        order.append(int(m.group(1), 16))
funcs = {}
exp_text = open(sys.argv[2]).read()
base = int(re.search(r"ImageBase\s+(?:0x)?([0-9a-f]+)", exp_text).group(1), 16)
for ln in exp_text.split("\n"):
    m = re.match(r"^\s+\d+\s+0x([0-9a-f]+)\s+(SteamAPI_ISteam\w+)$", ln)
    if not m:
        continue
    addr = base + int(m.group(1), 16)
    body, i = [], order.index(addr) if addr in asm else None
    if i is None:
        continue
    while i < len(order):
        ins = asm[order[i]]
        if ins.startswith("int3"):
            break
        body.append(ins)
        i += 1
        if ins.startswith("retl") or ins.startswith("jmpl"):
            break
    funcs[m.group(2)] = body

out = defaultdict(dict)
bad = []
for fn, body in funcs.items():
    m = re.match(r"SteamAPI_(ISteam[A-Za-z]+)_(\w+)$", fn)
    if not m:
        continue
    iface, meth = m.groups()
    slot = None
    pushes = 0
    sret = False
    ret64 = False
    seen_call = False
    saved = set()
    tail = False
    for i, s in enumerate(body):
        if seen_call:
            if re.match(r"movl\s+0x4\(%e..\),\s*%edx", s):
                ret64 = True
            continue
        mm = re.match(r"(?:calll|jmpl)\s+\*(0x[0-9a-f]+)?\(%eax\)", s)
        if mm:
            slot = int(mm.group(1), 16) // 4 if mm.group(1) else 0
            tail = s.startswith("jmpl")
            seen_call = True
            continue
        mm = re.match(r"movl\s+(0x[0-9a-f]+)?\(%eax\),\s*%eax", s)
        if mm:
            slot = int(mm.group(1), 16) // 4 if mm.group(1) else 0
            continue
        if s.startswith("pushl"):
            op = s.split(None, 1)[1]
            if op == "%ebp" and i == 0:
                continue
            if op in ("%ebx", "%esi", "%edi") and not saved and pushes == 0 and i <= 3:
                saved.add(op)
                continue
            if op == "%edx" and any(re.match(r"leal\s+-0x[0-9a-f]+\(%ebp\),\s*%edx", b) for b in body[:i]):
                sret = True
            pushes += 1
    # first 'movl 0x8(%ebp),%ecx' is `this`; pushes include sret pointer if any
    if slot is None:
        bad.append(fn)
        continue
    flags = []
    if any("fld" in b or "fst" in b or "movss" in b or "movsd" in b or "cvt" in b for b in body):
        flags.append("float")
    if "float" in flags:
        # Float arguments are loaded with fld/flds instead of pushed, so count by the highest
        # cdecl argument slot the wrapper reads: this at +8, then 4 bytes per word (8 for fldl).
        end = 8
        for b in body:
            for mo in re.finditer(r"(0x[0-9a-f]+)\(%ebp\)", b):
                end = max(end, int(mo.group(1), 16) + (8 if b.startswith("fldl") else 4))
        pushes = (end - 8) // 4 - 1 + (1 if sret else 0)
    out[iface][meth] = {"slot": slot, "words": pushes, "sret": sret, "ret64": ret64, "tail": tail, "flags": flags}

json.dump(out, sys.stdout, indent=1, sort_keys=True)
print("unparsed:", bad[:20], file=sys.stderr)
for i, d in out.items():
    print(f"{i}: {len(d)} methods, max slot {max(v['slot'] for v in d.values())}", file=sys.stderr)
