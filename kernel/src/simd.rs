use crate::serial_println;
use core::arch::asm;

pub const ABI_VERSION: u64 = 1;

const CR0_OSFXSR: u64 = 1 << 9;
const CR4_OSXMMEXCPT: u64 = 1 << 10;
const CR4_OSXSAVE: u64 = 1 << 18;

fn cpuid(leaf: u32, sub: u32) -> (u32, u32, u32, u32) {
    let a: u32;
    let mut b: u64;
    let c: u32;
    let d: u32;
    unsafe {
        asm!(
            "push rbx",
            "cpuid",
            "mov {0}, rbx",
            "pop rbx",
            out(reg) b,
            inout("eax") leaf => a,
            inout("ecx") sub => c,
            lateout("edx") d,
        );
    }
    (a, b as u32, c, d)
}

pub fn init() {
    unsafe {
        let cr0 = x86_64::registers::control::Cr0::read_raw() | CR0_OSFXSR;
        x86_64::registers::control::Cr0::write_raw(cr0);
        let cr4 = x86_64::registers::control::Cr4::read_raw() | CR4_OSXMMEXCPT;
        x86_64::registers::control::Cr4::write_raw(cr4);
    }
    let (_, _, c1, _) = cpuid(1, 0);
    if c1 & (1 << 26) == 0 {
        serial_println!("[cpu] fx only (xsave unavailable)");
        return;
    }
    unsafe {
        let cr4 = x86_64::registers::control::Cr4::read_raw() | CR4_OSXSAVE;
        x86_64::registers::control::Cr4::write_raw(cr4);
    }
    let (_, _, _, d0) = cpuid(0xD, 0);
    let mut bits: u64 = 0x3;
    if d0 & (1 << 2) != 0 && c1 & (1 << 28) != 0 {
        bits |= 1 << 2;
    }
    unsafe {
        asm!(
            "xsetbv",
            in("eax") bits as u32,
            in("edx") (bits >> 32) as u32,
            in("ecx") 0u32,
        );
    }
    crate::task::set_xmask(bits as u32);
    crate::task::set_fx_only(0);
    serial_println!("[cpu] xsave on (xcr0 {:#x})", bits);
}
