use crate::gdt;
use crate::ipc;
use crate::serial;
use crate::vga;
use crate::{println, sched, serial_println, task};
use core::arch::global_asm;
use core::ptr::addr_of_mut;
use x86_64::registers::model_specific::Msr;
use x86_64::VirtAddr;
// per-task kernel stack, the whole user frame rides the push/pop pairs
global_asm!(
    r#"
    .section .text.syscall_entry, "ax"
    .p2align 4
    paparaci_syscall_entry:
        movq %rsp, SAVED_USER_RSP(%rip)
        movq SYSCALL_KSTACK_TOP(%rip), %rsp
        pushq %r11
        pushq %rcx
        pushq %rbp
        pushq %rax
        pushq %rdi
        pushq %rsi
        pushq %rdx
        pushq %r10
        pushq %r9
        pushq %r8
        movq %rax, %rdi
        movq 40(%rsp), %rsi
        movq 32(%rsp), %rdx
        movq 24(%rsp), %rcx
        movq 16(%rsp), %r8
        sti
        call {dispatch}
        cli
        popq %r8
        popq %r9
        popq %r10
        popq %rdx
        popq %rsi
        popq %rdi
        addq $8, %rsp
        popq %rbp
        popq %rcx
        popq %r11
// iret frame: cs/ss are real descriptors
        subq $40, %rsp
        movq %rcx, 0(%rsp)
        movq $0x23, 8(%rsp)
        movq %r11, 16(%rsp)
        movq SAVED_USER_RSP(%rip), %r11
        movq %r11, 24(%rsp)
        movq $0x1b, 32(%rsp)
        iretq

    .section .bss, "aw", @nobits
    .p2align 4
    SAVED_USER_RSP:
        .quad 0
    SYSCALL_KSTACK_TOP:
        .quad 0
    "#,
    dispatch = sym syscall_dispatch,
    options(att_syntax)
);
unsafe extern "C" {
    fn paparaci_syscall_entry();
    static mut SAVED_USER_RSP: u64;
    static mut SYSCALL_KSTACK_TOP: u64;
}
pub fn enter_task(kstack_top: u64, user_rsp: u64) {
    unsafe {
        addr_of_mut!(SYSCALL_KSTACK_TOP).write_volatile(kstack_top);
        addr_of_mut!(SAVED_USER_RSP).write_volatile(user_rsp);
    }
}
pub fn saved_user_rsp() -> u64 {
    unsafe { addr_of_mut!(SAVED_USER_RSP).read_volatile() }
}
const EFER: u32 = 0xC000_0080;
const STAR: u32 = 0xC000_0081;
const LSTAR: u32 = 0xC000_0082;
const SFMASK: u32 = 0xC000_0084;
pub fn init() {
    unsafe {
        let sce = Msr::new(EFER).read() | 1;
        Msr::new(EFER).write(sce);
        // syscall: cs star[47:32], ss +8; the return path is iretq below
        Msr::new(STAR).write(((gdt::KERNEL_DATA as u64) << 48) | ((gdt::KERNEL_CODE as u64) << 32));
        Msr::new(LSTAR).write(paparaci_syscall_entry as unsafe extern "C" fn() as usize as u64);
        Msr::new(SFMASK).write(0x7700);
        // tf/if/df/iopl/nt cleared on entry
    }
    serial_println!("[paparaci] syscall msr up");
}
const ERR: u64 = (-1i64) as u64;
extern "C" fn syscall_dispatch(nr: u64, a1: u64, a2: u64, a3: u64, a4: u64) -> u64 {
    let _ = a4;
    let cur = match sched::current() {
        Some(c) => c,
        None => {
            serial_println!("[paparaci] syscall without task");
            return ERR;
        }
    };
    match nr {
        0 => {
            vga::put_byte(a1 as u8);
            serial::put_byte(a1 as u8);
            0
        }
        1 => {
            let code = a1 as i64;
            if cur.proc.id != 0 {
                serial_println!(
                    "[sched] thread {} of '{}' ({}) exit({})",
                    cur.id,
                    cur.proc.name,
                    cur.proc.id,
                    code
                );
            }
            sched::exit_current(code)
        }
        2 => {
            let len = a2.min(32) as usize;
            let mut namebuf = [0u8; 32];
            if len == 0 || crate::uar::copy_from_user(a1, &mut namebuf[..len]) != 0 {
                return ERR;
            }
            match core::str::from_utf8(&namebuf[..len]) {
                Ok(name) => crate::user::spawn_process(name).unwrap_or(ERR),
                Err(_) => ERR,
            }
        }
        3 => {
            let valid = |x: u64| (0x1000..task::USER_LIMIT).contains(&x);
            if !valid(a1) || !valid(a2) {
                return ERR;
            }
            let proc = cur.proc.clone();
            sched::spawn_user("thread", proc, VirtAddr::new(a1), VirtAddr::new(a2), a3)
        }
        4 => ipc::send(&cur, a1, a2, a3) as u64,
        5 => sched::recv_or_block(a1, a2, a3),
        6 => cur.proc.id,
        7 => cur.id,
        8 => crate::eq::setup(a1, a2) as u64,
        9 => crate::eq::post(a1, a2 as u32, a3, a4) as u64,
        10 => crate::eq::wait(a1) as u64,
        11 => crate::eq::kick(a1) as u64,
        12 => crate::initrd::INITRD_SIZE as u64,
        13 => {
            let len = a2.min(4096) as usize;
            let mut bytes = alloc::vec![0u8; len];
            if crate::uar::copy_from_user(a1, &mut bytes) != 0 {
                ERR
            } else {
                x86_64::instructions::interrupts::without_interrupts(|| {
                    for b in &bytes {
                        vga::put_byte(*b);
                        serial::put_byte(*b);
                    }
                });
                len as u64
            }
        }
        14 => sched::kill_process(a1) as u64,
        15 => crate::vmx::guest_create(a1) as u64,
        16 => crate::vmx::vcpu_run(a1, a2) as u64,
        17 => crate::vmx::guest_destroy(a1) as u64,
        18 => crate::eq::listen(a1, a2) as u64,
        19 => {
            let target = a2;
            let bits = a3 as u32;
            match crate::caps::grant(a1, cur.proc.id, target, bits) {
                Ok(child) => {
                    let obj = crate::caps::obj_of(a1, cur.proc.id);
                    let what = match obj.map(|o| o.kind).unwrap_or(0) {
                        crate::caps::K_EQ => "queue",
                        crate::caps::K_GUEST => "guest",
                        _ => "gift",
                    };
                    serial_println!(
                        "[caps] granted {:#x} on {} {} to pid {} (handle {:#x})",
                        bits,
                        what,
                        obj.map(|o| o.id).unwrap_or(0),
                        target,
                        child
                    );
                    child as i64 as u64
                }
                Err(crate::caps::GrantErr::Cycle) => {
                    serial_println!(
                        "[caps] would_cycle refused: grant to pid {} (chain reaches the holder)",
                        target
                    );
                    ERR
                }
                Err(crate::caps::GrantErr::NoRight) => {
                    serial_println!(
                        "[caps] grant denied: pid {} lacks the grant right or the bits",
                        cur.proc.id
                    );
                    ERR
                }
                Err(crate::caps::GrantErr::Bad) => ERR,
            }
        }
        20 => match crate::caps::revoke(a1, cur.proc.id) {
            Ok(n) => {
                serial_println!(
                    "[caps] revoked handle {:#x}: {} derived handles died",
                    a1,
                    n
                );
                n as u64
            }
            Err(_) => ERR,
        },
        21 => crate::vmx::guest_map(a1, a2) as u64,
        22 => crate::eq::alert(a1) as u64,
        23 => crate::eq::zpost(a1, a2, a3) as u64,
        24 => crate::eq::zmap(a1) as u64,
        25 => crate::eq::zdone(a1) as u64,
        26 => crate::vmx::guest_mode(a1, a2) as u64,
        27 => crate::vmx::guest_pi(a1, a2) as u64,
        28 => crate::ipc::ps(a1, a2) as u64,
        29 => crate::interrupts::tick_count(),
        30 => crate::eq::arm(a1) as u64,
        31 => crate::futex::wait(a1, a2 as u32) as u64,
        32 => crate::futex::wake(a1, a2) as u64,
        33 => crate::vmx::guest_device_attach(a1, a2) as u64,
        34 => crate::vmx::guest_device_detach(a1, a2) as u64,
        35 => crate::vmx::guest_mmio_map(a1, a2, a3) as u64,
        36 => crate::memobj::create(a1) as u64,
        37 => crate::memobj::map(a1, a2) as u64,
        38 => crate::memobj::unmap(a1) as u64,
        39 => crate::dma::nic_vec(),
        40 => crate::simd::ABI_VERSION,
        41 => crate::user::heap_grow(&cur.proc, a1),
        42 => crate::net::attach(a1) as u64,
        43 => crate::net::rx_drain(a1, a2) as u64,
        44 => crate::net::tx(a1, a2) as u64,
        45 => crate::net::rng(),
        46 => crate::net::mac_to_user(a1) as u64,
        _ => {
            println!("[paparaci] bad syscall {}", nr);
            serial_println!("[paparaci] bad syscall {}", nr);
            sched::exit_current(-1)
        }
    }
}
