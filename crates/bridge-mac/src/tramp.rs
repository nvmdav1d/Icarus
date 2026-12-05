//! One precompiled trampoline per vtable slot, shared by every interface (no JIT, so no MAP_JIT or
//! game entitlement needed). Entry k loads k into a scratch register and jumps to a common block
//! that saves the argument registers into a [`Frame`], calls `dispatch(k, &mut frame)` and returns
//! its value (x0/rax), with x1/rdx and d0/xmm0 reloaded from the frame for wider returns.
use std::arch::global_asm;

/// Vtable slots per interface. The biggest interfaces have ~100 methods.
pub const SLOTS: usize = 256;

/// Saved argument registers. Same layout on both arches (the asm below relies on it).
#[repr(C)]
pub struct Frame {
    /// x0..x7 (arm64) or rdi, rsi, rdx, rcx, r8, r9 (x86_64).
    pub x: [u64; 8],
    /// d0..d7 / xmm0..xmm7 (low 64 bits).
    pub f: [u64; 8],
    /// arm64 indirect-result register (hidden struct-return pointer).
    pub x8: u64,
    /// The caller's stack arguments.
    pub stack: *const u64,
}

extern "C" fn dispatch(slot: u32, fr: *mut Frame) -> u64 {
    // SAFETY: the trampoline passes a pointer to its own live frame.
    let fr = unsafe { &mut *fr };
    crate::iface::dispatch(slot as usize, fr)
}

#[cfg(target_arch = "aarch64")]
pub const STRIDE: usize = 8;
#[cfg(target_arch = "x86_64")]
pub const STRIDE: usize = 16;

#[cfg(target_arch = "aarch64")]
global_asm!(
    ".text",
    ".private_extern _steamac_tramps",
    ".globl _steamac_tramps",
    ".p2align 3",
    "_steamac_tramps:",
    ".set steamac_slot, 0",
    ".rept 256",
    "movz x9, #steamac_slot",
    "b Lsteamac_common",
    ".set steamac_slot, steamac_slot + 1",
    ".endr",
    "Lsteamac_common:",
    "stp x29, x30, [sp, #-16]!",
    "mov x29, sp",
    "sub sp, sp, #160",
    "stp x0, x1, [sp, #0]",
    "stp x2, x3, [sp, #16]",
    "stp x4, x5, [sp, #32]",
    "stp x6, x7, [sp, #48]",
    "stp d0, d1, [sp, #64]",
    "stp d2, d3, [sp, #80]",
    "stp d4, d5, [sp, #96]",
    "stp d6, d7, [sp, #112]",
    "str x8, [sp, #128]",
    "add x10, x29, #16",
    "str x10, [sp, #136]",
    "mov x0, x9",
    "mov x1, sp",
    "bl {d}",
    "ldr x1, [sp, #8]",
    "ldr d0, [sp, #64]",
    "mov sp, x29",
    "ldp x29, x30, [sp], #16",
    "ret",
    d = sym dispatch,
);

#[cfg(target_arch = "x86_64")]
global_asm!(
    ".text",
    ".private_extern _steamac_tramps",
    ".globl _steamac_tramps",
    ".p2align 4",
    "_steamac_tramps:",
    ".set steamac_slot, 0",
    ".rept 256",
    "movl $steamac_slot, %eax",
    "jmp Lsteamac_common",
    ".p2align 4",
    ".set steamac_slot, steamac_slot + 1",
    ".endr",
    "Lsteamac_common:",
    "pushq %rbp",
    "movq %rsp, %rbp",
    "subq $160, %rsp",
    "movq %rdi, 0(%rsp)",
    "movq %rsi, 8(%rsp)",
    "movq %rdx, 16(%rsp)",
    "movq %rcx, 24(%rsp)",
    "movq %r8, 32(%rsp)",
    "movq %r9, 40(%rsp)",
    "movsd %xmm0, 64(%rsp)",
    "movsd %xmm1, 72(%rsp)",
    "movsd %xmm2, 80(%rsp)",
    "movsd %xmm3, 88(%rsp)",
    "movsd %xmm4, 96(%rsp)",
    "movsd %xmm5, 104(%rsp)",
    "movsd %xmm6, 112(%rsp)",
    "movsd %xmm7, 120(%rsp)",
    "leaq 16(%rbp), %r10",
    "movq %r10, 136(%rsp)",
    "movl %eax, %edi",
    "movq %rsp, %rsi",
    "callq {d}",
    "movq 8(%rsp), %rdx",
    "movsd 64(%rsp), %xmm0",
    "leave",
    "retq",
    d = sym dispatch,
    options(att_syntax),
);

extern "C" {
    static steamac_tramps: u8;
}

/// Code address of the trampoline for `slot`.
pub fn entry(slot: usize) -> usize {
    std::ptr::addr_of!(steamac_tramps) as usize + slot * STRIDE
}
