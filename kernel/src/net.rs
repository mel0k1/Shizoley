use crate::dma::{enable_device, find_device, mmio_bar};
use alloc::sync::Arc;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicU64, Ordering};
use spin::Mutex;
use x86_64::instructions::interrupts;
use x86_64::structures::paging::PhysFrame;
use x86_64::PhysAddr;
pub const OP_NETD_TICK: u32 = 7;
const ICR: usize = 0x00C0;
const IMS: usize = 0x00D0;
const IMC: usize = 0x00D8;
const RCTL: usize = 0x0100;
const CTRL: usize = 0x0000;
const STATUS: usize = 0x0008;
const RDBAL: usize = 0x2800;
const RDBAH: usize = 0x2804;
const RDLEN: usize = 0x2808;
const RDH: usize = 0x2810;
const RDT: usize = 0x2818;
const TDBAL: usize = 0x3800;
const TDBAH: usize = 0x3804;
const TDLEN: usize = 0x3808;
const TDH: usize = 0x3810;
const TDT: usize = 0x3818;
const TCTL: usize = 0x0400;
const TGPT: usize = 0x40D4;
const RAL: usize = 0x5400;
const RAH: usize = 0x5404;
const NDESC: usize = 8;
const TX_SLOTS: usize = 4;
const RXRING_GPA: u64 = 0x4000;
const TXRING_GPA: u64 = 0x4100;
const RXBUF_GPA: u64 = 0x10000;
const TXBUF_GPA: u64 = 0x14000;
const RXBUF_SIZE: usize = 2048;
pub const MAX_PACKET: usize = 1536;
const HOOK_EVERY: u64 = 10;
struct Regs(usize);
impl Regs {
    fn rd(&self, r: usize) -> u32 {
        unsafe { core::ptr::read_volatile((self.0 + r) as *const u32) }
    }
    fn wr(&self, r: usize, v: u32) {
        unsafe { core::ptr::write_volatile((self.0 + r) as *mut u32, v) }
    }
}
struct Net {
    regs: Regs,
    sid: u16,
    ring: PhysAddr,
    bufs: Vec<PhysFrame>,
    domain: crate::iommu::Domain,
    owner: Arc<crate::task::Process>,
    mac: [u8; 6],
    rx_cur: usize,
    tx_next: usize,
    tx_used: usize,
}
static NET: Mutex<Option<Net>> = Mutex::new(None);
static OWNER_QID: Mutex<u64> = Mutex::new(0);
static RNG_STATE: AtomicU64 = AtomicU64::new(0);
static TX_DEBUGGED: AtomicU64 = AtomicU64::new(0);
pub fn rng() -> u64 {
    let mut s = RNG_STATE.load(Ordering::Relaxed);
    if s == 0 {
        let low: u64;
        let high: u64;
        unsafe {
            core::arch::asm!("rdtsc", out("rax") low, out("rdx") high, options(nomem, nostack))
        };
        s = (high << 32) | low;
        if s == 0 {
            s = 0x9E37_79B9_7F4A_7C15;
        }
    }
    s ^= s << 13;
    s ^= s >> 7;
    s ^= s << 17;
    RNG_STATE.store(s, Ordering::Relaxed);
    s
}
fn rx_status(ring: PhysAddr, i: usize) -> u8 {
    unsafe {
        core::ptr::read_volatile(
            crate::memory::phys_to_virt(ring)
                .as_mut_ptr::<u8>()
                .add(i * 16 + 12),
        )
    }
}
fn rx_len(ring: PhysAddr, i: usize) -> u16 {
    unsafe {
        core::ptr::read_volatile(
            crate::memory::phys_to_virt(ring)
                .as_mut_ptr::<u16>()
                .add(i * 8 + 4),
        )
    }
}
fn tx_slot_done(ring: PhysAddr, slot: usize) -> bool {
    unsafe {
        core::ptr::read_volatile(
            crate::memory::phys_to_virt(ring)
                .as_mut_ptr::<u8>()
                .add(slot * 16 + 12),
        ) & 1
            != 0
    }
}
fn tx_post(ring: PhysAddr, slot: usize, gpa: u64, len: usize) {
    unsafe {
        let p = crate::memory::phys_to_virt(ring)
            .as_mut_ptr::<u8>()
            .add(slot * 16);
        core::ptr::write_volatile(p as *mut u64, gpa);
        core::ptr::write_volatile(p.add(8) as *mut u16, len as u16);
        core::ptr::write_volatile(p.add(11), 0x0B);
        core::ptr::write_volatile(p.add(12), 0);
    }
}
fn tx_gpa(slot: usize) -> u64 {
    TXBUF_GPA + (slot as u64) * RXBUF_SIZE as u64
}
fn tx_frame_addr(bufs: &[PhysFrame], slot: usize) -> PhysAddr {
    let frame = bufs[4 + (slot / 2) as usize].start_address();
    frame + (slot % 2 * RXBUF_SIZE) as u64
}
fn rx_frame_addr(bufs: &[PhysFrame], slot: usize) -> PhysAddr {
    let frame = bufs[(slot / 2) as usize].start_address();
    frame + (slot % 2 * RXBUF_SIZE) as u64
}
fn teardown(net: Net) {
    let regs = Regs(net.regs.0);
    regs.wr(IMC, 0xFFFF_FFFF);
    regs.wr(RCTL, 0);
    regs.wr(TCTL, 0);
    regs.wr(ICR, 0xFFFF_FFFF);
    crate::memory::dealloc_frame(PhysFrame::containing_address(net.ring));
    for f in &net.bufs {
        crate::memory::dealloc_frame(*f);
    }
    drop(net.domain);
}
pub fn attach(eq_handle: u64) -> i64 {
    let Some(cur) = crate::sched::current() else {
        return -1;
    };
    let Some(qid) = crate::eq::resolve_qid(eq_handle, cur.proc.id) else {
        return -1;
    };
    let res = interrupts::without_interrupts(|| {
        if NET.lock().is_some() {
            return -1i64;
        }
        match setup(cur.proc.clone()) {
            Ok(net) => {
                let ral = net.regs.rd(TDBAL);
                let st = net.regs.rd(STATUS);
                crate::serial_println!(
                    "[net] e1000 up: pid {} owns it, mac {:02x}:{:02x}:{:02x}:{:02x}:{:02x}:{:02x} (tdba {:#x} status {:#x})",
                    cur.proc.id,
                    net.mac[0],
                    net.mac[1],
                    net.mac[2],
                    net.mac[3],
                    net.mac[4],
                    net.mac[5],
                    ral,
                    st
                );
                *NET.lock() = Some(net);
                *OWNER_QID.lock() = qid;
                0
            }
            Err(e) => {
                crate::serial_println!("[net] attach failed: {}", e);
                -1
            }
        }
    });
    res
}
fn cr3_now() -> u64 {
    let r: u64;
    unsafe { core::arch::asm!("mov {r}, cr3", r = out(reg) r, options(nomem, nostack, preserves_flags)) };
    r
}
fn setup(owner: Arc<crate::task::Process>) -> Result<Net, &'static str> {
    let Some(sid) = find_device(0x8086, 0x100E) else {
        return Err("no e1000 on pci");
    };
    let Some(bar) = mmio_bar(sid) else {
        return Err("e1000 has no mmio bar");
    };
    let Some(ring) = crate::memory::alloc_frame() else {
        return Err("no frame for rings");
    };
    let Some(bufs) = crate::memory::alloc_frames_aligned(6, 0x1000) else {
        crate::memory::dealloc_frame(ring);
        return Err("no frames for buffers");
    };
    let regs_virt = crate::memory::map_mmio(bar, 32);
    let regs = Regs(regs_virt.as_u64() as usize);
    crate::serial_println!(
        "[net] alloc: cr3 {:#x} ring {:#x} buf0 {:#x} buf4 {:#x}",
        cr3_now(),
        ring.start_address().as_u64(),
        bufs[0].start_address().as_u64(),
        bufs[4].start_address().as_u64()
    );
    let rxring = ring.start_address();
    let rxbuf_p = bufs[0].start_address();
    let txbuf_p = bufs[4].start_address();
    let mut mac = [0u8; 6];
    let ral = regs.rd(RAL);
    let rah = regs.rd(RAH);
    mac[0..4].copy_from_slice(&ral.to_le_bytes());
    mac[4] = rah as u8;
    mac[5] = (rah >> 8) as u8;
    regs.wr(RAL, u32::from_le_bytes([mac[0], mac[1], mac[2], mac[3]]));
    regs.wr(RAH, u32::from_le_bytes([mac[4], mac[5], 0, 0]) | (1 << 31));
    let Some(mut dom) = crate::iommu::Domain::new() else {
        crate::memory::dealloc_frame(ring);
        for f in &bufs {
            crate::memory::dealloc_frame(*f);
        }
        return Err("no iommu domain");
    };
    let ok = dom.map(RXRING_GPA, rxring)
        && (0..4usize).all(|i| {
            dom.map(
                RXBUF_GPA + (i as u64) * 0x1000,
                rxbuf_p + (i as u64) * 0x1000,
            )
        })
        && (0..2usize).all(|j| {
            dom.map(
                TXBUF_GPA + (j as u64) * 0x1000,
                txbuf_p + (j as u64) * 0x1000,
            )
        })
        && dom.map(0x14000 + 0x2000, txbuf_p + 0x2000)
        && dom.map(0x14000 + 0x3000, txbuf_p + 0x3000)
        && dom.attach(sid);
    if !ok {
        crate::memory::dealloc_frame(ring);
        for f in &bufs {
            crate::memory::dealloc_frame(*f);
        }
        return Err("iommu map/attach failed");
    }
    enable_device(sid);
    unsafe {
        core::ptr::write_bytes(
            crate::memory::phys_to_virt(ring.start_address()).as_mut_ptr::<u8>(),
            0,
            4096,
        );
    }
    for i in 0..NDESC {
        let gpa = RXBUF_GPA + (i * RXBUF_SIZE) as u64;
        let p = crate::memory::phys_to_virt(rxring).as_mut_ptr::<u64>();
        unsafe {
            core::ptr::write_volatile(p.add(i * 2), gpa);
        }
    }
    regs.wr(IMC, 0xFFFF_FFFF);
    regs.wr(ICR, 0xFFFF_FFFF);
    regs.wr(CTRL, 0x40);
    regs.wr(RDBAL, RXRING_GPA as u32);
    regs.wr(RDBAH, (RXRING_GPA >> 32) as u32);
    regs.wr(RDLEN, (NDESC * 16) as u32);
    regs.wr(RDH, 0);
    regs.wr(RDT, (NDESC - 1) as u32);
    regs.wr(RCTL, 0x8012);
    regs.wr(TDBAL, TXRING_GPA as u32);
    regs.wr(TDBAH, (TXRING_GPA >> 32) as u32);
    regs.wr(TDLEN, (NDESC * 16) as u32);
    regs.wr(TDH, 0);
    regs.wr(TDT, 0);
    regs.wr(TCTL, 0x0003_F0FA);
    Ok(Net {
        regs,
        sid,
        ring: ring.start_address(),
        bufs,
        domain: dom,
        owner,
        mac,
        rx_cur: 0,
        tx_next: 0,
        tx_used: 0,
    })
}
pub fn rx_drain(buf: u64, max: u64) -> i64 {
    if max == 0 || max as usize > MAX_PACKET {
        return -1;
    }
    let Some(cur) = crate::sched::current() else {
        return -1;
    };
    interrupts::without_interrupts(|| {
        let mut guard = NET.lock();
        let Some(net) = guard.as_mut() else {
            return -1i64;
        };
        if net.owner.id != cur.proc.id {
            return -1;
        }
        let slot = net.rx_cur;
        if rx_status(net.ring, slot) & 1 == 0 {
            return 0;
        }
        let len = rx_len(net.ring, slot) as usize;
        if len < 14 || len > max as usize || len > RXBUF_SIZE {
            rx_clear_status(net, slot);
            net.rx_cur = (net.rx_cur + 1) % NDESC;
            net.regs.wr(RDT, slot as u32);
            return 0;
        }
        let src = rx_frame_addr(&net.bufs, slot);
        let frame = crate::memory::phys_to_virt(src).as_u64();
        let slice =
            unsafe { core::slice::from_raw_parts(frame as *const u8, len) };
        if crate::uar::copy_to_user(buf, slice) != 0 {
            return -1;
        }
        rx_clear_status(net, slot);
        net.rx_cur = (net.rx_cur + 1) % NDESC;
        net.regs.wr(RDT, slot as u32);
        len as i64
    })
}
fn rx_clear_status(net: &mut Net, slot: usize) {
    unsafe {
        core::ptr::write_volatile(
            crate::memory::phys_to_virt(net.ring)
                .as_mut_ptr::<u8>()
                .add(slot * 16 + 12),
            0,
        );
    }
}
pub fn tx(data: u64, len: u64) -> i64 {
    if len < 14 || len as usize > MAX_PACKET {
        return -1;
    }
    let Some(cur) = crate::sched::current() else {
        return -1;
    };
    let r = interrupts::without_interrupts(|| {
        let mut guard = NET.lock();
        let Some(net) = guard.as_mut() else {
            return -1i64;
        };
        if net.owner.id != cur.proc.id {
            return -1;
        }
        while net.tx_used > 0 && tx_slot_done(net.ring, net.tx_next + NDESC - net.tx_used) {
            net.tx_used -= 1;
        }
        if net.tx_used >= TX_SLOTS {
            return -1;
        }
        let slot = net.tx_next;
        let dst = tx_frame_addr(&net.bufs, slot);
        let va = crate::memory::phys_to_virt(dst).as_u64();
        let slice =
            unsafe { core::slice::from_raw_parts_mut(va as *mut u8, len as usize) };
        if crate::uar::copy_from_user(data, slice) != 0 {
            return -1;
        }
        tx_post(net.ring, slot, tx_gpa(slot), len as usize);
        net.regs.wr(TDT, (slot + 1) as u32);
        net.tx_next = (slot + 1) % TX_SLOTS;
        net.tx_used += 1;
        if TX_DEBUGGED.swap(1, Ordering::Relaxed) == 0 {
            let regs = Regs(net.regs.0);
            let mut desc = [0u8; 16];
            unsafe {
                core::ptr::copy_nonoverlapping(
                    crate::memory::phys_to_virt(net.ring)
                        .as_mut_ptr::<u8>()
                        .add(slot * 16),
                    desc.as_mut_ptr(),
                    16,
                );
            }
            crate::serial_println!(
                "[net] tx1: tdh {} tdt {} tctl {:#x} tgpt {} icr {:#x} ims {:#x} rctl {:#x} desc {:02x?}",
                regs.rd(TDH),
                regs.rd(TDT),
                regs.rd(TCTL),
                regs.rd(TGPT),
                regs.rd(ICR),
                regs.rd(IMS),
                regs.rd(RCTL),
                desc
            );
            regs.wr(ICR, 0xFFFF_FFFF);
        }
        len as i64
    });
    crate::serial::raw_com1(b"[net] tx done\r\n");
    r
}
pub fn timer_hook(ticks: u64) {
    if ticks % HOOK_EVERY != 0 {
        return;
    }
    let Some(qid) = OWNER_QID.try_lock().map(|g| *g) else {
        return;
    };
    if qid != 0 {
        crate::eq::post_nb(qid, OP_NETD_TICK, &ticks.to_le_bytes());
    }
}
pub fn on_irq() {
    let Some(mut guard) = NET.try_lock() else {
        return;
    };
    let Some(net) = guard.as_mut() else {
        return;
    };
    let regs = Regs(net.regs.0);
    let icr = regs.rd(ICR);
    if icr != 0 {
        regs.wr(ICR, icr);
    }
}
pub fn release_for_guest(sid: u16) -> bool {
    let taken = interrupts::without_interrupts(|| {
        let mut guard = NET.lock();
        let mine = matches!(guard.as_ref(), Some(net) if net.sid == sid);
        if mine {
            guard.take()
        } else {
            None
        }
    });
    match taken {
        Some(net) => {
            let pid = net.owner.id;
            teardown(net);
            *OWNER_QID.lock() = 0;
            crate::serial_println!(
                "[net] e1000 {:#06x} parked: pid {} let go, guest takes over",
                sid,
                pid
            );
            true
        }
        None => false,
    }
}
pub fn on_process_gone(pid: u64) {
    let taken = interrupts::without_interrupts(|| {
        let mut guard = NET.lock();
        let mine = matches!(guard.as_ref(), Some(net) if net.owner.id == pid);
        if mine {
            guard.take()
        } else {
            None
        }
    });
    if let Some(net) = taken {
        teardown(net);
        *OWNER_QID.lock() = 0;
        crate::serial_println!("[net] owner {} gone — device parked", pid);
    }
}
